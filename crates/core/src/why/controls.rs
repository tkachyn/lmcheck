//! Experiments that must not make a difference if the cause is right.
//!
//! A mistake can go away for other reasons than the one that is tried: because the model is undecided and any change
//! tips it, because the request got shorter, or because something else on the server changed in the meantime.

use super::investigation::{Investigation, advice};
use super::parts::{self, Unit};
use super::search::is_fewer;
use super::{CauseKind, Trial};
use crate::Progress;
use crate::http::Failure;
use crate::report::FixKind;

/// Letters of a conversation that a small model could find too long.
const LONG: usize = 6000;
/// Seeds that nothing else uses.
const SEEDS: u32 = 3000;

impl Investigation<'_> {
    /// Notes how often the mistake came up. Returns whether that is less often than with the request as it was, and
    /// whether the mistake is back as soon as the change is undone.
    pub(super) fn judge(&mut self, change: String, (mistakes, answers): (u32, u32)) -> Result<bool, Failure> {
        self.result.trials.push(Trial { change, answers, mistakes });
        Ok(is_fewer(self.lab.before, (mistakes, answers)) && self.is_back()?)
    }

    fn is_back(&mut self) -> Result<bool, Failure> {
        let change = "As your app sent it, once more";
        self.say(Progress::Trying(change));
        let most = u32::try_from(self.lab.doubts()).unwrap_or(5);
        for answers in 1..=most {
            let is_wrong = self.lab.fails(&self.chat, SEEDS + self.lab.checks)?;
            self.lab.checks += 1;
            self.say(Progress::Answer { is_wrong });
            if is_wrong {
                self.result.trials.push(Trial { change: change.to_owned(), answers, mistakes: 1 });
                return Ok(true);
            }
        }
        self.result.trials.push(Trial { change: change.to_owned(), answers: most, mistakes: 0 });
        self.rule_out(
            "The mistake also went away with the request as your app sent it, so something else changed during the \
             search.",
        );
        Ok(false)
    }

    /// Whether a few words that say nothing already make the mistake go away. Then so does every other change, and none
    /// of them shows a cause.
    pub(super) fn is_undecided(&mut self) -> Result<bool, Failure> {
        let change = "With a few harmless words at the end";
        let fails = |lab: &super::Lab, seed: u32| lab.fails(&parts::with_variation(&self.chat, seed), seed);
        // Every attempt has such words already if the answers would be the same without them.
        if self.lab.needs_variation() || !self.lab.may_help_with(change, &|seed| fails(&self.lab, seed))? {
            return Ok(false);
        }
        let counts = self.lab.count_with(change, |seed| fails(&self.lab, seed))?;
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        self.blame_doubt("a word of thanks or a line at the end");
        Ok(true)
    }

    fn blame_doubt(&mut self, what: &str) {
        self.conclude(
            CauseKind::Chance,
            format!(
                "The model is undecided here: {what} makes the difference. So no single part of the request is to blame."
            ),
            advice(FixKind::Request, "Say in the last message more exactly what to do.", false),
        );
    }

    /// Whether the mistake also goes away without other parts of the same size. Then the part that was found is only the
    /// first one that was tried. Names what is behind it instead.
    pub(super) fn is_any_part_enough(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        let others = self.other_parts(found);
        let needed = self.lab.doubts();
        if others.len() < needed {
            return Ok(false);
        }
        let change = "Without another part of about the same size";
        self.say(Progress::Trying(change));
        let mut answers = 0;
        for other in others.iter().take(needed) {
            let is_wrong = self.lab.fails(&parts::without(&self.chat, other), SEEDS + self.lab.checks)?;
            self.lab.checks += 1;
            self.say(Progress::Answer { is_wrong });
            answers += 1;
            if is_wrong {
                self.result.trials.push(Trial { change: change.to_owned(), answers, mistakes: 1 });
                return Ok(false);
            }
        }
        self.result.trials.push(Trial { change: change.to_owned(), answers, mistakes: 0 });
        if !self.is_too_long(found)? {
            self.blame_doubt("leaving out any small part of the conversation");
        }
        Ok(true)
    }

    /// Whether a text that says nothing in place of the part leaves the mistake as it was.
    fn is_too_long(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        let has_filler = found.iter().all(|unit| matches!(unit, Unit::Message(_) | Unit::Lines(..)));
        if !has_filler || parts::letters(&self.chat, &parts::texts(&self.chat)) < LONG {
            return Ok(false);
        }
        let chat = parts::with_filler(&self.chat, found);
        let change = "With a text that says nothing in its place, just as long";
        self.say(Progress::Trying(change));
        let needed = u32::try_from(self.lab.doubts()).unwrap_or(2);
        for answers in 1..=needed {
            let is_wrong = self.lab.fails(&chat, SEEDS + self.lab.checks)?;
            self.lab.checks += 1;
            self.say(Progress::Answer { is_wrong });
            if !is_wrong {
                let mistakes = answers - 1;
                self.result.trials.push(Trial { change: change.to_owned(), answers, mistakes });
                return Ok(false);
            }
        }
        self.result.trials.push(Trial { change: change.to_owned(), answers: needed, mistakes: needed });
        self.conclude(
            CauseKind::Conversation,
            "The conversation is too long for this model. It does not matter which part is left out, and a text that says \
             nothing in its place does not help."
                .to_owned(),
            advice(
                FixKind::Request,
                "Start a new conversation for every task, and let the tools of the app return less text.",
                false,
            ),
        );
        Ok(true)
    }

    /// Parts of the same kind and of about the same size, the most similar first, without those that the answer needs.
    fn other_parts(&self, found: &[Unit]) -> Vec<Vec<Unit>> {
        let message = |unit: &Unit| parts::position(unit).0;
        let is_one_kind = |pair: &[Unit]| matches!(pair, [one @ Unit::Lines(..), other @ Unit::Lines(..)] if message(one) == message(other));
        if found.len() > 1 && !found.windows(2).all(is_one_kind) {
            // For parts in several places, another one for each of them.
            let others = found.iter().map(|unit| {
                let mut others = self.other_parts(std::slice::from_ref(unit)).concat();
                others.retain(|other| !found.contains(other));
                others
            });
            let others: Vec<_> = others.collect();
            let count = others.iter().map(Vec::len).max().unwrap_or(0);
            let group =
                |number: usize| others.iter().filter_map(|others| others.get(number)).cloned().collect();
            return (0..count).map(group).collect();
        }
        let all: Vec<Unit> = match found {
            [Unit::Lines(index, start, end), ..] => {
                let size = found.len() * (end - start);
                let lines = parts::single_lines(&self.chat, *index);
                let is_found = |unit: &Unit| {
                    matches!(unit, Unit::Lines(_, line, _) if found.iter().any(
                    |one| matches!(one, Unit::Lines(_, start, end) if (*start..*end).contains(line))))
                };
                let lines: Vec<_> = lines.into_iter().filter(|unit| !is_found(unit)).collect();
                let groups = lines.chunks(size).filter_map(|group| match (group.first()?, group.last()?) {
                    (Unit::Lines(_, start, _), Unit::Lines(_, _, end)) if end - start == size => {
                        Some(Unit::Lines(*index, *start, *end))
                    }
                    _ => None,
                });
                groups.collect()
            }
            [Unit::Message(_) | Unit::Calls(_) | Unit::Exchange(_)] => {
                let is_part = |unit: &Unit| match (unit, found) {
                    (Unit::Message(index) | Unit::Calls(index), [Unit::Exchange(first)]) => {
                        index != first && *index != first + 1
                    }
                    (unit, _) => !found.contains(unit),
                };
                parts::texts(&self.chat).into_iter().filter(is_part).collect()
            }
            _ => return Vec::new(),
        };
        let size = parts::letters(&self.chat, found);
        let mut others: Vec<_> = all
            .into_iter()
            .filter(|unit| !self.is_needed(unit))
            .map(|unit| (parts::letters(&self.chat, std::slice::from_ref(&unit)), unit))
            .filter(|(letters, _)| *letters > 0)
            .collect();
        others.sort_by_key(|(letters, _)| letters.abs_diff(size));
        others.into_iter().map(|(_, unit)| vec![unit]).collect()
    }
}
