//! What can be seen in the request without a question to the model, and is worth one experiment before the long searches.
//!
//! A long conversation is read again for every change, so a search through all of it takes most of an hour on a slow
//! computer. What looks odd is tried first, on the whole conversation. A cause is only named if the experiment shows it.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::losses::added_tokens;
use super::mistake::{Mistake, Problem, is_same_call, is_tool, known_call};
use super::parts;
use super::results::{self, SUCCESSES, says_failure};
use crate::checks::calls_in;
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::{Call, role, text_of};
use crate::text::{clean, mentions, mentions_in_json, without_thoughts};

/// What is odd about the result that the answer follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doubt {
    /// There is nothing in it.
    Nothing,
    /// It reports a change, but the old and the new text of the call are the same.
    NoChange,
    /// Nothing except that the person knows that it is not true.
    Contrary,
}

/// Words that say that something is not so.
const NEGATIONS: [&str; 11] =
    ["not", "no", "never", "none", "nothing", "unchanged", "failed", "failure", "error", "cannot", "unable"];

/// Words that say that a tool changed something.
const CHANGES: [&str; 7] = ["edited", "replaced", "changed", "modified", "applied", "committed", "worked"];

impl Investigation<'_> {
    /// Tries what looks odd at first sight.
    pub(super) fn look_first(&mut self) -> Result<bool, Failure> {
        // A server that has just read the conversation reads little for a change near its end, and all of it once more for one
        // in a tool, which stands at the beginning.
        Ok(self.are_calls_lost()?
            || self.is_call_in_thoughts()?
            || self.repeats_itself()?
            || self.is_result_doubtful()?
            || self.ask_only_once()?
            || self.restore_answers()?
            || self.copies_from_description()?
            || self.is_text_made_a_number()?
            || self.sort_fields()?
            || self.writes_out_empty_texts()?
            || self.allow_other_fields()?)
    }

    /// Whether the model writes several calls in one answer, and the app receives only some of them.
    pub(super) fn are_calls_lost(&mut self) -> Result<bool, Failure> {
        let (Mistake::Lacks(words), Some(recorded)) = (self.lab.mistake.clone(), self.lab.recorded.clone())
        else {
            return Ok(false);
        };
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        if recorded.calls.is_empty() || recorded.is_cut_off {
            return Ok(false);
        }
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        let Ok(text) = self.engine.write(&prompt, &self.lab.writing(&self.chat, 1, true))? else {
            return Ok(false);
        };
        let written = calls_in(without_thoughts(&prompt, &text));
        let has_arrived = |call: &Call| recorded.calls.iter().any(|other| is_same_call(other, call));
        let has_words =
            |call: &Call| mentions(&call.name, &words) || mentions_in_json(&call.arguments, &words);
        let is_lost = written.iter().filter(|call| has_arrived(call)).count() == recorded.calls.len()
            && written.iter().any(|call| !has_arrived(call) && has_words(call));
        if !is_lost {
            return Ok(false);
        }
        if self.is_spoiled_in_pieces()? || self.allow_several_calls()? {
            return Ok(true);
        }
        let change = "What the model wrote, before the server read it";
        let counts = self.lab.count_with(change, |seed| self.writes_badly(&prompt, seed, &is_fine))?;
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::AnswerChanged,
            format!(
                "The model writes {} calls in one answer, but your app receives only {} of them. The server, or a program \
                 between it and your app, loses the rest without an error.",
                written.len(),
                recorded.calls.len()
            ),
            advice(
                FixKind::Option,
                "Update the server or the program in front of it, or connect the app to the model server itself. Until \
                 then, let the app tell the model to make one call at a time.",
                false,
            ),
        );
        // If the request is changed on the way as well, that can be the reason.
        if added_tokens(self.engine, &self.lab, &self.chat)?.is_some() {
            self.is_only_likely();
        }
        Ok(true)
    }

    /// Whether the server lets the model write only one call, because the app wants that or says nothing about it.
    fn allow_several_calls(&mut self) -> Result<bool, Failure> {
        const SETTING: &str = "parallel_tool_calls";
        let setting = self.chat.extra.get(SETTING).and_then(Value::as_bool);
        if setting == Some(true) {
            return Ok(false);
        }
        let mut chat = self.chat.clone();
        chat.extra.insert(SETTING.to_owned(), true.into());
        if !self.try_change(&chat, format!("With \"{SETTING}\": true"))? {
            return Ok(false);
        }
        let reason = if setting.is_some() {
            "Your app sends \"parallel_tool_calls\": false"
        } else {
            "This is what the server does unless the app allows more"
        };
        self.conclude(
            CauseKind::Settings,
            format!("The model may make only one call in each answer, but this step needs several. {reason}."),
            advice(
                FixKind::Request,
                "Let the app send \"parallel_tool_calls\": true, or ask for the next call after the result of the first.",
                true,
            ),
        );
        Ok(true)
    }

    /// For a call with several fields in the text of one: whether the server takes the fields only in the order of the
    /// alphabet. After the last one, a model can only go on inside its text.
    fn sort_fields(&mut self) -> Result<bool, Failure> {
        let Mistake::BadArguments { tool, problem: Problem::Swallowed(field, others) } = &self.lab.mistake
        else {
            return Ok(false);
        };
        if others.iter().any(|other| other > field) {
            return Ok(false);
        }
        let with_order = |compare: &dyn Fn(&String, &String) -> Ordering| {
            let mut chat = self.chat.clone();
            let definition = chat.tools.iter_mut().find(|other| tool_name(other) == Some(tool));
            let fields = definition.and_then(|tool| tool.pointer_mut("/function/parameters/properties"));
            let fields = fields.and_then(Value::as_object_mut)?;
            let mut sorted: Vec<_> = std::mem::take(fields).into_iter().collect();
            sorted.sort_by(|(one, _), (other, _)| compare(one, other));
            fields.extend(sorted);
            Some(chat)
        };
        let is_last = |name: &String| name == field;
        let sorted = with_order(&|one, other| one.cmp(other));
        // For the model this one is as good, but not for a server that wants the order of the alphabet.
        let reversed =
            with_order(&|one, other| is_last(one).cmp(&is_last(other)).then_with(|| other.cmp(one)));
        let (Some(sorted), Some(reversed)) = (sorted, reversed) else { return Ok(false) };
        let (name, field) = (clean(tool, 60), clean(field, 60));
        if !self.try_change(&sorted, format!("With the fields of {name} in the order of the alphabet"))?
            || self.lab.may_help(&reversed, &format!("With the fields of {name} in another order"))?
        {
            return Ok(false);
        }
        self.conclude(
            CauseKind::AnswerChanged,
            format!(
                "The model writes the fields of {name} in the order of its definition, but the server only accepts \
                 the order of the alphabet. After {field} it allows no further field, so the model writes the others \
                 into its text."
            ),
            advice(
                FixKind::Request,
                "Update the server. Until then, let the app send the fields of its tools in the order of the alphabet.",
                true,
            ),
        );
        Ok(true)
    }

    /// Whether the answer only repeats what the last result says, and that result is empty or not true.
    fn is_result_doubtful(&mut self) -> Result<bool, Failure> {
        let Some((index, call, doubt)) = self.doubtful_result() else { return Ok(false) };
        let place = parts::name_of_message(&self.chat, index);
        let tool = clean(&call.name, 60);
        let whole = self.chat.clone();
        let with = |text: &str| {
            let mut chat = whole.clone();
            if let Some(message) = chat.messages.get_mut(index) {
                parts::set_text(message, text);
            }
            chat
        };
        let honest = match doubt {
            Doubt::Nothing => Some((
                format!("The tool {tool} gave no result. It is not known whether the call worked."),
                format!("With words in {place} that say that there is no result"),
            )),
            Doubt::NoChange => Some((
                "Nothing was changed: the old text and the new text are the same.".to_owned(),
                format!("With words in {place} that say that nothing was changed"),
            )),
            Doubt::Contrary => None,
        };
        // Small models take anything but a clear error for a success.
        let failed = (
            format!("The call of {tool} did not work. Nothing was done."),
            format!("With words in {place} that say that the call did not work"),
        );
        let mut helps = false;
        for (text, change) in honest.into_iter().chain([failed]) {
            helps = helps || self.try_change(&with(&text), change)?;
        }
        if !helps {
            return Ok(false);
        }
        let done = with(&format!("The call of {tool} worked."));
        // If the model gives the good answer whatever the result says, something else in the result leads it astray.
        if doubt != Doubt::Nothing
            && self.lab.may_help(&done, &format!("With nothing in {place} but that the call worked"))?
        {
            return Ok(false);
        }
        let (summary, text) = match doubt {
            Doubt::Nothing => {
                let result = self.chat.messages.get(index).and_then(text_of).unwrap_or_default();
                let result = if result.trim().is_empty() { "nothing" } else { result.trim() };
                (
                    format!(
                        "There is only {result} in {place}. That does not say whether the call worked, and the model \
                         takes it for a success. If the text says that the call failed, the model says so as well."
                    )
                    .replace("only nothing", "nothing"),
                    "Let the app send what happened in words. If the call failed, send the text of the error: programs \
                     that write an error as JSON often leave only {}.",
                )
            }
            Doubt::NoChange => (
                format!(
                    "The model believes {place}. It reports a change, but the old and the new text of the call are the \
                     same, apart from the ends of the lines."
                ),
                "Let the tool compare the two texts after it has brought them into the same form, and report an error if \
                 there is nothing to change.",
            ),
            Doubt::Contrary => (
                format!(
                    "The model only repeats what it read in {place}. If that is not what happened, the tool reports \
                     something that is not true."
                ),
                "Look at what the tool really did, and let it report an error if it did nothing.",
            ),
        };
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// The one result after the last call, if the model answered it in words and something is odd about it.
    fn doubtful_result(&self) -> Option<(usize, Call, Doubt)> {
        let answer = self.lab.recorded.as_ref()?;
        if !answer.calls.is_empty() || answer.text.trim().is_empty() {
            return None;
        }
        let is_denied = match &self.lab.mistake {
            Mistake::Contains(words) if !is_tool(&self.chat, words) => false,
            Mistake::Lacks(words) if !is_tool(&self.chat, words) => denies(words) && !denies(&answer.text),
            _ => return None,
        };
        let index = self.chat.messages.len().checked_sub(1)?;
        let [.., step, result] = self.chat.messages.as_slice() else { return None };
        let [call] = step.get("tool_calls")?.as_array()?.as_slice() else { return None };
        let (call, text) = (known_call(call)?, text_of(result)?);
        if role(result) != "tool" {
            return None;
        }
        if let Mistake::Contains(words) = &self.lab.mistake
            && is_in_call(&call, words)
        {
            return None;
        }
        // An empty list says that nothing was found.
        if ["", "{}", "null", "\"\""].contains(&text.trim()) {
            return (!denies(&answer.text)).then_some((index, call, Doubt::Nothing));
        }
        if says_failure(&text) || denies(&text) || has_word(&text, "0") {
            return None;
        }
        if changes_nothing(&call) {
            return Some((index, call, Doubt::NoChange));
        }
        /// Longer results are data, and an error is not what they are about.
        const LONGEST: usize = 300;
        let is_claimed = results::has_word(&text, &SUCCESSES) || results::has_word(&text, &CHANGES);
        (is_denied && is_claimed && text.len() <= LONGEST).then_some((index, call, Doubt::Contrary))
    }

    /// Whether the chat template writes words into the prompt where a call has no text, such as the brackets of a list.
    fn writes_out_empty_texts(&mut self) -> Result<bool, Failure> {
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        for (value, name) in [(Value::Null, "null"), (" ".into(), "a space")] {
            let Some(chat) = with_empty_texts_as(&self.chat, &value) else { continue };
            let Ok(other) = self.engine.render(&chat)? else { continue };
            let Some(added) = added_line(&prompt, &other, &self.chat) else { continue };
            let line = clean(added, 80);
            let change = format!("With {name} in place of the empty text of earlier calls");
            let text = if self.try_change(&chat, change)? {
                format!(
                    "Use a chat template that writes nothing for an empty text. Until then, let the app send {name} as the \
                     content of messages that have nothing but calls."
                )
            } else if self.stops_to_copy(&prompt, added)? {
                let summary = format!(
                    "The chat template on the server writes {line} into the prompt wherever there is no text beside a call \
                     of a tool. The model copies that in place of an answer."
                );
                let text = "Use a chat template that writes nothing for an empty text.";
                self.conclude(CauseKind::Added, summary, advice(FixKind::Request, text, true));
                return Ok(true);
            } else if self.helps_without_line(&prompt, &other, added)? {
                "Use a chat template that writes nothing for an empty text.".to_owned()
            } else {
                return Ok(false);
            };
            self.conclude(
                CauseKind::Added,
                format!(
                    "The chat template on the server writes {line} into the prompt wherever there is no text beside a call of \
                     a tool. That leads the model to the mistake."
                ),
                advice(FixKind::Request, &text, true),
            );
            return Ok(true);
        }
        Ok(false)
    }

    /// For an answer that has a line which only the template wrote: whether the model gives a good one without it. Few
    /// answers are enough, because nothing else brings exactly this line into them.
    fn stops_to_copy(&mut self, prompt: &str, line: &str) -> Result<bool, Failure> {
        const LETTERS: usize = 8;
        const ANSWERS: u32 = 3;
        let is_copied = self.lab.recorded.as_ref().is_some_and(|answer| answer.text.contains(line));
        let Some(is_fine) = self.judge_of_text().filter(|_| is_copied && line.len() >= LETTERS) else {
            return Ok(false);
        };
        let Some(without) = without_line(prompt, line) else { return Ok(false) };
        // Harmless words more at the end could lead a small model to another answer, so these are the words of the app.
        if !self.writes_badly_as_it_is(prompt, 1, &is_fine)? {
            return Ok(false);
        }
        let mut mistakes = 0;
        for seed in 1..=ANSWERS {
            mistakes += u32::from(self.writes_badly_as_it_is(&without, seed, &is_fine)?);
        }
        self.note(
            &format!("Without the lines {} that the chat template adds", clean(line, 80)),
            (mistakes, ANSWERS),
        );
        Ok(mistakes == 0 && self.is_back()?)
    }

    /// Lets the model go on with the prompt as the template wrote it, once with all its lines and then without this one.
    /// `other` is the prompt that did not help although it has not got the line.
    fn helps_without_line(&mut self, prompt: &str, other: &str, line: &str) -> Result<bool, Failure> {
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        let Some(without) = without_line(prompt, line) else { return Ok(false) };
        let lines =
            |text: &str| text.lines().filter(|line| !line.is_empty()).map(str::to_owned).collect::<Vec<_>>();
        // A prompt that did not help before does not help here either.
        if lines(&without) == lines(other) {
            return Ok(false);
        }
        // The way to the model is another one, so that alone must not help.
        let fails = |seed: u32| self.writes_badly(prompt, seed, &is_fine);
        if self.lab.may_help_with("The prompt without a chat API", &fails)? {
            return Ok(false);
        }
        let fails = |seed: u32| self.writes_badly(&without, seed, &is_fine);
        let change = format!("Without the lines {} that the chat template adds", clean(line, 80));
        if !self.lab.may_help_with(&change, &fails)? {
            return Ok(false);
        }
        let counts = self.lab.count_with(&change, fails)?;
        self.judge(change, counts)
    }

    /// Lets the model give a tool more than its definition names, if the description or an earlier call has other fields.
    /// Many servers let the model write nothing else than what the definition allows.
    fn allow_other_fields(&mut self) -> Result<bool, Failure> {
        let (Mistake::Lacks(words), Some(recorded)) = (self.lab.mistake.clone(), self.lab.recorded.clone())
        else {
            return Ok(false);
        };
        let [call] = recorded.calls.as_slice() else { return Ok(false) };
        if is_tool(&self.chat, &words) {
            return Ok(false);
        }
        let position = self.chat.tools.iter().position(|tool| tool_name(tool) == Some(&call.name));
        let Some(position) = position else { return Ok(false) };
        let Some(definition) = self.chat.tools.get(position).cloned() else { return Ok(false) };
        let Some(known) = definition.pointer("/function/parameters/properties").and_then(Value::as_object)
        else {
            return Ok(false);
        };
        let earlier = earlier_fields(&self.chat, &call.name, known);
        let description = definition.pointer("/function/description").and_then(Value::as_str);
        let description = description.unwrap_or_default().to_lowercase();
        if earlier.is_empty() && !names_fields(&description, &definition) {
            return Ok(false);
        }
        let mut chat = self.chat.clone();
        let parameters =
            chat.tools.get_mut(position).and_then(|tool| tool.pointer_mut("/function/parameters"));
        let Some(parameters) = parameters.and_then(Value::as_object_mut) else { return Ok(false) };
        if let Some(fields) = parameters.get_mut("properties").and_then(Value::as_object_mut) {
            fields.extend(earlier.clone());
        }
        parameters.insert("additionalProperties".to_owned(), true.into());
        let tool = clean(&call.name, 60);
        if !self.try_change(&chat, format!("With other fields allowed in the tool {tool}"))? {
            return Ok(false);
        }
        // Only names that the app itself uses. A model can also make up some.
        const ANSWERS: u32 = 3;
        let mut names: BTreeSet<String> = BTreeSet::new();
        let mut is_there = false;
        for seed in 1..=ANSWERS {
            let good = self.lab.answer(&chat, seed)?;
            for call in good.calls.iter().filter(|other| other.name == call.name) {
                let mut given =
                    serde_json::from_str::<Map<String, Value>>(&call.arguments).unwrap_or_default();
                given.retain(|name, _| {
                    !known.contains_key(name) && (earlier.contains_key(name) || has_word(&description, name))
                });
                is_there |= given.values().any(|value| mentions_in_json(&value.to_string(), &words));
                names.extend(given.keys().map(|name| clean(name, 40)));
            }
        }
        if !is_there {
            return Ok(false);
        }
        let names = names.into_iter().collect::<Vec<_>>().join(", ");
        let speaker = if earlier.is_empty() { "its description speaks" } else { "earlier calls speak" };
        self.conclude(
            CauseKind::Tools,
            format!(
                "The definition of the tool {tool} leaves out the fields {names}, although {speaker} of them. Many \
                 servers let the model give only what the definition names."
            ),
            advice(
                FixKind::Request,
                "Send the complete definition of the tool, with every field under \"properties\". Look at the part of \
                 the app that builds it.",
                true,
            ),
        );
        Ok(true)
    }
}

