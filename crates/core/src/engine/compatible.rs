//! Any other server that offers the chat completions API. It can only be asked for answers.

use super::{
    Answer, Chat, Context, Engine, Generated, ModelReply, OwnSetting, Refusal, RefusalReason, Remedy,
    Residency, Writing,
};
use crate::http::Failure;
use crate::report::{EngineInfo, Fix, FixKind};

const NOT_SHOWN: &str = "the server does not show the prompt that it builds";

pub(super) struct Compatible {
    pub model: Option<String>,
}

fn not_offered<T>() -> Answer<T> {
    Err(Refusal { status: 404, message: NOT_SHOWN.to_owned(), reason: RefusalReason::Other })
}

impl Engine for Compatible {
    fn info(&self) -> EngineInfo {
        EngineInfo { name: "other".to_owned(), version: None }
    }

    fn model(&self) -> Option<String> {
        self.model.clone()
    }

    fn cannot_render(&self, _: &Chat) -> Option<&'static str> {
        Some(NOT_SHOWN)
    }

    fn has_optional_generation_prompt(&self) -> bool {
        false
    }

    fn render(&self, _: &Chat) -> Result<Answer<String>, Failure> {
        Ok(not_offered())
    }

    fn generate(&self, _: &Chat, _: u32) -> Result<Answer<Generated>, Failure> {
        Ok(not_offered())
    }

    fn ask(&self, _: &Chat, _: u32) -> Result<Answer<ModelReply>, Failure> {
        Ok(not_offered())
    }

    fn write(&self, _: &str, _: &Writing) -> Result<Answer<String>, Failure> {
        Ok(not_offered())
    }

    fn count(&self, _: &str) -> Result<Option<u64>, Failure> {
        Ok(None)
    }

    fn context(&self) -> Result<Context, &'static str> {
        Err("the server does not report its context")
    }

    fn own_settings(&self) -> Vec<OwnSetting> {
        Vec::new()
    }

    fn parameters(&self) -> Option<u64> {
        None
    }

    fn residency(&self) -> Result<Residency, &'static str> {
        Err("the server does not report where the model is")
    }

    fn unloads_at_once(&self) -> Option<bool> {
        None
    }

    fn is_busy(&self) -> Result<bool, Failure> {
        Ok(false)
    }

    fn template(&self, _: bool) -> Option<&str> {
        None
    }

    fn fix(&self, remedy: &Remedy) -> Fix {
        let (kind, summary) = match remedy {
            Remedy::EnableTemplates
            | Remedy::CorrectTemplate
            | Remedy::UseCorrectedTemplate
            | Remedy::MatchTemplate => {
                (FixKind::Template, "Use the chat template that was published with the original model.")
            }
            Remedy::UseToolTemplate => (
                FixKind::Template,
                "Use a chat template with tools, or choose a model that is built for them.",
            ),
            Remedy::RecogniseToolCalls => (
                FixKind::Option,
                "Tell the server how this model writes tool calls. In vLLM this is --tool-call-parser.",
            ),
            Remedy::CorrectToolDefinitions => {
                (FixKind::Request, "Correct the tool definitions that the app sends.")
            }
            Remedy::RaiseContext { .. } | Remedy::RemoveSplit { .. } => {
                (FixKind::Option, "Give the server a larger context.")
            }
            Remedy::RestoreModel => (
                FixKind::Option,
                "Start the server without options that change how the model works, such as those for the bits of its \
                 cache. If that does not help, download the model again.",
            ),
            Remedy::ReadServerError
            | Remedy::EnablePromptCache
            | Remedy::FitOnGpu
            | Remedy::EnableGpu
            | Remedy::KeepLoaded => {
                (FixKind::Unknown, "The server's own messages and its log say what it could not do.")
            }
        };
        Fix { kind, summary: summary.to_owned(), command: None, needs_restart: false, tried: false }
    }
}
