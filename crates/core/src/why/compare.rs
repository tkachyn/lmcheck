//! Compares what the app sent with what the model reads, word for word, and mends the prompt where they differ.
//!
//! Nobody has to know what a template, a filter or a version of the server does to a text, and why. One word stands for
//! every text of the request while the server writes the prompt. With the texts of the app in place of these words, it
//! becomes the prompt that the model should get. If the real one is different, and the mistake goes away with the mended
//! one, the difference is the cause.

use std::collections::HashMap;

use serde_json::json;

use super::investigation::Investigation;
use super::mistake::Mistake;
use super::parts::{self, Unit};
use super::search::{is_fewer, minimise};
use super::trace::Spot;
use super::{CauseKind, Progress};
use crate::account::{Owner, Role, Stand, with_stands};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::options::tool_name;
use crate::text::{clean, mentions, without_thoughts};

/// The prompt, piece by piece, as the server writes it.
#[derive(Debug, PartialEq, Eq)]
enum Piece {
    /// What the template itself writes.
    Own(String),
    /// The position of a text among those of the request, and what stands in its place in the real prompt.
    Text { stand: usize, written: Option<String> },
}

/// The texts of a request and what became of them.
pub(super) struct Comparison {
    stands: Vec<Stand>,
    pieces: Vec<Piece>,
    /// Whether everything after some difference could no longer be told apart.
    is_rough: bool,
    /// The texts that arrive in another form, by their position in `stands`.
    changed: Vec<usize>,
}

/// The forms in which a template can write a text without a change to what it says.
fn forms(text: &str) -> Vec<String> {
    let mut forms = vec![text.to_owned()];
    // Many templates leave out old thoughts on purpose.
    let said = without_thoughts("", text);
    let said = if said.trim().is_empty() { text } else { said };
    for one in [text.trim(), text.trim_end(), said, said.trim()] {
        forms.push(one.to_owned());
    }
    for index in 0..5 {
        if let Some(coded) = forms.get(index).map(|text| json!(text).to_string()) {
            forms.push(coded.trim_matches('"').to_owned());
        }
    }
    forms.dedup();
    // The longest first, so that none is taken for the beginning of another.
    forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
    forms
}

/// Cuts a prompt into what the template writes and the words that stand for texts.
fn pieces(prompt: &str, stands: &[Stand]) -> Vec<Piece> {
    let Some(length) = stands.first().map(|stand| stand.word.len()) else { return Vec::new() };
    let places: HashMap<&str, usize> =
        stands.iter().enumerate().map(|(place, stand)| (stand.word.as_str(), place)).collect();
    let mut pieces = Vec::new();
    let mut own = String::new();
    let mut rest = prompt;
    while let Some(letter) = rest.chars().next() {
        if letter == 'z'
            && let Some((word, after)) = rest.split_at_checked(length)
            && let Some(stand) = places.get(word)
        {
            pieces.push(Piece::Own(std::mem::take(&mut own)));
            pieces.push(Piece::Text { stand: *stand, written: None });
            rest = after;
            continue;
        }
        own.push(letter);
        rest = rest.get(letter.len_utf8()..).unwrap_or_default();
    }
    pieces.push(Piece::Own(own));
    pieces
}

