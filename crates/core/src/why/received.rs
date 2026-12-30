//! What the app got, compared with what the model wrote. Whatever a server or a program in between does to an answer, the
//! two show it: which field a text ended up in, which call is gone, which value became another one.

use serde_json::{Map, Value};

use crate::checks::calls_in;
use crate::engine::Chat;
use crate::http::Failure;
use crate::session::{Call, ModelAnswer};
use crate::text::{clean, has_thoughts, mentions, without_thoughts};

use super::investigation::Investigation;
use super::mistake::is_tool;

/// The same in several answers, so without the texts themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Change {
    /// The text and the calls stand among the thoughts.
    OnlyThoughts,
    /// Nothing at all arrives.
    Nothing,
    NoCall(String),
    /// The call arrives as a text.
    CallAsText(String),
    /// This call arrives, but not these ones.
    FewerCalls(usize, usize),
    NoField(String, String),
    NewField(String, String),
    /// Tool, field, and the kind of the value before and after.
    OtherKind(String, String, &'static str, &'static str),
    OtherValue(String, String),
    /// Only the beginning of the text arrives, or only its end.
    OnlyStart,
    OnlyEnd,
    MoreText,
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "true or false",
        Value::Number(_) => "a number",
        Value::String(_) => "a text",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

fn fields(call: &Call) -> Option<Map<String, Value>> {
    serde_json::from_str(&call.arguments).ok()
}

/// Of several changes, the one that took away what was expected comes first.
fn between_calls(written: &Call, got: &Call, expected: Option<&str>) -> Option<Change> {
    let (before, after) = (fields(written)?, fields(got)?);
    let tool = || written.name.clone();
    let mut found = Vec::new();
    for (name, value) in &before {
        let is_expected = expected.is_some_and(|words| mentions(&value.to_string(), words));
        let change = match after.get(name) {
            // Without a value, a field says the same as none.
            None if value.is_null() => continue,
            None => Change::NoField(tool(), name.clone()),
            Some(after) if after == value => continue,
            Some(after) if kind(after) != kind(value) => {
                Change::OtherKind(tool(), name.clone(), kind(value), kind(after))
            }
            Some(_) => Change::OtherValue(tool(), name.clone()),
        };
        found.push((is_expected, change));
    }
    let is_new = |(name, value): &(&String, &Value)| !before.contains_key(*name) && !value.is_null();
    found
        .extend(after.iter().filter(is_new).map(|(name, _)| (false, Change::NewField(tool(), name.clone()))));
    let first = found.iter().position(|(is_expected, _)| *is_expected).unwrap_or(0);
    (first < found.len()).then(|| found.swap_remove(first).1)
}

/// What was done to an answer on its way to the app. Nothing if the two say the same, or if they are simply two answers.
///
/// Only the calls of tools that the app offers count. Other JSON is an answer.
pub(super) fn change_between(
    written: &str,
    got: &ModelAnswer,
    chat: &Chat,
    expected: Option<&str>,
) -> Option<Change> {
    /// Shorter texts can begin alike by chance.
    const SURE: usize = 12;
    if got.refusal.is_some() || got.is_cut_off {
        return None;
    }
    let mut calls = calls_in(written);
    calls.retain(|call| is_tool(chat, &call.name));
    let text = got.text.trim();
    if written.trim().is_empty() {
        return None;
    }
    if text.is_empty() && got.calls.is_empty() {
        let is_silent = got.reasoning.trim().is_empty();
        return Some(match calls.first() {
            Some(call) if is_silent => Change::NoCall(call.name.clone()),
            None if is_silent => Change::Nothing,
            _ => Change::OnlyThoughts,
        });
    }
    if let Some(first) = calls.first() {
        if got.calls.is_empty() {
            let name = first.name.clone();
            return Some(if text.contains(&name) { Change::CallAsText(name) } else { Change::NoCall(name) });
        }
        if got.calls.len() < calls.len() {
            return Some(Change::FewerCalls(got.calls.len(), calls.len()));
        }
        return calls
            .iter()
            .zip(&got.calls)
            .filter(|(one, other)| one.name == other.name)
            .find_map(|(one, other)| between_calls(one, other, expected));
    }
    let written = written.trim();
    if written == text || !got.calls.is_empty() || written.len().min(text.len()) < SURE {
        return None;
    }
    if written.starts_with(text) {
        Some(Change::OnlyStart)
    } else if written.ends_with(text) {
        Some(Change::OnlyEnd)
    } else {
        text.contains(written).then_some(Change::MoreText)
    }
}

impl Change {
    pub(super) fn describe(&self) -> String {
        let name = |text: &String| clean(text, 60);
        match self {
            Self::OnlyThoughts => {
                "Everything that the model writes arrives in the field for its thoughts, and the answer itself is empty"
                    .to_owned()
            }
            Self::Nothing => "The model writes an answer, but nothing of it arrives".to_owned(),
            Self::NoCall(tool) => format!("The model calls {}, but no call arrives", name(tool)),
            Self::CallAsText(tool) => {
                format!("The model calls {}, but the call arrives as a text that no program reads", name(tool))
            }
            Self::FewerCalls(got, written) => {
                format!("The model makes {written} calls in one answer, and only {got} of them arrive")
            }
            Self::NoField(tool, field) => {
                format!("The model writes the field {} in its call of {}, and it does not arrive", name(field), name(tool))
            }
            Self::NewField(tool, field) => format!(
                "The call of {} arrives with the field {}, which the model did not write",
                name(tool),
                name(field)
            ),
            Self::OtherKind(tool, field, before, after) => format!(
                "The model writes {before} in the field {} of its call of {}, and {after} arrives",
                name(field),
                name(tool)
            ),
            Self::OtherValue(tool, field) => format!(
                "The model writes another value in the field {} of its call of {} than the one that arrives",
                name(field),
                name(tool)
            ),
            Self::OnlyStart => "Only the beginning of what the model writes arrives".to_owned(),
            Self::OnlyEnd => "Only the end of what the model writes arrives".to_owned(),
            Self::MoreText => "More arrives than the model writes".to_owned(),
        }
    }

