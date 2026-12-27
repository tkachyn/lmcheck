//! Records the replies of a live server into `tests/recorded/`. Needs every script
//! `tests/kit/setup*.sh` to have run.
//!
//! Usage: `cargo run -p lmcheck-core --example record [-- <case>...]`
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod cases;
#[path = "../kit/ollama.rs"]
mod ollama;
#[path = "../kit/server.rs"]
mod server;

use std::any::Any;
use std::cell::RefCell;
use std::time::Duration;

use cases::{CASES, Case};
use lmcheck_core::{Failure, HttpTransport, Method, Reply, Request, Transport, run_with};
use ollama::{Model, Ollama};
use serde_json::{Value, json};
use server::{Server, kit_dir, repo_root};

struct Recorder {
    live: HttpTransport,
    exchanges: RefCell<Vec<Value>>,
}

impl Transport for Recorder {
    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        let reply = self.live.send(request)?;
        let method = match request.method {
            Method::Get => "GET",
            Method::Post => "POST",
        };
        let text = String::from_utf8_lossy(&reply.body).into_owned();
        let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
        self.exchanges.borrow_mut().push(json!({
            "request": {"method": method, "path": request.path, "body": request.body},
            "reply": {"status": reply.status, "server": reply.server, "body": body},
        }));
        Ok(reply)
    }

    fn pause(&self, duration: Duration) -> Result<(), Failure> {
        self.live.pause(duration)
    }
}

/// Starts the server that the case describes and returns its address. It stops when the second value is dropped.
fn start(case: &Case) -> (String, Box<dyn Any>) {
    let name = format!("record-{}", case.name);
    if let Some(setup) = case.ollama {
        let model = Model {
            name: "test",
            file: case.template.unwrap_or("bare"),
            template: case.template.is_none().then(|| "{{ .Prompt }}".to_owned()),
            context: None,
        };
        let server = Ollama::start(&name, setup.environment, &[model]);
        if setup.loaded {
            server.ask(&json!({"model": "test", "messages": []}));
        }
        return (server.url(), Box::new(server));
    }
    let template = case.template.map(|name| repo_root().join(format!("tests/kit/templates/{name}.jinja")));
    let mut arguments = case.server.to_vec();
    if let Some(path) = &template {
        arguments.extend(["--chat-template-file", path.to_str().unwrap()]);
    }
    let model = case.model.map(|name| kit_dir().join(format!("models/{name}.gguf")));
    if let Some(path) = &model {
        arguments.extend(["--jinja", "-m", path.to_str().unwrap()]);
    }
    let server = Server::start(&name, &arguments);
    (server.url(), Box::new(server))
}

fn record(case: &Case) {
    let (url, server) = start(case);
    let options = case.options(&url);
    let recorder = Recorder { live: HttpTransport::new(&options), exchanges: RefCell::default() };
    let report = run_with(&recorder, &options);
    drop(server);
    assert_eq!(report.error, None, "{}", case.name);

    // The folder names of this machine do not belong in the repository.
    let kit = kit_dir().to_str().unwrap().replace('\\', "\\\\");
    let text = serde_json::to_string_pretty(&recorder.exchanges.take()).unwrap().replace(&kit, "/models");
    std::fs::write(repo_root().join(format!("tests/recorded/{}.json", case.name)), text + "\n").unwrap();
    let findings: Vec<_> = report.findings.iter().map(|finding| finding.id.as_str()).collect();
    println!("{}: {findings:?}", case.name);
}

/// Records every case, or only those that are named.
fn main() {
    let names: Vec<_> = std::env::args().skip(1).collect();
    for case in CASES.iter().filter(|case| names.is_empty() || names.iter().any(|name| name == case.name)) {
        record(case);
    }
}
