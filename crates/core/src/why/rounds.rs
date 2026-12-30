//! What an app does between two steps of its agent: whether it sends back what the model answered, and only once what the
//! person asked.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_same_call, known_call};
use super::{CauseKind, parts};
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::history::starts_with;
use crate::session::{Call, ModelAnswer, Turn, role, text_of};
use crate::text::clean;

/// What an app made of an earlier answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// The call is not in the next request, only its result, so the model does not know that it made it.
    Forgotten,
    /// It is there with other arguments.
    Arguments,
    /// The text is another one.
    Text,
}

/// The positions of earlier messages with exactly the calls of this answer, and of their results.
fn same_steps(chat: &Chat, answer: &ModelAnswer) -> (Vec<usize>, Vec<usize>) {
    let is_same = |message: &Value| {
        let calls =
            message.get("tool_calls").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let calls: Vec<Call> = calls.iter().filter_map(known_call).collect();
        !calls.is_empty()
            && calls.len() == answer.calls.len()
            && calls.iter().zip(&answer.calls).all(|(one, other)| is_same_call(one, other))
    };
    let mut steps = Vec::new();
    let mut results = Vec::new();
    for (index, message) in chat.messages.iter().enumerate() {
        if is_same(message) {
            steps.push(index);
            let next = chat.messages.iter().enumerate().skip(index + 1);
            results.extend(next.take_while(|(_, one)| role(one) == "tool").map(|(index, _)| index));
        }
    }
    (steps, results)
}

/// Whether a message is a step of the agent and nothing that the person asked or got to read.
fn is_work(message: &Value) -> bool {
    let has_calls = |calls: &Value| calls.as_array().is_some_and(|calls| !calls.is_empty());
    role(message) == "tool" || message.get("tool_calls").is_some_and(has_calls)
}

/// The place of the last question if it stood there before the last steps already, and how often it stands there in all.
pub(super) fn repeated_question(chat: &Chat) -> Option<(usize, usize)> {
    /// A person can say "go on" twice.
    const LEAST: usize = 12;
    let last = chat.messages.iter().rposition(|message| role(message) == "user")?;
    let text = chat.messages.get(last).and_then(text_of)?;
    let is_same = |message: &Value| {
        role(message) == "user" && text_of(message).is_some_and(|other| other.trim() == text.trim())
    };
    let mut before = chat.messages.get(..last)?.iter().rev().skip_while(|message| is_work(message));
    let is_directly_before = chat.messages.get(last.checked_sub(1)?).is_some_and(is_same);
    if text.trim().chars().count() < LEAST || is_directly_before || !before.next().is_some_and(is_same) {
        return None;
    }
    let steps = chat.messages.iter().take(last + 1).rev();
    let times = steps.take_while(|message| is_work(message) || is_same(message)).filter(|one| is_same(one));
    Some((last, times.count()))
}

