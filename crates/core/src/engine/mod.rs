//! What the checks need from an engine, independent of its API.

mod api;
mod compatible;
mod detect;
mod llama_server;
mod ollama;

use std::time::Duration;

use serde_json::{Map, Value, json};

pub(crate) use detect::{detect, detect_any};
pub(crate) use ollama::native_message;

use crate::http::Failure;
use crate::report::{EngineInfo, Fix};

/// Which engine to expect at the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineChoice {
    /// Find out from the server's replies.
    #[default]
    Auto,
    LlamaServer,
    Ollama,
}

/// A setting that the person who runs the server has changed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OwnSetting {
    pub name: String,
    pub value: Value,
    /// What a request can send so that it has no effect.
    pub neutral: Value,
    /// Whether only the engine's own API takes it.
    pub is_native: bool,
}

/// One engine with one selected model.
pub(crate) trait Engine {
    fn info(&self) -> EngineInfo;

    fn model(&self) -> Option<String>;

    /// Why the prompt for this request cannot be rendered right now, if that is the case.
    fn cannot_render(&self, chat: &Chat) -> Option<&'static str>;

    /// Whether [`Chat::add_generation_prompt`] has an effect.
    fn has_optional_generation_prompt(&self) -> bool;

    /// Builds the prompt for a chat request without generating text.
    fn render(&self, chat: &Chat) -> Result<Answer<String>, Failure>;

    /// Generates a few tokens and reports what the server had to do for them.
    fn generate(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<Generated>, Failure>;

    /// Lets the model answer and returns what an app would get.
    fn ask(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<ModelReply>, Failure>;

    /// Lets the model continue a prompt and returns everything it writes, also the marks that the server would read as
    /// a tool call or as reasoning. `settings` go to the server as they are.
    fn write(&self, prompt: &str, settings: &Writing) -> Result<Answer<String>, Failure>;

    /// Lets the server read a prompt, and tells how much of it was the same as in what it read last. Nothing if the server
    /// does not say.
    fn read(&self, _: &str) -> Result<Option<PromptUse>, Failure> {
        Ok(None)
    }

    /// How many tokens a prompt has. Nothing if the server cannot count without answering a whole request.
    fn count(&self, prompt: &str) -> Result<Option<u64>, Failure>;

    /// This text after it was split into tokens and put together again, if the server offers that.
    fn round_trip(&self, _text: &str) -> Result<Option<String>, Failure> {
        Ok(None)
    }

    /// The context of the running model, or why it is not known.
    fn context(&self) -> Result<Context, &'static str>;

    /// How exactly the model's numbers are stored, such as "Q4_K_M", if the server says so.
    fn quantization(&self) -> Option<&str> {
        None
    }

    /// The text of one token, if the server tells.
    fn text_of_token(&self, _: u64) -> Result<Option<String>, Failure> {
        Ok(None)
    }

    /// How many parameters the model has, if the server says so.
    fn parameters(&self) -> Option<u64>;

    /// The next larger model that the server also has, if it says so.
    fn larger_model(&self) -> Result<Option<String>, Failure> {
        Ok(None)
    }

    /// The system prompt that belongs to the model itself, if the server uses it only for apps that send none.
    fn own_rules(&self) -> Option<&str> {
        None
    }

    /// Settings that the server uses by itself for every request, and that change how the model picks its words.
    fn own_settings(&self) -> Vec<OwnSetting>;

    /// Words that end every answer of the server, if a request does not name others. This can cost a request to the model.
    fn own_stop_words(&self) -> Result<Option<OwnSetting>, Failure> {
        Ok(None)
    }

    /// Where the running model is, or why it is not known.
    fn residency(&self) -> Result<Residency, &'static str>;

    /// Whether the server unloads the model as soon as a request is done. `None` if this engine never unloads it.
    fn unloads_at_once(&self) -> Option<bool>;

    /// Whether the server is working on a request, if it says so.
    fn is_busy(&self) -> Result<bool, Failure>;

    /// The chat template that the server uses for requests with or without tools, if it shows it.
    fn template(&self, with_tools: bool) -> Option<&str>;

    /// The same, also if it is written in another language than Jinja.
    fn own_template(&self, with_tools: bool) -> Option<&str> {
        self.template(with_tools)
    }

    /// How to correct a fault on this engine.
    fn fix(&self, remedy: &Remedy) -> Fix;
}

/// A chat request.
#[derive(Debug, Clone, Default)]
pub(crate) struct Chat {
    pub messages: Vec<Value>,
    pub tools: Vec<Value>,
    /// Leaves the engine's default when not set.
    pub add_generation_prompt: Option<bool>,
    /// Other settings of the request of an app, in the words of the API it uses.
    pub extra: Map<String, Value>,
    /// Settings in the words of the engine. Ollama does not take them in its chat completions API.
    pub own: Map<String, Value>,
    /// Asks for another context than the server uses by itself. Only Ollama can do that for one request.
    pub context: Option<u64>,
}

/// Whether a setting has the value with which it does nothing, or that all servers use.
pub(crate) fn is_usual(name: &str, value: &Value) -> bool {
    Writing::usual()
        .get(name)
        .is_some_and(|usual| usual == value || usual.as_f64() == value.as_f64() && usual.is_number())
}

impl Writing {
    /// Usual values for all settings except for the temperature, in the words that both engines share.
    fn usual() -> Map<String, Value> {
        /// An empty list would mean the stop words of the server.
        const NEVER_WRITTEN: &str = "<|no-stop-word|>";
        let settings = serde_json::json!({
            "top_k": 40, "top_p": 0.95, "min_p": 0.05, "typical_p": 1.0, "repeat_penalty": 1.0,
            "presence_penalty": 0.0, "frequency_penalty": 0.0, "mirostat": 0, "stop": [NEVER_WRITTEN],
        });
        settings.as_object().cloned().unwrap_or_default()
    }
}

impl OwnSetting {
    /// Those of the known settings that the server has changed. `value_of` gives the value that it uses.
    /// The name of [`stop`](Self::stop).
    pub const STOP: &str = "stop";

    /// Words that end an answer, without the marks that belong to the template of a model.
    fn stop(words: &[String], is_native: bool) -> Option<Self> {
        /// Servers use their own stop words again if a request sends none.
        const NEVER_WRITTEN: &str = "<|no-stop-word|>";
        let (marks, plain): (Vec<_>, Vec<_>) = words.iter().partition(|word| {
            let word = word.trim();
            (word.starts_with('<') && word.ends_with('>')) || (word.starts_with('[') && word.ends_with(']'))
        });
        (!plain.is_empty()).then(|| Self {
            name: Self::STOP.to_owned(),
            value: json!(plain),
            neutral: if marks.is_empty() { json!([NEVER_WRITTEN]) } else { json!(marks) },
            is_native,
        })
    }

    fn unusual(
        known: &[(&str, f64)],
        is_native: bool,
        value_of: impl Fn(&str) -> Option<Value>,
    ) -> Vec<Self> {
        let is_other = |value: &Value, usual: f64| {
            // Servers store these as numbers with less precision.
            value.as_f64().is_some_and(|value| (value - usual).abs() > 1e-4)
        };
        known
            .iter()
            .filter_map(|(name, usual)| Some((*name, *usual, value_of(name)?)))
            .filter(|(_, usual, value)| is_other(value, *usual))
            .map(|(name, usual, value)| Self {
                name: name.to_owned(),
                value,
                neutral: json!(usual),
                is_native,
            })
            .collect()
    }
}

impl Chat {
    /// The context that this request asks for, if it does.
    pub fn own_context(&self) -> Option<u64> {
        self.context.or_else(|| self.extra.get("options")?.get("num_ctx")?.as_u64())
    }
}

/// The server either did what was asked or refused. A refusal is a result, not a failure of the run.
pub(crate) type Answer<T> = Result<T, Refusal>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub status: u16,
    pub message: String,
    pub reason: RefusalReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusalReason {
    /// Chat templates are switched off, so the server cannot accept tools.
    TemplatesDisabled,
    /// The engine knows that this model cannot use tools.
    ToolsUnsupported,
    Other,
}

/// What a short reply took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Generated {
    /// Missing if the server does not report it.
    pub prompt: Option<PromptUse>,
    /// Time spent on loading the model. Missing if the server does not report it.
    pub load: Option<Duration>,
}

/// What an app gets when the model answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelReply {
    /// Ordinary text, without what the server recognised as reasoning or as a tool call.
    pub text: String,
    pub calls_tool: bool,
    /// Whether the reply ended only because it reached the allowed length.
    pub is_cut_off: bool,
}

