//! Values that the app gives in another unit than the answer needs, such as 204 of 255 for 80 per cent.
//!
//! A model rarely asks for the unit. It copies the value, or takes another one that is wrong for the same reason. So all
//! values with the same name have to change together.

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use super::parts;
use super::suspects::places_of_words;
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::text_of;

/// How the values of one unit become those of another one.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    Times(f64),
    ToCelsius,
    ToFahrenheit,
}

/// A number that says the same as another one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Relation {
    /// The unit of the number that is there, and the one that was expected, as in "it is given ... and not ...".
    pub there: &'static str,
    pub wanted: &'static str,
    change: Change,
    /// Digits behind the point of the expected number.
    digits: usize,
}

/// How two numbers are related, as "the first in place of the second".
const FACTORS: [(f64, &str, &str); 9] = [
    (2.55, "on a scale up to 255", "in per cent"),
    (100.0, "in hundredths, such as cents or per cent", "in whole ones"),
    (1000.0, "in thousandths, such as milliseconds or grams", "in whole ones, such as seconds or kilograms"),
    (3600.0, "in seconds", "in hours"),
    (60.0, "in minutes or seconds", "in the next larger unit"),
    (1.609_344, "in kilometres", "in miles"),
    (2.204_62, "in pounds", "in kilograms"),
    (3.280_84, "in feet", "in metres"),
    (2.54, "in centimetres", "in inches"),
];

impl Investigation<'_> {
    /// Whether the model does it right as soon as all values of the same name are in the unit of the expected one.
    pub(super) fn convert_units(&mut self) -> Result<bool, Failure> {
        let (Mistake::Lacks(expected), Some(recorded)) = (&self.lab.mistake, &self.lab.recorded) else {
            return Ok(false);
        };
        if is_tool(&self.chat, expected) || parts::has_words(&self.chat, expected) {
            return Ok(false);
        }
        let wrong = self.question.wrong.as_deref();
        let words = places_of_words(&self.chat, &self.lab.mistake, recorded, wrong);
        let related = |(word, places): (String, _)| Some((relation(&word, expected)?, word, places));
        let Some((relation, word, places)) = words.into_iter().find_map(related) else { return Ok(false) };
        let Some(chat) = relation.apply(&self.chat, &word) else { return Ok(false) };
        let names = parts::names(&self.chat, &places);
        if !self.try_change(&chat, format!("With the values of this name in another unit in {names}"))? {
            return Ok(false);
        }
        self.result.quote = parts::quote(&self.chat, &places);
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The value in {names} is in another unit than the answer needs: it is given {} and not {}. With all values \
                 of this name in the other unit, the model gives a good answer.",
                relation.there, relation.wanted
            ),
            advice(
                FixKind::Request,
                "Give the value in the unit that the tool or the question uses, or write its unit behind it.",
                true,
            ),
        );
        Ok(true)
    }
}

impl Relation {
    fn convert(&self, value: f64) -> String {
        let value = match self.change {
            Change::Times(factor) => value * factor,
            Change::ToCelsius => (value - 32.0) / 1.8,
            Change::ToFahrenheit => value.mul_add(1.8, 32.0),
        };
        format!("{value:.*}", self.digits)
    }

    /// The request with all values in the other unit that have the same name as this one. Nothing if it has no name.
    fn apply(&self, chat: &Chat, word: &str) -> Option<Chat> {
        let texts: Vec<_> =
            chat.messages.iter().map(|message| text_of(message).unwrap_or_default()).collect();
        let named = texts.iter().flat_map(|text| numbers(text)).filter(|number| number.digits == word);
        let names: Vec<&str> = named.map(|number| number.name).filter(|name| name.len() > 2).collect();
        if names.is_empty() {
            return None;
        }
        let mut chat = chat.clone();
        for (message, text) in chat.messages.iter_mut().zip(&texts) {
            let mut converted = String::new();
            let mut end = 0;
            for number in numbers(text).into_iter().filter(|number| names.contains(&number.name)) {
                let Ok(value) = number.digits.parse() else { continue };
                converted += text.get(end..number.start)?;
                converted += &self.convert(value);
                end = number.start + number.digits.len();
            }
            if end > 0 {
                parts::set_text(message, &(converted + text.get(end..)?));
            }
        }
        Some(chat)
    }
}

/// A number in a text with the word before it, such as "level" in `level: '204'`.
struct Number<'a> {
    start: usize,
    digits: &'a str,
    name: &'a str,
}

