//! Passes the requests of an app on to its server and keeps a copy of them.
//!
//! The app must not notice: every byte of an answer goes on as soon as it arrives, and if a copy cannot be made or
//! read, only the copy is lost.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use ureq::http::Uri;

use super::{Dialect, ModelAnswer, Turn, reply_of, responses};
use crate::options::{InvalidOption, Options};

const MAX_HEAD: u64 = 256 * 1024;
/// Enough for a conversation with images.
const MAX_BODY: u64 = 256 * 1024 * 1024;
/// Longer answers still reach the app, but are not recorded.
const MAX_COPY: usize = 64 * 1024 * 1024;
const CONNECT_TIME: Duration = Duration::from_secs(10);
/// How often a waiting thread looks whether the answer is complete.
const WATCH_INTERVAL: Duration = Duration::from_millis(200);

/// Headers that concern only one of the two connections. The answer is asked for without compression, so that it can be
/// read.
const OWN_HEADERS: [&str; 9] = [
    "host",
    "connection",
    "proxy-connection",
    "keep-alive",
    "te",
    "expect",
    "accept-encoding",
    "content-length",
    "transfer-encoding",
];

/// What happens between the app and the server.
#[derive(Debug, Clone, PartialEq)]
pub enum RelayEvent<'a> {
    /// A chat request went to the server. A [`Finished`](Self::Finished) follows in any case.
    Asked(&'a Value),
    Finished(Box<Turn>),
    /// A request for an answer in a form that cannot be explained, or that lacks a part of the conversation, with its
    /// path.
    NotRecorded(&'a str),
}

/// Requests that let a model write, besides those that can be explained.
const OTHER_FORMS: [&str; 6] =
    ["/responses", "/v1/messages", "/v1/completions", "/completion", "/infill", "/api/generate"];

/// Listens on this computer only.
pub struct Relay {
    listener: TcpListener,
    address: SocketAddr,
    upstream: Upstream,
}

struct Upstream {
    host: String,
    port: u16,
    /// What the address has in front of every path.
    prefix: String,
}

struct Head {
    method: String,
    path: String,
    /// Names in lower case.
    headers: Vec<(String, String)>,
}

/// A request that can be explained, in the form in which it is recorded.
struct Recorded {
    path: String,
    request: Value,
    /// Whether the app used another form.
    is_translated: bool,
}

impl Recorded {
    fn of(path: &str, body: &[u8]) -> Option<Self> {
        let request = || serde_json::from_slice(body).ok();
        if Dialect::of(path).is_some() {
            return Some(Self { path: path.to_owned(), request: request()?, is_translated: false });
        }
        let path = responses::chat_path(path)?;
        Some(Self { path, request: responses::chat_request(&request()?)?, is_translated: true })
    }
}

/// An answer of the relay itself, for a request that it cannot pass on.
struct Rejection(&'static str, String);

impl Relay {
    /// Starts to listen for requests to the server of `options`. Port 0 means any free one.
    ///
    /// # Errors
    /// The address of the server is not one that can be recorded, or the port is taken.
    pub fn open(options: &Options, port: u16) -> Result<Self, InvalidOption> {
        let uri: Uri = options.url().parse().map_err(|_| InvalidOption::new("the address is not valid"))?;
        if uri.scheme_str() != Some("http") {
            return Err(InvalidOption::new("only a server with an http address can be recorded"));
        }
        let host = uri.host().unwrap_or_default();
        let upstream = Upstream {
            host: host.trim_matches(['[', ']']).to_owned(),
            port: uri.port_u16().unwrap_or(80),
            prefix: uri.path().trim_end_matches('/').to_owned(),
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|error| {
            let advice = "choose another one with --port";
            InvalidOption::new(format!("cannot listen on port {port}: {error}; {advice}"))
        })?;
        let address = listener
            .local_addr()
            .map_err(|error| InvalidOption::new(format!("cannot listen on port {port}: {error}")))?;
        Ok(Self { listener, address, upstream })
    }

    /// The address for the app, without a path.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// Passes requests on until the program ends, and tells `watch` about those that a model answers.
    pub fn run(&self, watch: &(dyn Fn(RelayEvent) + Sync)) {
        std::thread::scope(|scope| {
            for app in self.listener.incoming().flatten() {
                scope.spawn(move || {
                    self.serve(&app, watch);
                    let _ = app.shutdown(Shutdown::Both);
                });
            }
        });
    }

    fn serve(&self, app: &TcpStream, watch: &dyn Fn(RelayEvent)) {
        // Pieces of an answer are small and must not wait for each other.
        let _ = app.set_nodelay(true);
        let mut reader = BufReader::new(app);
        let passed = read_head(&mut reader).and_then(|head| {
            check_origin(&head)?;
            let body = read_body(&mut reader, app, &head)?;
            let server = self.upstream.send(&head, &body)?;
            Ok((head, body, server))
        });
        let (head, body, server) = match passed {
            Ok(passed) => passed,
            Err(rejection) => {
                rejection.write(app);
                return;
            }
        };
        let recorded = Recorded::of(&head.path, &body);
        let path = head.path.split('?').next().unwrap_or_default();
        if let Some(recorded) = &recorded {
            watch(RelayEvent::Asked(&recorded.request));
        } else if head.method == "POST" && OTHER_FORMS.iter().any(|form| path.ends_with(form)) {
            watch(RelayEvent::NotRecorded(path));
        }
        let started = Instant::now();
        let copy = pass_on(&server, app);
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if let Some(Recorded { path, mut request, is_translated }) = recorded {
            let read = if is_translated { responses::answer_of } else { reply_of };
            let answer = copy.as_deref().and_then(|copy| read_answer(copy, read));
            if is_translated && !copy.as_deref().is_some_and(is_from_llama_server) {
                responses::fit_ollama(&mut request, answer.as_ref());
            }
            let turn = Turn { path, request, answer, duration_ms };
            watch(RelayEvent::Finished(Box::new(turn)));
        }
    }
}

impl Upstream {
    fn send(&self, head: &Head, body: &[u8]) -> Result<TcpStream, Rejection> {
        let failed = |error: &std::io::Error| {
            let text = format!("lmcheck could not reach the server at {}:{}: {error}", self.host, self.port);
            Rejection("502 Bad Gateway", text)
        };
        let addresses = (self.host.as_str(), self.port).to_socket_addrs().map_err(|error| failed(&error))?;
        let mut last = std::io::Error::from(ErrorKind::AddrNotAvailable);
        for address in addresses {
            match TcpStream::connect_timeout(&address, CONNECT_TIME) {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    self.write(&stream, head, body).map_err(|error| failed(&error))?;
                    return Ok(stream);
                }
                Err(error) => last = error,
            }
        }
        Err(failed(&last))
    }

    fn write(&self, mut stream: &TcpStream, head: &Head, body: &[u8]) -> std::io::Result<()> {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        let mut text = format!("{} {}{} HTTP/1.1\r\n", head.method, self.prefix, head.path);
        text += &format!("Host: {host}:{}\r\nConnection: close\r\n", self.port);
        for (name, value) in &head.headers {
            if !OWN_HEADERS.contains(&name.as_str()) {
                text += &format!("{name}: {value}\r\n");
            }
        }
        if !body.is_empty() || head.method != "GET" {
            text += &format!("Content-Length: {}\r\n", body.len());
        }
        text += "\r\n";
        stream.write_all(text.as_bytes())?;
        stream.write_all(body)
    }
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    fn is_chunked(&self) -> bool {
        self.header("transfer-encoding").is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    }
}

impl Rejection {
    fn bad_request(text: &str) -> Self {
        Self("400 Bad Request", format!("lmcheck: {text}"))
    }

    fn write(&self, mut app: &TcpStream) {
        let body = json!({"error": {"message": self.1, "type": "lmcheck"}}).to_string();
        let head = format!(
            "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.0,
            body.len()
        );
        let _ = app.write_all((head + &body).as_bytes());
    }
}

/// Servers on this computer look at the name in the request to refuse web pages from elsewhere. The relay replaces that
/// name, so it has to look at it first.
fn check_origin(head: &Head) -> Result<(), Rejection> {
    let host = head.header("host").unwrap_or_default();
    let name = host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.bytes().all(|byte| byte.is_ascii_digit()) { name } else { host }
    });
    if ["127.0.0.1", "[::1]", "localhost", ""].contains(&name.to_ascii_lowercase().as_str()) {
        Ok(())
    } else {
        Err(Rejection("403 Forbidden", "lmcheck accepts requests for this computer only".to_owned()))
    }
}

