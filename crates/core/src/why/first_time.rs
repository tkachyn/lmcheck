//! Goes back to the place in the conversation where the model first made the mistake.
//!
//! A person who sees a wrong answer often asks again. The model then reads its own wrong answer and copies it, so nothing
//! that is corrected before it helps, and the search ends without a cause. The request that led to the first wrong answer is
//! the beginning of this one. If the model makes the mistake there too, the reason is there. The server has already read
//! that part, so this takes little time even in a long conversation.

use std::collections::BTreeSet;

use serde_json::Value;

use super::investigation::Investigation;
use super::mistake::{Mistake, contains, is_same_call, known_call};
use super::short::is_long;
use super::{CauseKind, Explanation, Progress, parts};
use crate::http::Failure;
use crate::session::{Call, ModelAnswer, Turn, role, text_of};

impl Investigation<'_> {
    /// Looks for the cause in the conversation as it was when the model first gave this answer.
    pub(super) fn search_first_time(&mut self) -> Result<bool, Failure> {
        const ANSWERS: u32 = 3;
        if self.is_copy || self.is_repeated {
            return Ok(false);
        }
        let Some((index, answer)) = self.first_time() else { return Ok(false) };
        let place = parts::name_of_message(&self.chat, index);
        let mut chat = self.chat.clone();
        chat.messages.truncate(index);
        let change = format!("The conversation up to {place}, which has the same mistake");
        let mut wrong = 0;
        for seed in 1..=ANSWERS {
            self.say(Progress::Trying(&change));
            let is_wrong = self.lab.fails(&chat, seed)?;
            self.say(Progress::Answer { is_wrong });
            wrong += u32::from(is_wrong);
            if !is_wrong {
                return Ok(false);
            }
        }
        self.note(&change, (wrong, ANSWERS));
        let mut request = self.turn.request.clone();
        // Other forms of a request have their messages in another field, which cannot be cut like this.
        let Some(messages) = request.get_mut("messages").and_then(Value::as_array_mut) else {
            return Ok(false);
        };
        let after = self.chat.messages.len() - index;
        let Some(kept) = messages.len().checked_sub(after) else { return Ok(false) };
        messages.truncate(kept);
        let turn = Turn { request, answer: Some(answer), ..self.turn.clone() };
        if turn.chat().messages != chat.messages {
            return Ok(false);
        }
        let old = self.earlier.iter().take_while(|turn| turn.chat().messages.len() < index).count();
        let earlier = self.earlier.get(..old).unwrap_or_default();
        let mut found = Explanation {
            cause: None,
            fix: None,
            quote: None,
            trials: Vec::new(),
            ruled_out: Vec::new(),
            also: Vec::new(),
            ..self.result.clone()
        };
        let mut first = Investigation::new(
            self.engine,
            self.lab.transport,
            (&turn, earlier),
            self.question,
            self.lab.progress,
            &mut found,
        )?;
        first.is_repeated = true;
        let ended = first.run_and_tell();
        self.result.trials.append(&mut found.trials);
        if ended.is_err() {
            self.result.also.append(&mut found.also);
        }
        ended?;
        let is_about_model = |kind: CauseKind| matches!(kind, CauseKind::Chance | CauseKind::Model);
        let Some(cause) = found.cause.filter(|cause| !is_about_model(cause.kind)) else {
            // In a long conversation, there is no time to try everything again.
            self.is_known_from_copy |= is_long(&self.chat);
            return Ok(false);
        };
        self.result.cause = Some(cause);
        self.result.fix = found.fix;
        self.result.quote = found.quote;
        self.result.corrected_template = found.corrected_template;
        self.result.also.append(&mut found.also);
        self.result.also.push(format!(
            "The model made this mistake for the first time in {place}. It copies its own answer now, so it will go on like \
             that in this conversation even if the cause is gone. Begin a new one."
        ));
        Ok(true)
    }

    /// The first message in which the model gave this answer, and that answer.
    fn first_time(&self) -> Option<(usize, ModelAnswer)> {
        const SHORTEST: usize = 12;
        let recorded = self.lab.recorded.as_ref()?;
        let question = parts::question(&self.chat)?;
        let calls_of = |message: &Value| -> Vec<Call> {
            let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
            calls.filter_map(known_call).collect()
        };
        let is_same = |message: &Value| {
            let calls = calls_of(message);
            if !recorded.calls.is_empty() {
                return calls.len() == recorded.calls.len()
                    && calls.iter().zip(&recorded.calls).all(|(one, other)| is_same_call(one, other));
            }
            let text = text_of(message).unwrap_or_default();
            match &self.lab.mistake {
                Mistake::Contains(words) => contains(&ModelAnswer { text, ..ModelAnswer::default() }, words),
                _ => {
                    calls.is_empty()
                        && text.trim() == recorded.text.trim()
                        && text.trim().chars().count() >= SHORTEST
                }
            }
        };
        let mut said = self.chat.messages.iter().enumerate().take(question);
        let (index, message) = said.find(|(_, message)| role(message) == "assistant" && is_same(message))?;
        // The same words can be the answer to another question.
        let before = self.chat.messages.get(..index)?.iter().rfind(|message| role(message) == "user")?;
        let now = self.chat.messages.get(question)?;
        if !is_same_question(&text_of(before)?, &text_of(now)?) {
            return None;
        }
        let answer = ModelAnswer {
            text: text_of(message).unwrap_or_default(),
            calls: calls_of(message),
            ..recorded.clone()
        };
        Some((index, answer))
    }
}

/// Whether most words of the shorter question are in the other one: a person who asks again adds a few.
fn is_same_question(one: &str, other: &str) -> bool {
    let words = |text: &str| -> BTreeSet<String> {
        let words = text.split(|letter: char| !letter.is_alphanumeric()).filter(|word| !word.is_empty());
        words.map(str::to_lowercase).collect()
    };
    let (one, other) = (words(one), words(other));
    let shared = one.intersection(&other).count();
    shared * 5 >= one.len().min(other.len()) * 4
}

#[cfg(test)]
mod tests {
    use super::is_same_question;

    #[test]
    fn a_person_asks_again_with_more_words() {
        let first = "Please book a visit of 2 hours for Bella.";
        assert!(is_same_question(first, "That is not right. Please book a visit of 2 hours for Bella."));
        assert!(!is_same_question(first, "Please book a table for Rufus at noon."));
        assert!(!is_same_question("What is the phone number of Bella?", "What is the weight of Rufus?"));
    }
}
