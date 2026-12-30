//! Which parts of a request a wrong answer could have come from, seen from its words alone.
//!
//! Trying these first is quicker than a search. It also tells two things apart that look the same in an experiment: a
//! text that is wrong, and a right one that the model should not have taken its answer from.

use std::collections::HashSet;

use serde_json::Value;

use super::missing::contradicts;
use super::mistake::{Mistake, is_tool};
use super::parts::{self, Unit};
use crate::engine::Chat;
use crate::session::{ModelAnswer, is_rules, role, text_of};
use crate::text::mentions;

/// More of them would leave out too much at once.
const MOST: usize = 10;
/// A word in more places than this is what the conversation is about.
pub(super) const MOST_PLACES: usize = 4;

/// The words of a wrong answer that stand in only a few places before the question, the rarest first.
pub(crate) fn places_of_words(
    chat: &Chat,
    mistake: &Mistake,
    recorded: &ModelAnswer,
    wrong: Option<&str>,
) -> Vec<(String, Vec<Unit>)> {
    let words = match mistake {
        Mistake::Contains(words) | Mistake::Lacks(words) if is_tool(chat, words) => return Vec::new(),
        Mistake::Contains(words) => vec![words.clone()],
        // The person has said which words are wrong.
        Mistake::Lacks(_) if wrong.is_some_and(|words| parts::has_words(chat, words)) => {
            wrong.map(str::to_owned).into_iter().collect()
        }
        Mistake::Lacks(words) => {
            let asked = parts::question(chat).and_then(|index| text_of(chat.messages.get(index)?));
            let asked = asked.unwrap_or_default();
            let mut found = values(recorded);
            found.retain(|value| {
                !mentions(words, value) && !mentions(value, words) && !mentions(&asked, value)
            });
            found
        }
        _ => return Vec::new(),
    };
    let most_places = if mistake.unwanted_words().is_some() { usize::MAX } else { MOST_PLACES };
    let pieces = parts::pieces(chat);
    let said = parts::said_by_each(chat, &pieces);
    let places = |word: &str| {
        let places = pieces.iter().zip(&said).filter(|(_, said)| mentions(said, word));
        places.map(|(piece, _)| piece.clone()).collect()
    };
    let mut found: Vec<(String, Vec<Unit>)> =
        words.into_iter().map(|word| (places(&word), word)).map(|(places, word)| (word, places)).collect();
    found.retain(|(_, places)| (1..=most_places).contains(&places.len()));
    found.sort_by_key(|(_, places)| places.len());
    found
}

/// The parts before the question that have this word in this very spelling. Upper case does not matter.
pub(super) fn parts_with(chat: &Chat, word: &str) -> Vec<Unit> {
    let word = word.to_lowercase();
    let has_word = |said: &str| mentions(said, &word) && said.to_lowercase().contains(&word);
    let pieces = parts::pieces(chat);
    let said = parts::said_by_each(chat, &pieces);
    let found = pieces.iter().zip(&said).filter(|(_, said)| has_word(said));
    found.map(|(piece, _)| piece.clone()).collect()
}

/// Parts with words of the wrong answer that stand in only a few places, the likeliest first.
pub(crate) fn suspects(
    chat: &Chat,
    mistake: &Mistake,
    recorded: &ModelAnswer,
    wrong: Option<&str>,
) -> Vec<Unit> {
    let mut found: Vec<(Unit, f64)> = Vec::new();
    for (_, places) in places_of_words(chat, mistake, recorded, wrong) {
        let is_known = |place: &&Unit| found.iter().any(|(unit, _)| unit == *place);
        // A word is only gone if it is left out everywhere, so either all of its places are in or none.
        let count = found.len() + places.iter().filter(|place| !is_known(place)).count();
        if !found.is_empty() && count > MOST {
            continue;
        }
        let weight = 1.0 / f64::from(u32::try_from(places.len()).unwrap_or(u32::MAX));
        for place in places {
            match found.iter_mut().find(|(unit, _)| *unit == place) {
                Some((_, sum)) => *sum += weight,
                None => found.push((place, weight)),
            }
        }
    }
    // What the model said or was told as an example comes before the rules, which name every possible answer.
    found.sort_by(|(one, a), (other, b)| {
        b.total_cmp(a).then_with(|| is_said_by_model(chat, other).cmp(&is_said_by_model(chat, one)))
    });
    let mut units: Vec<Unit> = Vec::new();
    for unit in found.into_iter().map(|(unit, _)| exchange(chat, &unit).unwrap_or(unit)) {
        if !units.contains(&unit) {
            units.push(unit);
        }
    }
    units.truncate(MOST);
    units
}