fn read_head(reader: &mut impl BufRead) -> Result<Head, Rejection> {
    let invalid = || Rejection::bad_request("the request is not valid HTTP");
    let mut reader = reader.take(MAX_HEAD);
    let mut line = || -> Result<String, Rejection> {
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).map_err(|_| invalid())?;
        let line = line.strip_suffix(b"\n").ok_or_else(invalid)?;
        String::from_utf8(line.strip_suffix(b"\r").unwrap_or(line).to_vec()).map_err(|_| invalid())
    };
    let first = line()?;
    let mut words = first.split(' ');
    let (Some(method), Some(path), Some(version), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(invalid());
    };
    if !version.starts_with("HTTP/1.") || !path.starts_with('/') {
        return Err(invalid());
    }
    let mut headers = Vec::new();
    loop {
        let line = line()?;
        if line.is_empty() {
            return Ok(Head { method: method.to_owned(), path: path.to_owned(), headers });
        }
        let (name, value) = line.split_once(':').ok_or_else(invalid)?;
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
}

fn read_body(reader: &mut impl BufRead, mut app: &TcpStream, head: &Head) -> Result<Vec<u8>, Rejection> {
    if head.header("expect").is_some_and(|value| value.eq_ignore_ascii_case("100-continue")) {
        let _ = app.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    let broken = || Rejection::bad_request("the request ended too early");
    if head.is_chunked() {
        return match read_chunks(reader) {
            (body, true) => Ok(body),
            _ => Err(broken()),
        };
    }
    let Some(length) = head.header("content-length") else { return Ok(Vec::new()) };
    let length: u64 =
        length.parse().map_err(|_| Rejection::bad_request("the request has no valid length"))?;
    if length > MAX_BODY {
        return Err(Rejection("413 Content Too Large", "lmcheck: the request is too large".to_owned()));
    }
    let mut body = Vec::new();
    reader.take(length).read_to_end(&mut body).map_err(|_| broken())?;
    if body.len() as u64 == length { Ok(body) } else { Err(broken()) }
}

/// Reads a body that is sent in chunks, and whether it was complete.
fn read_chunks(reader: &mut impl BufRead) -> (Vec<u8>, bool) {
    let mut body = Vec::new();
    let is_complete = add_chunks(reader, &mut body).is_some();
    (body, is_complete)
}

/// Nothing if the body ends too early or is too large.
fn add_chunks(reader: &mut impl BufRead, body: &mut Vec<u8>) -> Option<()> {
    loop {
        let mut size = String::new();
        reader.by_ref().take(1024).read_line(&mut size).ok()?;
        let size = u64::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        if size == 0 {
            return Some(());
        }
        let expected = (body.len() as u64).checked_add(size).filter(|total| *total <= MAX_BODY)?;
        reader.by_ref().take(size).read_to_end(body).ok()?;
        let mut end = String::new();
        reader.by_ref().take(2).read_line(&mut end).ok()?;
        if body.len() as u64 != expected || !end.trim().is_empty() {
            return None;
        }
    }
}

/// The beginning of an answer, until its head is complete.
#[derive(Default)]
struct Beginning(Vec<u8>);

impl Beginning {
    /// Adds a piece. Returns everything so far once the head is complete, and says in it that the connection ends with
    /// this answer. Otherwise an app would send its next request on it, if the server has not said so itself.
    fn add(&mut self, piece: &[u8]) -> Option<Vec<u8>> {
        const END: &[u8] = b"\r\n\r\n";
        self.0.extend_from_slice(piece);
        let Some(end) = self.0.windows(END.len()).position(|bytes| bytes == END) else {
            return (self.0.len() as u64 > MAX_HEAD).then(|| std::mem::take(&mut self.0));
        };
        let all = std::mem::take(&mut self.0);
        let (head, rest) = all.split_at_checked(end)?;
        let is_kept = |line: &&[u8]| {
            let name = line.split(|byte| *byte == b':').next().unwrap_or_default().to_ascii_lowercase();
            ![b"connection".as_slice(), b"keep-alive", b"proxy-connection"].contains(&name.as_slice())
        };
        let lines = head.split(|byte| *byte == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line));
        let lines = lines.filter(is_kept).chain([b"Connection: close".as_slice()]);
        Some([lines.collect::<Vec<_>>().join(b"\r\n".as_slice()).as_slice(), rest].concat())
    }
}

