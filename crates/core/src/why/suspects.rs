//! Which parts of a request a wrong answer could have come from, seen from its words alone.
//!
//! Trying these first is quicker than a search. It also tells two things apart that look the same in an experiment: a
//! text that is wrong, and a right one that the model should not have taken its answer from.

use super::mistake::{Mistake, is_tool};
use super::parts::{self, Unit};
use crate::engine::Chat;
use crate::session::{ModelAnswer, role, text_of};
use crate::text::mentions;

/// More of them would leave out too much at once.
const MOST: usize = 10;
/// A word in more places than this is what the conversation is about.
const MOST_PLACES: usize = 4;

/// Parts with words of the wrong answer that stand in only a few places, the likeliest first.
pub(crate) fn suspects(chat: &Chat, mistake: &Mistake, recorded: &ModelAnswer) -> Vec<Unit> {
    let words = match mistake {
        Mistake::Contains(words) | Mistake::Lacks(words) if is_tool(chat, words) => return Vec::new(),
        Mistake::Contains(words) => vec![words.clone()],
        Mistake::Lacks(words) => {
            let mut found = values(recorded);
            found.retain(|value| !mentions(words, value) && !mentions(value, words));
            found
        }
        _ => return Vec::new(),
    };
    let most_places = if matches!(mistake, Mistake::Contains(_)) { usize::MAX } else { MOST_PLACES };
    let asked =
        parts::question(chat).and_then(|index| text_of(chat.messages.get(index)?)).unwrap_or_default();
    let pieces = parts::pieces(chat);
    let values = words.iter().filter(|value| most_places == usize::MAX || !mentions(&asked, value));
    let mut places: Vec<Vec<bool>> =
        values.map(|value| pieces.iter().map(|piece| parts::says(chat, piece, value)).collect()).collect();
    let count = |places: &[bool]| places.iter().filter(|has| **has).count();
    places.retain(|places| (1..=most_places).contains(&count(places)));
    // A word is only gone if it is left out everywhere, so either all of its places are in or none.
    places.sort_by_key(|places| count(places));
    let mut weights = vec![0.0; pieces.len()];
    for places in places {
        let is_new = |(weight, has): &(&f64, &bool)| **has && **weight == 0.0;
        let used = weights.iter().filter(|weight| **weight > 0.0).count();
        if used > 0 && used + weights.iter().zip(&places).filter(is_new).count() > MOST {
            continue;
        }
        let each = 1.0 / f64::from(u32::try_from(count(&places)).unwrap_or(u32::MAX));
        for (weight, _) in weights.iter_mut().zip(&places).filter(|(_, has)| **has) {
            *weight += each;
        }
    }
    let mut found: Vec<_> = pieces.into_iter().zip(weights).filter(|(_, weight)| *weight > 0.0).collect();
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
fn values(answer: &ModelAnswer) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    // Short words of a sentence say nothing, but those of a call can be commands.
    let texts = answer.calls.iter().map(|call| (&call.arguments, 3)).chain([(&answer.text, 4)]);
    let words = texts.flat_map(|(text, least)| {
        text.split(|letter: char| !is_part_of_word(letter)).map(move |word| (word, least))
    });
    for (word, least) in words {
        let word = word.trim_matches(|letter: char| !letter.is_alphanumeric()).to_lowercase();
        let has_digit = word.chars().any(|letter| letter.is_ascii_digit());
        if (word.chars().count() >= least || (has_digit && word.len() > 1)) && !values.contains(&word) {
            values.push(word);
        }
    }
    values
}

fn is_part_of_word(letter: char) -> bool {
    letter.is_alphanumeric() || "-_.:/@".contains(letter)
}

/// The lines that hold the same kind of data as those with the words that the person expected, such as the rows of a
/// table, by message and line. They are right, even if the model takes a wrong answer from them.
pub(crate) fn lines_of_data(chat: &Chat, words: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for (index, text) in
        chat.messages.iter().enumerate().filter_map(|(at, message)| Some((at, text_of(message)?)))
    {
        let lines: Vec<&str> = text.lines().collect();
        for right in lines.iter().filter(|line| mentions(line, words)) {
            let about = subject(right, words);
            let is_same = |line: &str| !about.is_empty() && subject(line, words) == about;
            // In a list of things that all have a name, every line with a name begins with the same word.
            let is_list = lines.iter().filter(|line| is_same(line)).count() > 2;
            let others = lines.iter().enumerate().filter(|(_, line)| {
                *line == right || (has_same_form(line, right) && (is_list || !is_same(line)))
            });
            found.extend(others.map(|(line, _)| (index, line)));
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// Whether two lines are divided in the same way, such as by commas or bars.
fn has_same_form(one: &str, other: &str) -> bool {
    let marks =
        |text: &str| text.chars().filter(|letter| ",;:|\t{}[]()=\"*#".contains(*letter)).collect::<String>();
    let form = marks(one);
    !form.is_empty() && form == marks(other)
}

/// What a line is about: its words before the first mark that divides it. Two lines about the same thing contradict each
/// other.
fn subject(line: &str, words: &str) -> String {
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
        let found = suspects(&chat, &Mistake::Contains("billing".to_owned()), &said("billing"));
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
        let found = suspects(&chat, &Mistake::Lacks("9090".to_owned()), &said("The port is 8080."));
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
