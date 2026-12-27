//! Requests that several checks need, each sent at most once.

use std::cell::OnceCell;
use std::time::Duration;

use serde_json::{Value, json};

use crate::engine::{Answer, Chat, Engine, Generated, RefusalReason};
use crate::http::{Failure, Transport};
use crate::options::Options;

/// Words that cannot appear in a prompt by coincidence.
pub(super) const TOOL_MARKER: &str = "zq7_tool";
pub(super) const RESULT_MARKER: &str = "zq7_result";

/// Some templates accept only ids of exactly nine letters or digits.
const CALL_ID: &str = "call12345";

/// Long enough for a clock that shows seconds to move on.
pub(super) const CLOCK_TICK: Duration = Duration::from_millis(1100);

const REPLY_TOKENS: u32 = 2;
const SENTENCE: &str = "The quick brown fox jumps over the lazy dog near the quiet river.";
const SENTENCES: usize = 18;

/// What two requests in the same conversation took, or why they could not be sent.
type TwoTurns = Result<(Generated, Generated), &'static str>;

pub(super) struct Probes<'a> {
    pub engine: &'a dyn Engine,
    pub transport: &'a dyn Transport,
    pub options: &'a Options,
    marker_tool: OnceCell<Answer<String>>,
    app_tools: OnceCell<Answer<String>>,
    tool_history: OnceCell<Answer<String>>,
    two_turns: OnceCell<TwoTurns>,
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
            two_turns: OnceCell::new(),
        }
    }

    /// The prompt for a question sent with the marker tool.
    pub fn marker_tool(&self) -> Result<&Answer<String>, Failure> {
        self.render_once(&self.marker_tool, marker_chat)
    }

    /// Why no request with tools can be sent, if that is the case.
    pub fn cannot_send_tools(&self) -> Option<&'static str> {
        self.engine.cannot_render(&marker_chat())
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
        if let Some(reason) = self.cannot_send_tools() {
            return Ok(Some(reason));
        }
        Ok(match self.marker_tool()? {
            Ok(_) => None,
            Err(refusal) if refusal.reason == RefusalReason::TemplatesDisabled => Some("tools disabled"),
            Err(_) => Some("tools rejected"),
        })
    }

    /// Sends a long message and then a follow-up. This uses the model.
    pub fn two_turns(&self) -> Result<TwoTurns, Failure> {
        if let Some(turns) = self.two_turns.get() {
            return Ok(*turns);
        }
        let turns = self.take_two_turns()?;
        Ok(*self.two_turns.get_or_init(|| turns))
    }

    fn take_two_turns(&self) -> Result<TwoTurns, Failure> {
        let mut chat = Chat { messages: vec![user(&long_message())], ..Chat::default() };
        if let Some(reason) = self.engine.cannot_render(&chat) {
            return Ok(Err(reason));
        }
        // The checks must not slow down, or push out of the cache, a conversation that is in progress.
        if self.engine.is_busy()? {
            return Ok(Err("server busy"));
        }
        let Ok(first) = self.engine.generate(&chat, REPLY_TOKENS)? else {
            return Ok(Err("the server refused a plain message"));
        };
        self.transport.pause(CLOCK_TICK)?;
        chat.messages.push(json!({"role": "assistant", "content": "Understood."}));
        chat.messages.push(user("Please go on."));
        let Ok(second) = self.engine.generate(&chat, REPLY_TOKENS)? else {
            return Ok(Err("the server refused a follow-up message"));
        };
        Ok(Ok((first, second)))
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

fn long_message() -> String {
    [SENTENCE; SENTENCES].join(" ")
}

fn marker_chat() -> Chat {
    Chat { messages: vec![question()], tools: vec![marker_tool()], ..Chat::default() }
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

#[cfg(test)]
mod tests {
    use super::long_message;

    #[test]
    fn message_is_long_enough_to_measure() {
        assert!((230..=250).contains(&long_message().split(' ').count()));
    }
}
