//! Fields of a tool whose definition says too little: that they are needed, or that they are text.

use serde_json::{Map, Value};

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use super::parts;
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::Call;
use crate::text::{clean, mentions, mentions_in_json, without_thoughts};

/// A field of one of the tools.
fn definition_of<'a>(chat: &'a mut Chat, tool: &str) -> Option<&'a mut Value> {
    let tool = chat.tools.iter_mut().find(|other| tool_name(other) == Some(tool))?;
    tool.pointer_mut("/function/parameters")
}

impl Investigation<'_> {
    /// For a value that the model knew but left out: whether it gives it as soon as the definition demands the field.
    pub(super) fn demand_field(&mut self) -> Result<bool, Failure> {
        let (Mistake::Lacks(words), Some(call)) = (self.lab.mistake.clone(), self.only_call()) else {
            return Ok(false);
        };
        // If the words are nowhere, the model would only have to make up something.
        if is_tool(&self.chat, &words) || !parts::has_words(&self.chat, &words) {
            return Ok(false);
        }
        let given = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
        let mut chat = self.chat.clone();
        let Some(schema) = definition_of(&mut chat, &call.name) else { return Ok(false) };
        let known = schema.get("properties").and_then(Value::as_object);
        let names: Vec<String> = known.into_iter().flat_map(|known| known.keys().cloned()).collect();
        let missing: Vec<String> = names.into_iter().filter(|name| given.get(name).is_none()).collect();
        if missing.is_empty() {
            return Ok(false);
        }
        let with = |fields: &[&String]| {
            let mut chat = self.chat.clone();
            if let Some(schema) = definition_of(&mut chat, &call.name).and_then(Value::as_object_mut) {
                let mut needed =
                    schema.get("required").and_then(Value::as_array).cloned().unwrap_or_default();
                needed.extend(fields.iter().map(|name| Value::from(name.as_str())));
                schema.insert("required".to_owned(), needed.into());
            }
            chat
        };
        let all = with(&missing.iter().collect::<Vec<_>>());
        let tool = clean(&call.name, 60);
        if !self.lab.may_help(&all, &format!("With every field of {tool} marked as required"))? {
            return Ok(false);
        }
        let answer = self.lab.answer(&all, 1)?;
        let new = answer.calls.iter().find(|other| other.name == call.name);
        let new =
            new.and_then(|call| serde_json::from_str::<Value>(&call.arguments).ok()).unwrap_or_default();
        let has_words = |name: &&String| {
            new.get(name.as_str()).is_some_and(|value| mentions_in_json(&value.to_string(), &words))
        };
        let Some(field) = missing.iter().find(has_words) else { return Ok(false) };
        let (one, other) =
            (with(&[field]), missing.iter().find(|name| *name != field).map(|name| with(&[name])));
        let name = clean(field, 60);
        if !self.try_change(&one, format!("With {name} marked as required in the tool {tool}"))? {
            return Ok(false);
        }
        if let Some(other) = other
            && self.lab.may_help(&other, "With another field marked as required")?
        {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Tools,
            format!(
                "The model leaves out {name} in the tool {tool}, and the definition allows that: the field is not marked as \
                 required. As soon as it is, the model gives the value."
            ),
            advice(
                FixKind::Request,
                "Name the field under \"required\" in the definition of the tool, if the tool does not work without it. \
                 Otherwise say in its description when it has to be given.",
                true,
            ),
        );
        Ok(true)
    }

    /// For a text that lost its zeros on the way, such as version 1.10 or a code 007, although the definition calls the field
    /// a text. If it does not, the search for wrong rules finds that.
    pub(super) fn is_text_made_a_number(&mut self) -> Result<bool, Failure> {
        let (Mistake::Lacks(words), Some(call)) = (self.lab.mistake.clone(), self.only_call()) else {
            return Ok(false);
        };
        let given = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
        let mut fields = given.as_object().into_iter().flatten();
        let Some((field, _)) = fields.find(|(_, value)| loses_zeros(value, &words)) else { return Ok(false) };
        let mut chat = self.chat.clone();
        let rules = definition_of(&mut chat, &call.name)
            .and_then(|schema| schema.get("properties")?.get(field)?.as_object());
        let is_text = |rules: &&Map<String, Value>| {
            rules.get("type").and_then(Value::as_str) == Some("string")
                && ["enum", "const", "pattern"].iter().all(|rule| !rules.contains_key(*rule))
        };
        if !rules.as_ref().is_some_and(is_text) {
            return Ok(false);
        }
        // Only what the model wrote shows who made a number of it.
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        let written = self.engine.write(&prompt, &self.lab.writing(&self.chat, 1, true))?;
        if !written.is_ok_and(|text| mentions(without_thoughts(&prompt, &text), &words)) {
            return Ok(false);
        }
        let (tool, field) = (clean(&call.name, 60), clean(field, 60));
        self.conclude(
            CauseKind::AnswerChanged,
            format!(
                "The definition of the tool {tool} calls {field} a text, but it arrives as a number, and a number has no \
                 zeros at its beginning or end. The server, or a program between it and your app, turns the text into a \
                 number."
            ),
            advice(
                FixKind::Option,
                "Update the server, or use another parser for the calls of this model. Until then, let the value have a \
                 letter in it, such as v1.10.",
                false,
            ),
        );
        self.is_only_likely();
        Ok(true)
    }

    /// The call of the recorded answer, if it is the only one.
    fn only_call(&self) -> Option<Call> {
        match self.lab.recorded.as_ref()?.calls.as_slice() {
            [call] => Some(call.clone()),
            _ => None,
        }
    }
}

/// Whether a value is the number that these words are, but not written like them.
fn loses_zeros(value: &Value, words: &str) -> bool {
    let words = words.trim();
    let is_number = words.chars().all(|letter| letter.is_ascii_digit() || letter == '.');
    // Longer ones lose digits as well, which has another reason.
    is_number
        && words.len() <= 15
        && value.is_number()
        && format!("{value}") != words
        && value.as_f64().is_some_and(|number| words.parse() == Ok(number))
        && (words.starts_with('0') || words.contains('.'))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::loses_zeros;

    #[test]
    fn a_number_can_lose_its_zeros() {
        assert!(loses_zeros(&json!(1.1), "1.10") && loses_zeros(&json!(7), "007"));
        assert!(!loses_zeros(&json!(1.1), "1.1") && !loses_zeros(&json!(8), "007"));
        assert!(!loses_zeros(&json!("1.1"), "1.10") && !loses_zeros(&json!(1000), "1,000"));
    }
}
