//! Looks for the text that a wrong answer was copied from, by putting the expected words there.
//!
//! Without a wrong rule, a model often makes another mistake, because it then has no rule at all. So leaving the rule out
//! does not show that it is to blame. If the model follows the rule as soon as it is right, that does.

use super::absent::{NOWHERE, third_value};
use super::investigation::{Investigation, advice};
use super::missing::can_be_calculated;
use super::mistake::{Mistake, contains, is_tool};
use super::parts::{self, Unit};
use super::search::{is_fewer, minimise};
use super::spellings::{date_in, other_spellings, spellings};
use super::suspects::{MOST_PLACES, parts_with, places_of_words, values};
use super::units::relation;
use super::{CauseKind, Trial};
use crate::Progress;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{ModelAnswer, text_of};
use crate::text::mentions;

/// Seeds that no other experiment uses.
const SEEDS: u32 = 7000;

impl Investigation<'_> {
    pub(super) fn swap_words(&mut self) -> Result<bool, Failure> {
        /// Every word takes a long prompt.
        const MOST_WORDS: usize = 3;
        /// Longer ones are a sentence, which does not fit in the place of a word.
        const LONGEST: usize = 40;
        let Mistake::Lacks(expected) = self.lab.mistake.clone() else { return Ok(false) };
        let Some(recorded) = self.lab.recorded.clone() else { return Ok(false) };
        if is_tool(&self.chat, &expected) || expected.chars().count() > LONGEST {
            return Ok(false);
        }
        let mut words =
            places_of_words(&self.chat, &self.lab.mistake, &recorded, self.question.wrong.as_deref());
        words.retain(|(_, places)| !places.iter().any(|unit| self.is_needed(unit)));
        // A number stands in the place of a number, and a name in the place of a name.
        let has_digit = |text: &str| text.chars().any(|letter| letter.is_ascii_digit());
        words.retain(|(word, _)| {
            has_digit(word) == has_digit(&expected) && date_in(word).is_some() == date_in(&expected).is_some()
        });
        if !parts::has_words(&self.chat, &expected) {
            // The model may say the words only because it reads them somewhere, so they have to fit in this place.
            let has_letter = |text: &str| text.chars().any(char::is_alphabetic);
            words.retain(|(word, _)| has_letter(word) == has_letter(&expected));
        }
        // A number can stand there with other marks between its digits, and then it is one in another spelling.
        words.retain(|(word, _)| !parts_with(&self.chat, word).is_empty());
        for (word, places) in words.into_iter().take(MOST_WORDS) {
            if self.swap_word((&word, &word), &places, &expected)? {
                return Ok(true);
            }
        }
        if self.is_date_ambiguous(&recorded, &expected)? {
            return Ok(true);
        }
        let other = self.other_spelling(&recorded, &expected);
        let Some((said, written, places, expected)) =
            other.or_else(|| self.other_amount(&recorded, &expected))
        else {
            return Ok(false);
        };
        self.swap_word((&said, &written), &places, &expected)
    }

    /// An amount from which the model has worked out its wrong value, in the same form as `other_spelling`. If the question
    /// says 2 hours, 7200 was expected and the model says 18000, it used 5 hours. This needs no list of units.
    fn other_amount(
        &self,
        recorded: &ModelAnswer,
        expected: &str,
    ) -> Option<(String, String, Vec<Unit>, String)> {
        let question = parts::question(&self.chat)?;
        let asked = text_of(self.chat.messages.get(question)?)?;
        let wanted: u64 = expected.parse().ok().filter(|wanted| *wanted > 0)?;
        said_values(recorded).into_iter().find_map(|said| {
            let value: u64 = said.parse().ok().filter(|value| *value != wanted)?;
            amounts(&asked).into_iter().find_map(|(count, unit)| {
                let used = value.checked_mul(count).filter(|all| all.is_multiple_of(wanted))? / wanted;
                let written = format!("{used} {unit}");
                let places = parts_with(&self.chat, &written);
                let is_rare = used > 0 && (1..=MOST_PLACES).contains(&places.len());
                is_rare.then(|| (said.clone(), written, places, format!("{count} {unit}")))
            })
        })
    }

    /// A wrong value that the request has only in another spelling: how the model says it, how it is written there, in which
    /// parts, and the expected value in this spelling.
    fn other_spelling(
        &self,
        recorded: &ModelAnswer,
        expected: &str,
    ) -> Option<(String, String, Vec<Unit>, String)> {
        // If the right one is there as well, in whatever spelling, the model only took the wrong line.
        if parts::has_words(&self.chat, expected) {
            return None;
        }
        said_values(recorded).into_iter().find_map(|said| {
            other_spellings(&said, expected).into_iter().find_map(|(written, expected)| {
                let written = written.to_lowercase();
                let places = parts_with(&self.chat, &written);
                let is_rare = (1..=MOST_PLACES).contains(&places.len());
                (is_rare && parts_with(&self.chat, &said).is_empty())
                    .then(|| (said.to_lowercase(), written, places, expected))
            })
        })
    }

    /// Whether the model reads a date such as 03/04/2026 the other way round.
    fn is_date_ambiguous(&mut self, recorded: &ModelAnswer, expected: &str) -> Result<bool, Failure> {
        let expected_ways = spellings(expected);
        let both = said_values(recorded).into_iter().filter(|said| said != expected).find_map(|said| {
            let ways = date_in(&said).map(|_| spellings(&said)).unwrap_or_default();
            ways.into_iter().find_map(|written| {
                let places = parts_with(&self.chat, &written);
                let is_both = expected_ways.contains(&written) && (1..=MOST_PLACES).contains(&places.len());
                is_both.then_some((written, places))
            })
        });
        let Some((written, places)) = both else { return Ok(false) };
        let names = parts::names(&self.chat, &places);
        let chat = parts::with_words(&self.chat, &places, &written, expected);
        if !self.try_change(&chat, format!("With the date in {names} as {}", form_of_date(expected)))? {
            return Ok(false);
        }
        self.result.quote = parts::quote(&self.chat, &places);
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The date in {names} can be read in two ways, because day and month could both come first, and the model \
                 takes the other one. Written without this doubt, it gives a good answer."
            ),
            advice(
                FixKind::Request,
                "Write dates in the request as YYYY-MM-DD, or with the name of the month.",
                true,
            ),
        );
        self.is_only_likely();
        Ok(true)
    }

    /// Whether the last question of the person has the words.
    fn is_in_question(&self, words: &str) -> bool {
        let question = parts::question(&self.chat).and_then(|index| self.chat.messages.get(index));
        question.and_then(text_of).is_some_and(|text| mentions(&text, words))
    }

    /// The wrong word comes as the model says it, and as the request has it.
    fn swap_word(
        &mut self,
        (said, word): (&str, &str),
        places: &[Unit],
        expected: &str,
    ) -> Result<bool, Failure> {
        let change =
            |units: &[Unit]| format!("With what you expected in {}", parts::brief_names(&self.chat, units));
        let helps = |units: &[Unit]| {
            self.lab.may_help(&parts::with_words(&self.chat, units, word, expected), &change(units))
        };
        if !helps(places)? {
            return Ok(false);
        }
        let mut found = minimise(places.to_vec(), places.len(), helps)?;
        found.sort_by_key(parts::position);
        self.say(Progress::Step("counting once more, to be sure"));
        let names = parts::names(&self.chat, &found);
        let change = format!("With what you expected in {names}");
        let counts = self.lab.count(&parts::with_words(&self.chat, &found, word, expected), &change)?;
        if !self.judge(change, counts)? || !self.is_copied(said, places)? || self.helps_anywhere(places)? {
            return Ok(false);
        }
        // The model would only have to copy a result that it has to work out otherwise. If it takes any value from this place,
        // it does not work anything out.
        let is_worked_out = can_be_calculated(&self.chat, expected) || amount(word).is_some();
        if is_worked_out && !self.takes_any_value((said, word), &found)? {
            return Ok(false);
        }
        let text = "Correct this text if it is wrong or out of date. If it is right but about something else, the model \
                    mixes them up: say in the question more exactly what you mean.";
        self.result.quote = parts::quote(&self.chat, &found);
        let taken = "The model takes its answer from";
        let helps = "With what you expected in that place, it gives a good answer.";
        let (summary, text) = if let Some(relation) = relation(word, expected) {
            (
                format!(
                    "{taken} {names}. {helps} The number there looks like the same value in another unit: {} and not {}.",
                    relation.there, relation.wanted
                ),
                "Give the value in the unit that the tool or the question uses, or write its unit behind it.",
            )
        } else if self.is_in_question(expected) {
            (
                format!(
                    "{taken} {names}, which contradicts the question: it says another value than the person asked for. {helps}"
                ),
                "Take this text out of the request if it is left over from something else. If it is a rule, write there that \
                 what the person asks for goes first.",
            )
        } else if self.absent_words().is_some() && !is_worked_out {
            (
                format!("{taken} {names}. {helps} {NOWHERE}, so the model cannot know it."),
                if date_in(expected).is_some() {
                    "Look where the app has this date from. If it is meant as the date of today, send the current one along \
                     with every question, and not only at the start of the conversation."
                } else {
                    "Look why the app sent this text. It may have picked the wrong one for this question, for example in a \
                     search, or one that is out of date."
                },
            )
        } else {
            (format!("{taken} {names}. {helps}"), text)
        };
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// Whether another value in these places, which nobody has in mind, is in the answer as well.
    fn takes_any_value(&mut self, (said, word): (&str, &str), places: &[Unit]) -> Result<bool, Failure> {
        let third = third_value(word);
        let other = parts::with_words(&self.chat, places, word, &third);
        // What the model works out from an amount changes with it.
        let third = match (said.parse::<u64>(), amount(word), amount(&third)) {
            (Ok(said), Some(there), Some(third)) => (said * third / there).to_string(),
            _ => third,
        };
        let change = format!("With a third value in {}, and in the answer", parts::names(&self.chat, places));
        let has_third = Mistake::Lacks(third);
        let counts = self.lab.count_with(&change, |seed| {
            Ok(!has_third.is_corrected_by(&self.lab.answer(&other, seed)?, &other))
        })?;
        self.judge(change, counts)
    }

    /// Whether the wrong word is in the answers only as long as it stands in these places.
    fn is_copied(&mut self, word: &str, places: &[Unit]) -> Result<bool, Failure> {
        let names = parts::names(&self.chat, places);
        let without = parts::without(&self.chat, places);
        self.say(Progress::Trying(&format!("The wrong word, without {names}")));
        let mut counts = [0, 0];
        let mut answers = 0;
        // Five answers can be too few to tell when the model makes other mistakes as well.
        while answers < 2 * self.lab.runs && !is_fewer((counts[0], answers), (counts[1], answers)) {
            for (count, chat) in counts.iter_mut().zip([&self.chat, &without]) {
                for seed in SEEDS + answers..SEEDS + answers + self.lab.runs {
                    let has_word = contains(&self.lab.answer(chat, seed)?, word);
                    (self.lab.progress)(Progress::Answer { is_wrong: has_word });
                    *count += u32::from(has_word);
                }
            }
            answers += self.lab.runs;
        }
        let [before, after] = counts;
        self.result.trials.push(Trial {
            change: format!("The same wrong word, without {names}"),
            answers,
            mistakes: after,
        });
        Ok(is_fewer((before, answers), (after, answers)))
    }
}

