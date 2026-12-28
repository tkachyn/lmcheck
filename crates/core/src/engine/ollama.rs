use std::time::Duration;

use serde_json::{Map, Value, json};

use super::api::{Api, parse};
use super::{
    Answer, Chat, Context, Engine, Generated, ModelReply, Overflow, OwnSetting, PromptUse, RefusalReason,
    Remedy, Residency, Writing,
};
use crate::http::{Failure, Request, Transport};
use crate::options::Options;
use crate::report::{EngineInfo, ErrorCode, Fix, FixKind};
use crate::session::text_of;
use crate::text::clean;
use crate::why::size::size_in_name;

/// Settings that every request can replace, and the values with which they do nothing or that the program uses by itself.
const USUAL_SETTINGS: [(&str, f64); 9] = [
    ("temperature", 0.8),
    ("top_k", 40.0),
    ("top_p", 0.9),
    ("min_p", 0.0),
    ("typical_p", 1.0),
    ("repeat_penalty", 1.0),
    ("presence_penalty", 0.0),
    ("frequency_penalty", 0.0),
    ("mirostat", 0.0),
];

/// Characters for the names of models in an error, which leaves room for the rest of the message. A name that is cut
/// off would be of no use.
const MAX_NAMES: usize = 150;

pub(super) struct Ollama<'a> {
    api: Api<'a>,
    model: &'a str,
    version: Option<String>,
    /// The longest context the model was trained for.
    trained_context: Option<u64>,
    parameters: Option<u64>,
    /// The context that the Modelfile sets. It has priority over the setting of the server.
    configured_context: Option<u64>,
    own_settings: Vec<OwnSetting>,
    own_stop_words: Option<OwnSetting>,
    own_rules: Option<String>,
    supports_tools: bool,
    quantization: Option<String>,
    /// In the language of Go templates.
    template: Option<String>,
    /// Identifies the file with the weights.
    weights: Option<String>,
    state: State,
    /// Whether the server returns the prompt it builds instead of generating text.
    shows_prompt: bool,
    /// Whether the run has time for loading the model.
    may_load: bool,
}

/// Where the model is.
enum State {
    /// Rendering a prompt would load the model, which only a deep run may do.
    NotLoaded,
    /// The server had unloaded the model again right after it was asked to load it.
    Unloaded,
    Loaded(Loaded),
}

struct Loaded {
    context: Option<u64>,
    /// Whether the server runs this model with the settings of another one that is made from the same file.
    for_another_model: bool,
    residency: Option<Residency>,
}

impl Loaded {
    fn from_entry(entry: &Value, for_another_model: bool) -> Self {
        let number = |key: &str| entry.get(key).and_then(Value::as_u64);
        let residency = match (number("size"), number("size_vram")) {
            (Some(total), Some(on_gpu)) if total > 0 => Some(Residency { total, on_gpu }),
            _ => None,
        };
        let context = number("context_length").filter(|tokens| *tokens > 0);
        Self { context, for_another_model, residency }
    }
}

impl<'a> Ollama<'a> {
    pub(super) fn connect(transport: &'a dyn Transport, options: &'a Options) -> Result<Self, Failure> {
        let api = Api { transport, unavailable: "the server is busy" };
        let Some(model) = options.model.as_deref() else {
            return Err(Failure::new(
                ErrorCode::ModelRequired,
                format!("Ollama needs the name of a model, given with --model; {}", known_models(&api)),
            ));
        };
        if is_cloud_model(model) {
            return Err(runs_elsewhere());
        }
        let version = api.get("/api/version")?;
        let details = show(&api, model)?;
        let mut engine = Self {
            api,
            model,
            version: version.get("version").and_then(Value::as_str).map(str::to_owned),
            trained_context: trained_context(&details),
            parameters: details.pointer("/model_info/general.parameter_count").and_then(Value::as_u64),
            configured_context: configured_context(&details),
            own_settings: OwnSetting::unusual(&USUAL_SETTINGS, true, |name| {
                serde_json::from_str(parameter(&details, name)?).ok()
            }),
            own_stop_words: OwnSetting::stop(&stop_words(&details), true),
            own_rules: details.get("system").and_then(Value::as_str).map(str::to_owned),
            supports_tools: details
                .get("capabilities")
                .and_then(Value::as_array)
                // Versions without this list decide when a request arrives.
                .is_none_or(|list| list.iter().any(|capability| capability == "tools")),
            quantization: details
                .pointer("/details/quantization_level")
                .and_then(Value::as_str)
                .map(str::to_owned),
            template: details.get("template").and_then(Value::as_str).map(str::to_owned),
            weights: weights(&details).map(str::to_owned),
            state: State::NotLoaded,
            shows_prompt: true,
            may_load: options.deep,
        };
        engine.state = engine.find_loaded()?;
        let is_ready = matches!(&engine.state, State::Loaded(loaded) if !loaded.for_another_model);
        if options.deep && !is_ready {
            engine.load()?;
            engine.state = match engine.find_loaded()? {
                State::NotLoaded => State::Unloaded,
                // The server has just accepted the other model for this one, so the settings are the same.
                State::Loaded(loaded) => State::Loaded(Loaded { for_another_model: false, ..loaded }),
                state @ State::Unloaded => state,
            };
        }
        if let State::Loaded(loaded) = &engine.state {
            // Versions that do not report the context do not show prompts either. Asking one could load the model again.
            engine.shows_prompt = loaded.context.is_some() && engine.try_to_render()?;
        }
        Ok(engine)
    }