fn is_said_by_model(chat: &Chat, unit: &Unit) -> bool {
    matches!(unit, Unit::Message(index) if chat.messages.get(*index).is_some_and(|one| role(one) == "assistant"))
}

/// The question and the answer that a message belongs to, if there is nothing else between two questions. An answer
/// without its question would be another example.
fn exchange(chat: &Chat, unit: &Unit) -> Option<Unit> {
    let index = match unit {
        Unit::Message(index) | Unit::Lines(index, ..) => *index,
        _ => return None,
    };
    let role_at = |index: usize| chat.messages.get(index).map(role);
    let first = if role_at(index) == Some("assistant") { index.checked_sub(1)? } else { index };
    let roles = [role_at(first), role_at(first + 1), role_at(first + 2)];
    (roles == [Some("user"), Some("assistant"), Some("user")]).then_some(Unit::Exchange(first))
}

/// Names, numbers and other words of an answer that could have been copied from somewhere.
pub(super) fn values(answer: &ModelAnswer) -> Vec<String> {
    // Short words of a sentence say nothing, but those of a call can be commands.
    let mut texts = vec![(answer.text.clone(), 4)];
    for call in &answer.calls {
        match serde_json::from_str(&call.arguments) {
            Ok(arguments) => said(&arguments, &mut |text| texts.push((text, 3))),
            Err(_) => texts.push((call.arguments.clone(), 3)),
        }
    }
    let mut values: Vec<String> = Vec::new();
    for (text, least) in &texts {
        for word in text.split(|letter: char| !is_part_of_word(letter)) {
            let word = word.trim_matches(|letter: char| !letter.is_alphanumeric()).to_lowercase();
            let has_digit = word.chars().any(|letter| letter.is_ascii_digit());
            if (word.chars().count() >= *least || (has_digit && word.len() > 1)) && !values.contains(&word) {
                values.push(word);
            }
        }
    }
    values
}

/// Calls `take` with every text and number in a value, but not with the names of fields.
fn said(value: &Value, take: &mut dyn FnMut(String)) {
    match value {
        Value::String(text) => take(text.clone()),
        Value::Number(number) => take(number.to_string()),
        Value::Array(items) => items.iter().for_each(|item| said(item, take)),
        Value::Object(fields) => fields.values().for_each(|field| said(field, take)),
        _ => {}
    }
}

fn is_part_of_word(letter: char) -> bool {
    letter.is_alphanumeric() || "-_.:/@".contains(letter)
}

