//! What an app asked a model and what it got back.

pub(crate) mod history;
mod native;
mod pace;
mod relay;
mod reply;
mod responses;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use pace::{Pace, why_read_again};
pub use relay::{Relay, RelayEvent};
pub(crate) use reply::reply_of;
pub use reply::{Call, ModelAnswer};

use crate::engine::Chat;

/// Version of the file that holds a session.
const FILE_VERSION: u64 = 1;

/// The requests of an app to one server, in their order.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// Address of the server, if it is known.
    pub server: Option<String>,
    pub turns: Vec<Turn>,
}

/// One request and its answer. Holds the conversation as the app sent it, but no headers, so no keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub path: String,
    pub request: Value,
    /// Missing if only the request is known, or if no complete answer arrived.
    pub answer: Option<ModelAnswer>,
    /// Time until the answer was complete.
    pub duration_ms: u64,
}

/// Why a file is not a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSession(String);

impl std::fmt::Display for InvalidSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidSession {}

/// The forms of a chat request that can be explained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// `/v1/chat/completions`.
    OpenAi,
    /// `/api/chat` of Ollama.
    Ollama,
}

impl Dialect {
    pub fn of(path: &str) -> Option<Self> {
        let path = path.split('?').next().unwrap_or(path).trim_end_matches('/');
        match path {
            // In front of anything else, it would become a part of the server's address.
            _ if !path.starts_with('/') => None,
            _ if path.ends_with("/chat/completions") => Some(Self::OpenAi),
            _ if path.ends_with("/api/chat") => Some(Self::Ollama),
            _ => None,
        }
    }
}

impl Session {
    /// The first line of a file. Every turn is one more line, so that a session can be read while it is recorded.
    #[must_use]
    pub fn file_header(server: &str) -> String {
        json!({"culp_session": FILE_VERSION, "server": server}).to_string()
    }

    /// Reads a recorded session, or a single request as an app sends it.
    ///
    /// # Errors
    /// The text is neither of them.
    pub fn parse(text: &str) -> Result<Self, InvalidSession> {
        let invalid = |reason: &str| InvalidSession(reason.to_owned());
        let mut lines = text.lines().filter(|line| !line.trim().is_empty());
        let header: Option<Value> = lines.next().and_then(|line| serde_json::from_str(line).ok());
        if let Some(version) = header.as_ref().and_then(|header| header.get("culp_session")) {
            if version.as_u64() != Some(FILE_VERSION) {
                return Err(invalid("was recorded by a newer version of culp"));
            }
            let mut turns = Vec::new();
            for (index, line) in lines.enumerate() {
                match serde_json::from_str(line) {
                    Ok(turn) => turns.push(turn),
                    // The program may have been stopped while it wrote the last line.
                    Err(error) if error.is_eof() && text.lines().last() == Some(line) => {}
                    Err(error) => return Err(InvalidSession(format!("line {}: {error}", index + 2))),
                }
            }
            let server = header.as_ref().and_then(|header| header.get("server")?.as_str());
            return Ok(Self { server: server.map(str::to_owned), turns });
        }
        if text.trim().is_empty() {
            return Err(invalid("is empty"));
        }
        let request: Value = serde_json::from_str(text)
            .map_err(|error| InvalidSession(format!("is not valid JSON: {error}")))?;
        let Some(messages) = request.get("messages").and_then(Value::as_array) else {
            return Err(invalid("is neither a recorded session nor a chat request with messages"));
        };
        if messages.is_empty() {
            return Err(invalid("is a chat request without a message"));
        }
        let path = "/v1/chat/completions".to_owned();
        Ok(Self { server: None, turns: vec![Turn { path, request, answer: None, duration_ms: 0 }] })
    }
}

impl Turn {
    pub(crate) fn dialect(&self) -> Option<Dialect> {
        Dialect::of(&self.path)
    }

    /// The model that the app asked for.
    #[must_use]
    pub fn model(&self) -> Option<&str> {
        self.request.get("model")?.as_str().filter(|name| !name.is_empty())
    }

    /// What the app said last, for a person to recognise the turn.
    #[must_use]
    pub fn question(&self) -> Option<String> {
        let messages = self.request.get("messages")?.as_array()?;
        let last = messages.iter().rfind(|message| role(message) != "assistant")?;
        let text = text_of(last)?;
        Some(if role(last) == "tool" { "result of a tool".to_owned() } else { text })
    }

    /// The last message of the user, whatever the model has done since then.
    #[must_use]
    pub fn asked(&self) -> Option<String> {
        let messages = self.request.get("messages")?.as_array()?;
        messages.iter().rfind(|message| role(message) == "user").and_then(text_of)
    }

