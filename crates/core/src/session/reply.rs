//! Reads the answers of both engines, whether they arrive as a whole or in pieces.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Pace;

/// What the app got back.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelAnswer {
    /// HTTP status.
    pub status: u16,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    /// Whether the answer ended only because it reached the allowed length.
    #[serde(default)]
    pub is_cut_off: bool,
    /// Whether the connection was closed before the answer was complete, for example because a person stopped it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_unfinished: bool,
    /// Why the server refused the request, in its own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    /// Tokens of the prompt, if the server reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u64>,
    /// Tokens that the model wrote, if the server reports them. The app can receive less than that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_tokens: Option<u64>,
    /// Where the time went, if the server reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pace: Option<Pace>,
}

/// A call of a tool, with its arguments as the model wrote them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Call {
    pub name: String,
    pub arguments: String,
}

/// Puts an answer together. Nothing if the body has none of the known forms.
pub(crate) fn reply_of(status: u16, body: &[u8]) -> Option<ModelAnswer> {
    let text = String::from_utf8_lossy(body);
    let mut answer = ModelAnswer { status, ..ModelAnswer::default() };
    let pieces: Vec<Value> = match serde_json::from_str(&text) {
        Ok(whole) => vec![whole],
        // Server-sent events have a prefix, and Ollama sends one object per line.
        Err(_) => text
            .lines()
            .map(|line| line.strip_prefix("data:").unwrap_or(line).trim())
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect(),
    };
    let mut is_known = false;
    for piece in &pieces {
        is_known |= answer.add(piece);
    }
    // Many small servers name what they do not accept in a field of its own.
    if let ([piece], false, 400 | 422) = (pieces.as_slice(), is_known, status)
        && let Some(detail) = piece.get("detail").filter(|detail| !detail.is_null())
    {
        answer.refusal = Some(reason_of(detail));
        is_known = true;
    }
    let has_ended = |piece: &Value| {
        let reason = piece.pointer("/choices/0/finish_reason").or_else(|| piece.get("error"));
        reason.is_some_and(|reason| !reason.is_null()) || piece.get("done") == Some(&Value::Bool(true))
    };
    let is_piece = |piece: &Value| {
        piece.pointer("/choices/0/delta").is_some() || piece.get("done") == Some(&Value::Bool(false))
    };
    answer.is_unfinished =
        pieces.iter().any(is_piece) && !pieces.iter().any(has_ended) && !text.contains("[DONE]");
    is_known.then_some(answer)
}

/// What a server says about an error.
pub(super) fn reason_of(error: &Value) -> String {
    let message = error.get("message").unwrap_or(error);
    message.as_str().map_or_else(|| message.to_string(), str::to_owned)
}

impl ModelAnswer {
    fn add(&mut self, piece: &Value) -> bool {
        if let Some(error) = piece.get("error").filter(|error| !error.is_null()) {
            self.refusal = Some(reason_of(error));
            return true;
        }
        let count = piece.pointer("/usage/prompt_tokens").or_else(|| piece.get("prompt_eval_count"));
        self.prompt_tokens = count.and_then(Value::as_u64).or(self.prompt_tokens);
        let count = piece.pointer("/usage/completion_tokens").or_else(|| piece.get("eval_count"));
        self.written_tokens = count.and_then(Value::as_u64).or(self.written_tokens);
        self.pace = Pace::of(piece).or(self.pace);
        let choice = piece.pointer("/choices/0");
        let ended =
            choice.and_then(|choice| choice.get("finish_reason")).or_else(|| piece.get("done_reason"));
        self.is_cut_off |= ended.is_some_and(|reason| reason == "length");
        let message = choice.map_or_else(
            || piece.get("message"),
            |choice| choice.get("message").or_else(|| choice.get("delta")),
        );
        let Some(message) = message else { return piece.get("choices").is_some_and(Value::is_array) };
        let text = |key: &str| message.get(key).and_then(Value::as_str).unwrap_or_default();
        self.text.push_str(text("content"));
        for key in ["reasoning_content", "reasoning", "thinking"] {
            self.reasoning.push_str(text(key));
        }
        let calls = message.get("tool_calls").and_then(Value::as_array);
        for call in calls.into_iter().flatten() {
            self.add_call(call);
        }
        true
    }

    /// Pieces of a call carry its position, and only the first one has the name. Without a position, it is a whole call.
    fn add_call(&mut self, call: &Value) {
        let position =
            call.get("index").and_then(Value::as_u64).and_then(|index| usize::try_from(index).ok());
        let has_name =
            call.pointer("/function/name").and_then(Value::as_str).is_some_and(|name| !name.is_empty());
        let is_open =
            |index: &usize| self.calls.get(*index).is_some_and(|known| !has_name || known.name.is_empty());
        let position = position.filter(is_open).unwrap_or(self.calls.len());
        if position == self.calls.len() {
            self.calls.push(Call::default());
        }
        let Some(known) = self.calls.get_mut(position) else { return };
        let field = |key: &str| call.pointer(&format!("/function/{key}"));
        known.name.push_str(field("name").and_then(Value::as_str).unwrap_or_default());
        match field("arguments") {
            Some(Value::String(part)) => known.arguments.push_str(part),
            Some(whole) if !whole.is_null() => known.arguments = whole.to_string(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Call, ModelAnswer, reply_of};

    fn call(name: &str, arguments: &str) -> Call {
        Call { name: name.to_owned(), arguments: arguments.to_owned() }
    }

    #[test]
    fn reads_a_refusal_in_a_field_of_its_own() {
        let body = b"{\"detail\":[{\"msg\":\"Extra inputs are not permitted\"}]}";
        let refusal = reply_of(422, body).and_then(|answer| answer.refusal);
        assert!(refusal.is_some_and(|refusal| refusal.contains("Extra inputs")));
        assert!(reply_of(404, b"{\"detail\":\"Not Found\"}").is_none());
    }

    #[test]
    fn puts_streamed_pieces_together() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Hm\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Let me \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"look\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"x\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"a\\\"\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\":1}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"name\":\"ls\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":31,\"completion_tokens\":12}}\n\n",
            "data: [DONE]\n\n",
        );
        let expected = ModelAnswer {
            status: 200,
            text: "Let me look".to_owned(),
            reasoning: "Hm".to_owned(),
            calls: vec![call("read", "{\"a\":1}"), call("ls", "{}")],
            is_cut_off: true,
            refusal: None,
            is_unfinished: false,
            prompt_tokens: Some(31),
            written_tokens: Some(12),
            pace: None,
        };
        assert_eq!(reply_of(200, body.as_bytes()), Some(expected));
    }

    #[test]
    fn reads_the_lines_of_ollama() {
        let body = concat!(
            "{\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"read\",\"arguments\":{\"a\":1}}}]},\"done\":false}\n",
            "{\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":9,\"eval_count\":7}\n",
        );
        let answer = reply_of(200, body.as_bytes()).unwrap();
        assert_eq!(answer.calls, [call("read", "{\"a\":1}")]);
        assert_eq!((answer.prompt_tokens, answer.is_cut_off), (Some(9), false));
        assert_eq!(answer.written_tokens, Some(7));
    }

    #[test]
    fn keeps_the_reason_of_a_refusal() {
        let refusal = |body: &str| reply_of(400, body.as_bytes()).unwrap().refusal.unwrap();
        assert_eq!(refusal("{\"error\":{\"message\":\"too long\"}}"), "too long");
        assert_eq!(refusal("{\"error\":\"no tools\"}"), "no tools");
        assert_eq!(reply_of(502, b"<html>"), None);
    }
}
