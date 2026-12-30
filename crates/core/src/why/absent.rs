//! Whether the app never sent what the answer needs: it is in the request only in another form, or nowhere.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::CauseKind;
use super::facts::{Gap, gap, length_if_cut};
use super::investigation::{Investigation, advice};
use super::missing::can_be_calculated;
use super::mistake::{Mistake, contains, is_tool};
use super::names::{is_code, names_in, only_a_mark};
use super::parts;
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::ModelAnswer;
use crate::session::history::only_earlier;
use crate::session::{has_images, is_rules, role, text_of};
use crate::text::{clean, mentions};

pub(super) const NOWHERE: &str = "Nothing in the request says what you expected";

/// For a note about a list that a program has cut.
pub(super) const LEFT_OUT: &str = "says that a part of it was left out";

impl Investigation<'_> {
    /// Writes the expected words as the person knows them where the app sent them in another form, such as with other signs
    /// in place of some letters.
    pub(super) fn correct_form(&mut self) -> Result<bool, Failure> {
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return Ok(false) };
        if parts::has_words(&self.chat, &words) || is_tool(&self.chat, &words) {
            return Ok(false);
        }
        let mut chat = self.chat.clone();
        let mut found = None;
        for (index, message) in chat.messages.iter_mut().enumerate() {
            let Some(text) = text_of(message).filter(|_| role(message) != "assistant") else { continue };
            let Some(form) = other_form(&text, &words) else { continue };
            parts::set_text(message, &text.replace(form, &words));
            found = Some((index, form.to_owned()));
        }
        let Some((index, form)) = found else { return self.correct_tool_name(&words) };
        if self.has_other_spelling(&form, &words) {
            return Ok(true);
        }
        let place = parts::name_of_message(&self.chat, index);
        let summary = format!(
            "What you expected is in {place}, but written in another way: \"{}\" in place of \"{}\".",
            clean(&form, 60),
            clean(&words, 60)
        );
        if !self.try_change(&chat, format!("With \"{}\" in {place}", clean(&words, 60)))? {
            self.result.also.push(summary);
            return Ok(false);
        }
        let text = if is_damaged(&form) {
            "Look at how the app reads and writes this text. A conversion on its way into the request changes the letters."
        } else {
            "Look which of the two is right, and correct the other one."
        };
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// The same for the name of a tool.
    fn correct_tool_name(&mut self, words: &str) -> Result<bool, Failure> {
        let names = self.chat.tools.iter().map(tool_name);
        let found = names.enumerate().find_map(|(index, name)| Some((index, other_form(name?, words)?)));
        let Some((index, form)) = found.map(|(index, form)| (index, form.to_owned())) else {
            return Ok(false);
        };
        if self.has_other_spelling(&form, words) {
            return Ok(true);
        }
        let mut chat = self.chat.clone();
        if let Some(name) = chat.tools.get_mut(index).and_then(|tool| tool.pointer_mut("/function/name")) {
            *name = words.into();
        }
        let (sent, expected) = (clean(&form, 60), clean(words, 60));
        if !self.try_change(&chat, format!("With the name {expected} for the tool {sent}"))? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Tools,
            format!(
                "Your app offers this tool as {sent}, and not as {expected}, so the model calls it like that."
            ),
            advice(FixKind::Request, "Give the tool the same name in the request as in the app.", true),
        );
        Ok(true)
    }

    /// Whether the answer has what the person expected, and they only write it in another way than the app.
    fn has_other_spelling(&mut self, form: &str, words: &str) -> bool {
        let has_form = self.lab.recorded.as_ref().is_some_and(|answer| contains(answer, form));
        if is_damaged(form) || !has_form {
            return false;
        }
        self.result.also.push(format!(
            "The answer has what you expected, but it is written \"{}\" there, as in the request, and not \"{}\". If \
             that is not the mistake, ask again with the words as the request has them.",
            clean(form, 60),
            clean(words, 60)
        ));
        true
    }

    /// Whether a line about the subject of the question says something else than the person expected, and the model goes by
    /// it: another value, or a mark that a filter has put there.
    pub(super) fn says_otherwise(&mut self) -> Result<bool, Failure> {
        let Some(words) = self.absent_words() else { return Ok(false) };
        let question = parts::question(&self.chat);
        let subjects = self.subjects();
        let said = self.lab.recorded.as_ref().map(values_of).unwrap_or_default();
        let is_about = |text: &str| subjects.iter().any(|name| mentions(text, name));
        let found = self.chat.messages.iter().enumerate().rev().find_map(|(index, message)| {
            if Some(index) == question || role(message) == "assistant" {
                return None;
            }
            let text = text_of(message)?;
            text.lines().enumerate().filter(|(_, line)| is_about(line)).find_map(|(at, line)| {
                let mark = mark_in(line).map(|mark| (mark.to_owned(), true));
                let mut values = said.iter().filter(|value| is_same_kind(value, &words));
                let value = values.find(|value| mentions(line, value) && !subjects.contains(value));
                let (instead, is_mark) = mark.or_else(|| Some((value?.clone(), false)))?;
                Some((index, at, line.to_owned(), instead, is_mark))
            })
        });
        let Some((index, at, line, instead, is_mark)) = found else { return Ok(false) };
        let with = |value: &str| {
            let mut chat = self.chat.clone();
            let line = line.replace(&instead, value);
            if let Some(message) = chat.messages.get_mut(index) {
                let text = text_of(message).unwrap_or_default();
                let lines = text
                    .lines()
                    .enumerate()
                    .map(|(other, old)| if other == at { line.as_str() } else { old });
                parts::set_text(message, &lines.collect::<Vec<_>>().join("\n"));
            }
            chat
        };
        let (chat, third) = (with(&words), third_value(&words));
        let other = with(&third);
        let place = format!("line {} of {}", at + 1, parts::name_of_message(&self.chat, index));
        if !self.try_change(&chat, format!("With what you expected in {place}"))? {
            return Ok(false);
        }
        // The words that were expected are only given away like this. A model that goes by the line takes any value from it.
        let expected = Mistake::Lacks(third);
        let change = format!("With a third value in {place}, and in the answer");
        let counts = self.lab.count_with(&change, |seed| {
            Ok(!expected.is_corrected_by(&self.lab.answer(&other, seed)?, &other))
        })?;
        if !self.judge(change, counts)? {
            return Ok(false);
        }
        self.result.quote = Some(clean(&instead, 160));
        let (summary, text) = if is_mark {
            (
                format!("There is only a mark in place of what you expected, in {place}. {NOWHERE} itself."),
                "Look for a filter that hides private data before the app builds the request, and let it leave this alone.",
            )
        } else {
            (
                format!("The model takes its answer from {place}, which says something else. {NOWHERE}."),
                "Look where the app has this line from. It is wrong or out of date, or what you expected is.",
            )
        };
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// Whether what the question asks about is nowhere else in the request, and something in it shows where that got lost.
    /// Without such a sign, it can also be something that everybody knows.
    pub(super) fn is_never_sent(&mut self) -> bool {
        if self.absent_words().is_none() {
            return false;
        }
        let subjects = self.subjects();
        // One name that nothing else speaks of can also be a word that everybody knows.
        if subjects.is_empty() || subjects.iter().any(|name| self.is_told(name)) {
            return false;
        }
        let Some(sign) = sign_of_loss(&self.chat, &subjects) else { return false };
        if !sign.is_sure {
            let note = format!(
                "{NOWHERE}. {} If something is missing there, look why the app or the tool left it out.",
                sign.text
            );
            self.result.also.push(note);
            return false;
        }
        self.result.quote = subjects.first().map(|subject| clean(subject, 160));
        self.conclude(
            sign.kind,
            format!("{NOWHERE}, nor anything else about what the question names. {}", sign.text),
            advice(FixKind::Request, sign.help, false),
        );
        self.is_only_likely();
        true
    }

    /// For a question about what the model said before: whether that can have been beside a call. Some apps keep only one of
    /// the two.
    pub(super) fn note_silent_calls(&mut self) {
        const SAID: [&str; 9] = [
            "recommended",
            "recommend",
            "suggested",
            "said",
            "told",
            "mentioned",
            "proposed",
            "wrote",
            "named",
        ];
        let asked = parts::question(&self.chat).and_then(|index| text_of(self.chat.messages.get(index)?));
        let asked = asked.unwrap_or_default().to_lowercase();
        let words: Vec<&str> = asked.split(|letter: char| !letter.is_alphabetic()).collect();
        let is_about_answer =
            words.windows(2).any(|pair| matches!(pair, ["you", said] if SAID.contains(said)));
        let has_calls = |message: &&Value| message.get("tool_calls").is_some_and(Value::is_array);
        let mut calls = self.chat.messages.iter().filter(has_calls).peekable();
        let are_silent = calls.peek().is_some()
            && calls.all(|message| text_of(message).is_none_or(|text| text.trim().is_empty()));
        if is_about_answer && are_silent {
            self.result.also.push(
                "The question is about something that the model said before, and none of its messages with tool calls has a \
                 text. If it wrote one there, the app did not keep it."
                    .to_owned(),
            );
        }
    }

    /// Whether nothing in the request has to do with this name, if it is one that only programs write.
    pub(super) fn is_name_unknown(&self, name: &str) -> bool {
        const SHORTEST: usize = 4;
        let mut parts = name.split(|letter: char| !letter.is_alphabetic());
        is_code(name)
            && !name.contains(' ')
            && parts.any(|part| part.chars().count() >= SHORTEST && !parts::has_part(&self.chat, part))
    }

    /// Whether the model cannot know the expected name, neither from the request nor by itself. Rules can keep it from saying
    /// what it knows.
    pub(super) fn cannot_know(&mut self) -> Result<bool, Failure> {
        if !self.is_unknown_name {
            return Ok(false);
        }
        if self.knows_name.is_none() {
            let mut alone = self.chat.clone();
            alone.messages.retain(|message| !is_rules(message));
            self.knows_name =
                Some(alone.messages.is_empty() || self.lab.may_help(&alone, "Without the system prompt")?);
        }
        Ok(self.knows_name == Some(false))
    }

    /// Looks for a list that a program has cut and told the model so. If the wrong answer has entries of this list and the
    /// model gives a good one with the expected words there, this is the likely cause.
    pub(super) fn restore_cut_text(&mut self, words: &str) -> Result<bool, Failure> {
        let Some((index, mark)) = self.cut_text() else { return Ok(false) };
        let place = parts::name_of_message(&self.chat, index);
        let is_near = self.chat.messages.get(index).is_some_and(is_rules)
            || parts::question(&self.chat).is_some_and(|question| index >= question);
        let is_from_there = self.lab.recorded.as_ref().is_some_and(|answer| {
            let text = self.chat.messages.get(index).and_then(text_of).unwrap_or_default();
            let list = text.split_once(&mark).map_or("", |(list, _)| list);
            answer.calls.is_empty() && takes_entries(&answer.text, list)
        });
        if self.is_unknown_name && is_near && is_from_there {
            let mut chat = self.chat.clone();
            if let Some(message) = chat.messages.get_mut(index)
                && let Some(text) = text_of(message)
            {
                let list = text.split_once(&mark).map_or("", |(list, _)| list);
                let more = entries_like(list, words);
                parts::set_text(message, &text.replacen(&mark, &format!("{more}\n{mark}"), 1));
            }
            let change =
                format!("With what you expected in {place}, where a line says that something was left out");
            if self.try_change(&chat, change)? {
                self.result.quote = Some(clean(&mark, 160));
                self.conclude(
                    CauseKind::Conversation,
                    format!(
                        "A part of {place} was left out, as a line there says, and what you expected is nowhere in the request. \
                         With it in that place, the model gives a good answer."
                    ),
                    advice(
                        FixKind::Request,
                        "Raise the limit in the app, let it shorten the text in another way, for example with the most important \
                         entries first, or let the model look for the rest.",
                        false,
                    ),
                );
                self.is_only_likely();
                return Ok(true);
            }
        }
        // Only the person knows whether the answer was there.
        self.result.also.push(format!(
            "A line in {place} {LEFT_OUT}. If what you expected belongs there, raise that limit in the app, or let the model \
             look for the rest."
        ));
        self.cut_mark = Some(clean(&mark, 160));
        Ok(false)
    }

    /// The last line in which a program says that it has left something out, and the message that has it.
    fn cut_text(&self) -> Option<(usize, String)> {
        let mut messages = self.chat.messages.iter().enumerate().rev();
        messages.find_map(|(index, message)| {
            let text = text_of(message).filter(|_| role(message) != "assistant")?;
            let is_about_length = |mark: &String| {
                let small = mark.to_lowercase();
                small.contains("truncated") || small.contains("omitted")
            };
            Some((index, text.lines().filter_map(only_a_mark).find(is_about_length)?))
        })
    }

    /// The expected words, if they are nowhere in the request and cannot be worked out from it.
    pub(super) fn absent_words(&self) -> Option<String> {
        let Mistake::Lacks(words) = &self.lab.mistake else { return None };
        let is_known = parts::has_words(&self.chat, words)
            || is_tool(&self.chat, words)
            || has_images(&self.chat.messages)
            || can_be_calculated(&self.chat, words)
            || only_earlier(self.earlier, self.turn, words).is_some();
        (!is_known).then(|| words.clone())
    }

    /// Whether anything but the question speaks of this. What the model says itself tells it nothing.
    fn is_told(&self, name: &str) -> bool {
        let question = parts::question(&self.chat);
        let others = self.chat.messages.iter().enumerate().filter(|(index, _)| Some(*index) != question);
        let others = others.filter(|(_, message)| role(message) != "assistant");
        others.filter_map(|(_, message)| text_of(message)).any(|text| mentions(&text, name))
    }

    /// Whether the request speaks of everything that the question names.
    pub(super) fn is_subject_told(&self) -> bool {
        let subjects = self.subjects();
        !subjects.is_empty() && subjects.iter().all(|name| self.is_told(name))
    }

    fn subjects(&self) -> Vec<String> {
        let asked = parts::question(&self.chat).and_then(|index| text_of(self.chat.messages.get(index)?));
        asked.map(|text| names_in(&text)).unwrap_or_default()
    }
}

