//! Where the time of an answer went, and why a server read a conversation again.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Turn, role, text_of};
use crate::text::clean;

/// Reading less than this again is not worth a word.
const MIN_TOKENS: u64 = 500;
const MIN_TIME_MS: u64 = 1500;

/// What the server says about its work on one answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Pace {
    /// Loading the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loading_ms: Option<u64>,
    /// Tokens of the prompt that the server still knew from an earlier request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_tokens: Option<u64>,
    /// Tokens of the prompt that it had to read.
    pub read_tokens: u64,
    pub read_ms: u64,
    pub written_tokens: u64,
    pub written_ms: u64,
}

impl Pace {
    /// Reads the last piece of an answer of either engine.
    pub(super) fn of(piece: &Value) -> Option<Self> {
        if let Some(timings) = piece.get("timings") {
            let number = |key: &str| timings.get(key).and_then(whole);
            return Some(Self {
                loading_ms: None,
                known_tokens: number("cache_n"),
                read_tokens: number("prompt_n")?,
                read_ms: number("prompt_ms")?,
                written_tokens: number("predicted_n")?,
                written_ms: number("predicted_ms")?,
            });
        }
        let number = |key: &str| piece.get(key).and_then(Value::as_u64);
        // Ollama counts in nanoseconds.
        let milliseconds = |key: &str| number(key).map(|time| time / 1_000_000);
        let all = number("prompt_eval_count")?;
        let known = number("prompt_eval_cached_count");
        Some(Self {
            loading_ms: milliseconds("load_duration"),
            known_tokens: known,
            read_tokens: all.saturating_sub(known.unwrap_or(0)),
            read_ms: milliseconds("prompt_eval_duration")?,
            written_tokens: number("eval_count")?,
            written_ms: milliseconds("eval_duration")?,
        })
    }
}

/// A number that may have been written with a fraction. Time and tokens are never negative.
fn whole(value: &Value) -> Option<u64> {
    let number = value.as_f64().filter(|number| (0.0..1e15).contains(number))?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(number.round() as u64)
}

/// Why the server had to read text again that it had read for an answer before, if that took noticeable time.
#[must_use]
pub fn why_read_again(earlier: &[Turn], turn: &Turn) -> Option<String> {
    let pace = turn.answer.as_ref()?.pace?;
    let known = pace.known_tokens?;
    if pace.read_tokens < MIN_TOKENS || pace.read_ms < MIN_TIME_MS {
        return None;
    }
    let messages = messages(turn);
    let (index, before) =
        earlier.iter().enumerate().rfind(|(_, before)| is_same_conversation(before, turn))?;
    let before_pace = before.answer.as_ref()?.pace?;
    let before_tokens = before_pace.known_tokens.unwrap_or(0) + before_pace.read_tokens;
    // Templates may leave out old reasoning, which makes a part of the last step new.
    if known.saturating_mul(2) >= before_tokens {
        return None;
    }
    if before.request.get("tools") != turn.request.get("tools") {
        return Some("your app changed the list of tools".to_owned());
    }
    let changed = self::messages(before).iter().zip(messages).position(|(old, new)| old != new);
    if let Some(position) = changed {
        let (old, new) = (self::messages(before).get(position)?, messages.get(position)?);
        let place = if matches!(role(new), "system" | "developer") {
            "the system prompt".to_owned()
        } else {
            format!("message {}", position + 1)
        };
        return Some(match first_new_line(old, new) {
            Some(line) => format!("your app changed {place}, first at \"{}\"", clean(&line, 60)),
            None => format!("your app changed {place}"),
        });
    }
    let others = earlier.len() - index - 1;
    Some(if others > 0 {
        "another request came in between and took its place in the server".to_owned()
    } else {
        "the server did not keep what it had read; lmcheck looks for the reason".to_owned()
    })
}

