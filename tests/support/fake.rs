//! A small HTTP server that behaves as badly as a test needs.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::thread;

use serde_json::{Value, json};

pub struct Asked {
    pub method: String,
    pub path: String,
    pub headers: Vec<String>,
    pub body: Value,
}

/// Serves until the test process ends. Every connection is handled on its own thread and then closed.
pub fn serve(handler: impl Fn(&Asked, &mut TcpStream) + Send + Sync + Clone + 'static) -> String {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let handler = handler.clone();
            thread::spawn(move || {
                let mut stream = stream.unwrap();
                if let Some(asked) = read_request(&stream) {
                    handler(&asked, &mut stream);
                }
            });
        }
    });
    url
}

fn read_request(stream: &TcpStream) -> Option<Asked> {
    let mut reader = BufReader::new(stream);
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line.trim().is_empty() {
            break;
        }
        lines.push(line.trim().to_owned());
    }
    let mut first = lines.first()?.split(' ');
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let headers = lines.split_off(1);
    let length = headers
        .iter()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| value.trim().parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Asked { method, path, headers, body: serde_json::from_slice(&body).unwrap_or(Value::Null) })
}

pub fn reply(stream: &mut TcpStream, status: u16, headers: &[&str], body: &str) {
    let extra: String = headers.iter().map(|line| format!("{line}\r\n")).collect();
    let length = body.len();
    let head = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n{extra}Content-Length: {length}\r\n\r\n");
    // The client may have given up already, which is not this server's problem.
    let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes()));
}

pub fn llama(stream: &mut TcpStream, status: u16, body: &str) {
    reply(stream, status, &["Server: llama.cpp", "Content-Type: application/json"], body);
}

/// The replies recorded from a real server, found by method, path and body.
pub fn recording(name: &str) -> impl Fn(&Asked) -> Option<(u16, String)> + Send + Sync + Clone + 'static {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/recorded/{name}.json"));
    let exchanges: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    move |asked| {
        let request = json!({"method": asked.method, "path": asked.path, "body": asked.body});
        let exchange = exchanges.iter().find(|exchange| exchange["request"] == request)?;
        let status = exchange["reply"]["status"].as_u64().unwrap().try_into().unwrap();
        Some((status, exchange["reply"]["body"].to_string()))
    }
}

/// A server that answers like the recorded one.
pub fn serve_recording(name: &str) -> String {
    let answer = recording(name);
    serve(move |asked, stream| {
        let (status, body) = answer(asked).unwrap_or((404, "{}".to_owned()));
        llama(stream, status, &body);
    })
}