/// Whether an answer names something that begins a line of this list. Its last lines without a gap are the list.
fn takes_entries(answer: &str, list: &str) -> bool {
    const FEWEST_LINES: usize = 3;
    let is_end = |letter: char| !(letter.is_alphanumeric() || "_-.".contains(letter));
    let lines: Vec<&str> = list.trim_end().lines().rev().take_while(|line| !line.trim().is_empty()).collect();
    let first = |line: &&str| {
        let line = line.trim_start_matches(|letter: char| !letter.is_alphanumeric());
        let name = line.split(is_end).next().filter(|name| name.chars().count() > 2)?;
        // The first word of a sentence is no entry.
        let is_entry =
            is_code(name) || line.trim() == name || line.get(name.len()..)?.starts_with(['/', '\\']);
        is_entry.then(|| name.to_owned())
    };
    let entries: BTreeSet<String> = lines.iter().filter_map(first).collect();
    lines.len() >= FEWEST_LINES
        && answer.split(is_end).any(|word| entries.contains(word.trim_end_matches('.')))
}

/// What a list may have had for this name: in a list of files, some that lie in a folder of this name.
fn entries_like(list: &str, name: &str) -> String {
    const FILES: usize = 3;
    let lines: Vec<&str> = list.trim_end().lines().rev().take(FILES).collect();
    let moved = |line: &&str| {
        let (folder, rest) = line.split_once('/')?;
        (!folder.contains(' ') && !rest.trim().is_empty()).then(|| format!("{name}/{rest}"))
    };
    let files: Option<Vec<String>> = lines.iter().rev().map(moved).collect();
    match files.filter(|files| files.len() == FILES && !name.contains(['/', '.'])) {
        Some(files) => files.join("\n"),
        None => {
            let last = lines.first().copied().unwrap_or_default();
            let mark: String = last.chars().take_while(|letter| !letter.is_alphanumeric()).collect();
            if ["-", "*", "+"].contains(&mark.trim()) { mark + name } else { name.to_owned() }
        }
    }
}