fn numbers(text: &str) -> Vec<Number<'_>> {
    let is_in_name = |letter: char| letter.is_alphanumeric() || letter == '_' || letter == '-';
    let mut found = Vec::new();
    let mut end = 0;
    while let Some(start) = text.get(end..).and_then(|rest| rest.find(|letter: char| letter.is_ascii_digit()))
    {
        let start = end + start;
        let rest = text.get(start..).unwrap_or_default();
        let digits =
            rest.find(|letter: char| !letter.is_ascii_digit() && letter != '.').unwrap_or(rest.len());
        let digits = rest.get(..digits).unwrap_or_default().trim_end_matches('.');
        end = start + digits.len();
        let before = text.get(..start).unwrap_or_default();
        // Only the marks between a name and its value, so that the number is not a part of a word or of a time.
        let name = before.trim_end_matches([' ', '"', '\'', ':', '=']);
        let name = if name.len() == before.len() { "" } else { name };
        let from = name.rfind(|letter: char| !is_in_name(letter));
        let from = from.map_or(0, |at| {
            at + name.get(at..).and_then(|rest| rest.chars().next()).map_or(1, char::len_utf8)
        });
        let name = name.get(from..).unwrap_or_default();
        let name = if name.starts_with(|letter: char| letter.is_ascii_digit()) { "" } else { name };
        found.push(Number { start, digits, name });
    }
    found
}

/// How one number says the same as another one. Nothing if they are not known to be related.
pub(super) fn relation(there: &str, wanted: &str) -> Option<Relation> {
    let (one, other) = (number(there)?, number(wanted)?);
    let digits =
        wanted.split_once('.').map_or(0, |(_, rest)| rest.chars().take_while(char::is_ascii_digit).count());
    let relation = |there, wanted, change| Relation { there, wanted, change, digits };
    if is_near(one, other.mul_add(1.8, 32.0), there) {
        return Some(relation("in Fahrenheit", "in Celsius", Change::ToCelsius));
    }
    if is_near(one, (other - 32.0) / 1.8, there) {
        return Some(relation("in Celsius", "in Fahrenheit", Change::ToFahrenheit));
    }
    FACTORS.iter().find_map(|(factor, large, small)| {
        if is_near(one, other * factor, there) {
            Some(relation(large, small, Change::Times(1.0 / factor)))
        } else {
            is_near(one, other / factor, there).then(|| relation(small, large, Change::Times(*factor)))
        }
    })
}

/// The number at the start of a text, if it has no more than a unit behind it.
fn number(text: &str) -> Option<f64> {
    let text = text.trim();
    let end = text.find(|letter: char| !letter.is_ascii_digit() && letter != '.').unwrap_or(text.len());
    let (digits, unit) = text.split_at_checked(end)?;
    let value = digits.parse::<f64>().ok()?;
    (unit.chars().count() <= 4 && !unit.contains(|letter: char| letter.is_ascii_digit())).then_some(value)
}

/// Whether a number is this one, as far as its digits tell. Small ones are near to everything.
fn is_near(one: f64, exact: f64, written: &str) -> bool {
    const LEAST: f64 = 5.0;
    let digits =
        written.split_once('.').map_or(0, |(_, rest)| rest.chars().take_while(char::is_ascii_digit).count());
    let step = 0.1_f64.powi(i32::try_from(digits).unwrap_or(0));
    (one - exact).abs() <= step / 2.0 && one / step >= LEAST
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_same_value_in_another_unit_is_recognised() {
        let units = |there: &str, wanted: &str| relation(there, wanted).map(|both| (both.there, both.wanted));
        assert_eq!(units("204", "80"), Some(("on a scale up to 255", "in per cent")));
        assert_eq!(units("80", "204"), Some(("in per cent", "on a scale up to 255")));
        assert_eq!(units("68", "20 C"), Some(("in Fahrenheit", "in Celsius")));
        assert_eq!(units("1250", "12.50"), Some((FACTORS[1].1, FACTORS[1].2)));
        assert_eq!(units("26.2", "42.2"), Some(("in miles", "in kilometres")));
    }

    #[test]
    fn other_numbers_have_nothing_to_do_with_each_other() {
        for (one, other) in [
            ("204", "81"),
            ("33", "14"),
            ("17:20", "17"),
            ("red", "80"),
            ("0", "0"),
            ("2", "1"),
            ("40", "40"),
        ] {
            assert_eq!(relation(one, other), None, "{one} {other}");
        }
    }

    #[test]
    fn all_values_of_the_same_name_change_together() {
        let text = "- lamp 2\n  level: '204'\n- lamp 3\n  level: '102'\n  room: 204\n{\"level\": 51.0, \"at\": \"17:20\"}";
        let chat = Chat { messages: vec![json!({"role": "system", "content": text})], ..Chat::default() };
        let converted = relation("204", "80").unwrap().apply(&chat, "102").unwrap();
        let expected = "- lamp 2\n  level: '80'\n- lamp 3\n  level: '40'\n  room: 204\n{\"level\": 20, \"at\": \"17:20\"}";
        assert_eq!(converted.messages[0]["content"], expected);
        // Without a name, nothing says which other numbers belong to it.
        let chat =
            Chat { messages: vec![json!({"role": "user", "content": "204, please"})], ..Chat::default() };
        assert_eq!(relation("204", "80").unwrap().apply(&chat, "204").map(|chat| chat.messages), None);
    }
}