/// Finds what stands in the real prompt in place of each text. Tells whether that was possible up to the end.
fn align(pieces: &mut [Piece], stands: &[Stand], prompt: &str) -> bool {
    /// So many places are tried for the end of a changed text.
    const MOST: usize = 2000;
    /// Fewer letters than this can be a part of a text.
    const SHORTEST_MARK: usize = 5;
    let own = |pieces: &[Piece], at: usize| match pieces.get(at) {
        Some(Piece::Own(text)) => text.clone(),
        _ => String::new(),
    };
    // Whether the text at this place and what follows it are in the prompt as they should be.
    let follows = |pieces: &[Piece], at: usize, rest: &str| -> bool {
        let Some(Piece::Text { stand, .. }) = pieces.get(at) else { return rest.is_empty() };
        let after = own(pieces, at + 1);
        let text = stands.get(*stand).map(|stand| forms(&stand.text)).unwrap_or_default();
        text.iter().any(|form| rest.strip_prefix(form.as_str()).is_some_and(|rest| rest.starts_with(&after)))
    };
    let first = own(pieces, 0);
    let Some(mut rest) = prompt.strip_prefix(first.as_str()) else { return false };
    let mut at = 1;
    while at < pieces.len() {
        let Some(Piece::Text { stand, .. }) = pieces.get(at) else { return false };
        let after = own(pieces, at + 1);
        let is_last = at + 2 >= pieces.len();
        let form = stands.get(*stand).and_then(|stand| {
            let is_there = |form: &String| {
                let end = rest.strip_prefix(form.as_str()).and_then(|rest| rest.strip_prefix(after.as_str()));
                end.is_some_and(|end| if is_last { end.is_empty() } else { true })
            };
            forms(&stand.text).into_iter().find(is_there)
        });
        let length = form.map(|form| form.len()).or_else(|| {
            // What comes after it shows where a changed text ends.
            let mut ends = rest.match_indices(after.as_str()).map(|(end, _)| end).take(MOST);
            let is_end = |end: &usize| {
                let after = rest.get(end + after.len()..).unwrap_or_default();
                if is_last { after.is_empty() } else { follows(pieces, at + 2, after) }
            };
            // If the next text is changed as well, only marks that stand nowhere else are a sure sign.
            let is_mark = after.trim().len() >= SHORTEST_MARK;
            ends.find(is_end).or_else(|| rest.find(after.as_str()).filter(|_| is_mark && !is_last))
        });
        let Some(length) = length else { return false };
        let (text, others) = rest.split_at_checked(length).unwrap_or((rest, ""));
        if let Some(Piece::Text { written, .. }) = pieces.get_mut(at) {
            *written = Some(text.to_owned());
        }
        rest = others.strip_prefix(after.as_str()).unwrap_or(others);
        at += 2;
    }
    true
}

/// Gives what a template writes beside the name of a tool to that tool, if it says it about another one. So the place
/// counts as changed.
fn undo_mix_up(pieces: &mut [Piece], stands: &[Stand]) {
    let mut current = None;
    for piece in pieces {
        let Piece::Text { stand, .. } = piece else { continue };
        match stands.get(*stand).map(|stand| &stand.owner) {
            Some(Owner::ToolName(tool)) => current = Some(*tool),
            Some(Owner::Tool(tool, part)) => {
                // Without a name in front of it, the template writes the name after it.
                let Some(current) = current else { return };
                let is_meant = |other: &Stand| {
                    matches!(&other.owner, Owner::Tool(owner, other) if *owner == current
                        && other.role == part.role && other.field == part.field)
                };
                if *tool != current
                    && let Some(meant) = stands.iter().position(is_meant)
                {
                    *stand = meant;
                }
            }
            _ => current = None,
        }
    }
}

impl Comparison {
    fn new(stands: Vec<Stand>, shown: &str, prompt: &str) -> Self {
        let mut pieces = pieces(shown, &stands);
        let is_rough = !align(&mut pieces, &stands, prompt);
        undo_mix_up(&mut pieces, &stands);
        let mut changed = Vec::new();
        for piece in &pieces {
            let Piece::Text { stand, written } = piece else { continue };
            let Some(text) = stands.get(*stand).map(|stand| &stand.text) else { continue };
            let is_same = match written {
                Some(written) => forms(text).contains(written),
                // Without a place of its own, it can only be looked for.
                None => forms(text).iter().any(|form| prompt.contains(form.as_str())),
            };
            if !is_same && !changed.contains(stand) {
                changed.push(*stand);
            }
        }
        Self { stands, pieces, is_rough, changed }
    }

    /// The prompt with the texts of the app in these places, and as it really is everywhere else.
    fn mended(&self, chosen: &[usize]) -> String {
        let mut prompt = String::new();
        for (index, piece) in self.pieces.iter().enumerate() {
            match piece {
                Piece::Own(text) => prompt += text,
                Piece::Text { stand, written } => {
                    if let Some(written) = written.as_ref().filter(|_| !chosen.contains(stand)) {
                        prompt += written;
                        continue;
                    }
                    let Some(text) = self.stands.get(*stand).map(|stand| &stand.text) else { continue };
                    let is_quoted = prompt.ends_with('"')
                        && matches!(self.pieces.get(index + 1), Some(Piece::Own(next)) if next.starts_with('"'));
                    if is_quoted {
                        prompt += json!(text).to_string().trim_matches('"');
                    } else {
                        prompt += text;
                    }
                }
            }
        }
        prompt
    }