/// The names and values in an answer.
fn values_of(answer: &ModelAnswer) -> Vec<String> {
    let arguments =
        answer.calls.iter().filter_map(|call| serde_json::from_str::<Value>(&call.arguments).ok());
    let mut values = names_in(&answer.text);
    for arguments in arguments {
        let fields = arguments.as_object().into_iter().flat_map(|fields| fields.values());
        values.extend(fields.filter_map(|value| match value {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        }));
    }
    values
}

/// Whether two values say the same kind of thing: both are one name, or numbers or codes of the same form.
fn is_same_kind(one: &str, other: &str) -> bool {
    let form = |text: &str| {
        let mut form: Vec<char> = text
            .chars()
            .map(|letter| match letter {
                _ if letter.is_ascii_digit() => '0',
                _ if letter.is_alphabetic() => 'a',
                other => other,
            })
            .collect();
        form.dedup();
        form
    };
    let is_name = |text: &str| text.starts_with(char::is_uppercase) && text.chars().all(char::is_alphabetic);
    is_name(one) && is_name(other)
        || one.contains(|letter: char| letter.is_ascii_digit()) && form(one) == form(other)
}

/// Another value of the same kind that nobody has in mind.
pub(super) fn third_value(value: &str) -> String {
    const PLAIN: &str = "Zanderfeld";
    if !value.contains(|letter: char| letter.is_ascii_digit()) {
        return PLAIN.to_owned();
    }
    // A number stays as long as it is, and does not begin with 0.
    let other = |letter: char| match letter.to_digit(10) {
        Some(digit) => char::from_digit(digit % 9 + 1, 10).unwrap_or(letter),
        None => letter,
    };
    value.chars().map(other).collect()
}

