//! Requests that several checks need, each sent at most once.

use std::cell::OnceCell;

use serde_json::{Value, json};

use crate::engine::{Answer, Chat, Engine, RefusalReason};
use crate::http::{Failure, Transport};
use crate::options::Options;

/// Words that cannot appear in a prompt by coincidence.
pub(super) const TOOL_MARKER: &str = "zq7_tool";
pub(super) const RESULT_MARKER: &str = "zq7_result";

/// Some templates accept only ids of exactly nine letters or digits.
const CALL_ID: &str = "call12345";

pub(super) struct Probes<'a> {
    pub engine: &'a dyn Engine,
    pub transport: &'a dyn Transport,
    pub options: &'a Options,
    marker_tool: OnceCell<Answer<String>>,
    app_tools: OnceCell<Answer<String>>,
    tool_history: OnceCell<Answer<String>>,
}

impl<'a> Probes<'a> {
    pub fn new(engine: &'a dyn Engine, transport: &'a dyn Transport, options: &'a Options) -> Self {
        Self {
            engine,
            transport,
            options,
            marker_tool: OnceCell::new(),
            app_tools: OnceCell::new(),
            tool_history: OnceCell::new(),
        }
    }

    /// The prompt for a question sent with the marker tool.
    pub fn marker_tool(&self) -> Result<&Answer<String>, Failure> {
        self.render_once(&self.marker_tool, || Chat {
            messages: vec![question()],
            tools: vec![marker_tool()],
            ..Chat::default()
        })
    }

    /// The prompt for a question sent with the calling app's own tools, if it passed any.
    pub fn app_tools(&self) -> Result<Option<&Answer<String>>, Failure> {
        if self.options.tools.is_empty() {
            return Ok(None);
        }
        self.render_once(&self.app_tools, || Chat {
            messages: vec![question()],
            tools: self.options.tools.clone(),
            ..Chat::default()
        })
        .map(Some)
    }

    /// The prompt for a conversation in which the marker tool was called and has answered.
    pub fn tool_history(&self) -> Result<&Answer<String>, Failure> {
        self.render_once(&self.tool_history, || Chat {
            messages: vec![question(), tool_call(), tool_result()],
            tools: vec![marker_tool()],
            ..Chat::default()
        })
    }

    /// Why checks that build on accepted tools cannot run, if that is the case.
    pub fn tools_unusable(&self) -> Result<Option<&'static str>, Failure> {
        if let Some(reason) = self.engine.cannot_render() {
            return Ok(Some(reason));
        }
        Ok(match self.marker_tool()? {
            Ok(_) => None,
            Err(refusal) if refusal.reason == RefusalReason::TemplatesDisabled => Some("tools disabled"),
            Err(_) => Some("tools rejected"),
        })
    }

    fn render_once<'s>(
        &'s self,
        cell: &'s OnceCell<Answer<String>>,
        chat: impl FnOnce() -> Chat,
    ) -> Result<&'s Answer<String>, Failure> {
        if let Some(answer) = cell.get() {
            return Ok(answer);
        }
        let answer = self.engine.render(&chat())?;
        Ok(cell.get_or_init(|| answer))
    }
}

pub(super) fn user(text: &str) -> Value {
    json!({"role": "user", "content": text})
}

pub(super) fn question() -> Value {
    user("What is the weather today?")
}

fn marker_tool() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": TOOL_MARKER,
            "description": "Looks up a value.",
            "parameters": {
                "type": "object",
                "properties": {"key": {"type": "string", "description": "The key to look up."}},
                "required": ["key"]
            }
        }
    })
}

fn tool_call() -> Value {
    json!({
        "role": "assistant",
        "content": "",
        "tool_calls": [{
            "id": CALL_ID,
            "type": "function",
            "function": {"name": TOOL_MARKER, "arguments": "{\"key\":\"weather\"}"}
        }]
    })
}

fn tool_result() -> Value {
    json!({"role": "tool", "tool_call_id": CALL_ID, "name": TOOL_MARKER, "content": RESULT_MARKER})
}
