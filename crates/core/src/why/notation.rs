//! Definitions of tools that a chat template writes as Python shows an object, with single quotes, and not as JSON.
//!
//! This happens where a template forgets to turn them into JSON. All words are still there, so nothing seems to be lost.

use serde_json::Value;

use super::CauseKind;
use super::investigation::Investigation;
use super::search::is_fewer;
use crate::engine::Remedy;
use crate::http::Failure;
use crate::options::tool_name;
use crate::session::text_of;

impl Investigation<'_> {
    pub(super) fn writes_tools_as_python(&mut self) -> Result<bool, Failure> {
        if self.chat.tools.is_empty() || self.engine.cannot_render(&self.chat).is_some() {
            return Ok(false);
        }
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        let names: Vec<&str> = self.chat.tools.iter().filter_map(tool_name).collect();
        // What the app has written like this in a message is not from the template.
        let texts: Vec<String> = self.chat.messages.iter().filter_map(text_of).collect();
        let Some(corrected) = with_json(&prompt, &names, &texts) else { return Ok(false) };
        let change = "With the tools as JSON in the prompt";
        let fails = |seed: u32| self.writes_badly(&corrected, seed, &is_fine);
        if !self.lab.may_help_with(change, &fails)? {
            return Ok(false);
        }
        // Without the chat API, the mistake can be gone for another reason.
        let same = "The same prompt, as it is";
        let runs = self.lab.before.1.max(self.lab.runs);
        let mut mistakes = 0;
        for seed in 1..=runs {
            mistakes += u32::from(self.writes_badly(&prompt, seed, &is_fine)?);
        }
        let before = (mistakes, runs);
        let counts = self.lab.count_with(change, fails)?;
        self.note(same, before);
        if !is_fewer(before, counts) || !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::WrongFormat,
            "The chat template of the server writes the tools in the notation of Python, with single quotes, and not as JSON. \
             With JSON in the same place, the model gives a good answer."
                .to_owned(),
            self.engine.fix(&Remedy::CorrectTemplate),
        );
        Ok(true)
    }
}

/// The prompt with JSON in place of every tool in the notation of Python. Nothing if there is none.
fn with_json(prompt: &str, names: &[&str], texts: &[String]) -> Option<String> {
    let mut text = String::new();
    let mut rest = prompt;
    let mut is_changed = false;
    while let Some(start) = rest.find("{'") {
        let (before, object) = rest.split_at(start);
        text += before;
        let found = as_json(object).filter(|(json, length)| {
            let value = serde_json::from_str::<Value>(json).unwrap_or_default();
            let tool = value.get("function").unwrap_or(&value);
            // An earlier call has a name as well, but arguments.
            let is_tool = tool.get("arguments").is_none()
                && ["description", "parameters"].iter().any(|field| tool.get(field).is_some());
            let written = object.get(..*length).unwrap_or_default();
            is_tool
                && tool.get("name").and_then(Value::as_str).is_some_and(|name| names.contains(&name))
                && !texts.iter().any(|text| text.contains(written))
        });
        let (written, length) = found.unwrap_or_else(|| ("{".to_owned(), 1));
        is_changed |= length > 1;
        text += &written;
        rest = object.get(length..).unwrap_or_default();
    }
    text += rest;
    is_changed.then_some(text)
}

/// The object at the beginning of a text as JSON, and how long it is in the text.
fn as_json(text: &str) -> Option<(String, usize)> {
    let mut json = String::new();
    let mut word = String::new();
    let mut depth = 0_usize;
    let mut quote = None;
    let mut letters = text.char_indices();
    while let Some((at, letter)) = letters.next() {
        if let Some(end) = quote {
            match letter {
                '\\' => match letters.next()?.1 {
                    '\'' => json.push('\''),
                    next => json.extend(['\\', next]),
                },
                _ if letter == end => {
                    json.push('"');
                    quote = None;
                }
                '"' => json += "\\\"",
                _ => json.push(letter),
            }
            continue;
        }
        if letter.is_alphanumeric() || "+-._".contains(letter) {
            word.push(letter);
            continue;
        }
        json += match word.as_str() {
            "True" => "true",
            "False" => "false",
            "None" => "null",
            other => other,
        };
        word.clear();
        match letter {
            '\'' | '"' => {
                json.push('"');
                quote = Some(letter);
                continue;
            }
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.checked_sub(1)?,
            _ => {}
        }
        json.push(letter);
        if depth == 0 {
            return Some((json, at + letter.len_utf8()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::with_json;

    #[test]
    fn writes_tools_as_json_and_leaves_the_rest() {
        let tool = "{'function': {'name': 'read', 'strict': True, 'description': \"Reads \\\"a\\\", it's new\", 'most': None}}";
        let prompt = format!("Tools:\n{tool}\nSay {{'name': 'other'}} or {{'open");
        let json = "{\"function\": {\"name\": \"read\", \"strict\": true, \"description\": \"Reads \\\"a\\\", it's new\", \
                    \"most\": null}}";
        assert_eq!(
            with_json(&prompt, &["read"], &[]),
            Some(format!("Tools:\n{json}\nSay {{'name': 'other'}} or {{'open"))
        );
        assert_eq!(with_json(&prompt, &["write"], &[]), None);
        assert_eq!(with_json(json, &["read"], &[]), None);
        assert_eq!(with_json(&prompt, &["read"], &[format!("I have {tool}.")]), None);
        assert_eq!(with_json("{'name': 'read', 'arguments': {}}", &["read"], &[]), None);
    }
}
