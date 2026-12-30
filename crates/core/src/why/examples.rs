//! Values that the model takes from what the app says about a tool.
//!
//! Descriptions of tools often have examples, and a small model copies a value from them that does not exist or that has
//! nothing to do with the task.

use serde_json::Value;

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::text_of;
use crate::text::{clean, mentions};

const DESCRIPTION: &str = "/function/description";

/// A wrong value that stands in the description of the tool that the model called.
struct Copied {
    tool: usize,
    value: String,
    /// Lines of the description, counted from 0.
    lines: Vec<usize>,
}

impl Investigation<'_> {
    /// Whether the model gives a tool a value that nothing in the conversation has, only the text about this tool.
    pub(super) fn copies_from_description(&mut self) -> Result<bool, Failure> {
        let Some(copied) = self.copied_value() else { return Ok(false) };
        let Some(name) = self.chat.tools.get(copied.tool).and_then(tool_name).map(str::to_owned) else {
            return Ok(false);
        };
        let name = clean(&name, 60);
        let Some(chat) = without_lines(&self.chat, copied.tool, &copied.lines) else { return Ok(false) };
        let change = format!("Without the lines about the wrong value in the description of the tool {name}");
        if !self.try_change(&chat, change)? {
            return Ok(false);
        }
        // With less to read, the model could also pay more attention to the rest.
        if let Some(others) = other_lines(&self.chat, &copied)
            && let Some(chat) = without_lines(&self.chat, copied.tool, &others)
            && self.lab.seems_gone(&chat, "Without other lines of the same description")?
        {
            self.result.also.push(format!(
                "The description of the tool {name} is long, and the model does better with a shorter one, whichever \
                 lines are left out."
            ));
            return Ok(false);
        }
        self.result.quote = self.line_of(&copied);
        let first = copied.lines.first().map_or(0, |line| line + 1);
        self.conclude(
            CauseKind::Tools,
            format!(
                "The model takes the wrong value from the description of the tool {name}, which has it in line {first}. \
                 Nothing else in the request has this value. Without it, the model gives a good answer."
            ),
            advice(
                FixKind::Request,
                "Look whether this value exists. If it does not, take the example out of the description, or write a value \
                 there that the tool accepts.",
                true,
            ),
        );
        Ok(true)
    }

    fn copied_value(&self) -> Option<Copied> {
        const SHORTEST: usize = 3;
        let expected = match &self.lab.mistake {
            Mistake::Lacks(words) | Mistake::Contains(words) if !is_tool(&self.chat, words) => words,
            _ => return None,
        };
        let is_unwanted = matches!(self.lab.mistake, Mistake::Contains(_));
        let is_said = |value: &str| {
            let texts = self.chat.messages.iter().filter_map(text_of);
            texts.into_iter().any(|text| mentions(&text, value))
        };
        let calls = self.lab.recorded.iter().flat_map(|answer| &answer.calls);
        calls.into_iter().find_map(|call| {
            let tool = self.chat.tools.iter().position(|tool| tool_name(tool) == Some(call.name.as_str()))?;
            let text = self.chat.tools.get(tool)?.pointer(DESCRIPTION)?.as_str()?;
            let arguments = serde_json::from_str::<Value>(&call.arguments).ok()?;
            arguments.as_object()?.values().filter_map(Value::as_str).map(str::trim).find_map(|value| {
                let is_wrong = mentions(value, expected) == is_unwanted;
                if value.chars().count() < SHORTEST || value.contains('\n') || !is_wrong || is_said(value) {
                    return None;
                }
                let lines = text.lines().enumerate().filter(|(_, line)| mentions(line, value));
                let lines: Vec<usize> = lines.map(|(index, _)| index).collect();
                (!lines.is_empty()).then(|| Copied { tool, value: value.to_owned(), lines })
            })
        })
    }

    fn line_of(&self, copied: &Copied) -> Option<String> {
        let text = self.chat.tools.get(copied.tool)?.pointer(DESCRIPTION)?.as_str()?;
        let line = text.lines().find(|line| mentions(line, &copied.value))?;
        Some(clean(line, 160))
    }
}

/// The same request without these lines of a description. Nothing if hardly anything would be left.
fn without_lines(chat: &Chat, tool: usize, gone: &[usize]) -> Option<Chat> {
    let mut chat = chat.clone();
    let text = chat.tools.get_mut(tool)?.pointer_mut(DESCRIPTION)?;
    let old = text.as_str()?.to_owned();
    let kept = old.lines().enumerate().filter(|(index, _)| !gone.contains(index));
    let kept: Vec<&str> = kept.map(|(_, line)| line).collect();
    if kept.iter().all(|line| line.trim().is_empty()) {
        return None;
    }
    *text = kept.join("\n").into();
    Some(chat)
}

/// As many other lines of the same description that say something, from the end, where examples stand.
fn other_lines(chat: &Chat, copied: &Copied) -> Option<Vec<usize>> {
    let text = chat.tools.get(copied.tool)?.pointer(DESCRIPTION)?.as_str()?;
    let has_words = |line: &str| line.chars().filter(|letter| letter.is_alphabetic()).count() > 3;
    let lines: Vec<(usize, &str)> = text.lines().enumerate().collect();
    let others = lines.into_iter().rev();
    let others = others.filter(|(index, line)| !copied.lines.contains(index) && has_words(line));
    let others: Vec<usize> = others.map(|(index, _)| index).take(copied.lines.len()).collect();
    (others.len() == copied.lines.len()).then_some(others)
}