    pub(super) fn advice(&self) -> &'static str {
        match self {
            Self::OnlyThoughts => {
                "Look for a parser for thoughts in the options of the server and of any program between it and your app, and \
                 switch it off or use the one for this model. In vLLM this is --reasoning-parser, and in llama-server \
                 --reasoning-format."
            }
            Self::OtherKind(..) => {
                "Look for a parser for tool calls between the model and your app that guesses the kind of a value, and update \
                 it. Until then, say in the definition of the tool that the field has only this one type, without a choice."
            }
            Self::OnlyStart | Self::OnlyEnd | Self::MoreText | Self::Nothing => {
                "Look for whatever changes answers between the model and your app, such as stop words, filters and limits in \
                 the options of the server and of any program in between."
            }
            _ => {
                "Look at the parser for tool calls in the options of the server, and at any program between it and your app."
            }
        }
    }
}

impl Investigation<'_> {
    /// What happens to every answer on the way to the app, by the texts that the model writes for the same prompt.
    pub(super) fn change_on_the_way_back(&self, prompt: &str) -> Result<Option<Change>, Failure> {
        const PAIRS: u32 = 3;
        let mut found: Option<Change> = None;
        for seed in 1..=PAIRS {
            let Ok(text) = self.engine.write(prompt, &self.lab.writing(&self.chat, seed, true))? else {
                return Ok(None);
            };
            // Without an end, nobody can tell what is thought and what is said.
            let is_open = !has_thoughts(&text) && !self.lab.answer(&self.chat, seed)?.reasoning.is_empty();
            if is_open && without_thoughts(prompt, &text).is_empty() {
                continue;
            }
            let answer = self.lab.answer(&self.chat, seed)?;
            let expected = self.lab.mistake.expected_words();
            let change = change_between(without_thoughts(prompt, &text), &answer, &self.chat, expected);
            match (&found, change) {
                (_, None) => return Ok(None),
                (Some(known), Some(change)) if *known != change => return Ok(None),
                (_, change) => found = change,
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use serde_json::json;

    use super::*;

    fn text(text: &str) -> ModelAnswer {
        ModelAnswer { status: 200, text: text.to_owned(), ..ModelAnswer::default() }
    }

    fn call(arguments: &str) -> ModelAnswer {
        let call = Call { name: "book".to_owned(), arguments: arguments.to_owned() };
        ModelAnswer { calls: vec![call], ..text("") }
    }

    #[test]
    fn sees_what_became_of_an_answer() {
        let words = "The ticket costs 8 euros for an adult.";
        let written = "<tool_call>\n{\"name\": \"book\", \"arguments\": {\"price\": \"2.10\", \"day\": \"Monday\"}}\n</tool_call>";
        let thoughts = ModelAnswer { reasoning: format!("Easy.\n{words}"), ..text("") };
        let tool = || "book".to_owned();
        let changes = [
            (words, thoughts, Some(Change::OnlyThoughts)),
            (words, text(""), Some(Change::Nothing)),
            (words, text(words), None),
            (words, text("Adults pay 8 euros for it."), None),
            (words, text("The ticket costs"), Some(Change::OnlyStart)),
            (words, text("euros for an adult."), Some(Change::OnlyEnd)),
            (words, text("The ticket costs 8 euros for an adult. Ask me more!"), Some(Change::MoreText)),
            (written, text("{\"name\": \"book\"}"), Some(Change::CallAsText(tool()))),
            (written, text("I will do that."), Some(Change::NoCall(tool()))),
            (written, call(r#"{"price": "2.10", "day": "Monday"}"#), None),
            (written, call(r#"{"price": "2.10"}"#), Some(Change::NoField(tool(), "day".to_owned()))),
            (
                written,
                call(r#"{"price": 2.1, "day": "Monday"}"#),
                Some(Change::OtherKind(tool(), "price".to_owned(), "a text", "a number")),
            ),
        ];
        let tools = vec![json!({"type": "function", "function": {"name": "book"}})];
        let chat = Chat { tools, ..Chat::default() };
        for (written, got, expected) in changes {
            assert_eq!(change_between(written, &got, &chat, None), expected, "{got:?}");
        }
    }

    #[test]
    fn the_field_with_what_was_expected_comes_first() {
        let chat = Chat {
            tools: vec![json!({"type": "function", "function": {"name": "book"}})],
            ..Chat::default()
        };
        let written = "<tool_call>\n{\"name\": \"book\", \"arguments\": {\"day\": \"Monday\", \"note\": null, \"price\": \"2.10\"}}\n</tool_call>";
        let got = call(r#"{"day": "Mon", "price": "2"}"#);
        let change = |expected| change_between(written, &got, &chat, expected);
        assert_eq!(change(Some("2.10")), Some(Change::OtherValue("book".to_owned(), "price".to_owned())));
        assert_eq!(change(None), Some(Change::OtherValue("book".to_owned(), "day".to_owned())));
        // An answer in JSON is no call, and its values belong to the person.
        let record = "{\"name\": \"Anna Berg\", \"parameters\": {\"room\": 4}}";
        assert_eq!(change_between(record, &text(&record.replace('4', "5")), &chat, None), None);
    }
}
