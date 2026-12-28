//! Runs `lmcheck record` until the test is done with it.
#![allow(dead_code, clippy::unwrap_used, clippy::panic)]

#[cfg(unix)]
use std::io::Read;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub struct Recorder {
    child: Child,
    port: u16,
    /// Everything it has shown so far comes from here.
    lines: BufReader<std::process::ChildStderr>,
    file: PathBuf,
}

impl Recorder {
    /// Records what goes to the server at `url` into a new file with this name.
    pub fn start(url: &str, name: &str) -> Self {
        let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.jsonl"));
        let mut child = Command::new(env!("CARGO_BIN_EXE_lmcheck"))
            .args(["record", url, "--port", "0", "--save", file.to_str().unwrap()])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap());
        let port = loop {
            let mut line = String::new();
            assert!(lines.read_line(&mut line).unwrap() > 0, "lmcheck record ended");
            if let Some(address) = line.trim().strip_prefix("http://127.0.0.1:") {
                break address.trim_end_matches("/v1").parse().unwrap();
            }
        };
        Self { child, port, lines, file }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Waits for the line about an answer.
    pub fn wait_for(&mut self, text: &str) -> String {
        loop {
            let mut line = String::new();
            assert!(self.lines.read_line(&mut line).unwrap() > 0, "lmcheck record ended");
            if line.contains(text) {
                return line;
            }
        }
    }

    /// Ends the recording as a person does, and returns what it says then.
    #[cfg(unix)]
    pub fn interrupt(mut self) -> String {
        let id = self.child.id().to_string();
        assert!(Command::new("kill").args(["-INT", &id]).status().unwrap().success());
        let mut text = String::new();
        self.lines.read_to_string(&mut text).unwrap();
        text
    }

    /// Stops recording and returns the file.
    pub fn stop(self) -> PathBuf {
        self.file.clone()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