/// Whether letters were lost on the way, and it is not only another way to write a name.
fn is_damaged(form: &str) -> bool {
    form.contains(['?', '\u{fffd}', '\\', '&', '%', ';'])
        || form
            .chars()
            .zip(form.chars().skip(1))
            .any(|(one, next)| "\u{c3}\u{c2}\u{c5}".contains(one) && !next.is_ascii())
}

/// What a filter writes in place of data, such as [LOCATION], <EMAIL_1> or ****.
fn mark_in(line: &str) -> Option<&str> {
    const LEAST: usize = 3;
    // Capitals in brackets can also be the level of a log or a tag, so these have to name data.
    const DATA: [&str; 35] = [
        "ACCOUNT",
        "ADDRESS",
        "BIRTHDATE",
        "CARD",
        "CITY",
        "COMPANY",
        "COUNTRY",
        "CREDENTIAL",
        "DATE",
        "EMAIL",
        "FIRSTNAME",
        "HIDDEN",
        "IBAN",
        "ID",
        "IP",
        "KEY",
        "LASTNAME",
        "LOCATION",
        "MASKED",
        "NAME",
        "NUMBER",
        "ORG",
        "ORGANIZATION",
        "PASSWORD",
        "PERSON",
        "PHONE",
        "PII",
        "PRIVATE",
        "REDACTED",
        "REMOVED",
        "SECRET",
        "SSN",
        "TOKEN",
        "URL",
        "USERNAME",
    ];
    for (open, close) in [('[', ']'), ('<', '>'), ('{', '}')] {
        for (start, _) in line.match_indices(open) {
            let mark = line.get(start..).and_then(|rest| rest.get(..=rest.find(close)?));
            let is_mark = |mark: &&str| {
                let inner = mark.trim_matches([open, close]);
                let mut words = inner.split(['_', '-', ' ']).filter(|word| !word.is_empty());
                !inner.contains(char::is_lowercase)
                    && words.any(|word| {
                        DATA.contains(&word.trim_end_matches(|letter: char| letter.is_ascii_digit()))
                    })
            };
            if let Some(mark) = mark.filter(is_mark) {
                return Some(mark);
            }
        }
    }
    let is_hidden = |letter: char| "*\u{2588}\u{2022}".contains(letter);
    // A line that begins with them is a heading or a part of a list.
    let hidden = line.split(|letter| !is_hidden(letter)).find(|run| run.chars().count() > LEAST);
    hidden.filter(|_| !line.trim_start().starts_with(is_hidden))
}