/// The whole numbers of a text that have a word behind them, such as 2 hours.
fn amounts(text: &str) -> Vec<(u64, String)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let pairs = words.windows(2).filter_map(|pair| {
        let [count, unit] = pair else { return None };
        let unit = unit.trim_end_matches(|letter: char| !letter.is_alphanumeric());
        let is_unit = unit.chars().count() > 1 && unit.chars().all(char::is_alphabetic);
        Some((count.parse().ok().filter(|count| *count > 0)?, is_unit.then(|| unit.to_lowercase())?))
    });
    pairs.collect()
}

/// The number of a text that is only an amount.
fn amount(text: &str) -> Option<u64> {
    let amounts = amounts(text);
    amounts.first().filter(|_| text.split(' ').count() == 2).map(|(count, _)| *count)
}

/// Dates and other words of an answer, each as the model wrote it.
fn said_values(recorded: &ModelAnswer) -> Vec<String> {
    let arguments = recorded.calls.iter().map(|call| call.arguments.as_str());
    let dates = arguments.chain([recorded.text.as_str()]).filter_map(date_in);
    dates.chain(values(recorded)).collect()
}

/// How a date is written, for the list of the experiments.
fn form_of_date(date: &str) -> &'static str {
    let is_plain = date.split('-').next().is_some_and(|year| year.len() == 4);
    if is_plain { "YYYY-MM-DD" } else { "you expected it" }
}

#[cfg(test)]
mod tests {
    use super::amounts;

    #[test]
    fn finds_amounts_with_their_units() {
        assert_eq!(
            amounts("Run it for 2 hours, in 14 days. Room 12."),
            [(2, "hours".to_owned()), (14, "days".to_owned())]
        );
    }
}