    /// The request in the form that both engines share: the arguments of tool calls are text.
    pub(crate) fn chat(&self) -> Chat {
        let list = |key: &str| self.request.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        let mut messages = list("messages");
        for call in messages.iter_mut().filter_map(|message| message.get_mut("tool_calls")?.as_array_mut()) {
            for arguments in call.iter_mut().filter_map(|call| call.pointer_mut("/function/arguments")) {
                if !arguments.is_string() {
                    *arguments = Value::String(arguments.to_string());
                }
            }
        }
        Chat { messages, tools: list("tools"), extra: self.settings(), ..Chat::default() }
    }

    /// Everything in the request except for what is said, which tools there are and how the answer is delivered.
    pub(crate) fn settings(&self) -> Map<String, Value> {
        let mut settings = self.request.as_object().cloned().unwrap_or_default();
        settings.retain(|key, _| !["messages", "tools", "stream", "stream_options"].contains(&key.as_str()));
        settings
    }
}

pub(crate) fn role(message: &Value) -> &str {
    message.get("role").and_then(Value::as_str).unwrap_or_default()
}

/// The text of a message, which can consist of several pieces.
/// Whether the prompt has more than text in it, which only the chat API passes on.
pub(crate) fn has_images(messages: &[Value]) -> bool {
    messages.iter().any(|message| {
        let pieces = message.get("content").and_then(Value::as_array).into_iter().flatten();
        let list = message.get("images").and_then(Value::as_array);
        list.is_some_and(|images| !images.is_empty())
            || pieces.into_iter().any(|piece| piece.get("text").is_none())
    })
}

/// Whether the app wrote this message as instructions.
pub(crate) fn is_rules(message: &Value) -> bool {
    matches!(role(message), "system" | "developer")
}

pub(crate) fn text_of(message: &Value) -> Option<String> {
    match message.get("content")? {
        Value::String(text) => Some(text.clone()),
        Value::Array(pieces) => {
            let texts: Vec<_> = pieces.iter().filter_map(|piece| piece.get("text")?.as_str()).collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Dialect, Session, Turn};

    fn turn(request: serde_json::Value) -> Turn {
        Turn { path: "/api/chat".to_owned(), request, answer: None, duration_ms: 7 }
    }

    #[test]
    fn reads_what_was_recorded_even_if_the_last_line_is_not_complete() {
        let turn = turn(json!({"messages": []}));
        let line = serde_json::to_string(&turn).unwrap();
        let text = format!("{}\n{line}\n{}", Session::file_header("http://a:1"), &line[..9]);
        let session = Session::parse(&text).unwrap();
        assert_eq!(session, Session { server: Some("http://a:1".to_owned()), turns: vec![turn] });
        let broken = format!("{}\n{}\n{line}", Session::file_header("http://a:1"), &line[..9]);
        assert!(Session::parse(&broken).unwrap_err().to_string().starts_with("line 2: "));
    }

    #[test]
    fn says_so_if_a_complete_last_line_is_not_a_request() {
        let line = serde_json::to_string(&turn(json!({"messages": []}))).unwrap();
        let other = line.replace("null", "{\"status\":500,\"text\":{\"error\":\"a\"}}");
        assert_ne!(line, other);
        let text = format!("{}\n{line}\n{other}", Session::file_header("http://a:1"));
        assert!(Session::parse(&text).unwrap_err().to_string().starts_with("line 3: "));
    }

    #[test]
    fn reads_a_single_request() {
        let session =
            Session::parse("{\n \"messages\": [{\"role\": \"user\", \"content\": \"Hi\"}]\n}").unwrap();
        assert_eq!(session.turns[0].question().as_deref(), Some("Hi"));
        assert!(Session::parse("{}").is_err());
        assert!(Session::parse("").is_err());
        assert!(Session::parse("{\"culp_session\": 2}").is_err());
    }

    #[test]
    fn a_path_cannot_name_another_host() {
        assert!(Dialect::of("/v1/chat/completions?x=1").is_some());
        assert_eq!(Dialect::of("@example.com/v1/chat/completions"), None);
        assert_eq!(Dialect::of(".example.com/api/chat"), None);
    }

    #[test]
    fn turns_arguments_into_text_and_keeps_the_settings() {
        let call =
            json!({"role": "assistant", "tool_calls": [{"function": {"name": "a", "arguments": {"b": 1}}}]});
        let chat = turn(json!({"messages": [call], "stream": true, "options": {"top_k": 3}})).chat();
        assert_eq!(chat.messages[0]["tool_calls"][0]["function"]["arguments"], "{\"b\":1}");
        assert_eq!(serde_json::Value::Object(chat.extra), json!({"options": {"top_k": 3}}));
    }
}