fn messages(turn: &Turn) -> &[Value] {
    turn.request.get("messages").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// Whether both have a message in common at the same place that is not a system prompt.
fn is_same_conversation(before: &Turn, turn: &Turn) -> bool {
    let is_spoken = |message: &Value| !matches!(role(message), "system" | "developer");
    before.model() == turn.model()
        && messages(before).iter().zip(messages(turn)).any(|(old, new)| old == new && is_spoken(new))
}

fn first_new_line(old: &Value, new: &Value) -> Option<String> {
    let (old, new) = (text_of(old)?, text_of(new)?);
    let mut old = old.lines();
    new.lines().find(|line| old.next() != Some(line)).map(|line| line.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Pace, why_read_again};
    use crate::session::{ModelAnswer, Turn, reply_of};

    fn turn(known: u64, read: u64, request: Value) -> Turn {
        let pace =
            Pace { known_tokens: Some(known), read_tokens: read, read_ms: read * 2, ..Pace::default() };
        let answer = ModelAnswer { status: 200, pace: Some(pace), ..ModelAnswer::default() };
        Turn { path: "/v1/chat/completions".to_owned(), request, answer: Some(answer), duration_ms: 1 }
    }

    fn chat(system: &str, spoken: &[&str]) -> Value {
        let mut messages = vec![json!({"role": "system", "content": system})];
        messages.extend(spoken.iter().map(|text| json!({"role": "user", "content": text})));
        json!({"messages": messages, "tools": []})
    }

    #[test]
    fn reads_the_numbers_of_both_engines() {
        let body = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"timings\":{\"cache_n\":7,\
                    \"prompt_n\":3,\"prompt_ms\":12.6,\"predicted_n\":2,\"predicted_ms\":40.2}}\n\n";
        let expected = Pace {
            loading_ms: None,
            known_tokens: Some(7),
            read_tokens: 3,
            read_ms: 13,
            written_tokens: 2,
            written_ms: 40,
        };
        assert_eq!(reply_of(200, body.as_bytes()).unwrap().pace, Some(expected));
        let body = json!({"message": {"content": "Hi"}, "done": true, "load_duration": 2_000_000_000_u64,
            "prompt_eval_count": 10, "prompt_eval_cached_count": 7, "prompt_eval_duration": 13_000_000,
            "eval_count": 2, "eval_duration": 40_000_000});
        let pace = reply_of(200, body.to_string().as_bytes()).unwrap().pace;
        assert_eq!(pace, Some(Pace { loading_ms: Some(2000), ..expected }));
    }

    #[test]
    fn names_what_the_app_changed() {
        let first = turn(0, 5000, chat("Be kind.\nIt is 12:01.", &["Go"]));
        let why = |next: Turn| why_read_again(std::slice::from_ref(&first), &next);
        assert_eq!(
            why(turn(10, 5100, chat("Be kind.\nIt is 12:02.", &["Go", "On"]))).unwrap(),
            "your app changed the system prompt, first at \"It is 12:02.\""
        );
        let mut request = chat("Be kind.\nIt is 12:01.", &["Go", "On"]);
        request["tools"] = json!([{"type": "function", "function": {"name": "read"}}]);
        assert_eq!(why(turn(10, 5100, request)).unwrap(), "your app changed the list of tools");
    }

    #[test]
    fn tells_a_request_in_between_from_a_server_that_forgets() {
        let first = turn(0, 5000, chat("a", &["Go"]));
        let title = turn(0, 20, chat("Write a title", &["Title"]));
        let next = turn(0, 5100, chat("a", &["Go", "On"]));
        let why = why_read_again(&[first.clone(), title], &next).unwrap();
        assert!(why.starts_with("another request came in between"), "{why}");
        assert!(why_read_again(&[first], &next).unwrap().starts_with("the server did not keep"));
    }

    #[test]
    fn says_nothing_about_new_or_short_text() {
        let first = turn(0, 5000, chat("a", &["Go"]));
        let earlier = std::slice::from_ref(&first);
        // A long file was added, another conversation began, or there was little to read.
        assert_eq!(why_read_again(earlier, &turn(4990, 9000, chat("a", &["Go", "On"]))), None);
        assert_eq!(why_read_again(earlier, &turn(0, 5000, chat("a", &["Stop"]))), None);
        assert_eq!(why_read_again(earlier, &turn(0, 100, chat("a", &["Go", "On"]))), None);
        assert_eq!(why_read_again(&[], &first), None);
    }
}
