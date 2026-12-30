//! Values that the model takes from what the app says about a tool.
//!
//! Descriptions of tools often have examples, and a small model copies a value from them that does not exist or that has
//! nothing to do with the task.

use serde_json::Value;

use super::CauseKind;
use super::absent::third_value;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use super::parts;
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::text::{clean, mentions};

const DESCRIPTION: &str = "/function/description";
const ADVICE: &str = "Look whether this value exists. If it does not, take the example out of the description, or write a \
                      value there that the tool accepts.";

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
        if self.copies_expected(&copied, &name)? {
            return Ok(true);
        }
        let Some(chat) = without_lines(&self.chat, copied.tool, &copied.lines) else { return Ok(false) };
        // Without lines to compare with, nothing would be shown, and every answer takes the whole prompt.
        if other_lines(&self.chat, &copied).is_none() {
            return Ok(false);
        }
        let change =
            format!("Without the examples with the wrong value in the description of the tool {name}");
        if !self.try_change(&chat, change)? {
            return Ok(false);
        }
        if self.helps_without_others(&copied, &name)? {
            return Ok(false);
        }
        self.result.quote = self.line_of(&copied);
        let first = self.first_line_of(&copied).map_or(0, |line| line + 1);
        self.conclude(
            CauseKind::Tools,
            format!(
                "The model takes the wrong value from the description of the tool {name}, which has it in line {first}. \
                 Nothing else in the request has this value. Without it, the model gives a good answer."
            ),
            advice(FixKind::Request, ADVICE, true),
        );
        Ok(true)
    }

    /// Whether the model also does better without other lines of the description, or this cannot be found out.
    fn helps_without_others(&mut self, copied: &Copied, name: &str) -> Result<bool, Failure> {
        // With less to read, the model could also pay more attention to the rest.
        let others = other_lines(&self.chat, copied);
        let Some(chat) = others.and_then(|others| without_lines(&self.chat, copied.tool, &others)) else {
            return Ok(true);
        };
        let helps = self.lab.seems_gone(&chat, "Without other lines of the same description")?;
        if helps {
            self.result.also.push(format!(
                "The description of the tool {name} is long, and the model does better with a shorter one, whichever \
                 lines are left out."
            ));
        }
        Ok(helps)
    }

    /// Whether the model copies the expected value as well, if that is in the example. It has to be named elsewhere in the
    /// request already, so that nothing new is said.
    fn copies_expected(&mut self, copied: &Copied, name: &str) -> Result<bool, Failure> {
        let Mistake::Lacks(expected) = self.lab.mistake.clone() else { return Ok(false) };
        let mut chat = self.chat.clone();
        let Some(text) = chat.tools.get_mut(copied.tool).and_then(|tool| tool.pointer_mut(DESCRIPTION))
        else {
            return Ok(false);
        };
        let old = text.as_str().unwrap_or_default().to_owned();
        let others = old.lines().filter(|line| !mentions(line, &copied.value)).collect::<Vec<_>>().join("\n");
        if !old.contains(&copied.value) || !mentions(&others, &expected) {
            return Ok(false);
        }
        *text = old.replace(&copied.value, &expected).into();
        let change = format!(
            "With what you expected in place of the wrong value in the description of the tool {name}"
        );
        if !self.try_change(&chat, change)? {
            return Ok(false);
        }
        // The new words could also only make a rule clearer. A model that copies writes any value from there.
        let third = third_value(&copied.value);
        if let Some(text) = chat.tools.get_mut(copied.tool).and_then(|tool| tool.pointer_mut(DESCRIPTION)) {
            *text = old.replace(&copied.value, &third).into();
        }
        let is_written = Mistake::Lacks(third);
        let change = "With a third value there, and in the answer";
        let counts = self.lab.count_with(change, |seed| {
            Ok(!is_written.is_corrected_by(&self.lab.answer(&chat, seed)?, &chat))
        })?;
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        self.result.quote = self.line_of(copied);
        let first = self.first_line_of(copied).map_or(0, |line| line + 1);
        self.conclude(
            CauseKind::Tools,
            format!(
                "The model copies the wrong value from the description of the tool {name}, which has it in line {first}. \
                 Nothing else in the request has this value. With what you expected in its place, the model writes that."
            ),
            advice(FixKind::Request, ADVICE, true),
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
        let calls = self.lab.recorded.iter().flat_map(|answer| &answer.calls);
        calls.into_iter().find_map(|call| {
            let tool = self.chat.tools.iter().position(|tool| tool_name(tool) == Some(call.name.as_str()))?;
            let text = self.chat.tools.get(tool)?.pointer(DESCRIPTION)?.as_str()?;
            let arguments = serde_json::from_str::<Value>(&call.arguments).ok()?;
            let values: Vec<&str> =
                arguments.as_object()?.values().filter_map(Value::as_str).map(str::trim).collect();
            // With several values, another one can be the wrong one, unless the tool names the right one as well.
            if !is_unwanted && values.len() > 1 && !mentions(text, expected) {
                return None;
            }
            // All of the request but this text.
            let mut rest = self.chat.clone();
            *rest.tools.get_mut(tool)?.pointer_mut(DESCRIPTION)? = Value::Null;
            let is_said = |value: &str| parts::has_words(&rest, value);
            values.into_iter().find_map(|value| {
                let is_wrong = mentions(value, expected) == is_unwanted;
                if value.chars().count() < SHORTEST || value.contains('\n') || !is_wrong || is_said(value) {
                    return None;
                }
                // One of the values that the tool offers is no example, however wrong it is here.
                if text.lines().any(|line| is_offered(line, value)) {
                    return None;
                }
                let lines = with_examples(text, |line| mentions(line, value));
                (!lines.is_empty()).then(|| Copied { tool, value: value.to_owned(), lines })
            })
        })
    }

    fn first_line_of(&self, copied: &Copied) -> Option<usize> {
        let text = self.chat.tools.get(copied.tool)?.pointer(DESCRIPTION)?.as_str()?;
        text.lines().position(|line| mentions(line, &copied.value))
    }

    fn line_of(&self, copied: &Copied) -> Option<String> {
        let text = self.chat.tools.get(copied.tool)?.pointer(DESCRIPTION)?.as_str()?;
        let line = text.lines().find(|line| mentions(line, &copied.value))?;
        Some(clean(line, 160))
    }
}