fn denies(text: &str) -> bool {
    let text = text.to_lowercase().replace('\u{2019}', "'");
    text.contains("n't") || NEGATIONS.iter().any(|word| has_word(&text, word))
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|letter: char| !letter.is_alphanumeric() && letter != '_').any(|other| other == word)
}

/// Whether the model gave these words to the tool itself, or a number in them.
fn is_in_call(call: &Call, words: &str) -> bool {
    let is_number = |part: &&str| part.starts_with(|letter: char| letter.is_ascii_digit());
    let mut numbers = words.split(|letter: char| !letter.is_alphanumeric()).filter(is_number);
    mentions_in_json(&call.arguments, words) || numbers.any(|number| has_word(&call.arguments, number))
}

/// Whether a call replaces a text with the same text. Only the marks at the ends of lines can be different.
fn changes_nothing(call: &Call) -> bool {
    let Ok(fields) = serde_json::from_str::<Map<String, Value>>(&call.arguments) else { return false };
    let text = |name: &str| fields.get(name).and_then(Value::as_str).map(|text| text.replace("\r\n", "\n"));
    fields.keys().any(|name| {
        let new = match name.as_str() {
            "search" | "find" => "replace".to_owned(),
            name => match name.strip_prefix("old") {
                Some(rest) => format!("new{rest}"),
                None => return false,
            },
        };
        !name.contains("path") && text(name).is_some_and(|old| !old.is_empty() && text(&new) == Some(old))
    })
}