    fn find_loaded(&self) -> Result<State, Failure> {
        let list = self.api.get("/api/ps")?;
        let models = list.get("models").and_then(Value::as_array).into_iter().flatten();
        let models: Vec<_> = models
            .filter_map(|entry| Some((entry.get("name").or_else(|| entry.get("model"))?.as_str()?, entry)))
            .collect();
        if let Some((_, entry)) = models.iter().find(|(name, _)| is_same_model(name, self.model)) {
            return Ok(State::Loaded(Loaded::from_entry(entry, false)));
        }
        for (name, entry) in models {
            if self.shares_weights(name)? {
                return Ok(State::Loaded(Loaded::from_entry(entry, true)));
            }
        }
        Ok(State::NotLoaded)
    }

    /// Models made from the same file run as one, and the server lists only the name that was used first.
    fn shares_weights(&self, other: &str) -> Result<bool, Failure> {
        let Some(own) = &self.weights else { return Ok(false) };
        let reply = self.api.send(&show_request(other))?;
        Ok(reply.is_success() && weights(&parse(&reply)?) == Some(own))
    }

    /// Asks the server to load the model without generating anything.
    fn load(&self) -> Result<(), Failure> {
        let body = json!({"model": self.model, "messages": [], "stream": false});
        let answer = self.post(body, true).map_err(|failure| match failure.code {
            ErrorCode::Timeout => Failure::new(
                ErrorCode::NotReady,
                "the model did not load in time; load it first, for example with `ollama run`",
            ),
            _ => failure,
        })?;
        match answer {
            Ok(_) => Ok(()),
            Err(refusal) => {
                let reason = match refusal.message.as_str() {
                    "" => format!("status {}", refusal.status),
                    message => message.to_owned(),
                };
                let message = format!("the server could not load the model: {reason}");
                Err(Failure::new(ErrorCode::ModelNotAvailable, message))
            }
        }
    }

    /// Versions that do not know how to show a prompt generate a reply instead, which is kept to one token.
    fn try_to_render(&self) -> Result<bool, Failure> {
        let chat = Chat { messages: vec![json!({"role": "user", "content": "Hello"})], ..Chat::default() };
        Ok(match self.post(self.render_body(&chat), false)? {
            Ok(value) => rendered_prompt(&value).is_some(),
            // Whatever is wrong is for the checks to find out.
            Err(_) => true,
        })
    }

    fn post(&self, body: Value, uses_model: bool) -> Result<Answer<Value>, Failure> {
        self.post_to("/api/chat", body, uses_model)
    }

    fn post_to(&self, path: &str, body: Value, uses_model: bool) -> Result<Answer<Value>, Failure> {
        self.api.post(
            &Request { uses_model, ..Request::post(path, body) },
            |body| body.get("error")?.as_str(),
            |message| {
                if message.contains("does not support tools") {
                    RefusalReason::ToolsUnsupported
                } else {
                    RefusalReason::Other
                }
            },
        )
    }

