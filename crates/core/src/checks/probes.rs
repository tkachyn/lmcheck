//! Requests that several checks need, each sent at most once.

use std::cell::OnceCell;
use std::time::Duration;

use serde_json::{Value, json};

use super::Outcome;
use crate::account::{Account, Fate, Role, account};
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
/// Enough words to measure what is reused.
const FIRST_SENTENCES: usize = 18;
/// Longer than what a template adds around a message, so that a model that can go back only to certain points has one.
const FOLLOW_UP_SENTENCES: usize = 6;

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
    samples: OnceCell<Samples>,
}

/// One request like those of a real app, and what happened to each of its parts.
pub(super) struct Sample {
    pub chat: Chat,
    pub account: Account,
}

impl Sample {
    /// Whether nothing about the tools arrives, although the server accepts them.
    pub fn loses_tools(&self) -> bool {
        let mut tools = self.account.iter().filter(|(part, _)| part.tool.is_some()).peekable();
        tools.peek().is_some() && tools.all(|(_, fate)| *fate == Fate::Lost)
    }

    /// Whether the model has to go on with its work, and not to answer the user.
    pub fn ends_with_tool_result(&self) -> bool {
        self.chat
            .messages
            .last()
            .is_some_and(|message| message.get("role").is_some_and(|role| role == "tool"))
    }
}

/// The sample requests.
pub(super) struct Samples {
    pub accepted: Vec<Sample>,
    /// Why some of them, or all, could not be judged.
    pub problem: Option<&'static str>,
}

impl Samples {
    /// The result of a check that found no loss of these parts.
    pub fn without_loss(&self, wanted: impl Fn(Role) -> bool) -> Outcome {
        let parts = self.accepted.iter().flat_map(|sample| &sample.account);
        let is_unclear = parts.filter(|(part, _)| wanted(part.role)).any(|(_, fate)| *fate == Fate::Unclear);
        match self.problem {
            Some(reason) => Outcome::Skipped(reason),
            None if is_unclear => Outcome::Skipped(UNCLEAR),
            None => Outcome::Passed,
        }
    }
}

/// Happens if the prompt changes from one second to the next, for example.
pub(super) const UNCLEAR: &str = "the prompt does not show whether everything arrived";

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
            samples: OnceCell::new(),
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

    /// Whether the server accepts the same question without tools.
    pub fn accepts_plain_question(&self) -> Result<bool, Failure> {
        let chat = Chat { messages: vec![question()], ..Chat::default() };
        Ok(self.engine.cannot_render(&chat).is_some() || self.engine.render(&chat)?.is_ok())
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

    /// What happens to every part of one conversation, seen at each point where the model has to answer. Some templates
    /// lose a part only at one of these points.
    pub fn samples(&self) -> Result<&Samples, Failure> {
        if let Some(samples) = self.samples.get() {
            return Ok(samples);
        }
        let samples = self.take_samples()?;
        Ok(self.samples.get_or_init(|| samples))
    }

    fn take_samples(&self) -> Result<Samples, Failure> {
        let plain = Chat { messages: vec![system(), request()], ..Chat::default() };
        let mut samples = Samples { accepted: Vec::new(), problem: self.engine.cannot_render(&plain) };
        if samples.problem.is_some() {
            return Ok(samples);
        }
        let with_tools = self.shows_tools()?;
        for chat in if with_tools { conversations() } else { conversations_without_tools() } {
            if let Ok(account) = self.account(&chat)? {
                samples.accepted.push(Sample { chat, account });
            } else if with_tools && self.tool_history()?.is_err() {
                samples.problem = Some("tool history rejected");
            } else {
                samples.problem = Some("the server refused the sample request");
            }
        }
        Ok(samples)
    }

    /// Whether the server accepts tools and puts them into the prompt.
    pub fn shows_tools(&self) -> Result<bool, Failure> {
        Ok(self.tools_unusable()?.is_none()
            && self.marker_tool()?.as_ref().is_ok_and(|prompt| prompt.contains(TOOL_MARKER)))
    }

    pub fn account(&self, chat: &Chat) -> Result<Answer<Account>, Failure> {
        account(chat, &|chat| self.engine.render(chat))
    }

    /// Why the model must not be used right now, if that is the case. The checks must not slow down, or push out of the
    /// cache, a conversation that is in progress.
    pub fn server_busy(&self) -> Result<Option<&'static str>, Failure> {
        Ok(self.engine.is_busy()?.then_some("server busy"))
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
        let chat = conversation(1);
        if let Some(reason) = self.engine.cannot_render(&chat) {
            return Ok(Err(reason));
        }
        if let Some(reason) = self.server_busy()? {
            return Ok(Err(reason));
        }
        let Ok(first) = self.engine.generate(&chat, REPLY_TOKENS)? else {
            return Ok(Err("the server refused a plain message"));
        };
        Ok(self.follow_up(2)?.map(|second| (first, second)))
    }

    /// Continues the conversation of [`Probes::two_turns`].
    pub fn third_turn(&self) -> Result<Result<Generated, &'static str>, Failure> {
        self.follow_up(3)
    }

    fn follow_up(&self, turns: usize) -> Result<Result<Generated, &'static str>, Failure> {
        self.transport.pause(CLOCK_TICK)?;
        let answer = self.engine.generate(&conversation(turns), REPLY_TOKENS)?;
        Ok(answer.map_err(|_| "the server refused a follow-up message"))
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

