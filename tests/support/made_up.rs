//! A made-up server, whose faults and whose model's mistakes have a known cause.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::Duration;

use culp_core::{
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
    /// What becomes of that if the app asks for the answer in pieces.
    pub pieces: fn(Value) -> Value,
    /// Whether the server leaves out the oldest messages of a conversation that is too long, like Ollama.
    pub drops_oldest: bool,
    /// An error of the server while it reads the answer.
    pub error: fn(&Value) -> Option<&'static str>,
    pub slots: u32,
    /// What Ollama says about the model: its settings and its system prompt.
    pub own_parameters: &'static str,
    pub own_system: &'static str,
    /// Tokens of the context that a request without its own gets.
    pub usual_context: u64,
    /// What a program in front of the server makes of a chat request.
    pub layer: fn(&mut Value),
    /// The prompt as the server shows it.
    pub shown: fn(&str) -> String,
    /// Texts that are one token for the model. All others have one token for each word.
    pub marks: &'static [&'static str],
    /// The chat template as it is written in the settings of the server.
    pub own_template: &'static str,
    /// Words that end every answer, if a request does not send others.
    pub stop_words: &'static [&'static str],
    /// What unusual settings for sampling do to the model, as words at the end of what it reads.
    pub quirk: &'static str,
    /// The names of several models that a program in front of the server offers.
    pub offers: &'static [&'static str],
    /// What is left of a text after the server has split it into tokens and put it together again.
    pub tokenizer: fn(&str) -> String,
    /// What the settings of a request do to the model, as words that it reads.
    pub settings: fn(&Value) -> String,
    pub is_ollama: bool,
    pub is_other: bool,
    /// Whether a program in front of the server leaves out the server's name.
    pub is_nameless: bool,
    /// How many parameters the server says that the model has.
    pub parameters: u64,
    /// Whether the server leaves out how many tokens it used.
    pub hides_usage: bool,
    /// Whether the server leaves out the words of the model one by one, and how much of a prompt it knew already.
    pub is_silent: bool,
    /// The prompt that the server read last. It knows the beginning of the next one if that is the same.
    pub known: RefCell<String>,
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
            pieces: |message| message,
            drops_oldest: false,
            error: |_| None,
            slots: 1,
            own_parameters: "",
            own_system: "",
            usual_context: 4096,
            shown: str::to_owned,
            marks: &[],
            own_template: "ORIGINAL",
            stop_words: &[],
            quirk: "",
            offers: &[],
            tokenizer: str::to_owned,
            settings: |_| String::new(),
            is_ollama: false,
            is_other: false,
            is_nameless: false,
            hides_usage: false,
            parameters: 0,
            is_silent: false,
            known: RefCell::default(),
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

    /// The prompt, in Ollama without the oldest messages if it is too long. Rules and the last message stay.
    fn built(&self, body: &Value, context: u64) -> Result<String, &'static str> {
        let mut body = body.clone();
        loop {
            let prompt = (self.template)(&body)?;
            if !self.drops_oldest || prompt.len() / LETTERS <= usize::try_from(context).unwrap() {
                return Ok(prompt);
            }
            let messages = body["messages"].as_array_mut().unwrap();
            let last = messages.len() - 1;
            match messages[..last].iter().position(|message| message["role"] != "system") {
                Some(oldest) => _ = messages.remove(oldest),
                None => return Ok(prompt),
            }
        }
    }

    /// Reads a prompt, and tells how many tokens at its beginning are the same as in the last one. The last token is always
    /// read again.
    fn reuse(&self, prompt: &str) -> usize {
        let last = self.known.replace(prompt.to_owned());
        let same = prompt.char_indices().zip(last.chars()).find(|((_, one), other)| one != other);
        let end = same.map_or(prompt.len().min(last.len()), |((at, _), _)| at);
        self.length(&prompt[..end]).min(self.length(prompt).saturating_sub(1))
    }

    /// Tokens of a prompt.
    fn length(&self, text: &str) -> usize {
        if self.is_ollama {
            return text.len() / LETTERS;
        }
        let marks = self.marks.iter().map(|mark| text.matches(mark).count()).sum::<usize>();
        let rest = self.marks.iter().fold(text.to_owned(), |text, mark| text.replace(mark, " "));
        marks + tokens(&rest)
    }

    fn reply(&self, request: &Request) -> (u16, Value) {
        let mut body = request.body.clone().unwrap_or_default();
        if request.path == "/v1/chat/completions" {
            (self.layer)(&mut body);
        }
        let refused = |message: &str| (400, json!({"error": {"message": message}}));
        if request.path.contains("chat")
            && request.uses_model
            && let Some(error) = (self.error)(&body)
        {
            return (500, json!({"error": {"message": error, "type": "api_error"}}));
        }
        match request.path.as_str() {
            "/v1/models" if !self.offers.is_empty() => {
                (200, json!({"data": self.offers.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()}))
            }
            path if self.is_other && path != "/v1/chat/completions" => (404, json!({"detail": "Not Found"})),
            "/props" => (
                200,
                json!({"default_generation_settings": {"n_ctx": 4096}, "total_slots": self.slots, "model_alias": "fake",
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
            "/v1/chat/completions" if self.works && body["messages"].to_string().contains("word: banana") => {
                (200, json!({"choices": [{"message": text("Banana."), "finish_reason": "stop"}]}))
            }
            "/api/chat"
                if self.works
                    && body["_debug_render_only"] != true
                    && body["messages"].to_string().contains("word: banana") =>
            {
                (200, json!({"message": text("Banana."), "done": true, "done_reason": "stop"}))
            }
            "/v1/chat/completions" => match self.built(&body, self.usual_context) {
                Ok(prompt) => {
                    if self.is_ollama {
                        self.context.set(self.usual_context);
                    }
                    let fits = !self.is_ollama || !self.drops_oldest;
                    let prompt = if fits { prompt } else { fitting(&prompt, self.usual_context).to_owned() };
                    let model = (self.model)(
                        &(prompt.clone() + self.quirk + &(self.settings)(&body)),
                        body["seed"].as_u64().unwrap_or(1),
                    );
                    let words = written(&model);
                    let count = tokens(&words);
                    let mut message = (self.reader)(model);
                    if body["stream"] == true {
                        message = (self.pieces)(message);
                    }
                    for word in self.stop_words.iter().filter(|_| body["stop"].is_null()) {
                        let start = message["content"].as_str().and_then(|text| text.split(word).next());
                        message["content"] = json!(start);
                    }
                    let end = if message["is_cut_off"] == true { "length" } else { "stop" };
                    message.as_object_mut().unwrap().remove("raw");
                    let choices = json!([{"message": message, "finish_reason": end}]);
                    let length = self.length(&prompt);
                    let usage = json!({"prompt_tokens": length, "completion_tokens": count});
                    let usage = if self.hides_usage { Value::Null } else { usage };
                    let mut answer = json!({"choices": choices, "usage": usage});
                    if body["logprobs"] == true && !self.is_silent {
                        let words = words.split_inclusive(' ').map(|word| json!({"token": word}));
                        answer["choices"][0]["logprobs"] = json!({"content": words.collect::<Vec<_>>()});
                    }
                    if !self.is_other && !self.is_ollama {
                        let known = if self.is_silent { 0 } else { self.reuse(&prompt) };
                        answer["timings"] = json!({"cache_n": known, "prompt_n": length - known, "prompt_ms": 9.5,
                            "predicted_n": count, "predicted_ms": 9.5});
                    }
                    (200, answer)
                }
                Err(message) => refused(message),
            },
            "/completion" if body["n_predict"] == 0 => {
                (200, json!({"content": "", "generation_settings": {"stop": self.stop_words}}))
            }
            "/completion" => {
                let quirk = if body["repeat_penalty"] == 1.0 { "" } else { self.quirk };
                let known = if self.is_silent { 0 } else { self.reuse(body["prompt"].as_str().unwrap()) };
                let length = self.length(body["prompt"].as_str().unwrap());
                let prompt = body["prompt"].as_str().unwrap().to_owned() + quirk + &(self.settings)(&body);
                let message = (self.model)(&prompt, body["seed"].as_u64().unwrap_or(1));
                let timings = json!({"cache_n": known, "prompt_n": length - known});
                let tokens = written(&message).bytes().collect::<Vec<_>>();
                (200, json!({"content": "", "tokens": tokens, "timings": timings}))
            }
            "/api/generate" => {
                let prompt = body["prompt"].as_str().unwrap();
                let message = (self.model)(prompt, body["options"]["seed"].as_u64().unwrap_or(1));
                (200, json!({"response": written(&message), "prompt_eval_count": prompt.len() / LETTERS}))
            }
            "/tokenize" if body["add_special"] == false => {
                let text = (self.tokenizer)(body["content"].as_str().unwrap());
                (200, json!({"tokens": text.bytes().collect::<Vec<_>>()}))
            }
            "/tokenize" => {
                let content = body["content"].as_str().unwrap();
                (200, json!({"tokens": vec![0; self.length(content)]}))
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
                "x.context_length": 32768}, "parameters": self.own_parameters, "system": self.own_system,
                "template": self.own_template}),
            ),
            "/api/tags" => {
                (200, json!({"models": [{"name": "fake", "size": 2}, {"name": "larger", "size": 5}]}))
            }
            "/api/ps" => (200, json!({"models": [{"name": "fake", "context_length": self.context.get()}]})),
            "/api/chat" => {
                match self.built(&body, body["options"]["num_ctx"].as_u64().unwrap_or(self.usual_context)) {
                    Ok(prompt) if body["_debug_render_only"] == true => {
                        (200, json!({"_debug_info": {"rendered_template": prompt}}))
                    }
                    Ok(prompt) => {
                        let seed = body["options"]["seed"].as_u64().unwrap_or(1);
                        self.context.set(body["options"]["num_ctx"].as_u64().unwrap_or(self.usual_context));
                        let prompt = fitting(&prompt, self.context.get());
                        let model = (self.model)(prompt, seed);
                        let count = tokens(&written(&model));
                        let mut message = (self.reader)(model);
                        if body["stream"] == true {
                            message = (self.pieces)(message);
                        }
                        let end = if message["is_cut_off"] == true { "length" } else { "stop" };
                        message.as_object_mut().unwrap().remove("raw");
                        (
                            200,
                            json!({"message": message, "done": true, "done_reason": end,
                               "prompt_eval_count": prompt.len() / LETTERS, "eval_count": count,
                               "prompt_eval_duration": 9_000_000, "eval_duration": 9_000_000}),
                        )
                    }
                    Err(message) => (400, json!({"error": message})),
                }
            }
            _ => (404, json!({"error": {"message": "not found"}})),
        }
    }
}