    fn chat_body(&self, chat: &Chat, max_tokens: u32) -> Map<String, Value> {
        let mut options = chat.extra.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
        // The server loads the model again when a request asks for another context than the one in use.
        if let Some(context) = chat.context {
            options.insert("num_ctx".into(), json!(context));
        } else if let State::Loaded(Loaded { context: Some(context), .. }) = self.state {
            options.entry("num_ctx").or_insert(json!(context));
        }
        options.insert("num_predict".into(), json!(max_tokens));
        options.insert("temperature".into(), json!(0));
        let mut body = Map::new();
        body.insert("model".into(), json!(self.model));
        body.insert("messages".into(), chat.messages.iter().map(native_message).collect());
        if !chat.tools.is_empty() {
            body.insert("tools".into(), Value::Array(chat.tools.clone()));
        }
        if let Some(think) = chat.extra.get("think") {
            body.insert("think".into(), think.clone());
        }
        body.insert("stream".into(), json!(false));
        body.insert("options".into(), Value::Object(options));
        body
    }

    /// Sends a prompt as it is.
    fn go_on(&self, prompt: &str, settings: &Writing) -> Result<Answer<Value>, Failure> {
        let mut body = json!({
            "model": self.model, "prompt": prompt, "raw": true, "stream": false,
            "options": {"seed": settings.seed, "temperature": settings.temperature,
                        "num_predict": settings.max_tokens},
        });
        // With another context, the server would load the model again.
        if let State::Loaded(Loaded { context: Some(context), .. }) = self.state
            && let Some(options) = body.get_mut("options").and_then(Value::as_object_mut)
        {
            options.insert("num_ctx".into(), json!(context));
        }
        if let (true, Some(Value::Object(options))) = (settings.is_neutral, body.get_mut("options")) {
            options.extend(Writing::usual());
        }
        self.post_to("/api/generate", body, true)
    }

    fn render_body(&self, chat: &Chat) -> Value {
        let mut body = self.chat_body(chat, 1);
        body.insert("_debug_render_only".into(), json!(true));
        Value::Object(body)
    }
}

