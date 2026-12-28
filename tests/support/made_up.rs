//! A made-up server, whose faults and whose model's mistakes have a known cause.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::Duration;

use lmcheck_core::{
    Call, CauseKind, ErrorCode, Explanation, Failure, ModelAnswer, Options, Question, Reply, Request,
    Session, Transport, Turn, explain_with,
};
use serde_json::{Value, json};

/// A server whose model answers by a rule, given the prompt and the seed.
pub struct FakeServer {
    pub template: fn(&Value) -> Result<String, &'static str>,
    pub model: fn(&str, u64) -> Value,
    /// What the server makes of the model's message.
    pub reader: fn(Value) -> Value,
    /// What a program in front of the server makes of a chat request.
    pub layer: fn(&mut Value),
    /// The prompt as the server shows it.
    pub shown: fn(&str) -> String,
    /// Texts that are one token for the model. All others have one token for each word.
    pub marks: &'static [&'static str],
    /// The chat template as it is written in the settings of the server.
    pub own_template: &'static str,
    pub is_ollama: bool,
    pub is_other: bool,
    /// Whether a program in front of the server leaves out the server's name.
    pub is_nameless: bool,
    /// How many parameters the server says that the model has.
    pub parameters: u64,
    /// Whether the server leaves out how many tokens it used.
    pub hides_usage: bool,
    /// Whether the model knows simple things.
    pub works: bool,
    /// Answers that a program in front of the server keeps, by the last message of the user.
    pub store: Option<RefCell<BTreeMap<String, String>>>,
    pub answers: Cell<u32>,
    pub max_answers: u32,
    /// Of the model as it is loaded. Each request to Ollama can change it.
    pub context: Cell<u64>,
}

impl FakeServer {
    pub fn llama_server(
        template: fn(&Value) -> Result<String, &'static str>,
        model: fn(&str, u64) -> Value,
    ) -> Self {
        Self {
            template,
            model,
            reader: |message| message,
            layer: |_| {},
            shown: str::to_owned,
            marks: &[],
            own_template: "ORIGINAL",
            is_ollama: false,
            is_other: false,
            is_nameless: false,
            hides_usage: false,
            parameters: 0,
            works: true,
            store: None,
            answers: Cell::new(0),
            max_answers: u32::MAX,
            context: Cell::new(4096),
        }
    }

    /// Any other server with a chat completions API. It says only how long its prompts are.
    pub fn other(
        template: fn(&Value) -> Result<String, &'static str>,
        model: fn(&str, u64) -> Value,
    ) -> Self {
        Self { is_other: true, ..Self::llama_server(template, model) }
    }

    /// The first answer to the same last message of the user, if something keeps the answers.
    fn stored(&self, request: &Request) -> Option<Reply> {
        let body = request.body.as_ref().filter(|_| request.path == "/v1/chat/completions")?;
        let messages = body["messages"].as_array()?.iter();
        let last = messages.rev().find(|message| message["role"] == "user")?["content"].to_string();
        let mut store = self.store.as_ref()?.borrow_mut();
        let count = store.len();
        let id = store.entry(last).or_insert_with(|| format!("answer-{count}"));
        let body = json!({"id": id, "choices": [{"message": call("read", "{\"path\": \"a\"}")}]});
        id.ends_with("-0").then(|| Reply { status: 200, server: None, body: body.to_string().into_bytes() })
    }