/// The lines that hold the same kind of data as those with the words that the person expected, such as the rows of a
/// table, by message and line. They are right, even if the model takes a wrong answer from them.
pub(crate) fn lines_of_data(chat: &Chat, words: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let outdated = outdated_lines(chat, words);
    for (index, text) in
        chat.messages.iter().enumerate().filter_map(|(at, message)| Some((at, text_of(message)?)))
    {
        let lines: Vec<&str> = text.lines().collect();
        let is_ruled = chat.messages.get(index).is_some_and(is_rules);
        let is_right =
            |at: usize, line: &str| mentions(line, words) && outdated.binary_search(&(index, at)).is_err();
        let rights: Vec<_> = lines.iter().enumerate().filter(|(at, line)| is_right(*at, line)).collect();
        if rights.is_empty() {
            continue;
        }
        let subjects: Vec<_> = (0..lines.len()).map(|at| subject(&lines, at, words)).collect();
        let forms: Vec<_> = lines.iter().map(|line| form_of(line)).collect();
        let mut seen = HashSet::new();
        for (at, right) in rights {
            found.push((index, at));
            let (Some(about), Some(form)) = (subjects.get(at), forms.get(at)) else { continue };
            // The same line at another place says nothing new.
            if form.is_empty() || !seen.insert((right, about)) {
                continue;
            }
            let is_same = |other: usize| !about.is_empty() && subjects.get(other) == Some(about);
            // In a list of things that all have a name, every line with a name begins with the same word.
            let is_list = (0..lines.len()).filter(|line| is_same(*line)).count() > 2;
            let rows = forms.iter().filter(|other| *other == form).count();
            // Rules also have a colon here and there, so among them only what is clearly a table counts.
            let is_table = !is_ruled || (rows > 2 && form.chars().count() > 1);
            if !is_table {
                continue;
            }
            let others = lines.iter().zip(&forms).enumerate().filter(|(line, (text, other))| {
                *other == form && (is_list || !is_same(*line)) && !contradicts(right, text, words)
            });
            found.extend(others.map(|(line, _)| (index, line)));
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// The lines that say something else than another line with the words that the person expected, but have those words in
/// a sentence about another thing, by message and line. The answer does not need them.
pub(crate) fn outdated_lines(chat: &Chat, words: &str) -> Vec<(usize, usize)> {
    let texts: Vec<_> = chat.messages.iter().map(|message| text_of(message).unwrap_or_default()).collect();
    let rights = lines_with(&texts, words);
    let mut found = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        for (at, line) in text.lines().enumerate().filter(|(_, line)| mentions(line, words)) {
            if rights.iter().any(|right| is_older(line, right, words)) {
                found.push((index, at));
            }
        }
    }
    found
}

/// The different lines with these words, or the first of them. Common words stand in many lines of a long conversation, and
/// each one is compared with every other line.
fn lines_with<'a>(texts: &'a [String], words: &str) -> Vec<&'a str> {
    const MOST: usize = 100;
    let mut seen = HashSet::new();
    let lines = texts.iter().flat_map(|text| text.lines()).filter(|line| mentions(line, words));
    lines.filter(|line| seen.insert(*line)).take(MOST).collect()
}

/// Whether a line says the same as the right one with another value. If each has the words where the other has another
/// value, nobody can tell which one is right.
fn is_older(line: &str, right: &str, words: &str) -> bool {
    contradicts(right, line, words) && !contradicts(line, right, words)
}

/// The first line with these words, and one that says the same with another value.
pub(crate) fn contradiction(chat: &Chat, words: &str) -> Option<(Unit, Unit)> {
    let texts: Vec<_> = chat.messages.iter().map(|message| text_of(message).unwrap_or_default()).collect();
    let rights = lines_with(&texts, words);
    let place = |is_it: &dyn Fn(&str) -> bool| {
        texts.iter().enumerate().find_map(|(index, text)| {
            let line = text.lines().position(is_it)?;
            Some(Unit::Lines(index, line, line + 1))
        })
    };
    rights.iter().find_map(|right| {
        let other = place(&|line| is_older(line, right, words))?;
        Some((place(&|line| line == *right)?, other))
    })
}

/// Whether all of these are single lines of a table or a list, each of which can be right.
pub(crate) fn are_rows(chat: &Chat, units: &[Unit]) -> bool {
    /// Fewer than this look alike by accident.
    const ROWS: usize = 3;
    !units.is_empty()
        && units.iter().all(|unit| {
            let Unit::Lines(index, start, end) = unit else { return false };
            let text = chat.messages.get(*index).filter(|message| !is_rules(message)).and_then(text_of);
            let text = text.unwrap_or_default();
            let Some(row) = text.lines().nth(*start).filter(|_| *end == start + 1) else { return false };
            text.lines().filter(|line| has_same_form(line, row)).count() >= ROWS
        })
}