/// How the model picks its words.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Writing {
    pub seed: u32,
    pub temperature: f64,
    pub max_tokens: u64,
    /// Whether settings of the server that could lead the model astray are replaced by usual ones.
    pub is_neutral: bool,
}

/// How many prompt tokens a request had, and how many of those were already in the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PromptUse {
    pub reused: u64,
    pub read: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Context {
    /// Tokens available to one conversation.
    pub per_slot: u64,
    /// How many conversations the server handles at once. It may divide its context between them, or let them share it.
    pub slots: u64,
    /// The most the model was trained for.
    pub trained: Option<u64>,
    pub overflow: Overflow,
}

/// What the server does with a conversation that is longer than the context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Overflow {
    Refuses,
    /// Leaves out the oldest messages and answers as if nothing had happened.
    DropsOldest,
}

/// Bytes of the model, and how many of them are in graphics memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Residency {
    pub total: u64,
    pub on_gpu: u64,
}

/// What has to change, before it is put in the terms of an engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Remedy {
    EnableTemplates,
    /// The template cannot express tools.
    UseToolTemplate,
    /// The server refused a request; its own message is the best guide.
    ReadServerError,
    /// The calling app's own tool definitions are refused.
    CorrectToolDefinitions,
    CorrectTemplate,
    /// The same, if there is a corrected one.
    UseCorrectedTemplate,
    /// The template belongs to another model.
    MatchTemplate,
    /// The model writes tool calls that the server does not recognise.
    RecogniseToolCalls,
    RaiseContext {
        needed: u64,
        context: Context,
    },
    RemoveSplit {
        needed: u64,
    },
    EnablePromptCache,
    /// Part of the model does not fit in graphics memory.
    FitOnGpu,
    EnableGpu,
    KeepLoaded,
    /// Something damages what the model computes.
    RestoreModel,
}