/// What shows that a part of a request is gone.
struct Sign {
    kind: CauseKind,
    text: String,
    /// Where to look.
    help: &'static str,
    /// Whether it is about what the question asks for. Any old result can be empty.
    is_sure: bool,
}

fn sign_of_loss(chat: &Chat, subjects: &[String]) -> Option<Sign> {
    let texts = || chat.messages.iter().enumerate().filter_map(|(index, one)| Some((index, text_of(one)?)));
    let name = |index: usize| parts::name_of_message(chat, index);
    let is_result = |index: &usize| chat.messages.get(*index).is_some_and(|message| role(message) == "tool");
    let results: Vec<_> = texts().filter(|(index, _)| is_result(index)).collect();
    let question = parts::question(chat);
    let is_about = |index: usize| {
        let id = chat.messages.get(index).and_then(|message| message.get("tool_call_id"));
        let mut calls =
            chat.messages.iter().filter_map(|message| message.get("tool_calls")?.as_array()).flatten();
        let call = calls.find(|call| id.is_some() && call.get("id") == id);
        question.is_none_or(|question| index > question)
            || call.is_some_and(|call| subjects.iter().any(|name| mentions(&call.to_string(), name)))
    };
    let content = |text: String, help: &'static str, is_sure: bool| {
        Some(Sign { kind: CauseKind::Conversation, text, help, is_sure })
    };
    let nothing_in = |(index, text): &(usize, String)| {
        let what = match gap(text) {
            Some(Gap::Empty) => "nothing".to_owned(),
            Some(Gap::Placeholder(only)) => format!("only \"{only}\""),
            Some(Gap::Object) => "only the name of an object of a program, and not its data".to_owned(),
            Some(Gap::CutOff) => return None,
            None if ["[]", "{}"].contains(&text.trim()) => "only an empty list or object".to_owned(),
            None => return None,
        };
        Some((*index, format!("In {}, there is {what}.", name(*index))))
    };
    let empty: Vec<_> = results.iter().filter_map(nothing_in).collect();
    let are_all = empty.len() > 1 && empty.len() == results.len();
    if let Some((index, sign)) = empty.last() {
        let help = "Look why the tool returned nothing there, or where the app lost its result.";
        if are_all {
            return content("There is nothing in any of the results of tools.".to_owned(), help, true);
        }
        if is_about(*index) {
            return content(sign.clone(), help, true);
        }
    }
    let limit = "Look for a limit for the length of texts or results in the app, and raise it.";
    if let Some((length, places)) = same_length(chat) {
        let first = places.first().map(|index| name(*index)).unwrap_or_default();
        let sign = format!(
            "{} texts in it have exactly {length} characters and none has more, one of them {first}. So something cuts \
             every text at this length.",
            places.len()
        );
        return content(sign, limit, true);
    }
    // In the middle of a task, there is no message of the user in front of the first call.
    let first = chat.messages.iter().position(|message| !is_rules(message));
    let begins_inside = first.filter(|index| {
        chat.messages
            .get(*index)
            .is_some_and(|message| role(message) == "tool" || message.get("tool_calls").is_some())
    });
    if let Some(index) = begins_inside {
        let sign = format!("The conversation begins with {}, so what came before it is gone.", name(index));
        let help = "Look how much of the conversation the app keeps, and let it keep more, or a summary.";
        return content(sign, help, true);
    }
    let marked = results.iter().rev().find(|(_, text)| matches!(gap(text), Some(Gap::CutOff)));
    if let Some((index, _)) = marked {
        let sign = format!("The app or the tool cut off a part of {}.", name(*index));
        return content(sign, limit, is_about(*index));
    }
    if let Some((index, length)) =
        results.iter().rev().find_map(|(index, text)| Some((index, length_if_cut(text)?)))
    {
        let sign = format!("{} stops in the middle, after {length} characters.", capital(&name(*index)));
        return content(sign, limit, is_about(*index));
    }
    let has_calls =
        chat.messages.iter().any(|message| message.get("tool_calls").is_some_and(Value::is_array));
    if chat.tools.is_empty() && has_calls {
        return Some(Sign {
            kind: CauseKind::Tools,
            text: "The model used tools earlier in the conversation, but this request offers none, so it cannot look for it."
                .to_owned(),
            help: "Look why the app does not send the tools with this request.",
            is_sure: true,
        });
    }
    // Some apps greet the person first.
    if let Some(index) = first.filter(|index| {
        chat.messages.get(*index).is_some_and(|message| role(message) == "assistant")
            && chat.messages.len() > index + 1
    }) {
        return content(format!("The conversation begins with {}.", name(index)), "", false);
    }
    let (_, sign) = empty.into_iter().next_back()?;
    content(sign, "", false)
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// The length of the longest texts, if several different ones have exactly this length and are not whole. The texts of the
/// model do not count.
fn same_length(chat: &Chat) -> Option<(usize, Vec<usize>)> {
    /// Short texts have the same length by chance.
    const LEAST: usize = 100;
    let mut places: BTreeMap<usize, Vec<(usize, String)>> = BTreeMap::new();
    for (index, message) in
        chat.messages.iter().enumerate().filter(|(_, message)| role(message) != "assistant")
    {
        let Some(text) = text_of(message) else { continue };
        let same = places.entry(text.chars().count()).or_default();
        if same.iter().all(|(_, other)| *other != text) {
            same.push((index, text));
        }
    }
    let (length, places) = places.pop_last()?;
    let is_part = |text: &str| {
        text.starts_with(|letter: char| !letter.is_uppercase() && !"[{<#\"".contains(letter))
            || text.ends_with(|letter: char| letter.is_alphanumeric() || " ,;:-(/".contains(letter))
    };
    (length >= LEAST && places.len() > 1 && places.iter().all(|(_, text)| is_part(text)))
        .then(|| (length, places.into_iter().map(|(index, _)| index).collect()))
}