/// Sends every piece on as soon as it arrives. Returns a copy, unless it became too long.
fn pass_on(mut server: &TcpStream, mut app: &TcpStream) -> Option<Vec<u8>> {
    let is_done = AtomicBool::new(false);
    let is_done = &is_done;
    std::thread::scope(|scope| {
        // An app that gives up closes its connection. The server must learn of it, or it goes on writing the answer.
        let _ = app.set_read_timeout(Some(WATCH_INTERVAL));
        scope.spawn(move || {
            let mut rest = [0; 1024];
            // On Windows, closing the connection from this side does not end a read that is waiting.
            while !is_done.load(Ordering::Relaxed) {
                match app.read(&mut rest) {
                    Err(error) if is_pause(error.kind()) => {}
                    Ok(count) if count > 0 => {}
                    _ => break,
                }
            }
            let _ = server.shutdown(Shutdown::Both);
        });
        let mut copy = Some(Vec::new());
        let mut beginning = Some(Beginning::default());
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let count = match server.read(&mut buffer) {
                Ok(count) => count,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => 0,
            };
            let piece = buffer.get(..count).unwrap_or_default();
            let whole = match &mut beginning {
                // The answer ended inside its head.
                Some(Beginning(so_far)) if count == 0 => Some(std::mem::take(so_far)),
                Some(so_far) => match so_far.add(piece) {
                    Some(whole) => Some(whole),
                    None => continue,
                },
                None => None,
            };
            if whole.is_some() {
                beginning = None;
            }
            let piece = whole.as_deref().unwrap_or(piece);
            copy = copy.filter(|copy| copy.len() + piece.len() <= MAX_COPY);
            if let Some(copy) = &mut copy {
                copy.extend_from_slice(piece);
            }
            if app.write_all(piece).is_err() || count == 0 {
                break;
            }
        }
        // Both end the thread above.
        is_done.store(true, Ordering::Relaxed);
        let _ = app.shutdown(Shutdown::Both);
        copy
    })
}

