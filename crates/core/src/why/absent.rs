//! Whether the app never sent what the answer needs: it is in the request only in another form, or nowhere.

use std::collections::BTreeMap;

use serde_json::Value;

use super::CauseKind;
use super::facts::{Gap, gap, length_if_cut};
use super::investigation::{Investigation, advice};
use super::missing::can_be_calculated;
use super::mistake::{Mistake, is_tool};
use super::names::names_in;
use super::parts;
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::ModelAnswer;
use crate::session::history::only_earlier;
use crate::session::{has_images, is_rules, role, text_of};
use crate::text::{clean, mentions};

const NOWHERE: &str = "Nothing in the request says what you expected";

impl Investigation<'_> {
    /// Writes the expected words as the person knows them where the app sent them in another form, such as with other signs
    /// in place of some letters.
    pub(super) fn correct_form(&mut self) -> Result<bool, Failure> {
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return Ok(false) };
        if parts::has_words(&self.chat, &words) || is_tool(&self.chat, &words) {
            return Ok(false);
        }
        let mut chat = self.chat.clone();
        let mut found = None;
        for (index, message) in chat.messages.iter_mut().enumerate() {
            let Some(text) = text_of(message).filter(|_| role(message) != "assistant") else { continue };
            let Some(form) = other_form(&text, &words) else { continue };
            parts::set_text(message, &text.replace(form, &words));
            found = Some((index, form.to_owned()));
        }
        let Some((index, form)) = found else { return self.correct_tool_name(&words) };
        let place = parts::name_of_message(&self.chat, index);
        let summary = format!(
            "What you expected is in {place}, but written in another way: \"{}\" in place of \"{}\".",
            clean(&form, 60),
            clean(&words, 60)
        );
        if !self.try_change(&chat, format!("With \"{}\" in {place}", clean(&words, 60)))? {
            self.result.also.push(summary);
            return Ok(false);
        }
        let text = "Look at how the app reads and writes this text. A conversion on its way into the request changes the \
                    letters.";
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// The same for the name of a tool.
    fn correct_tool_name(&mut self, words: &str) -> Result<bool, Failure> {
        let names = self.chat.tools.iter().map(tool_name);
        let found = names.enumerate().find_map(|(index, name)| Some((index, other_form(name?, words)?)));
        let Some((index, form)) = found.map(|(index, form)| (index, form.to_owned())) else {
            return Ok(false);
        };
        let mut chat = self.chat.clone();
        if let Some(name) = chat.tools.get_mut(index).and_then(|tool| tool.pointer_mut("/function/name")) {
            *name = words.into();
        }
        let (sent, expected) = (clean(&form, 60), clean(words, 60));
        if !self.try_change(&chat, format!("With the name {expected} for the tool {sent}"))? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Tools,
            format!(
                "Your app offers this tool as {sent}, and not as {expected}, so the model calls it like that."
            ),
            advice(FixKind::Request, "Give the tool the same name in the request as in the app.", true),
        );
        Ok(true)
    }

    /// Whether a line about the subject of the question says something else than the person expected, and the model goes by
    /// it: another value, or a mark that a filter has put there.
    pub(super) fn says_otherwise(&mut self) -> Result<bool, Failure> {
        let Some(words) = self.absent_words() else { return Ok(false) };
        let question = parts::question(&self.chat);
        let subjects = self.subjects();
        let said = self.lab.recorded.as_ref().map(values_of).unwrap_or_default();
        let is_about = |text: &str| subjects.iter().any(|name| mentions(text, name));
        let found = self.chat.messages.iter().enumerate().rev().find_map(|(index, message)| {
            if Some(index) == question || role(message) == "assistant" {
                return None;
            }
            let text = text_of(message)?;
            text.lines().enumerate().filter(|(_, line)| is_about(line)).find_map(|(at, line)| {
                let mark = mark_in(line).map(|mark| (mark.to_owned(), true));
                let value = said.iter().find(|value| mentions(line, value) && !subjects.contains(value));
                let (instead, is_mark) = mark.or_else(|| Some((value?.clone(), false)))?;
                Some((index, at, line.replace(&instead, &words), instead, is_mark))
            })
        });
        let Some((index, at, line, instead, is_mark)) = found else { return Ok(false) };
        let mut chat = self.chat.clone();
        if let Some(message) = chat.messages.get_mut(index) {
            let text = text_of(message).unwrap_or_default();
            let lines =
                text.lines().enumerate().map(|(other, old)| if other == at { line.as_str() } else { old });
            parts::set_text(message, &lines.collect::<Vec<_>>().join("\n"));
        }
        let place = format!("line {} of {}", at + 1, parts::name_of_message(&self.chat, index));
        if !self.try_change(&chat, format!("With what you expected in {place}"))? {
            return Ok(false);
        }
        self.result.quote = Some(clean(&instead, 160));
        let (summary, text) = if is_mark {
            (
                format!("There is only a mark in place of what you expected, in {place}. {NOWHERE} itself."),
                "Look for a filter that hides private data before the app builds the request, and let it leave this alone.",
            )
        } else {
            (
                format!("The model takes its answer from {place}, which says something else. {NOWHERE}."),
                "Look where the app has this line from. It is wrong or out of date, or what you expected is.",
            )
        };
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// Whether what the question asks about is nowhere else in the request, and something in it shows where that got lost.
    /// Without such a sign, it can also be something that everybody knows.
    pub(super) fn is_never_sent(&mut self) -> bool {
        if self.absent_words().is_none() {
            return false;
        }
        let Some(subject) = self.untold_subject() else { return false };
        let Some((kind, sign, help)) = sign_of_loss(&self.chat) else { return false };
        self.result.quote = Some(clean(&subject, 160));
        self.conclude(
            kind,
            format!("{NOWHERE}, nor anything else about what the question names. {sign}"),
            advice(FixKind::Request, help, false),
        );
        self.is_only_likely();
        true
    }

    /// The expected words, if they are nowhere in the request and cannot be worked out from it.
    fn absent_words(&self) -> Option<String> {
        let Mistake::Lacks(words) = &self.lab.mistake else { return None };
        let is_known = parts::has_words(&self.chat, words)
            || is_tool(&self.chat, words)
            || has_images(&self.chat.messages)
            || can_be_calculated(&self.chat, words)
            || only_earlier(self.earlier, self.turn, words).is_some();
        (!is_known).then(|| words.clone())
    }

    /// Something that the question names and nothing else in the request speaks of.
    fn untold_subject(&self) -> Option<String> {
        let question = parts::question(&self.chat);
        let others = self.chat.messages.iter().enumerate().filter(|(index, _)| Some(*index) != question);
        // What the model says itself tells it nothing.
        let others = others.filter(|(_, message)| role(message) != "assistant");
        let texts: Vec<_> = others.filter_map(|(_, message)| text_of(message)).collect();
        self.subjects().into_iter().find(|name| !texts.iter().any(|text| mentions(text, name)))
    }

    /// Whether the request speaks of everything that the question names.
    pub(super) fn is_subject_told(&self) -> bool {
        !self.subjects().is_empty() && self.untold_subject().is_none()
    }

    fn subjects(&self) -> Vec<String> {
        let asked = parts::question(&self.chat).and_then(|index| text_of(self.chat.messages.get(index)?));
        asked.map(|text| names_in(&text)).unwrap_or_default()
    }
}