/// The conversation with null for the empty texts that stand beside calls. Nothing if there are none.
pub(super) fn without_empty_texts(chat: &Chat) -> Option<Chat> {
    let has_one =
        chat.messages.iter().any(|message| message.get("content").and_then(Value::as_str) == Some(""));
    with_empty_texts_as(chat, &Value::Null).filter(|_| has_one)
}

/// The conversation with this value wherever there is no text beside a call. Nothing if that changes nothing.
fn with_empty_texts_as(chat: &Chat, value: &Value) -> Option<Chat> {
    let mut other = chat.clone();
    for message in &mut other.messages {
        let text = message.get("content");
        let is_empty = text.is_none_or(|text| text.is_null() || text.as_str() == Some(""));
        if is_empty
            && message.get("tool_calls").is_some_and(Value::is_array)
            && let Some(fields) = message.as_object_mut()
        {
            fields.insert("content".to_owned(), value.clone());
        }
    }
    (other.messages != chat.messages).then_some(other)
}

/// The prompt without a line. Nothing if there is a mark in the line, which has to stay.
fn without_line(prompt: &str, line: &str) -> Option<String> {
    let has_mark = ["<|", "</", "[/", "<tool_call>", "[TOOL_CALLS]"].iter().any(|mark| line.contains(mark));
    let without: String = prompt.split_inclusive('\n').filter(|other| other.trim() != line).collect();
    (!has_mark && without != prompt).then_some(without)
}

