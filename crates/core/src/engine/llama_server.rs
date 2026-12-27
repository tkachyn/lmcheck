use std::fmt::Write as _;

use serde_json::{Map, Value, json};

use super::detect::unauthorized;
use super::{Answer, Chat, Context, Engine, PromptUse, Refusal, RefusalReason, Remedy};
use crate::http::{Failure, Reply, Request, Transport};
use crate::options::Options;
use crate::report::{EngineInfo, ErrorCode, Fix, FixKind};
use crate::text::clean;

/// The number of slots the server creates when `-np` is not set. These share the context instead of dividing it.
const AUTOMATIC_SLOTS: u64 = 4;

/// The server rounds the context up to a multiple of this.
const CONTEXT_STEP: u64 = 256;

pub(super) struct LlamaServer<'a> {
    transport: &'a dyn Transport,
    /// Set only when the caller chose a model. Single-model servers ignore it.
    model: Option<&'a str>,
    props: Value,
    trained_context: Option<u64>,
}

impl<'a> LlamaServer<'a> {
    pub(super) fn connect(transport: &'a dyn Transport, options: &'a Options) -> Result<Self, Failure> {
        let mut server =
            Self { transport, model: options.model.as_deref(), props: Value::Null, trained_context: None };
        let mut props = server.get_json("/props")?;
        if props.get("role").and_then(Value::as_str) == Some("router") {
            props = server.model_props()?;
        }
        if !props.get("default_generation_settings").is_some_and(Value::is_object) {
            return Err(Failure::new(
                ErrorCode::UnknownEngine,
                "the server does not describe itself as llama-server",
            ));
        }
        server.props = props;
        server.trained_context = server.read_trained_context()?;
        Ok(server)
    }

    /// Reads the properties of one model behind a router, without making the router load it.
    fn model_props(&self) -> Result<Value, Failure> {
        let Some(model) = self.model else {
            return Err(Failure::new(
                ErrorCode::ModelRequired,
                "the server manages several models, so a model name is needed",
            ));
        };
        let path = format!("/props?model={}&autoload=false", encode_query(model));
        let reply = self.send(&Request::get(path))?;
        if !reply.is_success() {
            return Err(Failure::new(
                ErrorCode::ModelNotAvailable,
                "the model does not exist or is not loaded",
            ));
        }
        parse(&reply)
    }

    fn read_trained_context(&self) -> Result<Option<u64>, Failure> {
        let models = self.get_json("/v1/models")?;
        let Some(list) = models.get("data").and_then(Value::as_array) else { return Ok(None) };
        let chosen = match self.model {
            Some(name) if list.len() > 1 => {
                list.iter().find(|model| model.get("id").and_then(Value::as_str) == Some(name))
            }
            _ => list.first(),
        };
        Ok(chosen.and_then(|model| model.pointer("/meta/n_ctx_train")?.as_u64()).filter(|tokens| *tokens > 0))
    }

    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        let reply = self.transport.send(request)?;
        match reply.status {
            401 | 403 => Err(unauthorized()),
            503 => Err(Failure::new(ErrorCode::NotReady, "the server is still loading the model")),
            _ => Ok(reply),
        }
    }

    fn get_json(&self, path: &str) -> Result<Value, Failure> {
        let reply = self.send(&Request::get(path))?;
        if !reply.is_success() {
            return Err(Failure::bad_reply(format!(
                "the server answered {path} with status {}",
                reply.status
            )));
        }
        parse(&reply)
    }

    fn post(&self, path: &str, body: Value) -> Result<Answer<Value>, Failure> {
        let reply = self.send(&Request::post(path, body))?;
        let value = parse(&reply)?;
        if reply.is_success() {
            return Ok(Ok(value));
        }
        let message = value.pointer("/error/message").and_then(Value::as_str).unwrap_or_default();
        // The wording is the only sign: the server reports a general error of its own.
        let reason =
            if message.contains("--jinja") { RefusalReason::TemplatesDisabled } else { RefusalReason::Other };
        Ok(Err(Refusal { status: reply.status, message: essence(message).to_owned(), reason }))
    }

    fn chat_body(&self, chat: &Chat) -> Map<String, Value> {
        let mut body = Map::new();
        body.insert("messages".into(), Value::Array(chat.messages.clone()));
        if !chat.tools.is_empty() {
            body.insert("tools".into(), Value::Array(chat.tools.clone()));
        }
        if let Some(add) = chat.add_generation_prompt {
            body.insert("add_generation_prompt".into(), json!(add));
        }
        if let Some(model) = self.model {
            body.insert("model".into(), json!(model));
        }
        body
    }

    fn text_prop(&self, key: &str) -> Option<&str> {
        self.props.get(key)?.as_str().filter(|text| !text.is_empty())
    }
}