    /// What a place in the real prompt belongs to.
    pub fn spot(&self, chat: &Chat, at: usize) -> Option<Spot> {
        let mut start = 0;
        let mut last = None;
        for piece in &self.pieces {
            let (length, stand) = match piece {
                Piece::Own(text) => (text.len(), None),
                Piece::Text { stand, written } => (written.as_ref()?.len(), self.stands.get(*stand)),
            };
            let end = start + length;
            if let Some(stand) = stand {
                let is_long =
                    matches!(stand.owner, Owner::Message(_)) && stand.text.trim().lines().count() > 2;
                if at < end {
                    if at < start {
                        return Some(Spot::new(format!("before {}", name(chat, &stand.owner)), None));
                    }
                    let Owner::Message(index) = stand.owner else {
                        return Some(Spot::new(format!("in {}", name(chat, &stand.owner)), None));
                    };
                    let before = match piece {
                        Piece::Text { written: Some(written), .. } => {
                            written.get(..at - start).unwrap_or_default()
                        }
                        _ => "",
                    };
                    let line = before.matches('\n').count().max(before.matches("\\n").count());
                    let unit =
                        if is_long { Unit::Lines(index, line, line + 1) } else { Unit::Message(index) };
                    let name = parts::names(chat, std::slice::from_ref(&unit));
                    return Some(Spot::new(format!("in {name}"), Some(unit)));
                }
                last = Some(&stand.owner);
            }
            if at == end && stand.is_some() {
                break;
            }
            start = end;
        }
        let last = last?;
        let unit = if let Owner::Message(index) = last { Some(Unit::Message(*index)) } else { None };
        Some(Spot::new(format!("after the end of {}", name(chat, last)), unit))
    }

    /// What became of a text.
    fn written(&self, chosen: usize) -> Option<&str> {
        self.pieces.iter().find_map(|piece| match piece {
            Piece::Text { stand, written } if *stand == chosen => written.as_deref(),
            _ => None,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
    }

    /// Whether these words are in a text that arrives without them.
    fn loses(&self, words: &str) -> Option<usize> {
        let is_lost = |stand: &&usize| {
            let text = self.stands.get(**stand).is_some_and(|stand| mentions(&stand.text, words));
            text && !self.written(**stand).is_some_and(|written| mentions(written, words))
        };
        self.changed.iter().find(is_lost).copied()
    }

    /// The first words in which a text and what became of it differ.
    fn difference(&self, chosen: usize) -> Option<(String, String)> {
        /// Letters that are shown before and after the difference.
        const BEFORE: usize = 24;
        const AFTER: usize = 60;
        let sent: Vec<char> = self.stands.get(chosen)?.text.trim().chars().collect();
        let written: Vec<char> = self.written(chosen)?.trim().chars().collect();
        let same = sent.iter().zip(&written).take_while(|(one, other)| one == other).count();
        let around = |text: &[char]| -> String {
            text.iter().skip(same.saturating_sub(BEFORE)).take(BEFORE.min(same) + AFTER).collect()
        };
        Some((around(&sent), around(&written)))
    }
}

/// The name of a text of the request for a person.
fn name(chat: &Chat, owner: &Owner) -> String {
    let tool = |index: usize| {
        let name = chat.tools.get(index).and_then(tool_name).unwrap_or_default();
        format!("the tool {}", clean(name, 60))
    };
    match owner {
        Owner::Message(index) => parts::name_of_message(chat, *index),
        Owner::Call(index) => format!("the call of a tool in message {}", index + 1),
        Owner::ToolName(index) => format!("the name of {}", tool(*index)),
        Owner::Tool(index, part) => match part.role {
            Role::ToolDescription => format!("the description of {}", tool(*index)),
            Role::FieldName(_) => {
                format!("the name of the field {} of {}", clean(&part.field, 60), tool(*index))
            }
            Role::AllowedValue => {
                format!("the values that {} of {} allows", clean(&part.field, 60), tool(*index))
            }
            _ => format!("the description of {} of {}", clean(&part.field, 60), tool(*index)),
        },
    }
}

impl Investigation<'_> {
    /// What became of every text of the request. Nothing if the server does not show the prompt.
    pub(super) fn compare(&self) -> Result<Option<Comparison>, Failure> {
        if self.engine.cannot_render(&self.chat).is_some() {
            return Ok(None);
        }
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(None) };
        for only_plain in [false, true] {
            let (chat, stands) = with_stands(&self.chat, only_plain);
            if let Ok(shown) = self.engine.render(&chat)? {
                return Ok(Some(Comparison::new(stands, &shown, &prompt)));
            }
        }
        Ok(None)
    }