/// The first line with a word in it that is only in one of two prompts, and that nobody said.
fn added_line<'a>(prompt: &'a str, other: &str, chat: &Chat) -> Option<&'a str> {
    let calls = chat.messages.iter().filter_map(|message| message.get("tool_calls")?.as_array()).flatten();
    let mut said: BTreeSet<String> = calls.filter_map(known_call).map(|call| call.name).collect();
    for text in chat.messages.iter().filter_map(text_of) {
        said.extend(text.lines().map(|line| line.trim().to_owned()));
    }
    let is_said = |line: &str| said.iter().any(|said| said.len() > 3 && line.contains(said.as_str()));
    prompt.lines().map(str::trim).find(|line| {
        line.contains(char::is_alphanumeric)
            && !line.starts_with('<')
            && !is_said(line)
            && !other.lines().any(|other| other.trim() == *line)
    })
}

/// The fields that earlier calls of a tool have and its definition does not, with the type of their value.
fn earlier_fields(chat: &Chat, tool: &str, known: &Map<String, Value>) -> Map<String, Value> {
    // A call that failed may have had a field that there is not.
    let has_failed = |index: usize| {
        let results = chat.messages.iter().skip(index + 1).take_while(|message| role(message) == "tool");
        results.filter_map(text_of).any(|text| says_failure(&text))
    };
    let steps = chat.messages.iter().enumerate().filter(|(index, _)| !has_failed(*index));
    let calls = steps.filter_map(|(_, message)| message.get("tool_calls")?.as_array()).flatten();
    let calls = calls.filter_map(known_call).filter(|call| call.name == tool);
    let mut fields = Map::new();
    for call in calls {
        let given = serde_json::from_str::<Map<String, Value>>(&call.arguments).unwrap_or_default();
        for (name, value) in given.into_iter().filter(|(name, _)| !known.contains_key(name)) {
            let kind = match value {
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
                _ => "string",
            };
            fields.insert(name, json!({"type": kind}));
        }
    }
    fields
}

