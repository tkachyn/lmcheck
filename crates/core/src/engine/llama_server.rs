use std::fmt::Write as _;

use serde_json::{Map, Value, json};

use super::api::{Api, parse};
use super::{
    Answer, Chat, Context, Engine, Generated, ModelReply, Overflow, OwnSetting, PromptUse, RefusalReason,
    Remedy, Residency, Writing,
};
use crate::http::{Failure, Request, Transport};
use crate::options::Options;
use crate::report::{EngineInfo, ErrorCode, Fix, FixKind};
use crate::text::{clean, without_folders};

/// Settings that every request can replace, and the values with which they do nothing or are what the program starts
/// with.
const USUAL_SETTINGS: [(&str, f64); 14] = [
    ("temperature", 0.8),
    ("dynatemp_range", 0.0),
    ("top_k", 40.0),
    ("top_p", 0.95),
    ("min_p", 0.05),
    ("top_n_sigma", -1.0),
    ("xtc_probability", 0.0),
    ("typical_p", 1.0),
    ("repeat_penalty", 1.0),
    ("presence_penalty", 0.0),
    ("frequency_penalty", 0.0),
    ("dry_multiplier", 0.0),
    ("mirostat", 0.0),
    ("adaptive_target", -1.0),
];

/// The server rounds the context up to a multiple of this.
const CONTEXT_STEP: u64 = 256;

pub(super) struct LlamaServer<'a> {
    api: Api<'a>,
    /// Set only when the caller chose a model. Single-model servers ignore it.
    model: Option<&'a str>,
    is_router: bool,
    props: Value,
    trained_context: Option<u64>,
    parameters: Option<u64>,
}

impl<'a> LlamaServer<'a> {
    pub(super) fn connect(transport: &'a dyn Transport, options: &'a Options) -> Result<Self, Failure> {
        let api = Api { transport, unavailable: "the server is still loading the model" };
        let mut server = Self {
            api,
            model: options.model.as_deref(),
            is_router: false,
            props: Value::Null,
            trained_context: None,
            parameters: None,
        };
        let mut props = server.api.get("/props")?;
        if props.get("role").and_then(Value::as_str) == Some("router") {
            server.is_router = true;
            props = server.model_props()?;
        }
        if !props.get("default_generation_settings").is_some_and(Value::is_object) {
            return Err(Failure::new(
                ErrorCode::UnknownEngine,
                "the server does not describe itself as llama-server",
            ));
        }
        server.props = props;
        server.read_model()?;
        Ok(server)
    }

    /// Reads the properties of one model behind a router, without making the router load it.
    fn model_props(&self) -> Result<Value, Failure> {
        let Some(model) = self.model else {
            return Err(Failure::new(
                ErrorCode::ModelRequired,
                "the server manages several models; choose one with --model",
            ));
        };
        let path = format!("/props?model={}&autoload=false", encode_query(model));
        let reply = self.api.send(&Request::get(path))?;
        if !reply.is_success() {
            return Err(Failure::new(
                ErrorCode::ModelNotAvailable,
                "the model does not exist or is not loaded",
            ));
        }
        parse(&reply)
    }

    /// Reads what the file of the model says about it.
    fn read_model(&mut self) -> Result<(), Failure> {
        let models = self.api.get("/v1/models")?;
        let list = models.get("data").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let chosen = match self.model {
            Some(name) if list.len() > 1 => {
                list.iter().find(|model| model.get("id").and_then(Value::as_str) == Some(name))
            }
            _ => list.first(),
        };
        let number = |key: &str| chosen?.get("meta")?.get(key)?.as_u64().filter(|number| *number > 0);
        self.trained_context = number("n_ctx_train");
        self.parameters = number("n_params");
        Ok(())
    }

    fn post(&self, request: &Request) -> Result<Answer<Value>, Failure> {
        self.api.post(
            request,
            |body| body.pointer("/error/message")?.as_str(),
            // The wording is the only sign: the server reports a general error of its own.
            |message| {
                if message.contains("--jinja") {
                    RefusalReason::TemplatesDisabled
                } else {
                    RefusalReason::Other
                }
            },
        )
    }

