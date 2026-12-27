//! The only place that talks to the network.

use std::fmt;
use std::io::ErrorKind;
use std::time::{Duration, Instant};

use serde_json::Value;
use ureq::Agent;
use ureq::http::{HeaderValue, Response, header};

use crate::options::Options;
use crate::report::ErrorCode;

/// Generous for every reply that is asked for, and small enough that hostile JSON cannot fill the memory.
const MAX_BODY: u64 = 2 * 1024 * 1024;

/// Something that makes it impossible to go on with the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: ErrorCode,
    pub message: String,
}

impl Failure {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub(crate) fn bad_reply(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadReply, message)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// A request to the server under test.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: Method,
    /// Path and query, starting with a slash.
    pub path: String,
    pub body: Option<Value>,
    /// Whether the server has to load or run the model, which can take all of the time allowed for the run.
    pub uses_model: bool,
}

impl Request {
    pub fn get(path: impl Into<String>) -> Self {
        Self { method: Method::Get, path: path.into(), body: None, uses_model: false }
    }

    pub fn post(path: impl Into<String>, body: Value) -> Self {
        Self { method: Method::Post, path: path.into(), body: Some(body), uses_model: false }
    }
}

/// A complete reply, whatever its status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    /// The `Server` header.
    pub server: Option<String>,
    pub body: Vec<u8>,
}

impl Reply {
    pub(crate) fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub(crate) fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// Carries requests to the server and controls the passing of time.
pub trait Transport {
    /// # Errors
    /// No complete reply arrived. An HTTP error status is a reply, not an error.
    fn send(&self, request: &Request) -> Result<Reply, Failure>;

    /// Waits between two requests.
    ///
    /// # Errors
    /// The wait would exceed the time allowed for the run.
    fn pause(&self, duration: Duration) -> Result<(), Failure>;
}

/// Talks HTTP to the one address the caller gave.
pub struct HttpTransport {
    agent: Agent,
    base_url: String,
    api_key: Option<HeaderValue>,
    timeout: Duration,
    time_limit: Duration,
    deadline: Instant,
}

impl HttpTransport {
    /// The time allowed for the run starts now.
    #[must_use]
    pub fn new(options: &Options) -> Self {
        let config = Agent::config_builder()
            // A proxy from the environment would send the request, and the key, to a third party.
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .user_agent(concat!("lmcheck/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: config.new_agent(),
            base_url: options.base_url.clone(),
            api_key: options.api_key.clone(),
            timeout: options.timeout,
            time_limit: options.time_limit,
            deadline: Instant::now() + options.time_limit,
        }
    }

    fn remaining(&self) -> Result<Duration, Failure> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { Err(self.run_too_long()) } else { Ok(left) }
    }

    fn run_too_long(&self) -> Failure {
        let seconds = self.time_limit.as_secs();
        Failure::new(ErrorCode::Timeout, format!("the run took longer than {seconds} seconds"))
    }

    fn describe(&self, error: &ureq::Error) -> Failure {
        let unreachable = |problem: &str| {
            let advice = "check the address and that the server is running";
            Failure::new(ErrorCode::Unreachable, format!("{problem} {}; {advice}", self.base_url))
        };
        let insecure = || {
            let problem = "could not set up a secure connection to";
            let advice = "the address may need http, or the certificate is not signed by a public authority";
            Failure::new(ErrorCode::Unreachable, format!("{problem} {}; {advice}", self.base_url))
        };
        match error {
            error if is_timeout(error) => Failure::new(
                ErrorCode::Timeout,
                format!("no complete reply within {} ms", self.timeout.as_millis()),
            ),
            ureq::Error::HostNotFound => unreachable("the host name could not be resolved:"),
            ureq::Error::ConnectionFailed => unreachable("could not connect to"),
            ureq::Error::Io(io) => match io.kind() {
                ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::UnexpectedEof => Failure::new(
                    ErrorCode::ConnectionLost,
                    "the server closed the connection before replying in full",
                ),
                // Errors in the certificate or the protocol of an encrypted connection.
                ErrorKind::InvalidData => insecure(),
                _ => unreachable("could not connect to"),
            },
            ureq::Error::BodyExceedsLimit(_) => {
                Failure::bad_reply(format!("the reply is larger than {} MB", MAX_BODY / (1024 * 1024)))
            }
            ureq::Error::Tls(_) | ureq::Error::Rustls(_) => insecure(),
            _ => Failure::bad_reply("the server did not send a valid HTTP reply"),
        }
    }

    fn exchange(&self, request: &Request, limit: Duration) -> Result<Reply, ureq::Error> {
        // Without the slash, the path could name another host.
        if !request.path.starts_with('/') {
            return Err(ureq::Error::BadUri("a path starts with a slash".to_owned()));
        }
        let url = format!("{}{}", self.base_url, request.path);
        let mut response = match (request.method, &request.body) {
            (Method::Post, body) => {
                let body = body.as_ref().map_or_else(String::new, Value::to_string);
                let mut builder = self.agent.post(&url).config().timeout_global(Some(limit)).build();
                if let Some(key) = &self.api_key {
                    builder = builder.header(header::AUTHORIZATION, key);
                }
                builder.header(header::CONTENT_TYPE, "application/json").send(&body)?
            }
            (Method::Get, _) => {
                let mut builder = self.agent.get(&url).config().timeout_global(Some(limit)).build();
                if let Some(key) = &self.api_key {
                    builder = builder.header(header::AUTHORIZATION, key);
                }
                builder.call()?
            }
        };
        let body = response.body_mut().with_config().limit(MAX_BODY).read_to_vec()?;
        Ok(Reply { status: response.status().as_u16(), server: server_header(&response), body })
    }
}

impl Transport for HttpTransport {
    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        let left = self.remaining()?;
        let limit = if request.uses_model { left } else { self.timeout.min(left) };
        self.exchange(request, limit).map_err(|error| {
            if limit == left && is_timeout(&error) { self.run_too_long() } else { self.describe(&error) }
        })
    }

    fn pause(&self, duration: Duration) -> Result<(), Failure> {
        if self.remaining()? < duration {
            return Err(self.run_too_long());
        }
        std::thread::sleep(duration);
        Ok(())
    }
}

fn server_header<T>(response: &Response<T>) -> Option<String> {
    response.headers().get(header::SERVER)?.to_str().ok().map(str::to_owned)
}

fn is_timeout(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Timeout(_) => true,
        ureq::Error::Io(io) => matches!(io.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{HttpTransport, Request, Transport};
    use crate::options::Options;
    use crate::report::ErrorCode;

    #[test]
    fn nothing_happens_after_the_time_for_the_run_is_over() {
        let options = Options::new("http://127.0.0.1:9").unwrap();
        let mut transport = HttpTransport::new(&options);
        transport.deadline = Instant::now() + Duration::from_millis(100);
        assert_eq!(transport.pause(Duration::from_secs(1)).unwrap_err().code, ErrorCode::Timeout);
        transport.deadline = Instant::now();
        assert_eq!(transport.send(&Request::get("/")).unwrap_err().code, ErrorCode::Timeout);
    }
}