/// Whether this line is a point of a list that begins with the value.
fn is_offered(line: &str, value: &str) -> bool {
    let is_mark = |letter: char| "-*+\u{2022}.) `\"'".contains(letter) || letter.is_ascii_digit();
    let line = line.trim();
    let point = line.trim_start_matches(is_mark);
    point.len() < line.len() && point.to_lowercase().starts_with(&value.to_lowercase())
}

/// The lines that `is_wanted` chooses. If they are in a block between two marks, such as `<example>` and `</example>`, all
/// blocks with these marks: without one of its lines, an example makes no sense, and the others are often made up as well.
fn with_examples(text: &str, is_wanted: impl Fn(&str) -> bool) -> Vec<usize> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut blocks: Vec<(&str, usize, usize)> = Vec::new();
    for (start, line) in lines.iter().enumerate() {
        let Some(name) = line.strip_prefix('<').and_then(|rest| rest.strip_suffix('>')) else { continue };
        let is_name =
            !name.is_empty() && name.chars().all(|letter| letter.is_alphanumeric() || letter == '_');
        let is_end =
            |line: &&str| line.strip_prefix("</").and_then(|rest| rest.strip_suffix('>')) == Some(name);
        // Blocks inside another one belong to it.
        if is_name
            && blocks.last().is_none_or(|(_, _, end)| start > *end)
            && let Some(length) = lines.iter().skip(start).position(is_end)
        {
            blocks.push((name, start, start + length));
        }
    }
    let wanted: Vec<usize> =
        lines.iter().enumerate().filter(|(_, line)| is_wanted(line)).map(|(index, _)| index).collect();
    let names: Vec<&str> = blocks
        .iter()
        .filter(|(_, start, end)| wanted.iter().any(|line| (*start..=*end).contains(line)))
        .map(|(name, ..)| *name)
        .collect();
    let is_in_example = |line: usize| {
        blocks.iter().any(|(name, start, end)| names.contains(name) && (*start..=*end).contains(&line))
    };
    (0..lines.len()).filter(|line| wanted.contains(line) || is_in_example(*line)).collect()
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

#[cfg(test)]
mod tests {
    use super::{is_offered, with_examples};

    #[test]
    fn takes_whole_examples_and_their_like() {
        let text = "Starts an agent.\n<example>\nuse reviewer\n<note>\nreviewer is best\n</note>\n</example>\nBe exact.\n\
                    <example>\nuse greeter\n</example>\n<rule>\nnever twice\n</rule>";
        assert_eq!(with_examples(text, |line| line.contains("reviewer")), [1, 2, 3, 4, 5, 6, 8, 9, 10]);
        assert_eq!(with_examples(text, |line| line.contains("exact")), [7]);
        assert!(is_offered("- **reviewer**: looks".replace("**", "").as_str(), "reviewer"));
        assert!(is_offered("1. `reviewer`", "reviewer") && !is_offered("use reviewer", "reviewer"));
        assert_eq!(with_examples("Use a <b> or c.\n<b>\nopen", |line| line.contains("open")), [2]);
    }
}