impl Engine for Ollama<'_> {
    fn info(&self) -> EngineInfo {
        EngineInfo {
            name: "ollama".to_owned(),
            version: self.version.as_deref().map(|version| clean(version, 100)),
        }
    }

    fn model(&self) -> Option<String> {
        Some(clean(self.model, 200))
    }

    fn cannot_render(&self, chat: &Chat) -> Option<&'static str> {
        // A request with tools is refused before the model is loaded.
        let is_refused_at_once = !chat.tools.is_empty() && !self.supports_tools;
        match self.state {
            _ if is_refused_at_once => None,
            State::NotLoaded => Some("the model is not loaded; needs --deep to load it"),
            State::Unloaded => Some("the server unloads the model after every request"),
            State::Loaded(_) if !self.shows_prompt => {
                Some("this version of Ollama does not show the prompt it builds")
            }
            State::Loaded(_) => None,
        }
    }

    fn has_optional_generation_prompt(&self) -> bool {
        false
    }

    fn render(&self, chat: &Chat) -> Result<Answer<String>, Failure> {
        // With another context than the last request, the server loads the model again, which can take long.
        Ok(match self.post(self.render_body(chat), self.may_load)? {
            Err(refusal) => Err(refusal),
            Ok(value) => Ok(rendered_prompt(&value)
                .ok_or_else(|| Failure::bad_reply("the server did not return the prompt it built"))?
                .to_owned()),
        })
    }

    fn generate(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<Generated>, Failure> {
        let answer = self.post(Value::Object(self.chat_body(chat, max_tokens)), true)?;
        Ok(answer.map(|value| {
            let number = |key: &str| value.get(key).and_then(Value::as_u64);
            let prompt = number("prompt_eval_count").zip(number("prompt_eval_cached_count"));
            Generated {
                prompt: prompt
                    .map(|(total, reused)| PromptUse { reused, read: total.saturating_sub(reused) }),
                load: number("load_duration").map(Duration::from_nanos),
            }
        }))
    }

    fn ask(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<ModelReply>, Failure> {
        let answer = self.post(Value::Object(self.chat_body(chat, max_tokens)), true)?;
        Ok(answer.map(|value| ModelReply {
            text: value.pointer("/message/content").and_then(Value::as_str).unwrap_or_default().to_owned(),
            calls_tool: value.pointer("/message/tool_calls/0").is_some(),
            is_cut_off: value.get("done_reason").is_some_and(|reason| reason == "length"),
        }))
    }

    fn write(&self, prompt: &str, settings: &Writing) -> Result<Answer<String>, Failure> {
        let answer = self.go_on(prompt, settings)?;
        Ok(answer.map(|value| value.get("response").and_then(Value::as_str).unwrap_or_default().to_owned()))
    }

    fn count(&self, prompt: &str) -> Result<Option<u64>, Failure> {
        let answer =
            self.go_on(prompt, &Writing { seed: 1, temperature: 0.0, max_tokens: 1, is_neutral: false })?;
        Ok(answer.ok().and_then(|value| value.get("prompt_eval_count")?.as_u64()))
    }

    fn context(&self) -> Result<Context, &'static str> {
        let State::Loaded(loaded) = &self.state else { return Err("the model is not loaded") };
        let per_slot = if loaded.for_another_model {
            self.configured_context.ok_or("only another model made from the same file is loaded")?
        } else {
            loaded.context.ok_or("the server does not report its context")?
        };
        Ok(Context { per_slot, slots: 1, trained: self.trained_context, overflow: Overflow::DropsOldest })
    }

    fn own_rules(&self) -> Option<&str> {
        self.own_rules.as_deref()
    }

    fn own_settings(&self) -> Vec<OwnSetting> {
        self.own_settings.clone()
    }

    fn own_stop_words(&self) -> Result<Option<OwnSetting>, Failure> {
        Ok(self.own_stop_words.clone())
    }

    fn larger_model(&self) -> Result<Option<String>, Failure> {
        let reply = self.api.send(&Request::get("/api/tags"))?;
        let list = if reply.is_success() { reply.json() } else { None };
        Ok(list.and_then(|list| next_larger(&list, self.model)))
    }

    fn quantization(&self) -> Option<&str> {
        self.quantization.as_deref()
    }

    fn parameters(&self) -> Option<u64> {
        self.parameters
    }

    fn residency(&self) -> Result<Residency, &'static str> {
        match &self.state {
            State::Loaded(loaded) => loaded.residency.ok_or("the server does not report where the model is"),
            State::NotLoaded | State::Unloaded => Err("the model is not loaded"),
        }
    }

    fn unloads_at_once(&self) -> Option<bool> {
        Some(matches!(self.state, State::Unloaded))
    }

    fn is_busy(&self) -> Result<bool, Failure> {
        // The server does not say.
        Ok(false)
    }

    fn template(&self, _: bool) -> Option<&str> {
        // It is written in another language, and a changed one needs a new model.
        None
    }

    fn own_template(&self, _: bool) -> Option<&str> {
        self.template.as_deref()
    }

    fn fix(&self, remedy: &Remedy) -> Fix {
        let fix = |kind, summary: &str, command: Option<String>| Fix {
            kind,
            summary: summary.to_owned(),
            command,
            needs_restart: false,
            tried: false,
        };
        match *remedy {
            Remedy::EnableTemplates | Remedy::UseToolTemplate => fix(
                FixKind::Model,
                "Choose a model that Ollama lists with tool support. If the original model supports tools, download it \
                 again, or create it with a template that contains them.",
                None,
            ),
            Remedy::CorrectTemplate => fix(
                FixKind::Template,
                "Download the model again, or correct the TEMPLATE in its Modelfile and create it again. Ollama can \
                 prefer the template inside the model file over the one in the Modelfile.",
                Some("ollama create <name> -f <Modelfile>".into()),
            ),
            Remedy::UseCorrectedTemplate => fix(
                FixKind::Template,
                "Create a model with the corrected template, and choose that one in your app.",
                Some(format!("ollama create {}-fixed -f <Modelfile>", self.model)),
            ),
            Remedy::MatchTemplate => fix(
                FixKind::Template,
                "Download the model from the Ollama library. If it is your own, create it again with the TEMPLATE from \
                 the model's page.",
                Some("ollama create <name> -f <Modelfile>".into()),
            ),
            Remedy::RecogniseToolCalls => fix(
                FixKind::Model,
                "Download the model again to get its current template. If that does not help, this model does not write \
                 tool calls the way its template asks for: choose another one.",
                None,
            ),
            Remedy::ReadServerError => {
                fix(FixKind::Unknown, "The server's error message says what it could not accept.", None)
            }
            Remedy::CorrectToolDefinitions => fix(
                FixKind::Request,
                "Correct the tool definitions that the app sends. The server's log says what it could not accept.",
                None,
            ),
            Remedy::RaiseContext { needed, context } => {
                if let Some(trained) = context.trained.filter(|trained| *trained < needed) {
                    return Fix::longer_context_model(trained);
                }
                if self.configured_context.is_some_and(|configured| configured >= needed) {
                    return fix(
                        FixKind::Request,
                        "The model's own setting is large enough, but the app that loaded the model asked for less. \
                         Have that app send a larger num_ctx, or none.",
                        Some(format!("\"num_ctx\": {needed}")),
                    );
                }
                if self.configured_context.is_some() {
                    return fix(
                        FixKind::Option,
                        "The model's Modelfile sets its context. Change this line in the Modelfile and create the model \
                         again, or have the app send num_ctx with every request. This uses more memory.",
                        Some(format!("PARAMETER num_ctx {needed}")),
                    );
                }
                Fix {
                    kind: FixKind::Option,
                    summary: "Raise the context length in the settings of the Ollama app, or quit Ollama and start it \
                              with this environment variable. If the app sends num_ctx, raise it there, because it has \
                              priority. This uses more memory."
                        .into(),
                    command: Some(format!("OLLAMA_CONTEXT_LENGTH={needed}")),
                    needs_restart: true,
                    tried: false,
                }
            }
            Remedy::RemoveSplit { needed } => Fix {
                kind: FixKind::Option,
                summary: "Start the server with a larger context.".into(),
                command: Some(format!("OLLAMA_CONTEXT_LENGTH={needed}")),
                needs_restart: true,
                tried: false,
            },
            Remedy::EnablePromptCache => fix(
                FixKind::Unknown,
                "The cause is unknown. Another app may use the same model at the same time, and some model types cannot \
                 reuse a prompt.",
                None,
            ),
            Remedy::FitOnGpu => fix(
                FixKind::Model,
                "Choose a smaller model or a more compressed version, use a shorter context, or close other programs \
                 that use graphics memory.",
                None,
            ),
            Remedy::EnableGpu => fix(
                FixKind::Unknown,
                "If this computer has a supported graphics card, update its driver and look for the reason in Ollama's \
                 log.",
                None,
            ),
            Remedy::RestoreModel => fix(
                FixKind::Option,
                "Let the server keep what the model has read in full. If that does not help, download the model again.",
                Some("OLLAMA_KV_CACHE_TYPE=f16".into()),
            ),
            Remedy::KeepLoaded => Fix {
                kind: FixKind::Option,
                summary:
                    "Let the server keep the model loaded, and do not send keep_alive 0. If several apps use \
                          Ollama, have them ask for the same context length."
                        .into(),
                command: Some("OLLAMA_KEEP_ALIVE=5m".into()),
                needs_restart: true,
                tried: false,
            },
        }
    }
}