impl Investigation<'_> {
    /// Leaves out earlier calls that are the same as this answer. A small model goes on with what it did before, even if
    /// nothing came of it. These calls stand near the end, so a server has little to read again.
    pub(super) fn repeats_itself(&mut self) -> Result<bool, Failure> {
        let Some(answer) = self.lab.recorded.clone() else { return Ok(false) };
        let (steps, results) = same_steps(&self.chat, &answer);
        let (Some(last), Some(call)) = (steps.last(), answer.calls.first()) else { return Ok(false) };
        if !matches!(self.lab.mistake, Mistake::Lacks(_) | Mistake::Contains(_)) {
            return Ok(false);
        }
        let mut chat = self.chat.clone();
        let mut position = 0..;
        chat.messages
            .retain(|_| position.next().is_some_and(|at| !steps.contains(&at) && !results.contains(&at)));
        // What a result says can be the reason as well.
        let says = |index: &usize| {
            let text = self.chat.messages.get(*index).and_then(text_of);
            text.is_some_and(|text| !text.trim().is_empty())
        };
        if results.iter().any(says) {
            let mut silent = self.chat.clone();
            for index in &results {
                if let Some(message) = silent.messages.get_mut(*index) {
                    parts::set_text(message, "Done.");
                }
            }
            if self.lab.may_help(&silent, "With nothing in their results but that the calls worked")? {
                return Ok(false);
            }
        }
        let change = "Without the earlier calls that are the same as this answer, and their results";
        if !self.try_change(&chat, change.to_owned())? {
            return Ok(false);
        }
        let is_empty = |index: &usize| {
            let text = self.chat.messages.get(*index).and_then(text_of).unwrap_or_default();
            text.trim().is_empty()
        };
        let effect = if results.is_empty() {
            " None of them has a result."
        } else if results.iter().all(is_empty) {
            " Nothing is in any of their results."
        } else {
            ""
        };
        let times = match steps.len() {
            1 => "once".to_owned(),
            2 => "twice".to_owned(),
            count => format!("{count} times"),
        };
        let summary = format!(
            "The model repeats itself: the conversation has the same call of {} {times} already, the last time in {}.{effect} \
             Without these steps, it gives a good answer.",
            clean(&call.name, 60),
            parts::name_of_message(&self.chat, *last)
        );
        let text = "Let the app take calls that came to nothing out of the conversation, or write into their result what \
                    went wrong and that the same call will not help.";
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        self.is_only_likely();
        Ok(true)
    }

    /// Leaves out a question that the app repeats after every step. It looks like a new one, so the model starts again.
    pub(super) fn ask_only_once(&mut self) -> Result<bool, Failure> {
        let Some((index, _)) = repeated_question(&self.chat) else { return Ok(false) };
        // If the app has gone on without the question before, the person asked it once more.
        if self.earlier.iter().any(|turn| {
            let old = turn.chat().messages;
            old.len() == index && starts_with(&self.chat.messages, &old)
        }) {
            return Ok(false);
        }
        let without = |index: usize| {
            let mut chat = self.chat.clone();
            chat.messages.remove(index);
            chat
        };
        let place = parts::name_of_message(&self.chat, index);
        let first = self.chat.messages.iter().take(index).rposition(|message| role(message) == "user");
        let (last, first) = (without(index), first.map(without));
        if !self.try_change(&last, format!("Without {place}, which repeats an earlier message"))? {
            return Ok(false);
        }
        // Without the first one, the question still comes last.
        if let Some(first) = first
            && self.lab.may_help(&first, "Without the earlier one of the two")?
        {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The same question comes again after a step of the agent: {place} repeats an earlier one. The model takes \
                 it for a new question and begins again."
            ),
            advice(
                FixKind::Request,
                "Let the app send the question once. After the result of a tool, the model goes on without another \
                 message of the user.",
                true,
            ),
        );
        Ok(true)
    }

    /// Puts back what the model answered in the requests before this one, if the app left it out or changed it.
    pub(super) fn restore_answers(&mut self) -> Result<bool, Failure> {
        for change in [Change::Forgotten, Change::Arguments, Change::Text] {
            let Some(chat) = as_answered(self.earlier, self.turn, self.lab.recorded.as_ref(), change) else {
                continue;
            };
            let (name, summary, text) = match change {
                Change::Forgotten => (
                    "With the call of the model in front of its result",
                    "Your app sends back the result of a call, but not the call itself, so the model does not know that it \
                     made it and makes it again.",
                    "Let the app add every answer of the model to the conversation, with its calls, and then the results.",
                ),
                Change::Arguments => (
                    "With the arguments of earlier calls as the model wrote them",
                    "Your app sends back an earlier call with other arguments than the model wrote, and that leads the model \
                     to the mistake.",
                    "Let the app send the arguments of earlier calls back as the model wrote them.",
                ),
                Change::Text => (
                    "With earlier answers as the model wrote them",
                    "Your app sends back an earlier answer with another text than the model wrote, and that leads the model \
                     to the mistake.",
                    "Let the app send earlier answers back as the model wrote them.",
                ),
            };
            if self.try_change(&chat, name.to_owned())? {
                self.conclude(CauseKind::Rewritten, summary.to_owned(), advice(FixKind::Request, text, true));
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// A note if the same request came several times. Only the person knows whether that was one task.
pub(super) fn loop_note(turns: &[Turn]) -> Option<String> {
    const LEAST: usize = 3;
    let last = turns.last()?;
    let (chat, recorded) = (last.chat(), last.answer.as_ref()?);
    let is_same = |turn: &&Turn| {
        let old = turn.chat();
        turn.model() == last.model()
            && old.tools == chat.tools
            && old.messages.len() == chat.messages.len()
            && starts_with(&chat.messages, &old.messages)
            && turn.answer.as_ref().is_some_and(|answer| {
                answer.calls.len() == recorded.calls.len()
                    && answer.calls.iter().zip(&recorded.calls).all(|(one, other)| is_same_call(one, other))
            })
    };
    let times = turns.iter().rev().take_while(is_same).count();
    (!recorded.calls.is_empty() && times >= LEAST).then(|| {
        format!(
            "Your app sent the same request {times} times in a row and got the same call each time. If that was one task, the \
             app does not send the call and its result back to the model."
        )
    })
}

/// The conversation with every answer as the model gave it, where the app has made this change to it.
fn as_answered(
    earlier: &[Turn],
    turn: &Turn,
    recorded: Option<&ModelAnswer>,
    change: Change,
) -> Option<Chat> {
    let chat = turn.chat();
    let mut other = chat.clone();
    let mut is_changed = false;
    // From the newest, so that the places of the older ones stay the same.
    let mut places = BTreeSet::new();
    for before in earlier.iter().rev().filter(|before| before.model() == turn.model()) {
        let old = before.chat().messages;
        let place = old.len();
        if place >= chat.messages.len() || !starts_with(&chat.messages, &old) || !places.insert(place) {
            continue;
        }
        // The app can have asked several times and gone on with one of the answers.
        let asked = earlier.iter().filter(|other| other.chat().messages.len() == place);
        let answers: Vec<_> = asked
            .filter(|other| starts_with(&chat.messages, &other.chat().messages))
            .filter_map(|other| other.answer.as_ref())
            .collect();
        let sent = chat.messages.get(place);
        let changes: Vec<_> = answers.iter().map(|answer| change_of(answer, sent, recorded)).collect();
        let Some(answer) = answers.first().filter(|_| !changes.is_empty()) else { continue };
        if !answers.iter().all(|answer| is_complete(answer))
            || !changes.iter().all(|other| *other == Some(change))
        {
            continue;
        }
        if change == Change::Forgotten {
            let ids = chat.messages.iter().skip(place).take_while(|message| role(message) == "tool");
            let ids: Vec<_> = ids.map(|message| message.get("tool_call_id").cloned()).collect();
            other.messages.insert(place, written(answer, &ids));
        } else if let Some(message) = other.messages.get_mut(place) {
            restore(message, answer);
        }
        is_changed = true;
    }
    is_changed.then_some(other)
}

fn is_complete(answer: &ModelAnswer) -> bool {
    answer.refusal.is_none() && !answer.is_cut_off && !answer.is_unfinished
}

fn change_of(answer: &ModelAnswer, sent: Option<&Value>, recorded: Option<&ModelAnswer>) -> Option<Change> {
    let sent = sent?;
    if role(sent) == "tool" {
        // Without the same call once more, nobody can tell that the model misses it.
        let again = recorded.map(|recorded| recorded.calls.as_slice()).unwrap_or_default();
        let is_again = answer.calls.iter().any(|call| again.iter().any(|other| is_same_call(call, other)));
        return is_again.then_some(Change::Forgotten);
    }
    if role(sent) != "assistant" {
        return None;
    }
    let calls = sent.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
    let calls: Vec<Call> = calls.filter_map(known_call).collect();
    let names = |calls: &[Call]| calls.iter().map(|call| call.name.clone()).collect::<Vec<_>>();
    if names(&calls) != names(&answer.calls) {
        // Apps leave out calls that the person did not allow, or turn them into words.
        return None;
    }
    if !answer.calls.iter().zip(&calls).all(|(one, other)| is_same_call(one, other)) {
        return Some(Change::Arguments);
    }
    let words = |text: &str| text.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let said = text_of(sent).unwrap_or_default();
    // Thoughts belong in another field, and an app can leave out the text beside a call.
    let is_other =
        !said.trim().is_empty() && !answer.text.contains("</") && words(&said) != words(&answer.text);
    is_other.then_some(Change::Text)
}

/// An answer as a message of the conversation, with the names that the results give to its calls.
fn written(answer: &ModelAnswer, ids: &[Option<Value>]) -> Value {
    let calls = answer.calls.iter().zip(ids).map(|(call, id)| {
        json!({"id": id, "type": "function", "function": {"name": call.name, "arguments": call.arguments}})
    });
    json!({"role": "assistant", "content": answer.text, "tool_calls": calls.collect::<Vec<_>>()})
}

fn restore(message: &mut Value, answer: &ModelAnswer) {
    let calls = message.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten();
    for (call, own) in calls.zip(&answer.calls) {
        if let Some(arguments) = call.pointer_mut("/function/arguments") {
            *arguments = own.arguments.clone().into();
        }
    }
    if text_of(message).is_some_and(|text| !text.trim().is_empty()) && !answer.text.trim().is_empty() {
        parts::set_text(message, answer.text.trim_end());
    }
}