    /// Whether the mistake goes away if the model reads every text as the app sent it. `were_delivered` tells whether the
    /// texts that got lost as a whole were already tried in another place.
    pub(super) fn mend_prompt(&mut self, were_delivered: bool) -> Result<bool, Failure> {
        const FIRST: u32 = 3;
        const MAX_TESTS: usize = 12;
        let Some(comparison) = self.comparison.take().filter(|comparison| !comparison.is_empty()) else {
            return Ok(false);
        };
        let is_gone = |stand: &usize| comparison.written(*stand).is_none_or(str::is_empty);
        if were_delivered && comparison.changed.iter().all(is_gone) {
            return Ok(false);
        }
        let Some(is_fine) = self.judge_of_text().or_else(|| self.judge_of_calls()) else { return Ok(false) };
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        // Without the mistake in the bare prompt, it comes from somewhere else.
        self.say(Progress::Step("comparing word for word what the app sent and what the model reads"));
        let mut mistakes = 0;
        for seed in 1..=FIRST {
            mistakes += u32::from(self.writes_badly(&prompt, seed, &is_fine)?);
        }
        if mistakes * 2 <= FIRST {
            return Ok(false);
        }
        let helps = |search: &Self, chosen: &[usize]| {
            let mended = comparison.mended(chosen);
            search.lab.may_help_with("With some texts as the app sent them", &|seed| {
                search.writes_badly(&mended, seed, &is_fine)
            })
        };
        let change = "With every text as your app sent it";
        let mended = comparison.mended(&comparison.changed);
        let counts = self.lab.count_with(change, |seed| self.writes_badly(&mended, seed, &is_fine))?;
        self.note(change, counts);
        if !is_fewer(self.lab.before, counts) {
            return Ok(false);
        }
        // Without the chat API, the mistake can be rarer for another reason, so the two prompts are compared with each other.
        let runs = self.lab.before.1.max(FIRST);
        for seed in FIRST + 1..=runs {
            mistakes += u32::from(self.writes_badly(&prompt, seed, &is_fine)?);
        }
        if !is_fewer((mistakes, runs), counts) || !self.is_back()? {
            return Ok(false);
        }
        let expected = match &self.lab.mistake {
            Mistake::Lacks(words) => comparison.loses(words),
            _ => None,
        };
        let mut found = comparison.changed.clone();
        if !comparison.is_rough && found.len() > 1 {
            found = match expected {
                Some(one) if helps(self, &[one])? => vec![one],
                _ => minimise(found, MAX_TESTS, |chosen| helps(self, chosen))?,
            };
        }
        self.blame_changed_texts(&comparison, &found);
        Ok(true)
    }

