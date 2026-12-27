//! Starts and stops one llama-server for one test case.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::File;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const START_LIMIT: Duration = Duration::from_secs(60);

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// The folder that `tests/kit/setup.sh` fills.
pub fn kit_dir() -> PathBuf {
    std::env::var_os("LMCHECK_KIT").map_or_else(|| repo_root().join(".kit"), PathBuf::from)
}

/// A chat template from the llama.cpp checkout.
pub fn upstream_template(name: &str) -> PathBuf {
    kit_dir().join("llama.cpp/models/templates").join(format!("{name}.jinja"))
}

pub fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port()
}

fn server_binary() -> PathBuf {
    let bin = kit_dir().join("build/bin");
    let candidates =
        [bin.join("llama-server"), bin.join("llama-server.exe"), bin.join("Release/llama-server.exe")];
    candidates
        .iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("no llama-server in {}; run tests/kit/setup.sh", bin.display()))
        .clone()
}

pub struct Server {
    child: Child,
    port: u16,
    log: PathBuf,
}

impl Server {
    /// Starts the tiny model with the given extra arguments and waits until it is healthy.
    pub fn start(name: &str, extra: &[&str]) -> Self {
        // Reserving a port and handing it over can race with another process, so try a few times.
        let mut last = String::new();
        for _ in 0..3 {
            match Self::try_start(name, extra) {
                Ok(server) => return server,
                Err(error) => last = error,
            }
        }
        panic!("{name}: llama-server did not start: {last}");
    }

    pub fn try_start(name: &str, extra: &[&str]) -> Result<Self, String> {
        let port = free_port();
        let logs = kit_dir().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let log = logs.join(format!("{name}-{port}.log"));
        let out = File::create(&log).unwrap();
        let child = Command::new(server_binary())
            .arg("-m")
            .arg(kit_dir().join("tiny.gguf"))
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args(["-c", "8192"])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .map_err(|error| error.to_string())?;
        let mut server = Self { child, port, log };
        let started = Instant::now();
        while started.elapsed() < START_LIMIT {
            if let Ok(Some(status)) = server.child.try_wait() {
                return Err(format!("exited with {status}, see {}", server.log.display()));
            }
            if get(port, "/health").is_some_and(|reply| reply.starts_with("HTTP/1.1 200")) {
                return Ok(server);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(format!("not healthy in time, see {}", server.log.display()))
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Stops the server and returns once the process is gone.
    pub fn stop(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// A bare GET that returns the raw reply, headers included. Replies to HTTP 1.0 never
/// arrive in chunks.
pub fn get(port: u16, path: &str) -> Option<String> {
    exchange(port, &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"))
}

/// A bare POST of JSON that returns the raw reply, headers included.
pub fn post(port: u16, path: &str, body: &str) -> Option<String> {
    let length = body.len();
    exchange(
        port,
        &format!(
            "POST {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n{body}"
        ),
    )
}

fn exchange(port: u16, request: &str) -> Option<String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let limit = Duration::from_secs(30);
    let mut stream = TcpStream::connect_timeout(&address, limit).ok()?;
    stream.set_read_timeout(Some(limit)).ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).ok()?;
    Some(String::from_utf8_lossy(&reply).into_owned())
}