    fn reply(&self, request: &Request) -> (u16, Value) {
        let mut body = request.body.clone().unwrap_or_default();
        if request.path == "/v1/chat/completions" {
            (self.layer)(&mut body);
        }
        let refused = |message: &str| (400, json!({"error": {"message": message}}));
        match request.path.as_str() {
            path if self.is_other && path != "/v1/chat/completions" => (404, json!({"detail": "Not Found"})),
            "/props" => (
                200,
                json!({"default_generation_settings": {"n_ctx": 4096}, "total_slots": 1, "model_alias": "fake",
                       "endpoint_slots": false, "chat_template": self.own_template}),
            ),
            "/v1/models" => (
                200,
                json!({"data": [{"id": "fake", "meta": {"n_ctx_train": 32768, "n_params": self.parameters}}]}),
            ),
            "/apply-template" => match (self.template)(&body) {
                Ok(prompt) => (200, json!({"prompt": (self.shown)(&prompt)})),
                Err(message) => refused(message),
            },
            "/v1/chat/completions" if self.works && body["messages"].to_string().contains("banana") => {
                (200, json!({"choices": [{"message": text("Banana."), "finish_reason": "stop"}]}))
            }
            "/v1/chat/completions" => match (self.template)(&body) {
                Ok(prompt) => {
                    let message = (self.reader)((self.model)(&prompt, body["seed"].as_u64().unwrap()));
                    let end = if message["is_cut_off"] == true { "length" } else { "stop" };
                    let choices = json!([{"message": message, "finish_reason": end}]);
                    let length = prompt.split_whitespace().count();
                    let usage = json!({"prompt_tokens": length});
                    let usage = if self.hides_usage { Value::Null } else { usage };
                    (200, json!({"choices": choices, "usage": usage}))
                }
                Err(message) => refused(message),
            },
            "/completion" => {
                let message = (self.model)(body["prompt"].as_str().unwrap(), body["seed"].as_u64().unwrap());
                let call = &message["tool_calls"][0]["function"];
                let written = if call.is_null() {
                    message["content"].as_str().unwrap().to_owned()
                } else {
                    format!(
                        "<tool_call>{{\"name\": {}, \"arguments\": {}}}",
                        call["name"],
                        call["arguments"].as_str().unwrap()
                    )
                };
                (200, json!({"content": "", "tokens": written.bytes().collect::<Vec<_>>()}))
            }
            "/api/generate" => {
                let length = body["prompt"].as_str().unwrap().len() / LETTERS;
                (200, json!({"response": "", "prompt_eval_count": length}))
            }
            "/tokenize" => {
                let content = body["content"].as_str().unwrap();
                let marks = self.marks.iter().map(|mark| content.matches(mark).count()).sum::<usize>();
                let words = content.split_whitespace().filter(|_| marks == 0);
                (200, json!({"tokens": vec![0; marks + words.count()]}))
            }
            "/detokenize" => {
                let letters = body["tokens"].as_array().unwrap().iter();
                let letters = letters.map(|token| u8::try_from(token.as_u64().unwrap()).unwrap()).collect();
                (200, json!({"content": String::from_utf8(letters).unwrap()}))
            }
            "/api/version" => (200, json!({"version": "0.40.26"})),
            "/api/show" => (
                200,
                json!({"capabilities": ["tools"], "model_info": {"general.architecture": "x",
                "x.context_length": 32768}}),
            ),
            "/api/tags" => {
                (200, json!({"models": [{"name": "fake", "size": 2}, {"name": "larger", "size": 5}]}))
            }
            "/api/ps" => (200, json!({"models": [{"name": "fake", "context_length": self.context.get()}]})),
            "/api/chat" => match (self.template)(&body) {
                Ok(prompt) if body["_debug_render_only"] == true => {
                    (200, json!({"_debug_info": {"rendered_template": prompt}}))
                }
                Ok(prompt) => {
                    let seed = body["options"]["seed"].as_u64().unwrap();
                    self.context.set(body["options"]["num_ctx"].as_u64().unwrap_or(4096));
                    let prompt = fitting(&prompt, self.context.get());
                    let message = (self.model)(prompt, seed);
                    (
                        200,
                        json!({"message": message, "done": true, "done_reason": "stop",
                               "prompt_eval_count": prompt.len() / LETTERS}),
                    )
                }
                Err(message) => (400, json!({"error": message})),
            },
            _ => (404, json!({"error": {"message": "not found"}})),
        }
    }
}

/// Letters of every token of the made-up model.
pub const LETTERS: usize = 4;

/// The end of a prompt that is too long, and nothing about the rest, like Ollama.
pub fn fitting(prompt: &str, context: u64) -> &str {
    let context = usize::try_from(context).unwrap();
    if prompt.len() / LETTERS <= context { prompt } else { &prompt[prompt.len() - context / 2 * LETTERS..] }
}