/// About what a real tokenizer says: one for every four letters or digits of a word, and one for each other sign.
pub fn tokens(text: &str) -> usize {
    let mut count = 0;
    let mut run = 0;
    for letter in text.chars() {
        if letter.is_alphanumeric() {
            run += 1;
            continue;
        }
        count += usize::div_ceil(run, 4) + usize::from(!letter.is_whitespace());
        run = 0;
    }
    count + usize::div_ceil(run, 4)
}

/// What the model really wrote, before the server read it.
pub fn written(message: &Value) -> String {
    if let Some(raw) = message["raw"].as_str() {
        return raw.to_owned();
    }
    let thoughts = message["reasoning_content"].as_str().map(|text| format!("<think>{text}</think>"));
    let calls = message["tool_calls"].as_array().into_iter().flatten().map(|call| {
        let call = &call["function"];
        format!(
            "<tool_call>{{\"name\": {}, \"arguments\": {}}}</tool_call>",
            call["name"],
            call["arguments"].as_str().unwrap()
        )
    });
    thoughts.unwrap_or_default()
        + message["content"].as_str().unwrap_or_default()
        + &calls.collect::<String>()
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

/// The marks of a common family of models, and its way to write a conversation.
pub const MARKS: &[&str] = &["<|im_start|>", "<|im_end|>"];

pub fn chat_ml(body: &Value) -> Result<String, &'static str> {
    let tools = body["tools"].as_array().into_iter().flatten().map(|tool| format!("{tool}\n"));
    let messages = body["messages"].as_array().unwrap().iter();
    let messages = messages.map(|message| {
        format!(
            "<|im_start|>{}\n{}{}<|im_end|>\n",
            message["role"].as_str().unwrap(),
            message["content"].as_str().unwrap_or_default(),
            message.get("tool_calls").map(Value::to_string).unwrap_or_default()
        )
    });
    Ok(tools.chain(messages).collect::<String>() + "<|im_start|>assistant\n")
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
    let reply =
        (server.template)(&request).map(|prompt| answer(&(server.model)(&(prompt + server.quirk), 1)));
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
