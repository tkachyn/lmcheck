//! Experiments that must not make a difference if the cause is right.
//!
//! A mistake can go away for other reasons than the one that is tried: because the model is undecided and any change
//! tips it, because the request got shorter, or because something else on the server changed in the meantime.

use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use super::parts::{self, FILLER, Length, Unit};
use super::search::is_fewer;
use super::{CauseKind, Trial};
use crate::Progress;
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::is_rules;

/// Letters of a conversation that a small model could find too long.
const LONG: usize = 1000;
/// Letters of a conversation that cannot distract any model by its length.
const SHORT: usize = 300;
/// After how many answers to give up if neither good nor wrong ones are usual.
const MOST: usize = 7;
/// Seeds that nothing else uses.
const SEEDS: u32 = 3000;

/// Why the mistake goes away without a part.
pub(super) enum Reason {
    Content,
    /// Something else, which is now the result.
    Another,
    Unknown,
}

/// Tools whose texts are probably not wrong one by one.
const MANY: usize = 4;

impl Investigation<'_> {
    /// Notes how often the mistake came up. Returns whether that is less often than with the request as it was, and
    /// whether the mistake is back as soon as the change is undone.
    pub(super) fn judge(&mut self, change: String, (mistakes, answers): (u32, u32)) -> Result<bool, Failure> {
        self.result.trials.push(Trial { change, answers, mistakes });
        Ok(is_fewer(self.lab.before, (mistakes, answers)) && self.is_back()?)
    }

    pub(super) fn is_back(&mut self) -> Result<bool, Failure> {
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

    fn blame_doubt(&mut self, what: &str) {
        self.conclude(
            CauseKind::Chance,
            format!(
                "The model is undecided here: {what} makes the difference. So no single part of the request is to blame."
            ),
            advice(FixKind::Request, "Say in the last message more exactly what to do.", false),
        );
    }

    /// Whether the wrong words stand only in these lines of the instructions. Then the model can have them from nowhere else,
    /// however undecided it is.
    fn is_only_source(&self, found: &[Unit]) -> bool {
        let Mistake::Contains(words) = &self.lab.mistake else { return false };
        let is_line = |unit: &Unit| matches!(unit, Unit::Lines(index, ..) if self.chat.messages.get(*index).is_some_and(is_rules));
        !is_tool(&self.chat, words)
            && found.iter().all(is_line)
            && parts::has_words(&self.chat, words)
            && !parts::has_words(&parts::without(&self.chat, found), words)
    }

    fn blame_source(&mut self, found: &[Unit]) {
        let names = parts::names(&self.chat, found);
        self.result.quote = parts::quote(&self.chat, found);
        self.conclude(
            CauseKind::Conversation,
            format!(
                "What the model should not say stands only in {names}, so it has it from there. The model is undecided whether \
                 to say it: other small changes in the conversation can make the difference as well."
            ),
            advice(
                FixKind::Request,
                "Take this text out if the app does not need it, or write there when the model may use it and when not.",
                false,
            ),
        );
        self.is_only_likely();
    }

    /// Looks for another reason why the mistake goes away without a part than what the part says: the request got shorter, or
    /// the model is undecided. Then the part is only the first one that was tried.
    pub(super) fn find_reason(&mut self, found: &[Unit]) -> Result<Reason, Failure> {
        let others: Vec<_> =
            self.other_parts(found).iter().map(|other| parts::without(&self.chat, other)).collect();
        let is_any_enough = if others.len() < 2 {
            None
        } else {
            self.are_better("Without another part of about the same size", &others)?
        };
        let (texts, calls): (Vec<_>, Vec<_>) =
            found.iter().cloned().partition(|unit| matches!(unit, Unit::Message(_) | Unit::Lines(..)));
        let has_filler = !texts.is_empty() && calls.iter().all(|unit| matches!(unit, Unit::Calls(_)));
        if is_any_enough == Some(false) || (is_any_enough.is_none() && !has_filler) {
            return Ok(Reason::Content);
        }
        let is_filler_enough = if has_filler {
            let without_calls = parts::without(&self.chat, &calls);
            let density = self.density(&texts)?;
            let filled = [parts::with_filler(&without_calls, &texts, Length::Same, density)];
            self.are_usually_right("With a text that says nothing in its place, just as long", &filled)?
        } else {
            None
        };
        let letters = parts::letters(&self.chat, &parts::texts(&self.chat));
        let is_long = letters >= LONG;
        match (is_any_enough, is_filler_enough) {
            (Some(true), Some(false)) if letters >= SHORT => self.blame_length(is_long),
            (None, Some(false)) if is_long => self.blame_length(true),
            (Some(true), _) if self.is_only_source(found) => self.blame_source(found),
            (Some(true), _) => self.blame_doubt("leaving out any small part of the conversation"),
            (_, Some(true)) => return Ok(Reason::Content),
            _ => {
                self.may_be_too_long |= is_filler_enough == Some(false);
                let names = parts::names(&self.chat, found);
                let but = if is_filler_enough == Some(false) {
                    "but not if a text that says nothing takes its place"
                } else {
                    "but no other experiment shows why"
                };
                self.rule_out(&format!(
                    "The mistake is gone without {names}, {but}. So it is not clear that what it says is wrong."
                ));
                return Ok(Reason::Unknown);
            }
        }
        Ok(Reason::Another)
    }

    /// Whether the conversation is too long, whatever it says. Compares two in which every text says nothing, except for the
    /// last message and what the answer needs: one as long as the real one, and a short one.
    pub(super) fn is_too_long(&mut self) -> Result<bool, Failure> {
        let letters = parts::letters(&self.chat, &parts::texts(&self.chat));
        if !self.may_be_too_long || letters < SHORT {
            return Ok(false);
        }
        let units = self.without_needed(parts::pieces(&self.chat));
        let density = self.density(&units)?;
        let long = [parts::with_filler(&self.chat, &units, Length::Same, density)];
        let change = "With texts that say nothing in place of the conversation, just as long";
        if self.are_usually_right(change, &long)? != Some(false) {
            return Ok(false);
        }
        let short = parts::with_filler(&self.chat, &units, Length::Quarter, density);
        let change = "With texts that say nothing in place of the conversation, a quarter as long";
        let counts = self.lab.count(&short, change)?;
        let is_reason = self.judge(change.to_owned(), counts)?;
        if is_reason {
            self.blame_length(letters >= LONG);
        }
        Ok(is_reason)
    }

    /// How many letters of the filler are as long for the model as one letter of these texts.
    fn density(&self, units: &[Unit]) -> Result<f64, Failure> {
        /// A short text has too few tokens to measure with.
        const REPEATED: usize = 8;
        /// Some servers can only count what the model reads, which takes long for a long text.
        const SAMPLE: usize = 3000;
        let text: String = parts::said_by_each(&self.chat, units).join("\n").chars().take(SAMPLE).collect();
        let filler = FILLER.repeat(REPEATED);
        let counts = (self.engine.count(&text)?, self.engine.count(&filler)?);
        let (Some(tokens), Some(of_filler)) = counts else { return Ok(parts::density_of(&text)) };
        let letters = |text: &str| text.chars().count().max(1) as f64;
        // A little more, because the control means nothing if the text is shorter.
        Ok(1.05 * tokens as f64 / letters(&text) * letters(&filler) / of_filler.max(1) as f64)
    }

    /// Whether the length of what the app says about its tools matters, and not what it says.
    fn is_too_much_about_tools(&mut self, tools: &[usize]) -> Result<bool, Failure> {
        let filled = [parts::with_filled_descriptions(&self.chat, tools)];
        let change = "With sentences that say nothing in place of these descriptions, just as long";
        if self.are_usually_right(change, &filled)? != Some(false) {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Tools,
            "The app sends more text about its tools than this model can handle. What the text says makes no \
             difference, only its length."
                .to_owned(),
            advice(
                FixKind::Request,
                "Switch off the tools that you do not need, shorten their descriptions, or try a larger model.",
                true,
            ),
        );
        Ok(true)
    }

    /// Whether the model does better without any of its tools, and not only without these. Then they are not to blame.
    pub(super) fn are_too_many_tools(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        let is_whole = found.iter().any(|unit| matches!(unit, Unit::Tool(_)));
        let tool_of = |unit: &Unit| match unit {
            Unit::Tool(index) | Unit::Descriptions(index) | Unit::Description(index, _) => Some(*index),
            _ => None,
        };
        let tools: Vec<_> = found.iter().filter_map(tool_of).collect();
        let mut others = if is_whole {
            parts::spare_tools(&self.chat, &self.lab.mistake)
        } else {
            parts::descriptions(&self.chat)
        };
        others.retain(|unit| tool_of(unit).is_some_and(|tool| !tools.contains(&tool)));
        let groups: Vec<_> = others.chunks_exact(tools.len().max(1)).collect();
        // With only one other, the model could mix up the two.
        if groups.len() < 2 {
            return if is_whole || tools.len() < MANY {
                Ok(false)
            } else {
                self.is_too_much_about_tools(&tools)
            };
        }
        let chats: Vec<_> = groups.iter().map(|units| parts::without(&self.chat, units)).collect();
        let change =
            if is_whole { "Without other tools" } else { "Without what the app says about other tools" };
        if self.are_better(change, &chats)? != Some(true) {
            return Ok(false);
        }
        let any = if is_whole { "any of them is" } else { "the text about any of them is" };
        self.conclude(
            CauseKind::Tools,
            format!(
                "The app offers more tools than this model can handle. It gives a good answer as soon as {any} gone, \
                 whichever it is."
            ),
            advice(FixKind::Request, "Switch off the tools that you do not need, or try a larger model.", true),
        );
        Ok(true)
    }

    /// Whether the model says the expected words wherever they stand, or only in the place that was found. If it does not
    /// know the answer, any place helps.
    pub(super) fn helps_anywhere(&mut self, places: &[Unit]) -> Result<bool, Failure> {
        let Mistake::Lacks(expected) = self.lab.mistake.clone() else { return Ok(false) };
        if parts::has_words(&self.chat, &expected) {
            // They already stand in another place, and that does not help.
            return Ok(false);
        }
        let mut chats = Vec::new();
        for unit in parts::pieces(&self.chat).into_iter().filter(|unit| !places.contains(unit)) {
            let said = parts::said_by_each(&self.chat, std::slice::from_ref(&unit)).concat().to_lowercase();
            let words = said.split(|letter: char| !letter.is_alphanumeric());
            // A number has to take the place of a number, or the control is too easy.
            let has_digit = |text: &str| text.chars().any(|letter| letter.is_ascii_digit());
            let fits = |word: &&str| (has_digit(word) == has_digit(&expected), word.len());
            if let Some(word) = words.max_by_key(fits).filter(|word| !word.is_empty()) {
                chats.push(parts::with_words(&self.chat, &[unit], word, &expected));
            }
        }
        // Without another place, it cannot be told apart.
        Ok(chats.is_empty()
            || self.are_better("With what you expected in other places", &chats)? != Some(false))
    }

    fn blame_length(&mut self, is_long: bool) {
        let what = if is_long {
            "The conversation is too long for this model."
        } else {
            "The model is distracted by the rest of the conversation, whatever it says."
        };
        self.conclude(
            CauseKind::Conversation,
            format!(
                "{what} It gives a good answer to a shorter one, but not if a text that says nothing takes the place of \
                 what was left out."
            ),
            advice(
                FixKind::Request,
                "Start a new conversation for every task, and let the tools of the app return less text.",
                false,
            ),
        );
    }

    /// Whether the mistake is rarer with these requests than with the one of the app. A model that makes it only every second
    /// time is often right without any change.
    fn are_better(&mut self, change: &str, chats: &[Chat]) -> Result<Option<bool>, Failure> {
        let first = self.are_usually_right(change, chats)?;
        let Some(trial) = self.result.trials.last_mut().filter(|_| first == Some(true)) else {
            return Ok(first);
        };
        let (mut mistakes, mut answers) = (trial.mistakes, trial.answers);
        let is_better = |mistakes, answers| is_fewer(self.lab.before, (mistakes, answers));
        for chat in chats.iter().cycle().skip(answers as usize) {
            if is_better(mistakes, answers) || answers >= self.lab.most() {
                break;
            }
            let is_wrong = self.lab.fails(chat, SEEDS + self.lab.checks)?;
            self.lab.checks += 1;
            (self.lab.progress)(Progress::Answer { is_wrong });
            answers += 1;
            mistakes += u32::from(is_wrong);
        }
        (trial.mistakes, trial.answers) = (mistakes, answers);
        Ok(is_better(mistakes, answers).then_some(true))
    }

    /// Whether the answers to these requests are clearly more often right than wrong, or the other way round.
    pub(super) fn are_usually_right(
        &mut self,
        change: &str,
        chats: &[Chat],
    ) -> Result<Option<bool>, Failure> {
        self.say(Progress::Trying(change));
        let lead = self.lab.lead();
        let refusals = self.lab.refusals.get();
        let (mut mistakes, mut answers) = (0_u32, 0_u32);
        for chat in chats.iter().cycle().take(MOST) {
            let is_wrong = self.lab.fails(chat, SEEDS + self.lab.checks)?;
            self.lab.checks += 1;
            if self.lab.refusals.get() > refusals {
                // No answer says nothing about the model. The request may be longer than the one of the app.
                return Ok(None);
            }
            self.say(Progress::Answer { is_wrong });
            answers += 1;
            mistakes += u32::from(is_wrong);
            if mistakes.abs_diff(answers - mistakes) >= lead {
                break;
            }
        }
        self.result.trials.push(Trial { change: change.to_owned(), answers, mistakes });
        let is_clear = mistakes.abs_diff(answers - mistakes) >= lead;
        Ok(is_clear.then_some(mistakes * 2 < answers))
    }

    /// Other texts that lie next to each other, the most similar first, without those that the answer needs. They are a
    /// little larger, because a search stops at the smallest part, and the request has to be as short without another one.
    fn other_parts(&self, found: &[Unit]) -> Vec<Vec<Unit>> {
        let size = parts::letters(&self.chat, found);
        let is_found = |unit: &Unit| found.iter().any(|one| parts::contains(one, unit));
        let mut others = self.without_needed(parts::pieces(&self.chat));
        others.retain(|unit| !is_found(unit));
        let said = parts::said_by_each(&self.chat, &others);
        let mut groups: Vec<(usize, Vec<Unit>)> = Vec::new();
        let (mut group, mut letters) = (Vec::new(), 0);
        for (unit, said) in others.into_iter().zip(said) {
            letters += match unit {
                Unit::Lines(..) => said.chars().count(),
                _ => parts::letters(&self.chat, std::slice::from_ref(&unit)),
            };
            group.push(unit);
            if letters * 10 >= size * 11 {
                groups.push((letters - letters.min(size), std::mem::take(&mut group)));
                letters = 0;
            }
        }
        groups.sort_by_key(|(more, _)| *more);
        groups.into_iter().map(|(_, group)| group).collect()
    }
}
