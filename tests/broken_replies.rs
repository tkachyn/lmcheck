//! Servers can answer anything. Whatever they send, the program must end with a complete report and not crash.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::time::Duration;

use lmcheck_core::{
    ErrorCode, Failure, Method, Options, Question, Reply, Request, Session, Transport, explain_with,
    list_checks, run_with,
};
use serde_json::{Value, json};

/// More requests than any run needs.
const MAX_REQUESTS: u32 = 2000;

/// A small generator of pseudo-random numbers (xorshift), so that a failure can be repeated.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % limit.max(1) as u64).unwrap()
    }

    fn value(&mut self) -> Value {
        let texts = ["", "\u{202e}\u{1b}[31m", "{\"a\":", "{{ messages }}", "é", "0", "<tool_call>"];
        match self.below(9) {
            0 => Value::Null,
            1 => json!(-1),
            2 => json!(u64::MAX),
            3 => json!(1e300),
            4 => json!([]),
            5 => json!({}),
            6 => json!([{"id": [null]}, 7]),
            7 => json!(texts[self.below(texts.len())].repeat(1 + self.below(50))),
            _ => json!(self.below(2) == 0),
        }
    }

    /// Replaces or removes something anywhere inside.
    fn spoil(&mut self, value: &mut Value) {
        let size = match value {
            Value::Array(items) => items.len(),
            Value::Object(fields) => fields.len(),
            _ => 0,
        };
        if size == 0 || self.below(4) == 0 {
            *value = self.value();
            return;
        }
        let chosen = self.below(size);
        let removes = self.below(5) == 0;
        match value {
            Value::Array(items) if removes => _ = items.remove(chosen),
            Value::Array(items) => self.spoil(&mut items[chosen]),
            Value::Object(fields) => {
                let key = fields.keys().nth(chosen).unwrap().clone();
                if removes {
                    fields.shift_remove(&key);
                } else {
                    self.spoil(&mut fields[&key]);
                }
            }
            _ => {}
        }
    }
}

/// Gives the recorded replies to requests for the same path in turn, and spoils some of them.
struct Unreliable {
    exchanges: Vec<Value>,
    /// How rare a spoiled reply is. With too many of them, a run ends before it gets anywhere.
    one_in: usize,
    dice: RefCell<Dice>,
    requests: Cell<u32>,
}

impl Transport for Unreliable {
    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        let count = self.requests.get() + 1;
        self.requests.set(count);
        assert!(count <= MAX_REQUESTS, "the run does not end");
        let method = if request.method == Method::Get { "GET" } else { "POST" };
        let known = |exchange: &&Value| {
            exchange["request"]["path"] == request.path.as_str() && exchange["request"]["method"] == method
        };
        let known: Vec<_> = self.exchanges.iter().filter(known).collect();
        let mut dice = self.dice.borrow_mut();
        let answer = json!({"status": 200, "body": {
            "choices": [{"finish_reason": "stop", "message": {
                "role": "assistant", "content": (dice.below(3) > 0).then_some("The port is 80."),
                "tool_calls": (dice.below(3) == 0).then(|| json!([{"id": "1", "type": "function",
                    "function": {"name": "read", "arguments": "{\"path\":\"b\"}"}}]))}}],
            "usage": {"prompt_tokens": 20 + dice.below(200), "completion_tokens": 5}}});
        let reply = match known.len() {
            0 if request.path.ends_with("/chat/completions") => &answer,
            0 => return Ok(Reply { status: 404, server: None, body: b"{}".to_vec() }),
            count => &known[dice.below(count)]["reply"],
        };
        let mut body = reply["body"].clone();
        let trouble = if dice.below(self.one_in) == 0 { dice.below(12) } else { 12 };
        match trouble {
            0 => return Err(Failure { code: ErrorCode::ConnectionLost, message: "gone".to_owned() }),
            1..=10 => dice.spoil(&mut body),
            _ => {}
        }
        let mut body = body.as_str().map_or_else(|| body.to_string(), str::to_owned).into_bytes();
        if trouble == 11 {
            body.truncate(dice.below(body.len()));
        }
        Ok(Reply {
            status: reply["status"].as_u64().unwrap().try_into().unwrap(),
            server: reply["server"].as_str().map(str::to_owned),
            body,
        })
    }

    fn pause(&self, _: Duration) -> Result<(), Failure> {
        Ok(())
    }
}

fn servers() -> impl Iterator<Item = Unreliable> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/recorded");
    let files = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let mut files: Vec<_> =
        files.filter(|path| path.extension().is_some_and(|extension| extension == "json")).collect();
    files.sort();
    let recordings: Vec<Vec<Value>> = files
        .iter()
        .map(|file| serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap())
        .collect();
    (1..=1500_u64).map(move |seed| Unreliable {
        exchanges: recordings[usize::try_from(seed).unwrap() % recordings.len()].clone(),
        one_in: [3, 10, 30, 100, 1000][usize::try_from(seed).unwrap() % 5],
        dice: RefCell::new(Dice(seed * 7919)),
        requests: Cell::new(0),
    })
}

fn options() -> Options {
    let mut options = Options::new("http://127.0.0.1").unwrap();
    options.deep = true;
    options.model = Some("test".to_owned());
    options
}

#[test]
fn a_report_is_complete_whatever_the_server_sends() {
    let checks = list_checks().count();
    for server in servers() {
        let report = run_with(&server, &options());
        let count = report.findings.len() + report.passed.len() + report.skipped.len();
        assert_eq!(count, checks, "seed {:?}", server.dice.borrow().0);
        let text = serde_json::to_string(&report).unwrap();
        assert!(!text.contains('\u{1b}') && !text.contains('\u{202e}'), "{text}");
    }
}

#[test]
fn an_explanation_ends_whatever_the_server_sends() {
    let request = json!({"model": "test", "temperature": 0.7, "messages": [
        {"role": "system", "content": "Be careful.\nBe kind.\nBe short."},
        {"role": "user", "content": "Which port?"},
        {"role": "assistant", "content": "", "tool_calls": [
            {"id": "1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}}]},
        {"role": "tool", "tool_call_id": "1", "content": "one\ntwo\nthree\nport 80"},
        {"role": "user", "content": "And now?"}],
        "tools": [{"type": "function", "function": {"name": "read", "description": "Reads.",
            "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}}},
            {"type": "function", "function": {"name": "write", "description": "Writes."}}]});
    let mut dice = Dice(42);
    for (index, server) in servers().enumerate() {
        let mut request = request.clone();
        if index % 3 == 0 {
            dice.spoil(&mut request["messages"]);
        }
        if index % 5 == 0 {
            dice.spoil(&mut request["tools"]);
        }
        let is_ollama = server.exchanges.iter().any(|exchange| exchange["request"]["path"] == "/api/chat");
        let path = if is_ollama { "/api/chat" } else { "/v1/chat/completions" };
        let turn = json!({"path": path, "request": request, "answer": null, "duration_ms": 1});
        let session = format!("{}\n{turn}", Session::file_header("http://127.0.0.1"));
        let session = Session::parse(&session).unwrap();
        let expected = (index % 4 == 0).then(|| "port".to_owned());
        let question = Question { runs: 2, expected, ..Question::default() };
        let explanation = explain_with(&server, &options(), &session, &question, &|_| {});
        assert!(explanation.cause.is_none() || explanation.fix.is_some(), "{explanation:#?}");
        let text = serde_json::to_string(&explanation).unwrap();
        assert!(!text.contains('\u{1b}') && !text.contains('\u{202e}'), "{text}");
    }
}
