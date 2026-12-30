//! Finds out where on the way between the app and the model something is changed, without knowing what does it.
//!
//! Two things that a server says by the way are enough. It remembers the last prompt, and says how much of the next one
//! it knew already: that is the place where a request that went through every program in between begins to differ from
//! the prompt that the server itself makes of it. And it can name every token that the model wrote, next to the answer
//! that was made of them.

use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, contains, is_tool};
use super::parts::Unit;
use super::received::change_between;
use super::{CauseKind, Progress};
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::ModelAnswer;
use crate::text::{clean, has_thoughts, without_thoughts};

/// Whether the model reads what the server makes of the request of the app.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Reading {
    Same,
    /// It reads something else from this place on, if the place is known.
    Differs(Option<Spot>),
    Unknown,
}

/// A place in a request.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Spot {
    /// Such as "in line 3 of the system prompt".
    pub name: String,
    pub unit: Option<Unit>,
}

impl Spot {
    pub fn new(name: String, unit: Option<Unit>) -> Self {
        Self { name, unit }
    }
}

/// Who gave a wrong answer its words.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Writer {
    /// The model wrote it like this.
    Model,
    /// The model wrote a good answer, and the app got this one.
    Way {
        written: String,
        received: Box<ModelAnswer>,
    },
    Unknown,
}