/// Whether two lines are divided in the same way, such as by commas or bars.
fn has_same_form(one: &str, other: &str) -> bool {
    let form = form_of(one);
    !form.is_empty() && form == form_of(other)
}

/// The marks that divide a line. The one in front of a point in a list divides nothing.
fn form_of(line: &str) -> String {
    let line = line.trim_start().trim_start_matches(['*', '#']);
    line.chars().filter(|letter| ",;:|\t{}[]()=\"*#".contains(*letter)).collect()
}

/// What a line is about: its words before the first mark that divides it, with those of the lines that it is indented
/// under. Two lines about the same thing contradict each other.
fn subject(lines: &[&str], at: usize, words: &str) -> String {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let Some(line) = lines.get(at) else { return String::new() };
    let mut depth = indent(line);
    let mut subject = first_words(line, words);
    if subject.is_empty() {
        return subject;
    }
    for above in lines.iter().take(at).rev().filter(|line| !line.trim().is_empty()) {
        if depth == 0 {
            break;
        }
        if indent(above) < depth {
            depth = indent(above);
            subject = format!("{}/{subject}", first_words(above, words));
        }
    }
    subject
}

fn first_words(line: &str, words: &str) -> String {
    let line = line.to_lowercase().replace(&words.to_lowercase(), " ");
    let end = line.find([',', ':', '|', '=', '\t', ';']).filter(|end| *end > 0).unwrap_or(line.len());
    let first = line.get(..end).unwrap_or_default();
    first.chars().filter(|letter| letter.is_alphabetic()).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{lines_of_data, suspects};
    use crate::engine::Chat;
    use crate::session::ModelAnswer;
    use crate::why::mistake::Mistake;
    use crate::why::parts::Unit;

    fn chat(messages: &Value) -> Chat {
        Chat { messages: messages.as_array().unwrap().clone(), ..Chat::default() }
    }

    fn said(text: &str) -> ModelAnswer {
        ModelAnswer { status: 200, text: text.to_owned(), ..ModelAnswer::default() }
    }

    #[test]
    fn a_wrong_example_comes_with_its_question() {
        let chat = chat(&json!([
            {"role": "system", "content": "Answer billing or account."},
            {"role": "user", "content": "I cannot log in."}, {"role": "assistant", "content": "billing"},
            {"role": "user", "content": "Close it."}, {"role": "assistant", "content": "account"},
            {"role": "user", "content": "My password is wrong."}
        ]));
        let found = suspects(&chat, &Mistake::Contains("billing".to_owned()), &said("billing"), None);
        assert_eq!(found, [Unit::Exchange(1), Unit::Message(0)]);
    }

    #[test]
    fn the_source_of_a_copied_value_comes_first() {
        let chat = chat(&json!([
            {"role": "user", "content": "Which port?"},
            {"role": "assistant", "content": "", "tool_calls": []},
            {"role": "tool", "content": "# Notes\nThe port is 8080.\nThe host is alpha."},
            {"role": "tool", "content": "port 9090"}
        ]));
        let found = suspects(&chat, &Mistake::Lacks("9090".to_owned()), &said("The port is 8080."), None);
        assert_eq!(found, [Unit::Lines(2, 1, 2)]);
    }

    #[test]
    fn rows_are_data_but_a_second_value_for_the_same_thing_is_not() {
        let rows = |text: &str, words: &str| {
            lines_of_data(&chat(&json!([{"role": "tool", "content": text}])), words)
        };
        let table = "Staff\nSara Lund, Support, 214\nSara Berg, Sales, 217\nAsk them: always";
        assert_eq!(rows(table, "Sara Lund"), [(0, 1), (0, 2)]);
        assert_eq!(rows("port: 8080\nhost: alpha\nport: 9090", "9090"), [(0, 1), (0, 2)]);
        let list = "\"name\": \"Ann\",\n\"name\": \"Bob\",\n\"name\": \"Eve\",\nport: 1";
        assert_eq!(rows(list, "Bob"), [(0, 0), (0, 1), (0, 2)]);
    }
}