fn is_cloud_model(name: &str) -> bool {
    let last = name.rsplit('/').next().unwrap_or(name);
    last.split_once(':').is_some_and(|(_, tag)| tag == "cloud" || tag.ends_with("-cloud"))
}

fn runs_elsewhere() -> Failure {
    Failure::new(ErrorCode::ModelNotAvailable, "the model runs in the cloud, not on this server")
}

/// Tells which models the server has, for an error about the choice of one.
fn known_models(api: &Api) -> String {
    let unknown = || "`ollama list` shows the names".to_owned();
    let Ok(list) = api.get("/api/tags") else { return unknown() };
    let Some(models) = list.get("models").and_then(Value::as_array) else { return unknown() };
    if models.is_empty() {
        return "it has none yet, and `ollama pull` downloads one".to_owned();
    }
    let names: Vec<_> = models
        .iter()
        .filter_map(|model| model.get("name")?.as_str())
        .filter(|name| !is_cloud_model(name))
        .collect();
    let mut length = 0;
    let shown: Vec<_> = names
        .iter()
        .map(|name| clean(name, usize::MAX))
        .take_while(|name| {
            length += name.chars().count() + 2;
            length <= MAX_NAMES
        })
        .collect();
    match (shown.len(), names.len() - shown.len()) {
        (0, _) => unknown(),
        (_, 0) => format!("it has {}", shown.join(", ")),
        (_, hidden) => format!("it has {} and {hidden} more", shown.join(", ")),
    }
}

/// Files that are much larger than the one in use may not fit into the memory.
const MOST_TIMES_LARGER: u64 = 4;

