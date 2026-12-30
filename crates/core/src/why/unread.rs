//! Texts that the app sends outside of the messages and the tools, such as the descriptions in a form for the answer. A
//! server can use such a field without showing the model a word of it, and says nothing about that.

use serde_json::Value;

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::losses::into_last_message;
use super::mistake::Mistake;
use super::parts;
use super::search::minimise;
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::FixKind;
use crate::text::{clean, mentions};

/// A text with the way to it, from the name of the setting on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Text {
    path: Vec<String>,
    text: String,
}

impl Text {
    /// The field that it is about, without the words that every schema has.
    fn subject(&self) -> Option<&str> {
        const USUAL: [&str; 10] = [
            "schema",
            "json_schema",
            "properties",
            "description",
            "items",
            "title",
            "format",
            "$defs",
            "anyOf",
            "allOf",
        ];
        let inner = self.path.get(1..).unwrap_or_default();
        inner.iter().rev().map(String::as_str).find(|name| !USUAL.contains(name))
    }

    /// Whether it belongs to a form for the answer, and is no text of its own such as a document.
    fn is_rule(&self) -> bool {
        self.path
            .iter()
            .any(|name| matches!(name.as_str(), "properties" | "schema" | "json_schema" | "description"))
    }

    fn name(&self) -> String {
        let setting = self.path.first().map(|name| clean(name, 60)).unwrap_or_default();
        match self.subject() {
            Some(subject) => format!("the text for {} in {setting}", clean(subject, 60)),
            None => format!("a text in {setting}"),
        }
    }

    fn line(&self) -> String {
        match self.subject() {
            Some(subject) => format!("{subject}: {}", self.text),
            None => self.text.clone(),
        }
    }
}

/// All texts in the settings. Shorter ones are names.
fn texts(chat: &Chat) -> Vec<Text> {
    const WORDS: usize = 3;
    /// Values that the answer can have, which nobody has to explain to the model.
    const CHOICES: [&str; 5] = ["enum", "const", "default", "examples", "example"];
    fn collect(value: &Value, path: &mut Vec<String>, found: &mut Vec<Text>) {
        match value {
            Value::String(text) if text.split_whitespace().count() >= WORDS => {
                found.push(Text { path: path.clone(), text: text.trim().to_owned() });
            }
            Value::Array(items) => items.iter().for_each(|item| collect(item, path, found)),
            Value::Object(fields) => {
                for (name, value) in fields.iter().filter(|(name, _)| !CHOICES.contains(&name.as_str())) {
                    path.push(name.clone());
                    collect(value, path, found);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    /// They hold a template, an order for the end or a note for the server, and nothing for the model to read.
    const OTHERS: [&str; 9] = [
        "chat_template",
        "stop",
        "grammar",
        "guided_grammar",
        "guided_regex",
        "template",
        "metadata",
        "user",
        "safety_identifier",
    ];
    let mut found = Vec::new();
    for (name, value) in chat.extra.iter().filter(|(name, _)| !OTHERS.contains(&name.as_str())) {
        collect(value, &mut vec![name.clone()], &mut found);
    }
    found
}

fn plain(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Investigation<'_> {
    /// Shows the model what it never got to see from the settings of the request.
    pub(super) fn show_unread_texts(&mut self) -> Result<bool, Failure> {
        const TESTS: usize = 8;
        const NAMED: usize = 3;
        let all = texts(&self.chat);
        if all.is_empty() || self.engine.cannot_render(&self.chat).is_some() {
            return Ok(false);
        }
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        let prompt = plain(&prompt);
        // A rule that names the right answer helps like a hint, whatever is wrong.
        let is_hint = |text: &Text| matches!(&self.lab.mistake, Mistake::Lacks(words) if text.is_rule() && mentions(&text.text, words));
        let unread = all.into_iter().filter(|text| !is_hint(text) && !prompt.contains(&plain(&text.text)));
        let unread: Vec<_> = unread.collect();
        let with = |some: &[Text]| {
            let lines: Vec<_> = some.iter().map(Text::line).collect();
            into_last_message(&self.chat, &[lines.join("\n")])
        };
        let change = "With the texts from the settings of the request in the last message";
        let Some(whole) = with(&unread).filter(|_| !unread.is_empty()) else { return Ok(false) };
        if !self.lab.may_help(&whole, change)? {
            return Ok(false);
        }
        let helps = |some: &[Text]| match with(some) {
            Some(chat) => self.lab.seems_gone(&chat, change),
            None => Ok(false),
        };
        let found = minimise(unread, TESTS, helps)?;
        let Some(chat) = with(&found) else { return Ok(false) };
        let names: Vec<_> = found.iter().take(NAMED).map(Text::name).collect();
        let names = parts::joined(&names);
        if !self.try_change(&chat, format!("With {names} in the last message as well"))? {
            return Ok(false);
        }
        self.result.quote = found.first().map(|text| clean(&text.text, 160));
        let summary = format!(
            "The model never sees {names}. The server uses this setting without showing the model the words in it, and does \
             not tell your app. With them in the last message as well, the model gives a good answer."
        );
        let text = "Let the app write these rules into the system prompt or into the question as well.";
        self.conclude(CauseKind::NeverArrived, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn finds_the_texts_outside_of_the_messages() {
        let schema = json!({"type": "object", "properties": {
            "phone": {"type": "string", "description": "In the international form"},
            "day": {"enum": ["Monday", "Tuesday"], "description": "Day"}
        }});
        let extra = json!({
            "temperature": 0.2,
            "stop": ["one two three"],
            "response_format": {"type": "json_schema", "json_schema": {"name": "record", "schema": schema}}
        });
        let chat = Chat { extra: extra.as_object().cloned().unwrap(), ..Chat::default() };
        let found = texts(&chat);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name(), "the text for phone in response_format");
        assert_eq!(found[0].line(), "phone: In the international form");
    }
}