    fn blame_changed_texts(&mut self, comparison: &Comparison, found: &[usize]) {
        /// More names than this are only counted.
        const NAMED: usize = 3;
        let owners = found.iter().filter_map(|stand| comparison.stands.get(*stand)).map(|stand| &stand.owner);
        let mut names: Vec<_> = owners.map(|owner| name(&self.chat, owner)).collect();
        names.dedup();
        let what = if names.len() > NAMED {
            format!("{} texts of the request", names.len())
        } else {
            parts::joined(&names)
        };
        let written = match found {
            [one] => comparison.written(*one),
            _ => None,
        };
        let sent = found.first().and_then(|one| comparison.stands.get(*one)).map(|stand| stand.text.as_str());
        let how = match (sent, written) {
            (Some(_), Some("")) => " Nothing of it is left.",
            (Some(sent), Some(written)) if sent.starts_with(written.trim()) => " The end of it is missing.",
            (Some(sent), Some(written)) if sent.ends_with(written.trim()) => {
                " The beginning of it is missing."
            }
            (Some(sent), Some(written)) if written.contains("\\u") && !sent.contains("\\u") => {
                " Letters outside of plain English become codes such as \\u811a there."
            }
            _ => "",
        };
        if let [one] = found
            && let Some((sent, written)) = comparison.difference(*one)
        {
            let written = if written.is_empty() { "nothing".to_owned() } else { clean(&written, 90) };
            self.result.quote = Some(format!("{} became {written}", clean(&sent, 90)));
        }
        let is_about_calls = found.iter().filter_map(|stand| comparison.stands.get(*stand));
        let is_about_calls = is_about_calls.clone().all(|stand| matches!(stand.owner, Owner::Call(_)));
        let is_replaced = !is_about_calls
            && matches!(&self.lab.mistake, Mistake::Lacks(words) if found.len() == 1
                && comparison.loses(words) == found.first().copied()
                && how.is_empty());
        let summary = if is_replaced {
            format!(
                "The words that you expected are in {what}, but the model gets something else in their place. The server \
                 replaces them when it writes the conversation for the model."
            )
        } else if is_about_calls {
            format!(
                "The server changes earlier calls when it writes them into the prompt, and the model imitates that. It is \
                 about {what}.{how}"
            )
        } else {
            format!(
                "The server changes {what} when it writes the conversation for the model.{how} With every text as your \
                 app sent it, the model gives a good answer."
            )
        };
        self.conclude(CauseKind::NeverArrived, summary, self.engine.fix(&Remedy::CorrectTemplate));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use serde_json::json;

    use super::Comparison;
    use crate::account::with_stands;
    use crate::engine::Chat;

    fn chat() -> Chat {
        let tool = json!({"type": "function", "function": {"name": "read", "description": "Reads a file.",
            "parameters": {"type": "object", "properties": {"path": {"type": "string", "description": "In Zürich."}}}}});
        Chat {
            messages: vec![
                json!({"role": "system", "content": "Be kind.\nThe depot is in Malmö.\n"}),
                json!({"role": "user", "content": "Where\nis it?"}),
            ],
            tools: vec![tool],
            ..Chat::default()
        }
    }

    /// Writes a request, with every text of a message changed like this.
    fn write(chat: &Chat, change: fn(&str) -> String) -> String {
        let messages = chat.messages.iter().map(|message| {
            format!(
                "<{}>\n{}\n",
                message["role"].as_str().unwrap(),
                change(message["content"].as_str().unwrap())
            )
        });
        format!("{}\n{}<answer>", json!(chat.tools), messages.collect::<String>())
    }

    fn compare(change: fn(&str) -> String) -> Comparison {
        let (other, stands) = with_stands(&chat(), false);
        Comparison::new(stands, &write(&other, change), &write(&chat(), change))
    }

    #[test]
    fn a_text_in_another_form_is_the_same() {
        for change in
            [str::to_owned, |text: &str| text.trim().to_owned(), |text: &str| json!(text).to_string()]
        {
            let comparison = compare(change);
            assert!(comparison.is_empty() && !comparison.is_rough);
        }
    }

    #[test]
    fn sees_that_the_descriptions_of_two_tools_were_mixed_up() {
        let tool = |name: &str, about: &str| json!({"type": "function", "function": {"name": name, "description": about}});
        let chat = Chat {
            tools: vec![tool("lend_book", "Lends a book."), tool("find_shelf", "Finds a shelf.")],
            ..Chat::default()
        };
        let write = |chat: &Chat, is_mixed: bool| {
            let mut tools = chat.tools.clone();
            if is_mixed {
                let first = tools[0]["function"]["description"].take();
                tools[0]["function"]["description"] = tools[1]["function"]["description"].take();
                tools[1]["function"]["description"] = first;
            }
            json!(tools).to_string()
        };
        let (other, stands) = with_stands(&chat, false);
        for is_mixed in [false, true] {
            let comparison =
                Comparison::new(stands.clone(), &write(&other, is_mixed), &write(&chat, is_mixed));
            assert_eq!(comparison.changed.len(), if is_mixed { 2 } else { 0 });
            assert_eq!(comparison.mended(&comparison.changed), write(&chat, false));
        }
    }

    #[test]
    fn mends_every_change_of_a_text() {
        let changes: [fn(&str) -> String; 5] = [
            |text| text.replace("Malmö", "[PLACE]"),
            |text| text.lines().next().unwrap_or_default().to_owned(),
            |text| text.replace('ö', "\\u00f6"),
            |text| if text.contains("depot") { String::new() } else { text.to_owned() },
            |text| text.replace("The depot is", "It is"),
        ];
        for change in changes {
            let comparison = compare(change);
            assert!(!comparison.is_rough);
            let rules = chat().messages[0]["content"].as_str().map(change);
            assert_eq!(comparison.loses("Malmö").is_some(), !rules.unwrap().contains("Malmö"));
            let is_question = |stand: &usize| comparison.stands[*stand].text.starts_with("Where");
            let rules: Vec<_> = comparison.changed.iter().copied().filter(|one| !is_question(one)).collect();
            assert_eq!(rules.len(), 1);
            assert_eq!(comparison.mended(&comparison.changed), write(&chat(), str::to_owned));
        }
    }
}