/// The smallest model in Ollama's list that is clearly larger than this one.
fn next_larger(list: &Value, model: &str) -> Option<String> {
    let models = list.get("models")?.as_array()?.iter();
    let models = models.filter_map(|model| {
        let parameters = model.pointer("/details/parameter_size").and_then(Value::as_str);
        Some((model.get("name")?.as_str()?, model.get("size")?.as_u64()?, parameters.and_then(size_in_name)))
    });
    let models: Vec<_> = models.filter(|(name, ..)| !is_cloud_model(name)).collect();
    let is_this = |name: &str| name == model || name.strip_suffix(":latest") == Some(model);
    let (_, size, parameters) = models.iter().find(|(name, ..)| is_this(name))?;
    let is_larger = |other: u64, size: u64| other > size + size / 2;
    let others = models.iter().filter(|(_, other_size, other_parameters)| {
        // The same model with more precise numbers has a larger file, but knows nothing more.
        let has_more = parameters.zip(*other_parameters).is_none_or(|(this, other)| is_larger(other, this));
        has_more && is_larger(*other_size, *size) && *other_size <= size * MOST_TIMES_LARGER
    });
    others.min_by_key(|(_, size, _)| *size).map(|(name, ..)| (*name).to_owned())
}

fn show_request(model: &str) -> Request {
    Request::post("/api/show", json!({"model": model}))
}

fn show(api: &Api, model: &str) -> Result<Value, Failure> {
    let reply = api.send(&show_request(model))?;
    if reply.status == 404 {
        return Err(Failure::new(
            ErrorCode::ModelNotAvailable,
            format!("Ollama has no model named {}; {}", clean(model, 80), known_models(api)),
        ));
    }
    if !reply.is_success() {
        return Err(Failure::new(
            ErrorCode::ModelNotAvailable,
            format!("Ollama could not describe the model (status {})", reply.status),
        ));
    }
    let details = parse(&reply)?;
    let is_remote = ["remote_host", "remote_model"]
        .iter()
        .any(|key| details.get(key).and_then(Value::as_str).is_some_and(|text| !text.is_empty()));
    if is_remote { Err(runs_elsewhere()) } else { Ok(details) }
}

/// The line of the Modelfile that names the file with the weights.
fn weights(details: &Value) -> Option<&str> {
    let modelfile = details.get("modelfile")?.as_str()?;
    modelfile.lines().find(|line| line.starts_with("FROM ") && line.contains("sha256-"))
}

fn trained_context(details: &Value) -> Option<u64> {
    let info = details.get("model_info")?;
    let architecture = info.get("general.architecture")?.as_str()?;
    info.get(format!("{architecture}.context_length"))?.as_u64().filter(|tokens| *tokens > 0)
}

fn stop_words(details: &Value) -> Vec<String> {
    let lines = details.get("parameters").and_then(Value::as_str).unwrap_or_default().lines();
    let words = lines.filter_map(|line| line.strip_prefix("stop ").map(str::trim));
    words.map(|word| serde_json::from_str(word).unwrap_or_else(|_| word.to_owned())).collect()
}

fn configured_context(details: &Value) -> Option<u64> {
    parameter(details, "num_ctx")?.parse().ok()
}

/// A setting in the Modelfile.
fn parameter<'a>(details: &'a Value, name: &str) -> Option<&'a str> {
    let lines = details.get("parameters")?.as_str()?.lines();
    let mut settings = lines.filter_map(|line| line.trim().split_once(char::is_whitespace));
    settings.find(|(key, _)| *key == name).map(|(_, value)| value.trim())
}

fn rendered_prompt(value: &Value) -> Option<&str> {
    value.pointer("/_debug_info/rendered_template")?.as_str()
}

/// Ollama fills in the parts of a name that are left out.
fn is_same_model(listed: &str, asked: &str) -> bool {
    fn full(name: &str) -> String {
        let name = name.to_lowercase();
        let name = name.strip_prefix("registry.ollama.ai/").unwrap_or(&name);
        let name = name.strip_prefix("library/").unwrap_or(name);
        let has_tag = name.rsplit('/').next().is_some_and(|last| last.contains(':'));
        if has_tag { name.to_owned() } else { format!("{name}:latest") }
    }
    full(listed) == full(asked)
}

