//! Whether earlier questions and answers lead the model to a mistake as a whole.
//!
//! A model goes on as it began. If it has answered without a tool before, it does so again, and no single line of these
//! answers has to be wrong. A search that leaves out texts does not see it, because the messages stay in their places.

use super::investigation::{Investigation, advice};
use super::mistake::Mistake;
use super::parts::{self, FILLER};
use super::search::minimise;
use super::{CauseKind, Progress};
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{is_rules, role};

/// Attempts to find the part of the history that matters.
const MAX_SEARCH: usize = 10;

/// One earlier question with everything that the model did for it: the first message, and the one after the last.
type Round = (usize, usize);

fn rounds(chat: &Chat) -> Vec<Round> {
    let Some(last) = parts::question(chat) else { return Vec::new() };
    let is_question =
        |index: &usize| chat.messages.get(*index).is_some_and(|message| role(message) == "user");
    let starts: Vec<usize> = (0..=last).filter(is_question).collect();
    let has_answer = |(first, end): &Round| {
        let mut messages = chat.messages.iter().take(*end).skip(*first);
        messages.any(|message| role(message) == "assistant")
            && !chat.messages.iter().take(*end).skip(*first).any(is_rules)
    };
    starts.iter().zip(starts.iter().skip(1)).map(|(first, end)| (*first, *end)).filter(has_answer).collect()
}

fn without(chat: &Chat, gone: &[Round]) -> Chat {
    let mut chat = chat.clone();
    let mut index = 0;
    chat.messages.retain(|_| {
        index += 1;
        !gone.iter().any(|(first, end)| (*first..*end).contains(&(index - 1)))
    });
    chat
}

/// "messages 2 to 7 and 10 to 11", counted from 1.
fn names(gone: &[Round]) -> String {
    let mut ranges: Vec<Round> = Vec::new();
    for (first, end) in gone {
        match ranges.last_mut() {
            Some((_, last)) if last == first => *last = *end,
            _ => ranges.push((*first, *end)),
        }
    }
    let names: Vec<_> = ranges.iter().map(|(first, end)| format!("{} to {end}", first + 1)).collect();
    format!("messages {}", names.join(" and "))
}

impl Investigation<'_> {
    /// Whether a request with fewer messages gets a good answer even if the question is so much longer. A shorter
    /// conversation is easier for every model, and that would say nothing about the messages.
    pub(super) fn is_good_at_full_length(&mut self, changed: &Chat) -> Result<bool, Failure> {
        let letters = |chat: &Chat| chat.messages.iter().map(|one| one.to_string().len()).sum::<usize>();
        let gone = letters(&self.chat).saturating_sub(letters(changed));
        let filler: String = FILLER.chars().cycle().take(gone).collect();
        let change = "The same, with a text that says nothing in the question, just as long";
        let filled = parts::with_text_before(changed, &filler);
        Ok(self.are_usually_right(change, &[filled])? == Some(true))
    }

    pub(super) fn search_history(&mut self) -> Result<bool, Failure> {
        let mut rounds = rounds(&self.chat);
        if let Mistake::Lacks(words) = &self.lab.mistake {
            // Without the words themselves, no answer can be good.
            rounds.retain(|(first, end)| {
                let messages = self.chat.messages.iter().take(*end).skip(*first).cloned().collect();
                !parts::has_words(&Chat { messages, tools: Vec::new(), ..self.chat.clone() }, words)
            });
        }
        if rounds.is_empty() {
            return Ok(false);
        }
        let change = "Without the earlier questions and answers";
        if !self.lab.may_help(&without(&self.chat, &rounds), change)? {
            return Ok(false);
        }
        self.say(Progress::Step("looking for the earlier answers that matter"));
        let mut seed = 0;
        let found = minimise(rounds, MAX_SEARCH, |some| {
            seed += 10;
            let change = format!("Without {}", names(some));
            self.lab.is_usually_good(&without(&self.chat, some), &change, 7000 + seed)
        })?;
        let changed = without(&self.chat, &found);
        let change = format!("Without {}", names(&found));
        let counts = self.lab.count(&changed, &change)?;
        if !self.judge(change, counts)? {
            return Ok(false);
        }
        if !self.is_good_at_full_length(&changed)? {
            return Ok(false);
        }
        let gone = self.chat.messages.len() - changed.messages.len();
        let earlier = names(&found);
        let answers = self.chat.messages.iter().enumerate().filter(|(index, message)| {
            role(message) == "assistant" && found.iter().any(|(first, end)| (*first..*end).contains(index))
        });
        let is_without_tools = !self.chat.tools.is_empty()
            && self.lab.recorded.as_ref().is_some_and(|recorded| recorded.calls.is_empty())
            && answers.into_iter().all(|(_, message)| message.pointer("/tool_calls/0").is_none());
        let summary = if is_without_tools {
            format!(
                "The model goes on as it began. Its earlier answers in {earlier} were given without a tool, so it uses \
                 none now either."
            )
        } else {
            format!(
                "The model is led to the mistake by its earlier answers in {earlier}. Without these {gone} messages, it \
                 gives a good answer, even if as much other text takes their place."
            )
        };
        let text = "Start a new conversation, or let the app leave out these earlier answers.";
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_round_is_a_question_with_all_that_was_done_for_it() {
        let roles = [
            "system",
            "user",
            "assistant",
            "tool",
            "assistant",
            "user",
            "user",
            "assistant",
            "user",
            "assistant",
        ];
        let messages: Vec<Value> = roles.iter().map(|role| json!({"role": role, "content": role})).collect();
        let chat = Chat { messages, ..Chat::default() };
        let found = rounds(&chat);
        assert_eq!(found, [(1, 5), (6, 8)]);
        assert_eq!(names(&found), "messages 2 to 5 and 7 to 8");
        let left: Vec<_> = without(&chat, &found).messages.iter().map(|one| one["role"].clone()).collect();
        assert_eq!(left, ["system", "user", "user", "assistant"]);
    }
}