    fn chat_body(&self, chat: &Chat) -> Map<String, Value> {
        let mut body = chat.extra.clone();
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

    fn complete(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<Value>, Failure> {
        let mut body = self.chat_body(chat);
        body.insert("max_tokens".into(), json!(max_tokens));
        body.insert("temperature".into(), json!(0));
        self.post(&Request { uses_model: true, ..Request::post("/v1/chat/completions", Value::Object(body)) })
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
        let asked = self.model.filter(|_| self.is_router);
        let name =
            asked.or_else(|| self.text_prop("model_alias")).or_else(|| self.text_prop("model_path"))?;
        let is_path = self.text_prop("model_path") == Some(name);
        let name = if is_path { without_folders(name) } else { name };
        Some(clean(name, 200))
    }

    fn cannot_render(&self, _: &Chat) -> Option<&'static str> {
        let asleep = self.props.get("is_sleeping").and_then(Value::as_bool) == Some(true);
        asleep.then_some("the server is asleep and checking would load the model")
    }

    fn has_optional_generation_prompt(&self) -> bool {
        true
    }

    fn render(&self, chat: &Chat) -> Result<Answer<String>, Failure> {
        let answer = self.post(&Request::post("/apply-template", Value::Object(self.chat_body(chat))))?;
        if answer.as_ref().is_err_and(|refusal| [404, 405, 501].contains(&refusal.status)) {
            return Err(Failure::new(
                ErrorCode::UnsupportedEngine,
                "this version of llama-server does not show the prompt it builds; a newer one does",
            ));
        }
        answer.map_or_else(
            |refusal| Ok(Err(refusal)),
            |value| match value.get("prompt").and_then(Value::as_str) {
                Some(prompt) => Ok(Ok(prompt.to_owned())),
                None => Err(Failure::bad_reply("the server rendered a prompt but did not return it")),
            },
        )
    }

    fn generate(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<Generated>, Failure> {
        Ok(self.complete(chat, max_tokens)?.map(|value| {
            let tokens = |key: &str| value.pointer(&format!("/timings/{key}"))?.as_u64();
            let prompt = tokens("cache_n").zip(tokens("prompt_n"));
            Generated { prompt: prompt.map(|(reused, read)| PromptUse { reused, read }), load: None }
        }))
    }

    fn ask(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<ModelReply>, Failure> {
        Ok(self.complete(chat, max_tokens)?.map(|value| {
            let choice = value.pointer("/choices/0");
            let field = |path: &str| choice.and_then(|choice| choice.pointer(path));
            ModelReply {
                text: field("/message/content").and_then(Value::as_str).unwrap_or_default().to_owned(),
                calls_tool: field("/message/tool_calls/0").is_some(),
                is_cut_off: field("/finish_reason").is_some_and(|reason| reason == "length"),
            }
        }))
    }

    fn write(&self, prompt: &str, settings: &Writing) -> Result<Answer<String>, Failure> {
        let mut body = json!({
            "prompt": prompt, "seed": settings.seed, "temperature": settings.temperature,
            "n_predict": settings.max_tokens, "return_tokens": true, "stream": false,
        });
        let model = self.model;
        if let (true, Some(fields)) = (settings.is_neutral, body.as_object_mut()) {
            fields.extend(Writing::usual());
            for name in ["dry_multiplier", "xtc_probability", "dynatemp_range"] {
                fields.insert(name.into(), json!(0.0));
            }
        }
        if let (Some(model), Some(fields)) = (model, body.as_object_mut()) {
            fields.insert("model".into(), json!(model));
        }
        let answer = self.post(&Request { uses_model: true, ..Request::post("/completion", body) })?;
        let Ok(answer) = answer else { return Ok(answer.map(|_| String::new())) };
        // The text leaves out marks that are single tokens.
        let Some(tokens) = answer.get("tokens").filter(|tokens| tokens.is_array()) else {
            return Err(Failure::bad_reply("the server did not return the tokens that the model wrote"));
        };
        let tokens = model
            .map_or_else(|| json!({"tokens": tokens}), |model| json!({"tokens": tokens, "model": model}));
        let text = self.post(&Request::post("/detokenize", tokens))?;
        Ok(text.map(|text| text.get("content").and_then(Value::as_str).unwrap_or_default().to_owned()))
    }

    fn read(&self, prompt: &str) -> Result<Option<PromptUse>, Failure> {
        let mut body = json!({"prompt": prompt, "n_predict": 1, "cache_prompt": true, "stream": false});
        if let (Some(model), Some(body)) = (self.model, body.as_object_mut()) {
            body.insert("model".into(), json!(model));
        }
        let answer = self.post(&Request { uses_model: true, ..Request::post("/completion", body) })?.ok();
        Ok(answer.and_then(|value| {
            let tokens = |key: &str| value.pointer(&format!("/timings/{key}"))?.as_u64();
            Some(PromptUse { reused: tokens("cache_n")?, read: tokens("prompt_n")? })
        }))
    }

    fn text_of_token(&self, token: u64) -> Result<Option<String>, Failure> {
        let mut body = json!({"tokens": [token]});
        if let (Some(model), Some(body)) = (self.model, body.as_object_mut()) {
            body.insert("model".into(), json!(model));
        }
        let answer = self.post(&Request::post("/detokenize", body))?.ok();
        Ok(answer.and_then(|value| Some(value.get("content")?.as_str()?.to_owned())))
    }

    fn count(&self, prompt: &str) -> Result<Option<u64>, Failure> {
        let mut body = json!({"content": prompt, "add_special": true, "parse_special": true});
        if let (Some(model), Some(body)) = (self.model, body.as_object_mut()) {
            body.insert("model".into(), json!(model));
        }
        let answer = self.post(&Request::post("/tokenize", body))?.ok();
        Ok(answer.and_then(|value| Some(value.get("tokens")?.as_array()?.len() as u64)))
    }

    fn round_trip(&self, text: &str) -> Result<Option<String>, Failure> {
        let with_model = |mut body: Value| {
            if let (Some(model), Some(body)) = (self.model, body.as_object_mut()) {
                body.insert("model".into(), json!(model));
            }
            body
        };
        let body = with_model(json!({"content": text, "add_special": false}));
        let Ok(answer) = self.post(&Request::post("/tokenize", body))? else { return Ok(None) };
        let Some(tokens) = answer.get("tokens").filter(|tokens| tokens.is_array()) else { return Ok(None) };
        let answer = self.post(&Request::post("/detokenize", with_model(json!({"tokens": tokens}))))?.ok();
        Ok(answer.and_then(|value| Some(value.get("content")?.as_str()?.to_owned())))
    }

    fn context(&self) -> Result<Context, &'static str> {
        let per_slot = self.props.pointer("/default_generation_settings/n_ctx").and_then(Value::as_u64);
        let slots = self.props.get("total_slots").and_then(Value::as_u64).unwrap_or(1).max(1);
        Ok(Context {
            per_slot: per_slot
                .filter(|tokens| *tokens > 0)
                .ok_or("the server does not report its context")?,
            slots,
            trained: self.trained_context,
            overflow: Overflow::Refuses,
        })
    }

    fn own_settings(&self) -> Vec<OwnSetting> {
        let param = |name: &str| self.props.pointer("/default_generation_settings/params")?.get(name);
        let mut settings = OwnSetting::unusual(&USUAL_SETTINGS, false, |name| param(name).cloned());
        // Changes to the model that are loaded next to it. Each has a number and a strength.
        let adapters = param("lora").and_then(Value::as_array).filter(|list| !list.is_empty());
        if let Some(adapters) = adapters {
            let ids = adapters.iter().filter_map(|adapter| adapter.get("id"));
            let neutral = ids.map(|id| json!({"id": id, "scale": 0.0})).collect();
            settings.push(OwnSetting {
                name: "lora".to_owned(),
                value: json!(adapters.len()),
                neutral,
                is_native: false,
            });
        }
        settings
    }

    fn own_stop_words(&self) -> Result<Option<OwnSetting>, Failure> {
        // The server names them only together with an answer.
        let mut body = json!({"prompt": " ", "n_predict": 0, "temperature": 0, "stream": false});
        if let (Some(model), Some(body)) = (self.model, body.as_object_mut()) {
            body.insert("model".into(), json!(model));
        }
        let answer = self.post(&Request { uses_model: true, ..Request::post("/completion", body) })?.ok();
        let words =
            answer.as_ref().and_then(|answer| answer.pointer("/generation_settings/stop")?.as_array());
        let words: Vec<_> =
            words.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        Ok(OwnSetting::stop(&words, false))
    }

    fn quantization(&self) -> Option<&str> {
        let kind = self.text_prop("model_ftype")?;
        Some(kind.trim_start_matches("(guessed)").trim())
    }

    fn parameters(&self) -> Option<u64> {
        self.parameters
    }

    fn residency(&self) -> Result<Residency, &'static str> {
        Err("llama-server does not report where the model is")
    }

    fn unloads_at_once(&self) -> Option<bool> {
        None
    }

    fn is_busy(&self) -> Result<bool, Failure> {
        if self.props.get("endpoint_slots").and_then(Value::as_bool) == Some(false) {
            return Ok(false);
        }
        let path = self.model.map_or_else(
            || "/slots".to_owned(),
            |model| format!("/slots?model={}&autoload=false", encode_query(model)),
        );
        let reply = self.api.send(&Request::get(path))?;
        let slots = if reply.is_success() { reply.json() } else { None };
        Ok(slots.as_ref().and_then(Value::as_array).is_some_and(|slots| {
            slots.iter().any(|slot| slot.get("is_processing").and_then(Value::as_bool) == Some(true))
        }))
    }

    fn template(&self, with_tools: bool) -> Option<&str> {
        let for_tools = if with_tools { self.text_prop("chat_template_tool_use") } else { None };
        for_tools.or_else(|| self.text_prop("chat_template"))
    }

    fn fix(&self, remedy: &Remedy) -> Fix {
        let option = |summary: String, command: String| Fix {
            kind: FixKind::Option,
            summary,
            command: Some(command),
            needs_restart: true,
            tried: false,
        };
        match *remedy {
            Remedy::EnableTemplates => {
                option("Start the server with chat templates switched on.".into(), "--jinja".into())
            }
            Remedy::UseToolTemplate => Fix {
                kind: FixKind::Template,
                summary: "If the original model supports tools, use its own chat template: start the server without \
                          --chat-template-file, or give it the template from the model's page with these options. \
                          Otherwise choose a model built for tools."
                    .into(),
                command: Some("--jinja --chat-template-file <file>".into()),
                needs_restart: true,
                tried: false,
            },
            Remedy::CorrectTemplate => Fix {
                kind: FixKind::Template,
                summary: "Correct the chat template, or use the one published with the original model, and load it \
                          when the server starts."
                    .into(),
                command: Some("--jinja --chat-template-file <file>".into()),
                needs_restart: true,
                tried: false,
            },
            Remedy::UseCorrectedTemplate => Fix {
                kind: FixKind::Template,
                summary: "Start the server with the corrected template.".into(),
                command: Some("--jinja --chat-template-file <file>".into()),
                needs_restart: true,
                tried: false,
            },
            Remedy::ReadServerError => Fix {
                kind: FixKind::Unknown,
                summary: "The server's error message says what it could not accept.".into(),
                command: None,
                needs_restart: false,
                tried: false,
            },
            Remedy::CorrectToolDefinitions => Fix {
                kind: FixKind::Request,
                summary: "Correct the tool definitions that the app sends. The server's log says what it could not \
                          accept."
                    .into(),
                command: None,
                needs_restart: false,
                tried: false,
            },
            Remedy::MatchTemplate => Fix {
                kind: FixKind::Template,
                summary: "Start the server without --chat-template, --chat-template-file and --special. If the marks still \
                          appear, use the template from the model's page, or download a newer file of the model."
                    .into(),
                command: Some("--jinja --chat-template-file <file>".into()),
                needs_restart: true,
                tried: false,
            },
            Remedy::RecogniseToolCalls => Fix {
                kind: FixKind::Template,
                summary: "Remove --skip-chat-parsing if the server was started with it. If it was not, use the chat \
                          template from the model's page. If the server already does, this model does not write tool \
                          calls the way its template asks for: choose another one."
                    .into(),
                command: Some("--jinja --chat-template-file <file>".into()),
                needs_restart: true,
                tried: false,
            },
            Remedy::RaiseContext { needed, context } => raise_context(needed, &context),
            Remedy::RemoveSplit { needed } => option(
                "Start the server with one slot that holds the whole context. It then answers one request at a time; to \
                 answer several, replace -np 1 with --kv-unified."
                    .into(),
                format!("-np 1 -c {}", round_up(needed)),
            ),
            Remedy::EnablePromptCache => Fix {
                kind: FixKind::Unknown,
                summary: "Remove --no-cache-prompt and --ctx-checkpoints 0 if the server was started with one of \
                          them. If it was not, the cause is unknown; some model types cannot reuse a prompt."
                    .into(),
                command: None,
                needs_restart: true,
                tried: false,
            },
            Remedy::FitOnGpu | Remedy::EnableGpu => Fix {
                kind: FixKind::Unknown,
                summary: "Check how many layers the server places on the GPU with -ngl.".into(),
                command: None,
                needs_restart: true,
                tried: false,
            },
            Remedy::RestoreModel => Fix {
                kind: FixKind::Option,
                summary: "Start the server without the options that change how the model works: -ctk and -ctv with a \
                          value below q8_0, --rope-scaling, --rope-scale, --rope-freq-* and --yarn-*. If that does not help, \
                          compare the SHA-256 of the file with the one of the publisher, or download the model again."
                    .into(),
                command: None,
                needs_restart: true,
                tried: false,
            },
            Remedy::KeepLoaded => Fix {
                kind: FixKind::Unknown,
                summary: "Remove --sleep-idle-seconds if the server was started with it.".into(),
                command: None,
                needs_restart: true,
                tried: false,
            },
        }
    }
}

fn raise_context(needed: u64, context: &Context) -> Fix {
    if let Some(trained) = context.trained.filter(|trained| *trained < needed) {
        return Fix::longer_context_model(trained);
    }
    let mut summary = "Start the server with a larger context. This uses more memory.".to_owned();
    let mut command = format!("-c {}", round_up(needed));
    if context.slots > 1 {
        // Some servers divide the context between the slots, and with one slot there is nothing to divide.
        command += " -np 1";
        summary += &format!(
            " The server has {} slots, and may divide its context between them. If you need several conversations at \
             a time, leave out -np 1 and multiply the value by their number.",
            context.slots
        );
    }
    Fix { kind: FixKind::Option, summary, command: Some(command), needs_restart: true, tried: false }
}

fn round_up(tokens: u64) -> u64 {
    tokens.checked_next_multiple_of(CONTEXT_STEP).unwrap_or(tokens)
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
    use super::{Context, Overflow, encode_query, raise_context};
    use crate::report::FixKind;

    const CONTEXT: Context =
        Context { per_slot: 2048, slots: 1, trained: Some(32768), overflow: Overflow::Refuses };

    #[test]
    fn rounds_up_and_mentions_slots() {
        let fix = raise_context(8000, &CONTEXT);
        assert_eq!(fix.command.as_deref(), Some("-c 8192"));
        assert!(!fix.summary.contains("slots"));
        assert!(raise_context(8000, &Context { slots: 3, ..CONTEXT }).summary.contains("slots"));
    }

    #[test]
    fn does_not_suggest_more_than_the_model_supports() {
        let fix = raise_context(65536, &CONTEXT);
        assert_eq!(fix.kind, FixKind::Model);
        assert_eq!(fix.command, None);
    }

    #[test]
    fn encodes_model_names() {
        assert_eq!(encode_query("org/model:Q4_K_M&x=é"), "org%2Fmodel%3AQ4_K_M%26x%3D%C3%A9");
    }
}