/// Converts a message from the common form to the one of Ollama's own API.
pub(crate) fn native_message(message: &Value) -> Value {
    let mut message = message.clone();
    for call in message.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(arguments) = call.pointer_mut("/function/arguments")
            && let Some(parsed) = arguments.as_str().and_then(|text| serde_json::from_str(text).ok())
        {
            *arguments = parsed;
        }
    }
    if message.get("content").is_some_and(Value::is_array) {
        let images = images_of(&message);
        let text = text_of(&message).unwrap_or_default();
        if let Some(fields) = message.as_object_mut() {
            fields.insert("content".into(), json!(text));
            if !images.is_empty() {
                fields.insert("images".into(), Value::Array(images));
            }
        }
    }
    if let Some(fields) = message.as_object_mut()
        && fields.get("role").is_some_and(|role| role == "tool")
        && let Some(name) = fields.remove("name")
    {
        fields.insert("tool_name".into(), name);
    }
    message
}

/// The images of a message in the form of the chat completions API, without the start that names their format.
fn images_of(message: &Value) -> Vec<Value> {
    let pieces = message.get("content").and_then(Value::as_array).into_iter().flatten();
    let addresses = pieces.filter_map(|piece| piece.pointer("/image_url/url")?.as_str());
    addresses.filter_map(|address| Some(json!(address.split_once(";base64,")?.1))).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        OwnSetting, configured_context, is_cloud_model, is_same_model, native_message, next_larger,
        stop_words,
    };

    #[test]
    fn a_larger_file_is_not_always_a_larger_model() {
        let model = |name: &str, size: u64, parameters: &str| json!({"name": name, "size": size, "details": {"parameter_size": parameters}});
        let fp16 = model("qwen3:4b-fp16", 8_000, "4.0B");
        let list = json!({"models": [model("qwen3:4b", 2_500, "4.0B"), fp16.clone(), model("qwen3:14b", 9_300, "14.8B")]});
        assert_eq!(next_larger(&list, "qwen3:4b").as_deref(), Some("qwen3:14b"));
        assert_eq!(
            next_larger(&json!({"models": [model("qwen3:4b", 2_500, "4.0B"), fp16]}), "qwen3:4b"),
            None
        );
        // Older versions do not say how many parameters there are.
        let old = json!({"models": [{"name": "small", "size": 2}, {"name": "large", "size": 5}]});
        assert_eq!(next_larger(&old, "small").as_deref(), Some("large"));
    }

    #[test]
    fn recognises_a_model_by_its_short_name() {
        assert!(is_same_model("qwen3:latest", "qwen3"));
        assert!(is_same_model("qwen3:4b", "registry.ollama.ai/library/qwen3:4b"));
        assert!(is_same_model("hf.co/Org/Model:Q4_K_M", "hf.co/org/model:q4_k_m"));
        assert!(is_same_model("host:5000/model:latest", "host:5000/model"));
        assert!(!is_same_model("qwen3:4b", "qwen3"));
        assert!(!is_same_model("me/qwen3:latest", "qwen3"));
    }

    #[test]
    fn recognises_cloud_models_by_their_tag() {
        assert!(is_cloud_model("qwen3:cloud") && is_cloud_model("me/gpt-oss:120b-cloud"));
        assert!(!is_cloud_model("my-cloud") && !is_cloud_model("localhost:5000/me/foo-cloud"));
    }

    #[test]
    fn reads_the_context_of_the_modelfile() {
        let details = json!({"parameters": "stop                           \"<|im_end|>\"\nnum_ctx                        4096"});
        assert_eq!(configured_context(&details), Some(4096));
        assert_eq!(configured_context(&json!({"parameters": "num_ctxs 1"})), None);
        assert_eq!(configured_context(&json!({})), None);
    }

    #[test]
    fn finds_stop_words_that_no_template_needs() {
        let details = json!({"parameters": "stop      \"<|im_end|>\"\nstop      \"###\"\ntop_k   40"});
        assert_eq!(stop_words(&details), ["<|im_end|>", "###"]);
        let setting = OwnSetting::stop(&stop_words(&details), true).unwrap();
        assert_eq!((setting.value, setting.neutral), (json!(["###"]), json!(["<|im_end|>"])));
        assert!(OwnSetting::stop(&["<|im_end|>".to_owned(), "[/INST]".to_owned()], true).is_none());
    }

    #[test]
    fn converts_tool_messages() {
        let call = json!({"role": "assistant", "tool_calls": [{"function": {"name": "f", "arguments": "{\"a\":1}"}}]});
        assert_eq!(native_message(&call)["tool_calls"][0]["function"]["arguments"], json!({"a": 1}));
        let result = json!({"role": "tool", "name": "f", "content": "x"});
        assert_eq!(native_message(&result), json!({"role": "tool", "tool_name": "f", "content": "x"}));
    }
}