/// The names and values in an answer.
fn values_of(answer: &ModelAnswer) -> Vec<String> {
    let arguments =
        answer.calls.iter().filter_map(|call| serde_json::from_str::<Value>(&call.arguments).ok());
    let mut values = names_in(&answer.text);
    for arguments in arguments {
        let fields = arguments.as_object().into_iter().flat_map(|fields| fields.values());
        values.extend(fields.filter_map(|value| match value {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        }));
    }
    values
}

/// What a filter writes in place of data, such as [LOCATION], <EMAIL_1> or ****.
fn mark_in(line: &str) -> Option<&str> {
    const LEAST: usize = 3;
    for (open, close) in [('[', ']'), ('<', '>'), ('{', '}')] {
        for (start, _) in line.match_indices(open) {
            let mark = line.get(start..).and_then(|rest| rest.get(..=rest.find(close)?));
            let is_mark = |mark: &&str| {
                let inner = mark.trim_matches([open, close]);
                inner.chars().filter(char::is_ascii_uppercase).count() >= LEAST
                    && inner.chars().all(|letter| {
                        letter.is_ascii_uppercase() || letter.is_ascii_digit() || "_- ".contains(letter)
                    })
            };
            if let Some(mark) = mark.filter(is_mark) {
                return Some(mark);
            }
        }
    }
    let is_hidden = |letter: char| "*\u{2588}\u{2022}".contains(letter);
    line.split(|letter| !is_hidden(letter)).find(|run| run.chars().count() > LEAST)
}