/// Whether a description of a tool, in small letters, speaks of fields that are not in the definition: it says what they
/// are for, or it has a name such as `booked_for` that is nowhere else.
fn names_fields(description: &str, definition: &Value) -> bool {
    const WORDS: [&str; 8] =
        ["parameter", "parameters", "argument", "arguments", "field", "fields", "needs", "requires"];
    let name = tool_name(definition).unwrap_or_default().to_lowercase();
    let rest = definition.pointer("/function/parameters").map(Value::to_string).unwrap_or_default();
    let rest = rest.to_lowercase();
    let mut words = description.split(|letter: char| !letter.is_alphanumeric() && letter != '_');
    WORDS.iter().any(|word| has_word(description, word))
        || words.any(|word| word.trim_matches('_').contains('_') && word != name && !has_word(&rest, word))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{added_line, changes_nothing, denies, names_fields};
    use crate::engine::Chat;
    use crate::session::Call;

    #[test]
    fn an_edit_can_change_nothing() {
        let is_empty = |arguments: serde_json::Value| {
            changes_nothing(&Call { name: "edit".to_owned(), arguments: arguments.to_string() })
        };
        assert!(is_empty(json!({"path": "a", "old_string": "a\r\nb", "new_string": "a\nb"})));
        assert!(is_empty(json!({"search": "a", "replace": "a"})));
        assert!(!is_empty(json!({"old_string": "a", "new_string": "a "})));
        assert!(!is_empty(json!({"new_string": "a"})));
        assert!(!is_empty(json!({"after": "2026-12-29", "before": "2026-12-29"})));
        assert!(!is_empty(json!({"command": "view", "old_str": "", "new_str": ""})));
        assert!(!is_empty(json!({"old_path": "a", "new_path": "a", "old_text": "b", "new_text": "c"})));
    }

    #[test]
    fn a_description_can_name_what_the_definition_lacks() {
        let tool = |description: &str| {
            let definition = json!({"type": "function", "function": {"name": "make_booking",
                "description": description, "parameters": {"properties": {"start_time": {"type": "string"}}}}});
            names_fields(&description.to_lowercase(), &definition)
        };
        assert!(tool("Needs room and date."));
        assert!(tool("Makes a booking for booked_for."));
        assert!(!tool("Used by make_booking with start_time."));
        assert!(!tool("Books a room."));
    }

    #[test]
    fn finds_what_a_template_writes_for_nothing() {
        let prompt = "<|im_start|>assistant\n[{'type': 'text'}]\n<|im_end|>";
        let chat =
            Chat { messages: vec![json!({"role": "user", "content": "What is it?"})], ..Chat::default() };
        let line = |prompt, other| added_line(prompt, other, &chat);
        assert_eq!(line(prompt, "<|im_start|>assistant\n<|im_end|>"), Some("[{'type': 'text'}]"));
        assert_eq!(line("<|im_start|>assistant\n\n", "<|im_start|>assistant\n"), None);
        assert_eq!(line("[INST]What is it?[/INST][CALL]", "[INST]What is it?[/INST] [CALL]"), None);
    }

    #[test]
    fn knows_what_denies_something() {
        assert!(denies("It isn't done.") && denies("not modified") && denies("Nothing was found"));
        assert!(!denies("It was noted and is known."));
    }
}