impl Investigation<'_> {
    /// Follows some answers from the request to the app: whether the model reads what the server shows, and who gave the
    /// answer its wrong words. If it `is_explained` already what the model reads, only the second question is left.
    pub(super) fn trace(&mut self, is_explained: bool) -> Result<(), Failure> {
        const SAMPLES: u32 = 4;
        let is_fine = self.judge_of_text().or_else(|| self.judge_of_calls());
        self.say(Progress::Step("following the request to the model, and its answer back"));
        let mut changed: Option<Writer> = None;
        for seed in 1..=SAMPLES {
            let chat = self.lab.attempt(&self.chat, seed);
            let prompt = self.prompt_of(&chat)?;
            let own = prompt.as_ref().filter(|_| seed == 1 && !is_explained);
            let first = own.map(|prompt| self.engine.read(prompt)).transpose()?.flatten();
            let Some(told) = self.lab.told(&chat, seed)? else { return Ok(()) };
            if let (Some(prompt), Some(first), Some(known)) = (own, first, told.known) {
                self.reading = self.compare_reading(prompt, first.reused + first.read, known)?;
            }
            let (Some(is_fine), Some(written)) = (&is_fine, told.written) else { return Ok(()) };
            if self.lab.mistake.is_corrected_by(&told.answer, &self.chat) {
                continue;
            }
            // Only the prompt tells whether the model began among its thoughts.
            if prompt.is_none() && !told.answer.reasoning.is_empty() && !has_thoughts(&written) {
                return Ok(());
            }
            let text = without_thoughts(prompt.as_deref().unwrap_or_default(), &written).trim();
            let is_good = is_fine(text);
            if self.is_unread.replace(false) || text == told.answer.text.trim() && !text.is_empty() {
                // What is a good answer for culp is one that the server did not understand.
                self.writer = if is_good { Writer::Unknown } else { Writer::Model };
                return Ok(());
            }
            if !is_good {
                self.writer = Writer::Model;
                return Ok(());
            }
            // What was cut off can still have become a wrong one, and a good one can be wrong for another reason.
            if told.answer.is_cut_off || self.has_what_was_wanted(&told.answer) {
                continue;
            }
            if changed.is_some() {
                self.writer = Writer::Way { written: text.to_owned(), received: Box::new(told.answer) };
                return Ok(());
            }
            changed = Some(Writer::Unknown);
        }
        Ok(())
    }

    /// Whether the app got what it lacked, so that something else is wrong with this answer.
    fn has_what_was_wanted(&self, answer: &ModelAnswer) -> bool {
        match &self.lab.mistake {
            Mistake::Lacks(words) if is_tool(&self.chat, words) => {
                answer.calls.iter().any(|call| call.name == *words)
            }
            Mistake::Lacks(words) => contains(answer, words),
            Mistake::NoTool | Mistake::CallAsText(_) => !answer.calls.is_empty(),
            _ => false,
        }
    }

    fn prompt_of(&self, chat: &Chat) -> Result<Option<String>, Failure> {
        if self.engine.cannot_render(chat).is_some() {
            return Ok(None);
        }
        Ok(self.engine.render(chat)?.ok())
    }

    /// Compares how much of the request the server knew, right after it had read its own prompt for it.
    fn compare_reading(
        &self,
        prompt: &str,
        all: u64,
        (known, length): (u64, u64),
    ) -> Result<Reading, Failure> {
        /// Servers put marks of their own in front of a prompt, and always read the last token again.
        const TOLERANCE: u64 = 2;
        /// So much later in the prompt, the server has to know everything up to there, or its memory is a rough one.
        const LATER: u64 = 32;
        // Without a memory, every prompt looks new.
        if known <= TOLERANCE {
            return Ok(Reading::Unknown);
        }
        // Some servers remember several prompts, and one of the answers before can have had the same changed one. Then the
        // way back to the prompt that they show is another length.
        let back = self.engine.read(prompt)?;
        if back.is_none_or(|back| back.reused.abs_diff(known) > TOLERANCE) {
            return Ok(Reading::Unknown);
        }
        if length.abs_diff(all) < TOLERANCE && known + TOLERANCE >= all {
            return Ok(Reading::Same);
        }
        let again = self.engine.read(prompt)?;
        if again.is_none_or(|again| again.reused + TOLERANCE < all) {
            return Ok(Reading::Unknown);
        }
        let Some(at) = self.end_of_tokens(prompt, known)? else { return Ok(Reading::Differs(None)) };
        let later = self.end_of_tokens(prompt, known + LATER)?.and_then(|end| prompt.get(..end));
        if let Some(later) = later.filter(|later| later.len() < prompt.len()) {
            let later = self.engine.read(&format!("{later} ~"))?;
            if later.is_none_or(|later| later.reused + TOLERANCE < known + LATER) {
                return Ok(Reading::Differs(None));
            }
        }
        Ok(Reading::Differs(self.comparison.as_ref().and_then(|comparison| comparison.spot(&self.chat, at))))
    }

    /// Where in a prompt this many tokens end.
    fn end_of_tokens(&self, prompt: &str, tokens: u64) -> Result<Option<usize>, Failure> {
        let ends: Vec<_> = prompt.char_indices().map(|(at, letter)| at + letter.len_utf8()).collect();
        let (mut low, mut high) = (0, ends.len());
        while low < high {
            let middle = usize::midpoint(low, high);
            let start = ends.get(middle).and_then(|end| prompt.get(..*end)).unwrap_or_default();
            let Some(count) = self.engine.count(start)? else { return Ok(None) };
            if count <= tokens {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        Ok(Some(low.checked_sub(1).and_then(|last| ends.get(last)).copied().unwrap_or(0)))
    }

    /// Whether what the model wrote was good, and something made another answer of it. This was seen in the same answer, so
    /// nothing in the request can be the reason.
    pub(super) fn is_changed_on_the_way_back(&mut self) -> Result<bool, Failure> {
        let Writer::Way { written, received } = self.writer.clone() else { return Ok(false) };
        if self.is_spoiled_in_pieces()?
            || self.has_mixed_up_name()?
            || (!received.calls.is_empty() && self.are_calls_lost()?)
            // These end an answer too early.
            || self.search_settings()?
            || self.search_own_settings()?
            || self.search_hidden_settings()?
            || self.is_text_made_a_number()?
            || self.is_call_in_thoughts()?
            || self.compare_with_written()?
            || self.is_call_not_read()?
            || self.is_answer_in_thoughts()?
        {
            return Ok(true);
        }
        let got = match received.calls.first() {
            Some(call) => format!("{} {}", call.name, call.arguments),
            None => received.text.clone(),
        };
        let got = if got.trim().is_empty() { "nothing".to_owned() } else { clean(&got, 90) };
        self.result.quote = Some(format!("{} became {got}", clean(&written, 90)));
        if let Some(change) =
            change_between(&written, &received, &self.chat, self.lab.mistake.expected_words())
        {
            self.blame_change(&change);
            return Ok(true);
        }
        self.conclude(
            CauseKind::AnswerChanged,
            "The model writes a good answer, but your app gets another one. The server, or a program between it and your app, \
             changes it on the way back."
                .to_owned(),
            advice(
                FixKind::Option,
                "Look at the options that the server was started with, such as the parsers for tool calls and thoughts, and at \
                 any program between it and your app.",
                false,
            ),
        );
        Ok(true)
    }
}