/// Something in a request that shows that a part of it is gone, what kind of cause that is, and where to look.
fn sign_of_loss(chat: &Chat) -> Option<(CauseKind, String, &'static str)> {
    let texts = || chat.messages.iter().enumerate().filter_map(|(index, one)| Some((index, text_of(one)?)));
    let name = |index: usize| parts::name_of_message(chat, index);
    let is_result = |index: &usize| chat.messages.get(*index).is_some_and(|message| role(message) == "tool");
    let results: Vec<_> = texts().filter(|(index, _)| is_result(index)).collect();
    let empty = results.iter().rev().find_map(|(index, text)| {
        let what = match gap(text) {
            Some(Gap::Empty) => "nothing".to_owned(),
            Some(Gap::Placeholder(only)) => format!("only \"{only}\""),
            Some(Gap::Object) => "only the name of an object of a program, and not its data".to_owned(),
            Some(Gap::CutOff) => return None,
            None if ["[]", "{}"].contains(&text.trim()) => "only an empty list or object".to_owned(),
            None => return None,
        };
        Some(format!("In {}, there is {what}.", name(*index)))
    });
    if let Some(sign) = empty {
        let help = "Look why the tool returned nothing there, or where the app lost its result.";
        return Some((CauseKind::Conversation, sign, help));
    }
    let limit = "Look for a limit for the length of texts or results in the app, and raise it.";
    let marked = results.iter().rev().find(|(_, text)| matches!(gap(text), Some(Gap::CutOff)));
    if let Some((index, _)) = marked {
        let sign = format!("The app or the tool cut off a part of {}.", name(*index));
        return Some((CauseKind::Conversation, sign, limit));
    }
    if let Some((length, places)) = same_length(texts().map(|(index, text)| (index, text.chars().count()))) {
        let first = places.first().map(|index| name(*index)).unwrap_or_default();
        let sign = format!(
            "{} texts in it have exactly {length} characters and none has more, one of them {first}. So something cuts \
             every text at this length.",
            places.len()
        );
        return Some((CauseKind::Conversation, sign, limit));
    }
    if let Some((index, length)) =
        results.iter().rev().find_map(|(index, text)| Some((index, length_if_cut(text)?)))
    {
        let sign = format!("{} stops in the middle, after {length} characters.", capital(&name(*index)));
        return Some((CauseKind::Conversation, sign, limit));
    }
    let first = chat.messages.iter().position(|message| !is_rules(message));
    let begins_inside = first.filter(|index| {
        chat.messages.get(*index).is_some_and(|message| ["assistant", "tool"].contains(&role(message)))
    });
    // Some apps greet the person first.
    if let Some(index) = begins_inside
        && chat.messages.len() > index + 1
        && !is_greeting(chat, index)
    {
        let sign = format!("The conversation begins with {}, so what came before it is gone.", name(index));
        let help = "Look how much of the conversation the app keeps, and let it keep more, or a summary.";
        return Some((CauseKind::Conversation, sign, help));
    }
    let has_calls =
        chat.messages.iter().any(|message| message.get("tool_calls").is_some_and(|calls| calls.is_array()));
    (chat.tools.is_empty() && has_calls).then(|| {
        (
            CauseKind::Tools,
            "The model used tools earlier in the conversation, but this request offers none, so it cannot look for it."
                .to_owned(),
            "Look why the app does not send the tools with this request.",
        )
    })
}

fn is_greeting(chat: &Chat, index: usize) -> bool {
    let text = chat.messages.get(index).filter(|message| role(message) == "assistant").and_then(text_of);
    text.is_some_and(|text| {
        let text = text.to_lowercase();
        ["hello", "hi ", "hi!", "hi,", "hey", "welcome", "how can i", "how may i"]
            .iter()
            .any(|one| text.contains(one))
    })
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// The length of the longest texts, if there are several of exactly this length.
fn same_length(texts: impl Iterator<Item = (usize, usize)>) -> Option<(usize, Vec<usize>)> {
    /// Short texts have the same length by chance, or because they are the same.
    const LEAST: usize = 100;
    let mut places: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, length) in texts {
        places.entry(length).or_default().push(index);
    }
    places.pop_last().filter(|(length, places)| *length >= LEAST && places.len() > 1)
}