impl Engine for LlamaServer<'_> {
    fn info(&self) -> EngineInfo {
        EngineInfo {
            name: "llama-server".to_owned(),
            version: self.text_prop("build_info").map(|version| clean(version, 100)),
        }
    }

    fn model(&self) -> Option<String> {
        // The alias defaults to the path of the file. Folder names are private, so only the file name is reported.
        let name =
            self.model.or_else(|| self.text_prop("model_alias")).or_else(|| self.text_prop("model_path"))?;
        let is_path = self.text_prop("model_path") == Some(name);
        let name = if is_path { name.rsplit(['/', '\\']).next().unwrap_or(name) } else { name };
        Some(clean(name, 200))
    }

    fn cannot_render(&self) -> Option<&'static str> {
        let asleep = self.props.get("is_sleeping").and_then(Value::as_bool) == Some(true);
        asleep.then_some("the server is asleep and checking would load the model")
    }

    fn render(&self, chat: &Chat) -> Result<Answer<String>, Failure> {
        let answer = self.post("/apply-template", Value::Object(self.chat_body(chat)))?;
        answer.map_or_else(
            |refusal| Ok(Err(refusal)),
            |value| match value.get("prompt").and_then(Value::as_str) {
                Some(prompt) => Ok(Ok(prompt.to_owned())),
                None => Err(Failure::bad_reply("the server rendered a prompt but did not return it")),
            },
        )
    }

    fn generate(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<PromptUse>, Failure> {
        let mut body = self.chat_body(chat);
        body.insert("max_tokens".into(), json!(max_tokens));
        body.insert("temperature".into(), json!(0));
        let answer = self.post("/v1/chat/completions", Value::Object(body))?;
        answer.map_or_else(
            |refusal| Ok(Err(refusal)),
            |value| {
                let tokens = |key: &str| value.pointer(&format!("/timings/{key}"))?.as_u64();
                match (tokens("cache_n"), tokens("prompt_n")) {
                    (Some(reused), Some(read)) => Ok(Ok(PromptUse { reused, read })),
                    _ => Err(Failure::bad_reply("the server did not report how it read the prompt")),
                }
            },
        )
    }

    fn context(&self) -> Option<Context> {
        let per_slot =
            self.props.pointer("/default_generation_settings/n_ctx")?.as_u64().filter(|n| *n > 0)?;
        let slots = self.props.get("total_slots").and_then(Value::as_u64).unwrap_or(1).max(1);
        Some(Context {
            per_slot,
            slots,
            // Four slots that share one context look exactly like four slots that split it.
            split_is_certain: slots != AUTOMATIC_SLOTS,
            trained: self.trained_context,
        })
    }

    fn is_busy(&self) -> Result<bool, Failure> {
        if self.props.get("endpoint_slots").and_then(Value::as_bool) == Some(false) {
            return Ok(false);
        }
        let path = self.model.map_or_else(
            || "/slots".to_owned(),
            |model| format!("/slots?model={}&autoload=false", encode_query(model)),
        );
        let reply = self.send(&Request::get(path))?;
        let slots = if reply.is_success() { reply.json() } else { None };
        Ok(slots.as_ref().and_then(Value::as_array).is_some_and(|slots| {
            slots.iter().any(|slot| slot.get("is_processing").and_then(Value::as_bool) == Some(true))
        }))
    }

    fn fix(&self, remedy: &Remedy) -> Fix {
        let option = |summary: String, command: String| Fix {
            kind: FixKind::Option,
            summary,
            command: Some(command),
            needs_restart: true,
        };
        match *remedy {
            Remedy::EnableTemplates => {
                option("Start the server with chat templates switched on.".into(), "--jinja".into())
            }
            Remedy::UseToolTemplate => Fix {
                kind: FixKind::Template,
                summary: "If the original model supports tools, start the server with its own chat template. \
                          Otherwise choose a model built for tools."
                    .into(),
                command: Some("--jinja --chat-template-file <file>".into()),
                needs_restart: true,
            },
            Remedy::CorrectTemplate => Fix {
                kind: FixKind::Template,
                summary: "Correct the chat template, or use the one published with the original model, and load it \
                          when the server starts."
                    .into(),
                command: Some("--jinja --chat-template-file <file>".into()),
                needs_restart: true,
            },
            Remedy::ReadServerError => Fix {
                kind: FixKind::Unknown,
                summary: "The server's error message says what it could not accept.".into(),
                command: None,
                needs_restart: false,
            },
            Remedy::CorrectToolDefinitions => Fix {
                kind: FixKind::Request,
                summary: "Correct the tool definitions that the app sends. The server's log says what it could not \
                          accept."
                    .into(),
                command: None,
                needs_restart: false,
            },
            Remedy::RaiseContext { needed, context } => raise_context(needed, &context),
            Remedy::RemoveSplit { needed } => option(
                "Start the server with one slot that holds the whole context.".into(),
                format!("-np 1 -c {}", round_up(needed)),
            ),
            Remedy::EnablePromptCache => Fix {
                kind: FixKind::Unknown,
                summary: "Remove --no-cache-prompt if the server was started with it. If it was not, the cause is \
                          unknown; some model types cannot reuse a prompt."
                    .into(),
                command: None,
                needs_restart: true,
            },
        }
    }
}

