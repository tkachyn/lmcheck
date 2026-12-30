//! What can be seen in a request without any experiment.

use serde_json::Value;

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::missing::can_be_calculated;
use super::mistake::{Mistake, Problem, is_tool};
use super::parts::{self, Unit};
use super::results::SUCCESSES;
use super::suspects::contradiction;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::{role, text_of};
use crate::text::{clean, mentions};

/// What JavaScript makes of an object.
const OBJECT: &str = "[object Object]";
/// What programs write if they turn data into text without saying how, or if there is none.
const NO_DATA: [&str; 8] =
    [OBJECT, "[object Promise]", "[object Response]", "undefined", "null", "None", "NaN", "<nil>"];

pub(super) enum Gap {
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
            let mut earlier = self.chat.messages.iter().enumerate().filter(|(index, _)| Some(*index) != last);
            earlier.find_map(|(index, message)| {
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
        if self.lab.unreadable.get() > 0 {
            self.result.also.push(
                "In some attempts the server reported an error because it could not read what the model wrote. The same can \
                 happen in your app: let it ask again then."
                    .to_owned(),
            );
        }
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
        let Some((index, gap)) = self.last_gap().filter(|_| is_about_data) else {
            return self.has_only_a_status();
        };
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

    /// Whether the model had to answer from a result that says only that the call worked, although the tool is there to read
    /// something.
    fn has_only_a_status(&mut self) -> bool {
        const LONGEST: usize = 8;
        let Mistake::Lacks(words) = &self.lab.mistake else { return false };
        let [.., step, result] = self.chat.messages.as_slice() else { return false };
        let (Some(calls), Some(text)) = (step.get("tool_calls").and_then(Value::as_array), text_of(result))
        else {
            return false;
        };
        let [call] = calls.as_slice() else { return false };
        let Some(name) = tool_name(call).map(str::to_owned) else { return false };
        let small = text.to_lowercase();
        let mut said = small.split(|letter: char| !letter.is_alphanumeric());
        let is_success = |word: &str| {
            let rest = SUCCESSES.iter().find_map(|success| word.strip_prefix(success));
            word == "ok" || rest.is_some_and(|rest| ["", "d", "ful", "fully"].contains(&rest))
        };
        let is_status = said.any(is_success)
            && text.split_whitespace().count() <= LONGEST
            && !text.contains(|letter: char| letter.is_ascii_digit() || letter == ':');
        if role(result) != "tool"
            || !is_status
            || is_tool(&self.chat, words)
            || parts::has_words(&self.chat, words)
            || !self.is_for_reading(&name)
        {
            return false;
        }
        let place = parts::name_of_message(&self.chat, self.chat.messages.len() - 1);
        // For a tool that reads a state, such a sentence can be all there is to read.
        if ["status", "state"].iter().any(|word| name.to_lowercase().contains(word)) {
            self.result.also.push(format!(
                "In {place}, there is only a sentence that says that something worked. If the tool should give more, look \
                 what the app does with its answer."
            ));
            return false;
        }
        self.result.quote = Some(clean(&text, 160));
        let summary = format!(
            "In {place}, there is only a sentence that says that the call worked, and none of the data that the tool is \
             there to read. So the model had to guess, or to take its answer from another place."
        );
        let text = "Let the app put the whole content of the result into the message. Look where it turns the answer of the \
                    tool into a text: some programs write a fixed sentence there if they do not know the form of the data.";
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, false));
        self.is_only_likely();
        true
    }

    /// Whether the name of a tool or its description begins with a word for reading.
    pub(super) fn is_for_reading(&self, name: &str) -> bool {
        const READS: [&str; 14] = [
            "get", "read", "list", "search", "find", "fetch", "look", "lookup", "query", "show", "view",
            "describe", "count", "load",
        ];
        let first = |text: &str| {
            let word = text.split(|letter: char| !letter.is_alphabetic()).find(|word| !word.is_empty());
            word.map(|word| word.to_lowercase().trim_end_matches('s').to_owned()).unwrap_or_default()
        };
        let tool = self.chat.tools.iter().find(|tool| tool_name(tool) == Some(name));
        let description = tool.and_then(|tool| tool.pointer("/function/description")?.as_str());
        let said = description.map(first).unwrap_or_default();
        // Some apps write the name of the server in front.
        let own = name.rsplit("__").next().unwrap_or(name);
        [said, first(own)].iter().any(|word| READS.contains(&word.as_str()))
    }