fn is_pause(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted)
}

fn is_from_llama_server(reply: &[u8]) -> bool {
    let mut head =
        reply.split(|byte| *byte == b'\n').map(<[u8]>::trim_ascii).take_while(|line| !line.is_empty());
    head.any(|line| line.eq_ignore_ascii_case(b"server: llama.cpp"))
}

fn read_answer(reply: &[u8], read: fn(u16, &[u8]) -> Option<ModelAnswer>) -> Option<ModelAnswer> {
    let mut reader = reply;
    let mut first = Vec::new();
    reader.read_until(b'\n', &mut first).ok()?;
    let status = std::str::from_utf8(&first).ok()?.split(' ').nth(1)?.parse().ok()?;
    let mut is_chunked = false;
    loop {
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).ok()?;
        let line = line.trim_ascii().to_ascii_lowercase();
        if line.is_empty() {
            break;
        }
        is_chunked |= line.starts_with(b"transfer-encoding:") && line.ends_with(b"chunked");
    }
    // A person can stop an answer that never ends, and that one is worth explaining too.
    let body = if is_chunked { read_chunks(&mut reader).0 } else { reader.to_vec() };
    read(status, &body)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::Duration;

    use super::{Relay, RelayEvent};
    use crate::options::Options;
    use crate::session::Turn;

    /// A relay in front of a server that handles one connection.
    fn relay(server: impl FnOnce(TcpStream) + Send + 'static) -> (String, mpsc::Receiver<Turn>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/base", listener.local_addr().unwrap());
        std::thread::spawn(move || server(listener.accept().unwrap().0));
        let relay = Relay::open(&Options::new(&url).unwrap(), 0).unwrap();
        let address = relay.url().replace("http://", "");
        let (sender, turns) = mpsc::channel();
        std::thread::spawn(move || {
            relay.run(&move |event| {
                if let RelayEvent::Finished(turn) = event {
                    sender.send(*turn).unwrap();
                }
            });
        });
        (address, turns)
    }

    /// All of it, because closing a connection with unread bytes would throw away the answer too.
    fn read_request(stream: &mut TcpStream) -> String {
        let mut request = Vec::new();
        while !request.ends_with(BODY.as_bytes()) {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            request.extend(byte);
        }
        String::from_utf8(request).unwrap()
    }

    const BODY: &str = r#"{"messages":[]}"#;

    #[test]
    fn passes_everything_on_and_keeps_a_copy_without_keys() {
        let (seen_by_server, request) = mpsc::channel();
        let (address, turns) = relay(move |mut stream| {
            seen_by_server.send(read_request(&mut stream)).unwrap();
            let piece = "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n";
            write!(stream, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            write!(stream, "{:x}\r\n{piece}\r\n0\r\n\r\n", piece.len()).unwrap();
        });
        let mut app = TcpStream::connect(&address).unwrap();
        let chunks = "7\r\n{\"messa\r\n8\r\nges\":[]}\r\n0\r\n\r\n";
        write!(
            app,
            "POST /v1/chat/completions HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer key\r\n\
             Accept-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n{chunks}"
        )
        .unwrap();
        let mut reply = String::new();
        app.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 200 OK\r\n") && reply.ends_with("\n\n\r\n0\r\n\r\n"), "{reply}");

        let request = request.recv().unwrap();
        assert!(request.starts_with("POST /base/v1/chat/completions HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("authorization: Bearer key\r\n"));
        assert!(request.contains("Content-Length: 15\r\n"));
        assert!(!request.contains("gzip") && !request.contains(&address));

        let turn = turns.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(turn.answer.as_ref().unwrap().text, "Hi");
        assert!(!serde_json::to_string(&turn).unwrap().contains("key"));
    }

    fn ask(address: &str) -> (TcpStream, String) {
        let mut app = TcpStream::connect(address).unwrap();
        write!(app, "POST /api/chat HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: 15\r\n\r\n{BODY}")
            .unwrap();
        let mut reply = String::new();
        app.read_to_string(&mut reply).unwrap();
        (app, reply)
    }

    #[test]
    fn an_app_does_not_send_its_next_request_on_the_same_connection() {
        let (address, turns) = relay(|mut stream| {
            read_request(&mut stream);
            let body = "{\"message\":{\"content\":\"Hi\"},\"done\":true}";
            // In two pieces, so that the end of the head comes later.
            write!(stream, "HTTP/1.1 200 OK\r\nconnection: keep-alive\r\nKeep-Alive: 5\r\nContent-Le")
                .unwrap();
            std::thread::sleep(Duration::from_millis(50));
            write!(stream, "ngth: {}\r\n\r\n{body}", body.len()).unwrap();
        });
        let (_, reply) = ask(&address);
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        assert!(head.ends_with("\r\nConnection: close") && !head.contains("eep-"), "{head}");
        assert!(body.contains("Hi"));
        assert!(!turns.recv_timeout(Duration::from_secs(5)).unwrap().answer.unwrap().is_unfinished);
    }

    #[test]
    fn keeps_the_beginning_of_an_answer_that_was_stopped() {
        let (address, turns) = relay(|mut stream| {
            read_request(&mut stream);
            let piece = "{\"message\":{\"content\":\"and so on \"},\"done\":false}\n";
            write!(stream, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            write!(stream, "{:x}\r\n{piece}\r\nffffffffffffffff\r\n{{", piece.len()).unwrap();
        });
        ask(&address);
        let answer = turns.recv_timeout(Duration::from_secs(5)).unwrap().answer.unwrap();
        assert_eq!((answer.text.as_str(), answer.is_unfinished), ("and so on ", true));
    }

    #[test]
    fn the_server_learns_that_the_app_gave_up() {
        let (closed, was_closed) = mpsc::channel();
        let (address, _turns) = relay(move |mut stream| {
            // Everything up to the end of the connection, although no answer was sent.
            let mut request = String::new();
            stream.read_to_string(&mut request).unwrap();
            closed.send(()).unwrap();
        });
        let mut app = TcpStream::connect(&address).unwrap();
        write!(app, "POST /api/chat HTTP/1.1\r\nHost: localhost:1\r\nContent-Length: 15\r\n\r\n{BODY}")
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        app.shutdown(Shutdown::Both).unwrap();
        was_closed.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn refuses_requests_for_another_computer_and_reports_a_missing_server() {
        let ask = |address: &str, host: &str| {
            let mut app = TcpStream::connect(address).unwrap();
            write!(app, "GET /v1/models HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
            let mut reply = String::new();
            app.read_to_string(&mut reply).unwrap();
            reply
        };
        let (address, _turns) = relay(drop);
        assert!(ask(&address, "example.com:80").starts_with("HTTP/1.1 403 "));

        let relay = Relay::open(&Options::new("http://127.0.0.1:1").unwrap(), 0).unwrap();
        let address = relay.url().replace("http://", "");
        std::thread::spawn(move || relay.run(&|_| {}));
        let reply = ask(&address, "localhost");
        assert!(
            reply.starts_with("HTTP/1.1 502 ") && reply.contains("could not reach the server"),
            "{reply}"
        );
    }
}
