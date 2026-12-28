//! What can be seen in a request without any experiment.

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use super::parts;
use crate::report::FixKind;
use crate::session::{role, text_of};

/// What programs write if they turn data into text without saying how.
const NO_DATA: [&str; 8] =
    ["[object Object]", "[object Promise]", "[object Response]", "undefined", "null", "None", "NaN", "<nil>"];

enum Gap {
    /// The result is only this, which says nothing.
    Placeholder(&'static str),
    Object,
    Empty,
    CutOff,
}

impl Gap {
    /// Whether nobody could want this. A tool that only does something has nothing to say, and one that reads a file often
    /// shows only a part of it.
    fn is_certain(&self) -> bool {
        matches!(self, Self::Placeholder(_) | Self::Object)
    }
}

/// Before the experiments, only what is certain counts. After them, nothing else explains the mistake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum When {
    First,
    Last,
}

impl Investigation<'_> {
    /// Whether the tools that were asked last gave nothing that the answer could come from.
    pub(super) fn has_no_data(&mut self, when: When) -> bool {
        let Mistake::Lacks(words) = &self.lab.mistake else { return false };
        if is_tool(&self.chat, words) || parts::has_words(&self.chat, words) {
            return false;
        }
        let steps = self.chat.messages.iter().enumerate().rev();
        let mut results = steps.take_while(|(_, message)| role(message) == "tool");
        let found = results.find_map(|(index, message)| Some((index, gap(&text_of(message)?)?)));
        let Some((index, gap)) = found.filter(|(_, gap)| when == When::Last || gap.is_certain()) else {
            return false;
        };
        let name = parts::name_of_message(&self.chat, index);
        let nowhere = "What you expected is nowhere in the request, so the model could not know it.";
        let (summary, text) = match gap {
            Gap::Placeholder("[object Object]") => (
                format!(
                    "In {name}, there is only \"[object Object]\". The data got lost when the app or the tool turned it \
                     into text. {nowhere}"
                ),
                "Turn the result of the tool into JSON before it goes into the conversation. In JavaScript, that is \
                 JSON.stringify.",
            ),
            Gap::Placeholder(only) => (
                format!("In {name}, there is only \"{only}\" and no data. {nowhere}"),
                "Look why the tool returned nothing, and let it say so in words.",
            ),
            Gap::Object => (
                format!(
                    "In {name}, there is only the name of an object of a program, and not its data. {nowhere}"
                ),
                "Turn the result of the tool into text or JSON before it goes into the conversation.",
            ),
            Gap::Empty => (
                format!("There is nothing in {name}. {nowhere}"),
                "Look why the tool returned nothing, and let it say so in words.",
            ),
            Gap::CutOff => (
                format!("The app or the tool cut off a part of {name}. {nowhere}"),
                "Let the tool return more, or only the part that matters.",
            ),
        };
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, false));
        true
    }

    /// Whether the app received the number that the person expected, but with less precision.
    pub(super) fn is_rounded(&self) -> bool {
        let (Mistake::Lacks(words), Some(recorded)) = (&self.lab.mistake, &self.lab.recorded) else {
            return false;
        };
        is_long_number(words) && {
            let texts = recorded.calls.iter().map(|call| &call.arguments).chain([&recorded.text]);
            let numbers = |text: &str| {
                let numbers = text.split(|letter: char| !letter.is_ascii_digit() && !".eE+".contains(letter));
                numbers.map(str::to_owned).collect::<Vec<_>>()
            };
            let value = words.parse::<f64>().ok();
            texts.flat_map(|text| numbers(text)).any(|number| {
                let other = number.trim_end_matches('.').parse::<f64>().ok();
                number != *words && other.is_some() && other == value
            })
        }
    }
}

/// Whether a number has more digits than most programs keep.
fn is_long_number(words: &str) -> bool {
    words.len() > 15 && words.chars().all(|letter| letter.is_ascii_digit())
}

fn gap(text: &str) -> Option<Gap> {
    let text = text.trim();
    if text.is_empty() {
        return Some(Gap::Empty);
    }
    if let Some(only) = NO_DATA.into_iter().find(|only| *only == text.trim_matches('"')) {
        return Some(Gap::Placeholder(only));
    }
    if text.starts_with('<') && text.contains(" object at 0x") && text.ends_with('>') && !text.contains('\n')
    {
        return Some(Gap::Object);
    }
    let is_mark = |line: &str| {
        let line = line.trim().to_lowercase();
        let is_short = line.len() < 120;
        is_short && line.contains("truncated") && line.starts_with(['[', '(', '<', '.', '…', '*'])
    };
    text.lines().any(is_mark).then_some(Gap::CutOff)
}

#[cfg(test)]
mod tests {
    use super::{Gap, gap};

    #[test]
    fn sees_a_result_without_data() {
        assert!(matches!(gap("[object Object]"), Some(Gap::Placeholder("[object Object]"))));
        assert!(matches!(gap(" \n"), Some(Gap::Empty)));
        assert!(matches!(gap("<app.Row object at 0x7f10>"), Some(Gap::Object)));
        assert!(matches!(gap("a\n[output truncated]"), Some(Gap::CutOff)));
        for text in ["null pointer in line 3", "The list was truncated by hand.", "[]", "0"] {
            assert!(gap(text).is_none(), "{text}");
        }
    }
}
