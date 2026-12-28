//! What can be seen in a request without any experiment.

use serde_json::Value;

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, Problem, is_tool};
use super::parts::{self, Unit};
use super::suspects::contradiction;
use crate::report::FixKind;
use crate::session::{role, text_of};
use crate::text::{clean, mentions};

/// What JavaScript makes of an object.
const OBJECT: &str = "[object Object]";
/// What programs write if they turn data into text without saying how, or if there is none.
const NO_DATA: [&str; 8] =
    [OBJECT, "[object Promise]", "[object Response]", "undefined", "null", "None", "NaN", "<nil>"];

enum Gap {
    /// The result is only this, which says nothing.
    Placeholder(&'static str),
    Object,
    Empty,
    CutOff,
}

impl Investigation<'_> {
    /// Names the setting of the app where a context should be raised, because it has priority over that of the server.
    pub(super) fn mind_own_context(&mut self) {
        let options = self.chat.extra.get("options").and_then(|options| options.get("num_ctx"));
        if options.or_else(|| self.chat.extra.get("num_ctx")).is_none() {
            return;
        }
        let Some(fix) = &mut self.result.fix else { return };
        let needed =
            fix.command.as_deref().and_then(|command| command.strip_prefix("OLLAMA_CONTEXT_LENGTH="));
        if let Some(needed) = needed {
            fix.command = Some(format!("\"num_ctx\": {needed}"));
            "Raise num_ctx in the settings of the app. It has priority over the settings of Ollama. This uses more memory."
                .clone_into(&mut fix.summary);
            fix.kind = FixKind::Request;
            fix.needs_restart = false;
        }
    }

    /// Whether an answer without a tool only repeats numbers from earlier in the conversation. Then the model did not need a
    /// tool, and a long search would look for the cause of a good answer.
    pub(super) fn is_known_already(&mut self) -> bool {
        let (Mistake::NoTool, Some(recorded)) = (&self.lab.mistake, &self.lab.recorded) else { return false };
        let last = parts::question(&self.chat);
        let asked = last.and_then(|index| text_of(self.chat.messages.get(index)?)).unwrap_or_default();
        let numbers = numbers_in(&recorded.text).into_iter().filter(|number| !mentions(&asked, number));
        let place_of = |number: &str| {
            let earlier = self.chat.messages.iter().enumerate().filter(|(index, _)| Some(*index) != last);
            earlier.rev().find_map(|(index, message)| {
                let line = text_of(message)?.lines().position(|line| mentions(line, number))?;
                Some(Unit::Lines(index, line, line + 1))
            })
        };
        let places: Option<Vec<Unit>> = numbers.map(|number| place_of(&number)).collect();
        let Some(place) = places.and_then(|places| places.into_iter().next()) else { return false };
        self.result.also.push(format!(
            "The model answered without a tool, and what it says is already in the conversation, such as in {}. If it \
             should have used one all the same, name the tool with --expected.",
            parts::names(&self.chat, &[place])
        ));
        self.is_known = true;
        true
    }

    /// Names two lines that say the same with different values, if the model took the wrong one.
    pub(super) fn note_contradiction(&mut self) {
        let kind = self.result.cause.as_ref().map(|cause| cause.kind);
        let (Mistake::Lacks(words), None | Some(CauseKind::Conversation)) = (&self.lab.mistake, kind) else {
            return;
        };
        if let Some((right, other)) = contradiction(&self.chat, words) {
            let (right, other) = (parts::names(&self.chat, &[right]), parts::names(&self.chat, &[other]));
            self.result.also.push(format!(
                "Two places contradict each other: {right} has what you expected, and {other} says the same with another \
                 value. If one is out of date, remove it."
            ));
        }
    }

    /// What can be seen in the answer and could matter, whatever the cause is.
    pub(super) fn note_details(&mut self) {
        let Some(answer) = &self.lab.recorded else { return };
        if let Mistake::BadArguments { tool, problem: Problem::WrongType(field) } = &self.lab.mistake {
            let got = answer.calls.iter().find(|call| call.name == *tool);
            let got = got.and_then(|call| serde_json::from_str::<Value>(&call.arguments).ok());
            if got
                .is_some_and(|got| got.get(field).is_some_and(|value| value.is_object() || value.is_array()))
            {
                self.result.also.push(format!(
                    "{} arrived as an object or a list. If the model wrote it as a text, the server has read that text once \
                     too often.",
                    clean(field, 60)
                ));
            }
        }
        let is_twice = answer.calls.iter().enumerate().any(|(index, call)| {
            answer
                .calls
                .iter()
                .take(index)
                .any(|other| other.name == call.name && other.arguments == call.arguments)
        });
        if is_twice {
            self.result.also.push(
                "The answer has the same call twice. If the tool changes something, look that your app does not run it \
                 twice."
                    .to_owned(),
            );
        }
    }