impl Transport for FakeServer {
    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        if let Some(stored) = self.stored(request) {
            return Ok(stored);
        }
        if request.uses_model {
            self.answers.set(self.answers.get() + 1);
            if self.answers.get() > self.max_answers {
                return Err(Failure { code: ErrorCode::Timeout, message: "too long".to_owned() });
            }
        }
        if self.is_ollama && request.path == "/" {
            return Ok(Reply { status: 200, server: None, body: b"Ollama is running".to_vec() });
        }
        let (status, body) = self.reply(request);
        let is_named = !self.is_ollama && !self.is_other && !self.is_nameless;
        let server = is_named.then(|| "llama.cpp".to_owned());
        Ok(Reply { status, server, body: body.to_string().into_bytes() })
    }

    fn pause(&self, _: Duration) -> Result<(), Failure> {
        Ok(())
    }
}

pub fn words(value: &Value) -> String {
    if let Some(pieces) = value.as_array() {
        return pieces.iter().map(|piece| words(&piece["text"])).collect();
    }
    value.as_str().map_or_else(String::new, |text| format!("{text}\n"))
}

/// Shows everything.
pub fn healthy(body: &Value) -> Result<String, &'static str> {
    let tools = body["tools"].as_array().into_iter().flatten().map(|tool| tool.to_string() + "\n");
    let messages = body["messages"].as_array().unwrap().iter();
    Ok(tools
        .chain(messages.map(|message| format!("{}{}\n", words(&message["content"]), message["tool_calls"])))
        .collect())
}

pub fn text(text: &str) -> Value {
    json!({"content": text})
}

pub fn call(name: &str, arguments: &str) -> Value {
    json!({"content": "", "tool_calls": [{"function": {"name": name, "arguments": arguments}}]})
}

pub fn tool(name: &str) -> Value {
    json!({"type": "function", "function": {"name": name, "description": format!("Does {name}."),
        "parameters": {"type": "object", "properties": {"path": {"type": "string", "description": "Where."}}}}})
}

pub fn answer(message: &Value) -> ModelAnswer {
    let calls = message["tool_calls"].as_array().into_iter().flatten();
    let field = |call: &Value, key: &str| call["function"][key].as_str().unwrap().to_owned();
    ModelAnswer {
        status: 200,
        text: message["content"].as_str().unwrap_or_default().to_owned(),
        calls: calls
            .map(|call| Call { name: field(call, "name"), arguments: field(call, "arguments") })
            .collect(),
        ..ModelAnswer::default()
    }
}

/// A session whose only answer is the first one of the model.
pub fn session(server: &FakeServer, request: Value) -> Session {
    let reply = (server.template)(&request).map(|prompt| answer(&(server.model)(&prompt, 1)));
    let refused = |message: &str| ModelAnswer {
        status: 400,
        refusal: Some(message.to_owned()),
        ..ModelAnswer::default()
    };
    let path = "/v1/chat/completions".to_owned();
    let answer = Some(reply.unwrap_or_else(refused));
    Session { server: None, turns: vec![Turn { path, request, answer, duration_ms: 1 }] }
}

pub fn ask(server: &FakeServer, request: Value, question: &Question) -> Explanation {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    explain_with(server, &options, &session(server, request), question, &|_| {})
}

pub fn default_question() -> Question {
    Question { runs: 5, ..Question::default() }
}

pub fn counts(explanation: &Explanation) -> Vec<(u32, u32)> {
    explanation.trials.iter().map(|trial| (trial.mistakes, trial.answers)).collect()
}

pub fn cause(explanation: &Explanation) -> (CauseKind, &str) {
    let cause = explanation.cause.as_ref().unwrap_or_else(|| panic!("{explanation:#?}"));
    (cause.kind, &cause.summary)
}

pub fn turn(request: Value, answer: ModelAnswer) -> Turn {
    Turn { path: "/v1/chat/completions".to_owned(), request, answer: Some(answer), duration_ms: 1 }
}

pub fn explain(server: &FakeServer, turns: Vec<Turn>, question: &Question) -> Explanation {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    explain_with(server, &options, &Session { server: None, turns }, question, &|_| {})
}

pub fn expected(words: &str) -> Question {
    Question { expected: Some(words.to_owned()), ..default_question() }
}

pub fn wrong(words: &str) -> Question {
    Question { wrong: Some(words.to_owned()), ..default_question() }
}

pub fn say(role: &str, content: &str) -> Value {
    json!({"role": role, "content": content})
}