/// How a text writes these words, if it does so in another way: with something else in place of the letters that are not in
/// plain English, with other signs between the parts, or with other capitals.
fn other_form<'a>(text: &'a str, words: &str) -> Option<&'a str> {
    /// Fewer plain letters fit by chance.
    const LEAST: usize = 3;
    let words: Vec<char> = words.trim().chars().collect();
    let plain = words.iter().filter(|letter| letter.is_ascii_alphanumeric()).count();
    if plain < LEAST || plain * 2 < words.len() || !words.iter().any(|letter| letter.is_alphabetic()) {
        return None;
    }
    let mut before = None;
    for (start, letter) in text.char_indices() {
        let is_start = before.is_none_or(|before: char| !before.is_alphanumeric());
        before = Some(letter);
        let Some(rest) = text.get(start..).filter(|_| is_start) else { continue };
        if let Some(form) = length_of_form(rest, &words).and_then(|length| rest.get(..length)) {
            return Some(form);
        }
    }
    None
}

fn length_of_form(text: &str, words: &[char]) -> Option<usize> {
    /// The longest codes for one letter, such as \u00fc.
    const CODE: usize = 6;
    const BETWEEN: usize = 2;
    let Some((wanted, others)) = words.split_first() else {
        return (!text.starts_with(char::is_alphanumeric)).then_some(0);
    };
    let after = |length: usize| Some(length + length_of_form(text.get(length..)?, others)?);
    if wanted.is_ascii_alphanumeric() {
        let first = text.chars().next().filter(|first| first.eq_ignore_ascii_case(wanted))?;
        return after(first.len_utf8());
    }
    let is_letter = wanted.is_alphanumeric();
    let most = if is_letter { CODE } else { BETWEEN };
    let fits = |letter: &char| if is_letter { !letter.is_whitespace() } else { !letter.is_alphanumeric() };
    let mut lengths = vec![0];
    let mut length = 0;
    for letter in text.chars().take(most).take_while(fits) {
        length += letter.len_utf8();
        lengths.push(length);
    }
    // The end of a sentence is no letter, but anything else can stand for one.
    let is_end = text.is_empty()
        || text.starts_with(|letter: char| letter.is_whitespace() || ".,:!)]}\"'".contains(letter));
    if is_letter && text.starts_with("\\u") {
        // Such a code is always as long.
        lengths.reverse();
    } else if is_letter && !is_end {
        lengths.rotate_left(1);
    }
    lengths.into_iter().find_map(after)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{entries_like, is_same_kind, mark_in, other_form, sign_of_loss, takes_entries, third_value};
    use crate::engine::Chat;

    #[test]
    fn a_folder_that_is_missing_in_a_list_gets_files() {
        let list = "a/b.rs\na/c/d.rs\ne/f.rs\n\n";
        assert_eq!(entries_like(list, "docs"), "docs/b.rs\ndocs/c/d.rs\ndocs/f.rs");
        assert_eq!(entries_like(list, "docs/x.md"), "docs/x.md");
        assert_eq!(entries_like("- one\n- two\n- three", "four"), "- four");
    }

    #[test]
    fn an_answer_from_a_list_is_told_from_one_that_begins_like_a_sentence() {
        assert!(takes_entries("It has admin and docs.", "Files:\n\nadmin/a.ts\nadmin/b.ts\ndocs/c.md\n"));
        assert!(takes_entries("Only stock-api.", "- stock-api\n- admin\n- docs"));
        let prose = "The file has a function.\nThis one has none.\nThe rest is short.";
        assert!(!takes_entries("The function is parse.", prose));
        assert!(!takes_entries("It has admin.", "admin/a.ts"));
    }

    #[test]
    fn finds_words_in_another_form() {
        for (text, words, form) in [
            ("It is in Z?rich now.", "Zürich", Some("Z?rich")),
            ("It is in Z\\u00fcrich now.", "Zürich", Some("Z\\u00fcrich")),
            ("It is in Zurich now.", "Zürich", Some("Zurich")),
            ("Call reserve-van.", "reserve_van", Some("reserve-van")),
            ("Order wm4415", "WM-4415", Some("wm4415")),
            ("In Gda?sk.", "Gdańsk", Some("Gda?sk")),
            ("In Malm?.", "Malmö", Some("Malm?")),
            ("In Malm\\u00f6.", "Malmö", Some("Malm\\u00f6")),
            ("In Malmo.", "Malmö", Some("Malmo")),
            ("It is in Zagreb.", "Zürich", None),
            ("preserve vans", "reserve_van", None),
            ("the 7 of 100", "7-100", None),
        ] {
            assert_eq!(other_form(text, words), form, "{text}");
        }
    }

    #[test]
    fn knows_the_marks_of_a_filter() {
        for (line, mark) in [
            ("The depot is in [LOCATION].", Some("[LOCATION]")),
            ("Mail <EMAIL_1> about it", Some("<EMAIL_1>")),
            ("Card **** **** 1234", Some("****")),
            ("See [1] and <b>this</b>, or {name}.", None),
            ("12:01 [ERROR] Billing: request failed", None),
            ("**** Billing ****", None),
            ("Some **bold** words", None),
        ] {
            assert_eq!(mark_in(line), mark, "{line}");
        }
    }

    #[test]
    fn compares_only_values_of_the_same_kind() {
        for (one, other) in [("Bergen", "Zürich"), ("P-4417", "K-90"), ("14:30", "9:05"), ("12.50", "7.25")]
        {
            assert!(is_same_kind(one, other), "{one} {other}");
            assert!(is_same_kind(&third_value(one), one) && third_value(one) != one);
        }
        for (one, other) in [("March", "7 years"), ("Bergen", "in time"), ("12", "14:30")] {
            assert!(!is_same_kind(one, other), "{one} {other}");
        }
    }

    #[test]
    fn sees_that_something_is_gone() {
        let sign = |messages: serde_json::Value| {
            let messages = messages.as_array().cloned().unwrap_or_default();
            let sign = sign_of_loss(&Chat { messages, ..Chat::default() }, &["Karin".to_owned()]);
            sign.filter(|sign| sign.is_sure).map(|sign| sign.text).unwrap_or_default()
        };
        let user = json!({"role": "user", "content": "Where is Karin?"});
        let tool = |text: &str| json!({"role": "tool", "content": text});
        assert!(sign(json!([user, tool("{}")])).contains("empty list or object"));
        assert!(sign(json!([user, tool("")])).contains("there is nothing"));
        let first = json!({"role": "user", "content": "Save it."});
        // An old result that is empty says nothing about a new question, but all of them do.
        assert_eq!(sign(json!([first, tool(""), user])), "");
        assert!(sign(json!([first, tool(""), tool(""), user])).contains("any of the results"));
        let cut = "word ".repeat(30);
        let (one, other) = (tool(&cut), tool(&cut.replace('w', "c")));
        assert!(sign(json!([first, one, other, user])).contains("exactly 150 characters"));
        // The same file twice, and whole texts.
        assert_eq!(sign(json!([first, one, one, user])), "");
        let whole = "Word. ".repeat(30);
        let (one, other) = (tool(whole.trim()), tool(whole.replace('d', "k").trim()));
        assert_eq!(sign(json!([first, one, other, user])), "");
        assert!(sign(json!([tool("All right."), user])).contains("begins with"));
        assert_eq!(sign(json!([{"role": "assistant", "content": "Guten Tag!"}, user])), "");
        assert_eq!(sign(json!([user, tool("Two boxes, both blue.")])), "");
    }
}