    /// Whether the last results are what a program makes of data that it cannot turn into text. Nobody wants that, so this
    /// needs no experiment.
    pub(super) fn has_lost_data(&mut self) -> bool {
        let is_about_data = match &self.lab.mistake {
            Mistake::Lacks(words) => !is_tool(&self.chat, words) && !parts::has_words(&self.chat, words),
            Mistake::Repeated(_) => true,
            _ => false,
        };
        let Some((index, gap)) = self.last_gap().filter(|_| is_about_data) else { return false };
        let name = parts::name_of_message(&self.chat, index);
        let effect = if matches!(self.lab.mistake, Mistake::Repeated(_)) {
            "So the model asked for it once more."
        } else {
            "What you expected is nowhere in the request."
        };
        let (summary, text) = match gap {
            Gap::Placeholder(OBJECT) => (
                format!(
                    "In {name}, there is only \"{OBJECT}\". The data got lost when the app or the tool turned it into \
                     text. {effect}"
                ),
                "Turn the result of the tool into JSON before it goes into the conversation. In JavaScript, that is \
                 JSON.stringify.",
            ),
            Gap::Object => (
                format!(
                    "In {name}, there is only the name of an object of a program, and not its data. {effect}"
                ),
                "Turn the result of the tool into text or JSON before it goes into the conversation.",
            ),
            _ => return false,
        };
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, false));
        true
    }

    /// Whether the last result of a tool has no data, or only a part of it. A tool that only does something has nothing to
    /// say, so this is a cause only if the model had to answer a question from there, and else no more than a note.
    pub(super) fn has_empty_result(&mut self) {
        let Mistake::Lacks(words) = &self.lab.mistake else { return };
        if is_tool(&self.chat, words) || parts::has_words(&self.chat, words) {
            return;
        }
        if let Some(index) = self.chat.messages.len().checked_sub(1)
            && self
                .chat
                .messages
                .get(index)
                .filter(|message| role(message) == "tool")
                .and_then(text_of)
                .is_some_and(|text| ["[]", "{}"].contains(&text.trim()))
        {
            self.result.also.push(format!(
                "The tool found nothing: there is only an empty list or object in {}. If there is something to find, look \
                 what it searched for.",
                parts::name_of_message(&self.chat, index)
            ));
        }
        let Some((index, gap)) = self.last_gap() else { return };
        let name = parts::name_of_message(&self.chat, index);
        let what = match gap {
            Gap::Empty => format!("There is nothing in {name}."),
            Gap::CutOff => format!("The app or the tool cut off a part of {name}."),
            Gap::Placeholder(only) => format!("In {name}, there is only \"{only}\"."),
            Gap::Object => return,
        };
        let nowhere = "What you expected is nowhere in the request.";
        let asked = parts::question(&self.chat).and_then(|index| text_of(self.chat.messages.get(index)?));
        let is_question = asked.is_some_and(|text| text.trim_end().ends_with(['?', '\u{ff1f}', '\u{61f}']));
        if is_question && self.lab.recorded.as_ref().is_some_and(|answer| answer.calls.is_empty()) {
            let text = "Look why the tool did not return it, and let it say so in words if there is nothing.";
            self.conclude(
                CauseKind::Conversation,
                format!("{what} {nowhere}"),
                advice(FixKind::Request, text, false),
            );
            return;
        }
        self.result.also.push(format!(
            "{what} {nowhere} If it should have come from there, look why the tool did not return it."
        ));
    }

    /// The last of the results that the model got after its last call, if it has no data.
    fn last_gap(&self) -> Option<(usize, Gap)> {
        let steps = self.chat.messages.iter().enumerate().rev();
        let mut results = steps.take_while(|(_, message)| role(message) == "tool");
        results.find_map(|(index, message)| Some((index, gap(&text_of(message)?)?)))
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

/// The numbers in a text that hardly anybody writes by chance, such as prices, times and dates.
fn numbers_in(text: &str) -> Vec<String> {
    let is_part = |letter: char| letter.is_ascii_digit() || ".,:-/".contains(letter);
    let numbers = text.split(|letter: char| !is_part(letter));
    let numbers = numbers.map(|number| number.trim_matches(|letter: char| !letter.is_ascii_digit()));
    numbers.filter(|number| number.len() > 1).map(str::to_owned).collect()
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
    use super::{Gap, gap, numbers_in};

    #[test]
    fn finds_the_numbers_that_nobody_writes_by_chance() {
        assert_eq!(numbers_in("1. It is 10.00 GBP, until 17:42 (platform 3)."), ["10.00", "17:42"]);
        assert!(numbers_in("Step 2 - done.").is_empty());
    }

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