    /// Whether the app passed on only the start of a result, without a mark, and what the person expected is nowhere.
    pub(super) fn has_cut_result(&mut self) -> bool {
        let Mistake::Lacks(words) = &self.lab.mistake else { return false };
        if is_tool(&self.chat, words)
            || parts::has_words(&self.chat, words)
            || can_be_calculated(&self.chat, words)
        {
            return false;
        }
        let results = self.chat.messages.iter().enumerate().filter(|(_, message)| role(message) == "tool");
        let found =
            results.rev().find_map(|(index, message)| Some((index, length_if_cut(&text_of(message)?)?)));
        let Some((index, length)) = found else { return false };
        let name = parts::name_of_message(&self.chat, index);
        let is_last = index + 1 == self.chat.messages.len();
        // What an older result says has nothing to do with the answer if the rest of the request is about the same thing.
        let is_asked = self.is_about_question(index);
        let is_marked = text_of(self.chat.messages.get(index).unwrap_or(&Value::Null))
            .is_some_and(|text| text.trim_end().ends_with("...") || text.trim_end().ends_with('\u{2026}'));
        if !is_last && (!(is_asked || is_marked) || !self.asks_for_unknown(words) || self.is_subject_told()) {
            // The answer may have nothing to do with it.
            self.result.also.push(format!(
                "In {name}, the end seems to be missing: it stops in the middle, after {length} characters. What you expected \
                 is nowhere in the request."
            ));
            return false;
        }
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The app or the tool passed on only the start of {name}: it stops in the middle, after {length} \
                 characters. What you expected is nowhere in the request."
            ),
            advice(
                FixKind::Request,
                "Raise the limit for the results of tools in the app, or let the tool return only what the question needs.",
                false,
            ),
        );
        self.is_only_likely();
        true
    }

    /// Whether these words have a number in them that is nowhere in the request. Then the model cannot know it. A name can
    /// also be an answer that everybody knows.
    pub(super) fn asks_for_unknown(&self, words: &str) -> bool {
        let has_number = |word: &str| word.chars().any(|letter| letter.is_ascii_digit());
        words.split_whitespace().any(|word| has_number(word) && !parts::has_words(&self.chat, word))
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

/// The length of a text that somebody cut off: JSON that ends too early, or a round number of characters that does not end
/// where a sentence, a line or a list does.
pub(super) fn length_if_cut(text: &str) -> Option<usize> {
    /// Shorter results can have such a length by chance.
    const LEAST: usize = 200;
    /// The dots that a program puts in the place of the rest.
    const MARK: usize = 3;
    let length = text.chars().count();
    if text.trim_start().starts_with(['{', '['])
        && serde_json::from_str::<Value>(text).is_err_and(|error| error.is_eof())
    {
        return Some(length);
    }
    let shown = text.trim_end_matches(['.', '\u{2026}']);
    let is_round =
        |length: usize| length >= LEAST && (length.is_multiple_of(100) || length.is_power_of_two());
    // One of a hundred texts has a round length by chance. If its last line has a name and a value, it is complete.
    let is_pair = |line: &str| {
        let pair = line.split_once(": ").or_else(|| line.split_once(" = "));
        pair.is_some_and(|(name, value)| !name.contains([',', ';']) && !value.trim().is_empty())
    };
    let is_whole = text.lines().count() > 1 && text.lines().last().is_some_and(is_pair);
    let lengths = [length, text.len(), shown.chars().count(), shown.len()];
    let ends_inside = shown.ends_with(|letter: char| letter.is_alphanumeric() || ",;:-(/".contains(letter));
    // Whoever writes a sentence that trails off does not begin a line with it.
    let is_marked = length >= LEAST && length - shown.chars().count() == MARK && text.lines().count() > 2;
    let is_marked = is_marked || (length >= LEAST && text.ends_with('\u{2026}'));
    (ends_inside && (is_marked || (!is_whole && lengths.into_iter().any(is_round)))).then_some(length)
}

pub(super) fn gap(text: &str) -> Option<Gap> {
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
    use super::{Gap, gap, length_if_cut, numbers_in};

    #[test]
    fn sees_that_a_result_was_cut_off() {
        let long = "14:30 Costa, Nero ".repeat(40);
        let start = |length| long.chars().take(length).collect::<String>();
        assert_eq!(length_if_cut(&start(500)), Some(500));
        assert_eq!(length_if_cut(&format!("{}...", start(500))), Some(503));
        assert_eq!(length_if_cut(&start(487)), None);
        assert_eq!(length_if_cut(&format!("{}.", start(499))), None);
        assert_eq!(length_if_cut("{\"rows\": [{\"name\": \"Co"), Some(22));
        assert_eq!(length_if_cut("{\"rows\": []}"), None);
        assert_eq!(length_if_cut("[see page 2] All is well"), None);
    }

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