/// The text that lies between two others.
pub(super) fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(start)?;
    rest.split_once(end).map(|(found, _)| found)
}

pub(super) fn question() -> Value {
    user("What is the weather today?")
}

pub(super) fn system() -> Value {
    json!({"role": "system", "content": "You are a careful assistant for a small software project."})
}

fn request() -> Value {
    user("Please rename the function in the parser and tell me when it is ready.")
}

/// A conversation with a coding agent that uses a tool, at the first question, after the tool has answered, and at the
/// next question.
fn conversations() -> Vec<Chat> {
    let messages = [
        system(),
        request(),
        json!({
            "role": "assistant",
            "content": "Changing the parser now.",
            "tool_calls": [{
                "id": CALL_ID,
                "type": "function",
                "function": {"name": "edit_file", "arguments": "{\"path\":\"parser\",\"edits\":[],\"mode\":\"write\"}"}
            }]
        }),
        json!({"role": "tool", "tool_call_id": CALL_ID, "name": "edit_file", "content": "Two places were updated."}),
        json!({"role": "assistant", "content": "The function has its new name."}),
        user("Thank you, now update the documentation as well."),
    ];
    [2, 4, 6]
        .into_iter()
        .map(|count| Chat {
            messages: messages.iter().take(count).cloned().collect(),
            tools: vec![detailed_tool()],
            ..Chat::default()
        })
        .collect()
}

/// A conversation at the first and at the second question.
fn conversations_without_tools() -> Vec<Chat> {
    let answer = json!({"role": "assistant", "content": "The function has its new name."});
    let messages = [system(), request(), answer, user("Thank you, now update the documentation as well.")];
    [2, 4]
        .into_iter()
        .map(|count| Chat { messages: messages.iter().take(count).cloned().collect(), ..Chat::default() })
        .collect()
}

/// A tool with everything that tools of coding agents have: fields inside a list and inside another field, descriptions at every level and allowed
/// values.
fn detailed_tool() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "edit_file",
            "description": "Changes the text of one file.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Location relative to the project folder."},
                    "edits": {
                        "type": "array",
                        "description": "Replacements in the order they are applied.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "search": {"type": "string", "description": "Exact text including indentation."},
                                "replace": {"type": "string", "description": "New text without line numbers."}
                            },
                            "required": ["search", "replace"]
                        }
                    },
                    "mode": {"type": "string", "description": "Whether anything is saved.", "enum": ["preview", "write"]},
                    "backup": {
                        "type": "object",
                        "description": "What happens to the old text.",
                        "properties": {"folder": {"type": "string", "description": "Left out to keep no copy."}}
                    }
                },
                "required": ["path", "edits"]
            }
        }
    })
}

/// A long message and follow-ups, with an answer to all but the last.
fn conversation(turns: usize) -> Chat {
    let mut messages = vec![user(&sentences(FIRST_SENTENCES))];
    for _ in 1..turns {
        messages.push(json!({"role": "assistant", "content": "Understood."}));
        messages.push(user(&sentences(FOLLOW_UP_SENTENCES)));
    }
    Chat { messages, ..Chat::default() }
}

fn sentences(count: usize) -> String {
    vec![SENTENCE; count].join(" ")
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
    use super::{FIRST_SENTENCES, sentences};

    #[test]
    fn message_is_long_enough_to_measure() {
        assert!((230..=250).contains(&sentences(FIRST_SENTENCES).split(' ').count()));
    }
}