fn raise_context(needed: u64, context: &Context) -> Fix {
    if let Some(trained) = context.trained.filter(|trained| *trained < needed) {
        return Fix {
            kind: FixKind::Model,
            summary: format!(
                "The model supports at most {trained} tokens. Choose one with a longer context."
            ),
            command: None,
            needs_restart: true,
        };
    }
    let mut summary = "Start the server with a larger context. This uses more memory.".to_owned();
    let mut total = round_up(needed);
    if context.slots > 1 {
        if context.split_is_certain {
            total = total.saturating_mul(context.slots);
            let _ = write!(summary, " The value is divided between {} slots.", context.slots);
        } else {
            let _ = write!(summary, " If -np is set, multiply the value by the number of slots.");
        }
    }
    Fix { kind: FixKind::Option, summary, command: Some(format!("-c {total}")), needs_restart: true }
}

fn round_up(tokens: u64) -> u64 {
    tokens.checked_next_multiple_of(CONTEXT_STEP).unwrap_or(tokens)
}

fn parse(reply: &Reply) -> Result<Value, Failure> {
    reply.json().ok_or_else(|| Failure::bad_reply("the server sent a reply that is not JSON"))
}

/// Template errors quote the template over several lines and end with the cause.
fn essence(message: &str) -> &str {
    let last = message.trim_end().lines().next_back().unwrap_or(message);
    last.strip_prefix("Error: ").unwrap_or(last)
}

/// Percent-encodes everything that is not safe in a query value.
fn encode_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Context, FixKind, encode_query, essence, raise_context};

    const CONTEXT: Context =
        Context { per_slot: 2048, slots: 1, split_is_certain: true, trained: Some(32768) };

    #[test]
    fn raises_the_context_for_every_slot() {
        assert_eq!(raise_context(8000, &CONTEXT).command.as_deref(), Some("-c 8192"));
        let split = Context { slots: 3, ..CONTEXT };
        assert_eq!(raise_context(8192, &split).command.as_deref(), Some("-c 24576"));
        let unclear = Context { slots: 4, split_is_certain: false, ..CONTEXT };
        let fix = raise_context(8192, &unclear);
        assert_eq!(fix.command.as_deref(), Some("-c 8192"));
        assert!(fix.summary.contains("-np"));
    }

    #[test]
    fn does_not_suggest_more_than_the_model_supports() {
        let fix = raise_context(65536, &CONTEXT);
        assert_eq!(fix.kind, FixKind::Model);
        assert_eq!(fix.command, None);
    }

    #[test]
    fn keeps_the_cause_of_a_template_error() {
        assert_eq!(
            essence("While executing\n  ^\nError: Jinja Exception: no tools"),
            "Jinja Exception: no tools"
        );
        assert_eq!(essence("one line"), "one line");
        assert_eq!(essence(""), "");
    }

    #[test]
    fn encodes_model_names() {
        assert_eq!(encode_query("org/model:Q4_K_M&x=é"), "org%2Fmodel%3AQ4_K_M%26x%3D%C3%A9");
    }
}
