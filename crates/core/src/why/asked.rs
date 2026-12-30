//! Whether the last message of a request is what the person asked.
//!
//! The app builds this message, so it can be an old one, the result of a tool, or a question about a file that the app forgot
//! to add. The model answers what it gets, and nothing in the rest of the request is wrong.

use serde_json::Value;

use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use super::{CauseKind, parts};
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{ModelAnswer, has_images, is_rules, role, text_of};
use crate::text::{clean, mentions};

/// Words of a question about something that came along with it.
const ATTACHED: [&str; 8] =
    ["attached", "attachment", "attachments", "attaching", "enclosed", "uploaded", "screenshot", "pasted"];

fn has_calls(message: &Value) -> bool {
    message.get("tool_calls").and_then(Value::as_array).is_some_and(|calls| !calls.is_empty())
}

impl Investigation<'_> {
    pub(super) fn is_question_wrong(&mut self) -> Result<bool, Failure> {
        Ok(self.are_rules_gone()?
            || self.is_attachment_missing()
            || self.is_result_as_question()?
            || self.is_old_question()?)
    }

    /// Whether an earlier request of the same app had instructions, and this one has none.
    fn are_rules_gone(&mut self) -> Result<bool, Failure> {
        if self.chat.messages.iter().any(is_rules) {
            return Ok(false);
        }
        let earlier =
            self.earlier.iter().enumerate().rev().filter(|(_, turn)| turn.model() == self.turn.model());
        let mut rules = earlier.filter_map(|(number, turn)| {
            Some((number + 1, turn.chat().messages.into_iter().find(is_rules)?))
        });
        let Some((number, rules)) = rules.next() else { return Ok(false) };
        let quote = text_of(&rules).map(|text| clean(&text, 160));
        let mut chat = self.chat.clone();
        chat.messages.insert(0, rules);
        if !self.try_change(&chat, format!("With the system prompt of request {number}"))? {
            return Ok(false);
        }
        self.result.quote = quote;
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The app sent this request without a system prompt, although request {number} had one. So the model has \
                 none of its instructions, and with them it gives a good answer."
            ),
            advice(
                FixKind::Request,
                "Look at the part of the app that sent this request. It has to put the system prompt in front as well.",
                true,
            ),
        );
        Ok(true)
    }

    /// Whether what a tool returned stands there as if the person had said it: the model made a call, and no result follows.
    fn is_result_as_question(&mut self) -> Result<bool, Failure> {
        let Some(index) = parts::question(&self.chat) else { return Ok(false) };
        let before = index.checked_sub(1).and_then(|before| self.chat.messages.get(before));
        let call = before.and_then(|message| message.pointer("/tool_calls/0"));
        let (Some(call), true) = (call, index + 1 == self.chat.messages.len()) else { return Ok(false) };
        let id = call.get("id").cloned().unwrap_or(Value::Null);
        let tool = call.pointer("/function/name").and_then(Value::as_str).unwrap_or_default().to_owned();
        let place = parts::name_of_message(&self.chat, index);
        let mut chat = self.chat.clone();
        if let Some(fields) = chat.messages.get_mut(index).and_then(Value::as_object_mut) {
            fields.insert("role".to_owned(), "tool".into());
            fields.insert("tool_call_id".to_owned(), id);
        }
        if !self.try_change(&chat, format!("With {place} as the result of the call before it"))? {
            return Ok(false);
        }
        let tool = clean(&tool, 60);
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The app sends the result of {tool} as a message of the user: {place} has the role user, although the model \
                 called {tool} just before it. So the model takes the result for something that the person said."
            ),
            advice(
                FixKind::Request,
                "Let the app send what a tool returns in a message with the role tool, with the id of the call.",
                true,
            ),
        );
        Ok(true)
    }

    /// Whether an earlier question comes once more after the one that the person has asked now.
    fn is_old_question(&mut self) -> Result<bool, Failure> {
        const SHORTEST: usize = 12;
        let Some(index) = parts::question(&self.chat).filter(|index| index + 1 == self.chat.messages.len())
        else {
            return Ok(false);
        };
        let text_at = |at: usize| self.chat.messages.get(at).and_then(text_of).unwrap_or_default();
        let last = text_at(index);
        let asked =
            (0..index).rev().filter(|at| self.chat.messages.get(*at).is_some_and(|one| role(one) == "user"));
        let asked: Vec<usize> = asked.collect();
        let (Some(newest), true) = (asked.first(), last.trim().chars().count() >= SHORTEST) else {
            return Ok(false);
        };
        let is_answered = self.chat.messages.iter().take(index).skip(*newest).any(|message| {
            role(message) == "assistant"
                && !has_calls(message)
                && text_of(message).is_some_and(|text| !text.trim().is_empty())
        });
        let old = asked.iter().skip(1).find(|at| text_at(**at).trim() == last.trim());
        let (Some(old), false) = (old, is_answered || text_at(*newest).trim() == last.trim()) else {
            return Ok(false);
        };
        let place = parts::name_of_message(&self.chat, index);
        let mut chat = self.chat.clone();
        chat.messages.truncate(index);
        // The new question can need several steps, so what counts is whether the model turns to it.
        let Some(word) = own_word(&text_at(*newest), &last) else { return Ok(false) };
        let change = format!("Without {place}, which repeats message {}", old + 1);
        let turns_to = Mistake::Lacks(word);
        let has_word = |answer: &ModelAnswer| turns_to.is_corrected_by(answer, &chat);
        if self.lab.recorded.as_ref().is_some_and(has_word) {
            return Ok(false);
        }
        let counts = self.lab.count_with(&change, |seed| Ok(!has_word(&self.lab.answer(&chat, seed)?)))?;
        if !self.judge(change, counts)? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The app sends an old question again: {place} is the same as message {}, and it comes after the new \
                 question in message {}. So the model answers the old one.",
                old + 1,
                newest + 1
            ),
            advice(
                FixKind::Request,
                "Look where the app adds the last message. Every question should be in the conversation once, and the \
                 newest one last.",
                true,
            ),
        );
        Ok(true)
    }

    /// Whether the question is about a file or a picture that is not there, or of which only the start is there.
    fn is_attachment_missing(&mut self) -> bool {
        /// A question without anything that was attached to it.
        const LONGEST: usize = 300;
        let Mistake::Lacks(words) = &self.lab.mistake else { return false };
        if parts::has_words(&self.chat, words)
            || is_tool(&self.chat, words)
            || has_images(&self.chat.messages)
        {
            return false;
        }
        let Some(index) = parts::question(&self.chat).filter(|index| index + 1 == self.chat.messages.len())
        else {
            return false;
        };
        let text = self.chat.messages.get(index).and_then(text_of).unwrap_or_default();
        let first = text.trim().lines().next().unwrap_or_default();
        if !ATTACHED.iter().any(|word| mentions(first, word)) {
            return false;
        }
        // It can have come with an earlier message.
        let is_long = |message: &Value| text_of(message).is_some_and(|text| text.chars().count() > LONGEST);
        let mut others = self.chat.messages.iter().take(index).filter(|message| role(message) == "user");
        if others.any(is_long) {
            return false;
        }
        let place = parts::name_of_message(&self.chat, index);
        let rest = text.trim().strip_prefix(first).unwrap_or_default().trim();
        // Only the name of the file.
        let is_name = rest.lines().count() == 1 && rest.starts_with(['[', '(', '<']) && rest.len() < 120;
        let rest = if is_name { "" } else { rest };
        let ends_inside =
            rest.ends_with(|letter: char| letter.is_alphanumeric() || ",;:-(/\u{2026}".contains(letter));
        let (what, fix) = if rest.is_empty() && text.chars().count() <= LONGEST {
            (
                format!(
                    "The question speaks of something attached, but {place} has only the question itself."
                ),
                "Look why the app did not add the content of the file to the message, for example because it could not read \
                 it. It should tell the person if it leaves a file out.",
            )
        } else if ends_inside {
            (
                format!(
                    "What is attached to the question is cut off: {place} stops in the middle of a sentence."
                ),
                "Look for a limit on the length of attached files in the app. If a file is too long, let the app say so.",
            )
        } else {
            return false;
        };
        self.result.quote = Some(clean(if rest.is_empty() { first } else { last_words(rest) }, 160));
        self.conclude(
            CauseKind::Conversation,
            format!("{what} What you expected is nowhere in the request, so the model could not know it."),
            advice(FixKind::Request, fix, false),
        );
        self.is_only_likely();
        true
    }
}

/// A word of the new question that the old one does not have: a name or a number, or the longest one.
fn own_word(new: &str, old: &str) -> Option<String> {
    let words = new.split(|letter: char| !(letter.is_alphanumeric() || "-_".contains(letter)));
    let words = words.filter(|word| word.chars().count() > 3 && !mentions(old, word));
    let is_name = |word: &str| word.contains(|letter: char| letter.is_ascii_digit() || letter.is_uppercase());
    words.max_by_key(|word| (is_name(word), word.chars().count())).map(str::to_owned)
}

fn last_words(text: &str) -> &str {
    const LENGTH: usize = 80;
    let start = text.char_indices().rev().nth(LENGTH).map_or(0, |(at, _)| at);
    text.get(start..).unwrap_or(text)
}
