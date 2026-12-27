//! Sends variations of a request and counts how often the mistake comes back.

use serde_json::{Map, Value, json};

use super::mistake::Mistake;
use super::search::is_fewer;
use crate::engine::{Chat, native_message};
use crate::http::{Failure, Request, Transport};
use crate::report::ErrorCode;
use crate::session::{Dialect, ModelAnswer, Turn, reply_of};

/// The same answer every time would say nothing about chance.
const LEAST_TEMPERATURE: f64 = 0.4;

pub(crate) struct Lab<'a> {
    transport: &'a dyn Transport,
    path: String,
    dialect: Dialect,
    /// The settings of the app, with some variation between answers.
    settings: Map<String, Value>,
    /// Tokens for one answer if the app sets no limit. Some models never stop when they are led astray.
    limit: Option<u64>,
    pub mistake: Mistake,
    /// How often each variation is tried.
    pub runs: u32,
    /// Answers to the request as it was, and how many of them had the mistake.
    pub as_sent: (u32, u32),
    /// Seeds that gave the mistake with the request as it was.
    pub seeds: Vec<u32>,
    pub progress: &'a dyn Fn(&str),
}

impl<'a> Lab<'a> {
    pub fn new(
        transport: &'a dyn Transport,
        turn: &Turn,
        dialect: Dialect,
        runs: u32,
        progress: &'a dyn Fn(&str),
    ) -> Self {
        Self {
            transport,
            path: turn.path.clone(),
            dialect,
            settings: turn.settings(),
            limit: (!has_limit(&turn.request)).then(|| enough_for(turn.answer.as_ref())),
            mistake: Mistake::Text,
            runs,
            as_sent: (0, 0),
            seeds: Vec::new(),
            progress,
        }
    }

    /// Lets the model answer once.
    pub fn answer(&self, chat: &Chat, seed: u32) -> Result<ModelAnswer, Failure> {
        let request = Request { uses_model: true, ..self.request(chat, seed) };
        let reply = self.transport.send(&request)?;
        match reply.status {
            401 | 403 => Err(Failure::new(ErrorCode::Unauthorized, "the server needs a valid API key")),
            503 => Err(Failure::new(ErrorCode::NotReady, "the server is busy or still loading the model")),
            status => reply_of(status, &reply.body)
                .ok_or_else(|| Failure::bad_reply("the server sent an answer in an unknown form")),
        }
    }

    fn request(&self, chat: &Chat, seed: u32) -> Request {
        // Only Ollama's own API accepts another context.
        let is_native = self.dialect == Dialect::Ollama || chat.context.is_some();
        let mut body = self.settings.clone();
        let mut options = Map::new();
        let mut path = self.path.clone();
        if is_native {
            if self.dialect == Dialect::OpenAi {
                body = native_settings(&self.settings);
                "/api/chat".clone_into(&mut path);
            }
            if let Some(Value::Object(known)) = body.remove("options") {
                options = known;
            }
            if let Some(context) = chat.context {
                options.insert("num_ctx".into(), json!(context));
            }
        }
        let place = if is_native { &mut options } else { &mut body };
        place.insert("seed".into(), json!(seed));
        if place.get("temperature").and_then(Value::as_f64).is_some_and(|value| value < LEAST_TEMPERATURE) {
            place.insert("temperature".into(), json!(LEAST_TEMPERATURE));
        }
        if let Some(limit) = self.limit {
            place.insert(if is_native { "num_predict" } else { "max_tokens" }.into(), json!(limit));
        }
        if is_native {
            body.insert("options".into(), Value::Object(options));
        }
        let messages = chat.messages.iter();
        let messages: Vec<_> =
            if is_native { messages.map(native_message).collect() } else { messages.cloned().collect() };
        body.insert("messages".into(), Value::Array(messages));
        if !chat.tools.is_empty() {
            body.insert("tools".into(), Value::Array(chat.tools.clone()));
        }
        body.insert("stream".into(), json!(false));
        Request::post(path, Value::Object(body))
    }

    /// Whether one more answer has the mistake.
    fn fails(&self, chat: &Chat, seed: u32) -> Result<bool, Failure> {
        let answer = self.answer(chat, seed)?;
        // A variation that was refused, or stopped before the model was done, does not show that the mistake is gone.
        let is_unknown = answer.refusal.is_some() || (self.limit.is_some() && answer.is_cut_off);
        Ok(is_unknown || self.mistake.is_in(&answer, chat))
    }

    /// Counts the mistakes with a variation. Stops as soon as it cannot be better than the request as it was.
    pub fn count(&self, chat: &Chat, what: &str) -> Result<(u32, u32), Failure> {
        let mut mistakes = 0;
        for run in 1..=self.runs {
            (self.progress)(&format!("{what}: answer {run} of {}", self.runs));
            mistakes += u32::from(self.fails(chat, run)?);
            if !is_fewer(self.as_sent, (mistakes, self.runs)) {
                return Ok((mistakes, run));
            }
        }
        Ok((mistakes, self.runs))
    }

    /// Whether the mistake seems to be gone, from as few answers as possible.
    pub fn seems_gone(&self, chat: &Chat) -> Result<bool, Failure> {
        for seed in self.seeds.iter().take(2) {
            if self.fails(chat, *seed)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn has_limit(request: &Value) -> bool {
    ["/max_tokens", "/max_completion_tokens", "/options/num_predict"]
        .iter()
        .any(|place| request.pointer(place).is_some_and(|value| !value.is_null()))
}

/// Room for answers that are much longer than the recorded one. A token has about four letters.
fn enough_for(answer: Option<&ModelAnswer>) -> u64 {
    let letters = answer.map_or(0, |answer| {
        let calls = answer.calls.iter().map(|call| call.arguments.len()).sum::<usize>();
        answer.text.len() + answer.reasoning.len() + calls
    });
    (letters as u64).max(1024)
}

/// The settings of the chat completions API in the words of Ollama's own.
fn native_settings(settings: &Map<String, Value>) -> Map<String, Value> {
    let mut body = Map::new();
    let mut options = Map::new();
    for (key, value) in settings {
        match key.as_str() {
            "model" | "keep_alive" => _ = body.insert(key.clone(), value.clone()),
            "reasoning_effort" => _ = body.insert("think".into(), json!(value != "none")),
            "max_tokens" | "max_completion_tokens" => {
                options.insert("num_predict".into(), value.clone());
            }
            "temperature" | "top_p" | "stop" | "frequency_penalty" | "presence_penalty" => {
                options.insert(key.clone(), value.clone());
            }
            _ => {}
        }
    }
    body.insert("options".into(), Value::Object(options));
    body
}
