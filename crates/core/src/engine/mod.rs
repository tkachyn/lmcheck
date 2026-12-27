//! What the checks need from an engine, independent of its API.

mod detect;
mod llama_server;

use serde_json::Value;

pub(crate) use detect::detect;

use crate::http::Failure;
use crate::report::{EngineInfo, Fix};

/// Which engine to expect at the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineChoice {
    /// Find out from the server's replies.
    #[default]
    Auto,
    LlamaServer,
}

/// One engine with one selected model.
pub(crate) trait Engine {
    fn info(&self) -> EngineInfo;

    fn model(&self) -> Option<String>;

    /// Why prompts cannot be rendered right now, if that is the case.
    fn cannot_render(&self) -> Option<&'static str>;

    /// Builds the prompt for a chat request without generating text.
    fn render(&self, chat: &Chat) -> Result<Answer<String>, Failure>;

    /// Generates a few tokens and reports how the prompt was read.
    fn generate(&self, chat: &Chat, max_tokens: u32) -> Result<Answer<PromptUse>, Failure>;

    fn context(&self) -> Option<Context>;

    /// Whether the server is working on a request, if it says so.
    fn is_busy(&self) -> Result<bool, Failure>;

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
    Other,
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
    pub slots: u64,
    /// Whether the server is known to divide its context between slots, rather than let them share it.
    pub split_is_certain: bool,
    /// The most the model was trained for.
    pub trained: Option<u64>,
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
    RaiseContext {
        needed: u64,
        context: Context,
    },
    RemoveSplit {
        needed: u64,
    },
    EnablePromptCache,
}