/// How a text writes these words, if it does so in another way: with something else in place of the letters that are not in
/// plain English, with other signs between the parts, or with other capitals.
fn other_form<'a>(text: &'a str, words: &str) -> Option<&'a str> {
    /// Fewer plain letters fit by chance.
    const LEAST: usize = 3;
    let words: Vec<char> = words.trim().chars().collect();
    let plain = words.iter().filter(|letter| letter.is_ascii_alphanumeric()).count();
    if plain < LEAST || plain * 2 < words.len() || !words.iter().any(|letter| letter.is_alphabetic()) {
        return None;
    }
    let mut before = None;
    for (start, letter) in text.char_indices() {
        let is_start = before.is_none_or(|before: char| !before.is_alphanumeric());
        before = Some(letter);
        let Some(rest) = text.get(start..).filter(|_| is_start) else { continue };
        if let Some(form) = length_of_form(rest, &words).and_then(|length| rest.get(..length)) {
            return Some(form);
        }
    }
    None
}

fn length_of_form(text: &str, words: &[char]) -> Option<usize> {
    /// The longest codes for one letter, such as \u00fc.
    const CODE: usize = 6;
    const BETWEEN: usize = 2;
    let Some((wanted, others)) = words.split_first() else {
        return (!text.starts_with(char::is_alphanumeric)).then_some(0);
    };
    let after = |length: usize| Some(length + length_of_form(text.get(length..)?, others)?);
    if wanted.is_ascii_alphanumeric() {
        let first = text.chars().next().filter(|first| first.eq_ignore_ascii_case(wanted))?;
        return after(first.len_utf8());
    }
    let is_letter = wanted.is_alphanumeric();
    let most = if is_letter { CODE } else { BETWEEN };
    let fits = |letter: &char| if is_letter { !letter.is_whitespace() } else { !letter.is_alphanumeric() };
    let mut lengths = vec![0];
    let mut length = 0;
    for letter in text.chars().take(most).take_while(fits) {
        length += letter.len_utf8();
        lengths.push(length);
    }
    lengths.into_iter().find_map(after)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{mark_in, other_form, same_length, sign_of_loss};
    use crate::engine::Chat;

    #[test]
    fn finds_words_in_another_form() {
        for (text, words, form) in [
            ("It is in Z?rich now.", "Zürich", Some("Z?rich")),
            ("It is in Z\\u00fcrich now.", "Zürich", Some("Z\\u00fcrich")),
            ("It is in Zurich now.", "Zürich", Some("Zurich")),
            ("Call reserve-van.", "reserve_van", Some("reserve-van")),
            ("Order wm4415", "WM-4415", Some("wm4415")),
            ("In Gda?sk.", "Gdańsk", Some("Gda?sk")),
            ("It is in Zagreb.", "Zürich", None),
            ("preserve vans", "reserve_van", None),
            ("the 7 of 100", "7-100", None),
        ] {
            assert_eq!(other_form(text, words), form, "{text}");
        }
    }

    #[test]
    fn knows_the_marks_of_a_filter() {
        for (line, mark) in [
            ("The depot is in [LOCATION].", Some("[LOCATION]")),
            ("Mail <EMAIL_1> about it", Some("<EMAIL_1>")),
            ("Card **** **** 1234", Some("****")),
            ("See [1] and <b>this</b>, or {name}.", None),
            ("Some **bold** words", None),
        ] {
            assert_eq!(mark_in(line), mark, "{line}");
        }
    }

    #[test]
    fn sees_that_something_is_gone() {
        let sign = |messages: serde_json::Value| {
            let messages = messages.as_array().cloned().unwrap_or_default();
            sign_of_loss(&Chat { messages, ..Chat::default() }).map(|(_, sign, _)| sign).unwrap_or_default()
        };
        let user = json!({"role": "user", "content": "Where is it?"});
        let tool = |text: &str| json!({"role": "tool", "content": text});
        assert!(sign(json!([user, tool("{}")])).contains("empty list or object"));
        assert!(sign(json!([user, tool("")])).contains("there is nothing"));
        let cut = "word ".repeat(30);
        assert!(
            sign(json!([user, tool(&cut), tool(&cut.replace('w', "c"))])).contains("exactly 150 characters")
        );
        assert!(sign(json!([{"role": "assistant", "content": "It is done."}, user])).contains("begins with"));
        assert_eq!(sign(json!([{"role": "assistant", "content": "Hello! How can I help?"}, user])), "");
        assert_eq!(sign(json!([user, tool("Two boxes, both blue.")])), "");
    }

    #[test]
    fn compares_only_the_longest_texts() {
        assert_eq!(same_length([(0, 300), (1, 300), (2, 12)].into_iter()), Some((300, vec![0, 1])));
        assert_eq!(same_length([(0, 300), (1, 300), (2, 420)].into_iter()), None);
        assert_eq!(same_length([(0, 30), (1, 30)].into_iter()), None);
    }
}
