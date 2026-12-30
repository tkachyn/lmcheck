//! Looks for the cause of a mistake in a short copy of a long conversation.
//!
//! Without a fast graphics card, a server reads a long prompt for minutes, and most changes make it read the prompt
//! again. A copy with only what belongs to the mistake is read in seconds. What is found there is a guess until it was
//! tried on the whole conversation, so that comes last.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::investigation::Investigation;
use super::mistake::{Mistake, is_tool};
use super::names::is_code;
use super::parts::{self, LEFT_OUT};
use super::search::is_fewer;
use super::{CauseKind, Explanation, Progress, Question};
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::session::{ModelAnswer, Turn, has_images, text_of};

/// Shorter conversations are read quickly enough. A token has about four letters.
const LONG: usize = 12_000;
/// Letters of the first copy, and how much longer the next one is each time.
const FIRST: usize = 2400;
const GROWTH: usize = 5;
/// A line that is longer than this is taken apart.
const PIECE: usize = 300;
/// Letters that are kept of a text in an earlier tool call.
const ARGUMENT: usize = 200;
/// Letters at the end of a long question that say what is asked.
const QUESTION: usize = 600;
const CUT: &str = " … ";

/// How much a word says about where the mistake comes from.
type Weights = BTreeMap<String, f64>;

fn words(text: &str) -> impl Iterator<Item = String> {
    text.split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| word.chars().count() > 2 || word.bytes().any(|letter| letter.is_ascii_digit()))
        .map(str::to_lowercase)
}

fn weights(chat: &Chat, recorded: Option<&ModelAnswer>, question: &Question) -> Weights {
    let asked = parts::question(chat).and_then(|index| text_of(chat.messages.get(index)?));
    let asked = asked.map(|text| {
        let from = text.char_indices().rev().nth(QUESTION).map_or(0, |(at, _)| at);
        text.get(from..).unwrap_or_default().to_owned()
    });
    let answer = recorded.map(|answer| {
        let calls = answer.calls.iter().map(|call| format!(" {} {}", call.name, call.arguments));
        answer.text.clone() + &calls.collect::<String>()
    });
    let mut weights = Weights::new();
    // The later ones count more.
    for (text, weight) in
        [(asked, 1.0), (answer, 2.0), (question.wrong.clone(), 4.0), (question.expected.clone(), 4.0)]
    {
        weights.extend(words(&text.unwrap_or_default()).map(|word| (word, weight)));
    }
    weights
}

/// A part of a line, by message, line and the place of its letters.
struct Piece {
    message: usize,
    line: usize,
    start: usize,
    end: usize,
    score: f64,
}

/// Takes a long line apart, for example a result in JSON without line breaks.
fn cut(line: &str) -> Vec<(usize, usize)> {
    let mut pieces = Vec::new();
    let mut start = 0;
    while line.len() - start > PIECE {
        let rest = line.get(start..).unwrap_or_default();
        let ends = rest.char_indices().skip_while(|(at, _)| *at < PIECE / 2);
        let mut ends = ends.take_while(|(at, _)| *at < PIECE);
        let end = ends.find(|(_, letter)| [',', ' ', '}', '.'].contains(letter));
        let end = end.map(|(at, letter)| at + letter.len_utf8());
        // Nothing that looks like the end of a word.
        let end = end.or_else(|| Some(rest.char_indices().find(|(at, _)| *at >= PIECE)?.0));
        let Some(end) = end else { break };
        pieces.push((start, start + end));
        start += end;
    }
    pieces.push((start, line.len()));
    pieces
}

/// The conversation with only so many letters of what has to do with the mistake. Every message and every line that stays
/// keeps its number.
fn shortened(
    chat: &Chat,
    recorded: Option<&ModelAnswer>,
    question: &Question,
    letters: usize,
) -> Option<Chat> {
    /// Rules are often to blame, even if they have no word in common with the question.
    const RULES: [&str; 10] =
        ["always", "never", "must", "only", "not", "don't", "instead", "unless", "every", "use"];
    let weights = weights(chat, recorded, question);
    let asked = parts::question(chat)?;
    let texts: Vec<String> =
        chat.messages.iter().map(|message| text_of(message).unwrap_or_default()).collect();
    let mut pieces = Vec::new();
    let mut spread: BTreeMap<String, f64> = BTreeMap::new();
    let mut found: Vec<BTreeSet<String>> = Vec::new();
    for (message, text) in texts.iter().enumerate() {
        for (line, text) in text.lines().enumerate().filter(|(_, text)| !text.trim().is_empty()) {
            for (start, end) in cut(text) {
                let said: BTreeSet<_> = words(text.get(start..end).unwrap_or_default()).collect();
                said.iter().for_each(|word| *spread.entry(word.clone()).or_default() += 1.0);
                found.push(said);
                pieces.push(Piece { message, line, start, end, score: 0.0 });
            }
        }
    }
    let all = pieces.len() as f64;
    let worth = |word: &String| {
        let weight = weights.get(word)?;
        Some(weight * (all / spread.get(word).copied().unwrap_or(1.0)).ln().max(0.1))
    };
    let scores: Vec<f64> = found
        .iter()
        .map(|said| {
            let is_rule = RULES.iter().any(|rule| said.contains(*rule));
            said.iter().filter_map(worth).sum::<f64>() + if is_rule { 0.5 } else { 0.0 }
        })
        .collect();
    for (index, piece) in pieces.iter_mut().enumerate() {
        let at = |index: Option<usize>| index.and_then(|index| scores.get(index)).copied().unwrap_or(0.0);
        // The lines around one say what it is about.
        let around = at(index.checked_sub(1)).max(at(Some(index + 1))) / 2.0;
        piece.score = at(Some(index)).max(around);
        // Who the model is, and what it did for the last question.
        if (piece.message, piece.line) == (0, 0) {
            piece.score += all;
        } else if piece.message >= asked {
            piece.score *= 1.5;
        }
    }
    let mut left = letters;
    let mut order: Vec<_> = pieces.iter().collect();
    order.sort_by(|one, other| other.score.total_cmp(&one.score));
    let mut kept: BTreeMap<(usize, usize), Vec<(usize, usize)>> = BTreeMap::new();
    for piece in order {
        let size = piece.end - piece.start;
        let is_question = piece.message == asked && texts.get(asked)?.len() <= 4 * QUESTION;
        if size <= left || is_question {
            left = left.saturating_sub(size);
            kept.entry((piece.message, piece.line)).or_default().push((piece.start, piece.end));
        }
    }
    let mut short = chat.clone();
    for (index, (message, text)) in short.messages.iter_mut().zip(&texts).enumerate() {
        if !text.trim().is_empty() {
            let lines = text.split('\n').enumerate().map(|(line, text)| {
                kept.get(&(index, line)).map_or_else(String::new, |pieces| joined(text, pieces))
            });
            let rest = lines.collect::<Vec<_>>().join("\n");
            parts::set_text(message, if rest.trim().is_empty() { LEFT_OUT } else { &rest });
        }
        shorten_calls(message);
    }
    keep_tools(&mut short, recorded, question, &weights, letters / 2);
    Some(short)
}

/// The pieces of a line in their order, with a mark where something is missing.
fn joined(line: &str, pieces: &[(usize, usize)]) -> String {
    let mut pieces = pieces.to_vec();
    pieces.sort_unstable();
    let mut text = String::new();
    let mut last = 0;
    for (start, end) in pieces {
        if start > last {
            text += CUT;
        }
        text += line.get(start..end).unwrap_or_default();
        last = end;
    }
    if last < line.len() {
        text += CUT;
    }
    text
}

fn shorten_calls(message: &mut Value) {
    fn shorten(value: &mut Value) {
        match value {
            Value::String(text) => {
                if let Some((at, _)) = text.char_indices().nth(ARGUMENT) {
                    text.truncate(at);
                    text.push_str(CUT.trim_end());
                }
            }
            Value::Array(items) => items.iter_mut().for_each(shorten),
            Value::Object(fields) => fields.values_mut().for_each(shorten),
            _ => {}
        }
    }
    let calls = message.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten();
    for arguments in calls.filter_map(|call| call.pointer_mut("/function/arguments")) {
        // Most apps write them as a text with JSON in it.
        if let Some(mut parsed) = arguments.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok())
        {
            shorten(&mut parsed);
            *arguments = parsed.to_string().into();
        } else {
            shorten(arguments);
        }
    }
}

/// Keeps the tools that were called or named, and as many others as there is room for.
fn keep_tools(
    chat: &mut Chat,
    recorded: Option<&ModelAnswer>,
    question: &Question,
    weights: &Weights,
    mut letters: usize,
) {
    let calls = chat.messages.iter().filter_map(|message| message.get("tool_calls")?.as_array()).flatten();
    let mut used: BTreeSet<String> = calls.filter_map(|call| Some(tool_name(call)?.to_owned())).collect();
    used.extend(recorded.iter().flat_map(|answer| &answer.calls).map(|call| call.name.clone()));
    used.extend(question.wrong.clone());
    used.extend(question.expected.clone());
    let score = |tool: &Value| {
        let is_used = tool_name(tool).is_some_and(|name| used.contains(name));
        let said: BTreeSet<_> = words(&tool.to_string()).collect();
        said.iter().filter_map(|word| weights.get(word)).sum::<f64>() + if is_used { 1000.0 } else { 0.0 }
    };
    let mut order: Vec<_> =
        chat.tools.iter().map(|tool| (score(tool), tool.to_string().len())).enumerate().collect();
    order.sort_by(|(_, (one, _)), (_, (other, _))| other.total_cmp(one));
    let mut kept = BTreeSet::new();
    for (index, (score, size)) in order {
        if score >= 1000.0 || size <= letters {
            letters = letters.saturating_sub(size);
            kept.insert(index);
        }
    }
    let mut position = 0;
    chat.tools.retain(|_| {
        position += 1;
        kept.contains(&(position - 1))
    });
}

/// What became of the items of a list: pairs of positions before and after. An item that was added or left out has only one.
fn pairs<T: PartialEq>(before: &[T], after: &[T]) -> Vec<(Option<usize>, Option<usize>)> {
    let start = before.iter().zip(after).take_while(|(one, other)| one == other).count();
    let end = before.iter().skip(start).rev().zip(after.iter().skip(start).rev());
    let end = end.take_while(|(one, other)| one == other).count();
    let (last_before, last_after) = (before.len() - end, after.len() - end);
    let mut pairs: Vec<_> = (0..start).map(|index| (Some(index), Some(index))).collect();
    let (gone, new) = (last_before - start, last_after - start);
    if gone == new {
        pairs.extend((0..gone).map(|index| (Some(start + index), Some(start + index))));
    } else {
        // Items that stayed keep their order.
        let mut next = start;
        for index in start..last_before {
            let same = (next..last_after).find(|other| before.get(index) == after.get(*other));
            if let Some(other) = same {
                pairs.extend((next..other).map(|other| (None, Some(other))));
                pairs.push((Some(index), Some(other)));
                next = other + 1;
            } else {
                pairs.push((Some(index), None));
            }
        }
        pairs.extend((next..last_after).map(|other| (None, Some(other))));
    }
    pairs.extend((0..end).map(|index| (Some(last_before + index), Some(last_after + index))));
    pairs
}

/// Makes the change that turned `short` into `changed` in the whole conversation. Nothing if that is not possible.
fn carry_over(short: &Chat, changed: &Chat, whole: &Chat) -> Option<Chat> {
    let mut messages = Vec::new();
    for pair in pairs(&short.messages, &changed.messages) {
        match pair {
            (Some(before), Some(after)) => {
                let (before, after) = (before, (short.messages.get(before)?, changed.messages.get(after)?));
                messages.push(changed_message(after, whole.messages.get(before)?)?);
            }
            (None, Some(after)) => messages.push(changed.messages.get(after)?.clone()),
            (_, None) => {}
        }
    }
    let mut tools = Vec::new();
    for tool in &whole.tools {
        let same = |other: &&Value| tool_name(other) == tool_name(tool);
        match (short.tools.iter().find(same), changed.tools.iter().find(same)) {
            (Some(_), None) => {}
            (Some(_), Some(other)) => tools.push(other.clone()),
            (None, _) => tools.push(tool.clone()),
        }
    }
    let is_new = |tool: &&Value| !short.tools.iter().any(|other| tool_name(other) == tool_name(tool));
    tools.extend(changed.tools.iter().filter(is_new).cloned());
    Some(Chat {
        messages,
        tools,
        extra: changed_settings(&short.extra, &changed.extra, &whole.extra),
        own: changed_settings(&short.own, &changed.own, &whole.own),
        add_generation_prompt: changed.add_generation_prompt,
        context: changed.context,
    })
}

fn changed_settings(
    short: &Map<String, Value>,
    changed: &Map<String, Value>,
    whole: &Map<String, Value>,
) -> Map<String, Value> {
    let mut settings = whole.clone();
    settings.retain(|key, _| !short.contains_key(key) || changed.contains_key(key));
    let new = changed.iter().filter(|(key, value)| short.get(*key) != Some(value));
    settings.extend(new.map(|(key, value)| (key.clone(), value.clone())));
    settings
}

fn changed_message((before, after): (&Value, &Value), whole: &Value) -> Option<Value> {
    if before == after {
        return Some(whole.clone());
    }
    let (old, new) = (text_of(before).unwrap_or_default(), text_of(after).unwrap_or_default());
    let mut message = whole.clone();
    let fields = message.as_object_mut()?;
    // Everything but the text. A shortened call cannot be compared, but it can be left out.
    let keys: BTreeSet<_> = before.as_object()?.keys().chain(after.as_object()?.keys()).collect();
    for key in keys.into_iter().filter(|key| *key != "content" && before.get(*key) != after.get(*key)) {
        match after.get(key) {
            None => _ = fields.shift_remove(key),
            Some(_) if before.get(key) != whole.get(key) => return None,
            Some(value) => _ = fields.insert(key.clone(), value.clone()),
        }
    }
    if old == new {
        return Some(message);
    }
    if new.trim() == LEFT_OUT || new.trim().is_empty() || fields.get("content").is_none_or(Value::is_null) {
        fields.insert("content".into(), new.into());
        return Some(message);
    }
    let text = text_of(whole)?;
    if old.trim() == LEFT_OUT {
        return None;
    }
    let (old, mut new, all): (Vec<_>, Vec<_>, Vec<_>) =
        (old.split('\n').collect(), new.split('\n').collect(), text.split('\n').collect());
    // Whoever leaves out a line does not keep the empty ones at the end. In all of the text, they have words.
    let empty = |lines: &[&str]| lines.iter().rev().take_while(|line| line.trim().is_empty()).count();
    let lost = empty(&old).saturating_sub(empty(&new));
    new.extend(std::iter::repeat_n("", lost));
    let mut lines = Vec::new();
    for pair in pairs(&old, &new) {
        match pair {
            (Some(before), Some(after)) => {
                let (old, new, all) = (*old.get(before)?, *new.get(after)?, *all.get(before)?);
                lines.push(changed_line(old, new, all)?);
            }
            (None, Some(after)) => lines.push((*new.get(after)?).to_owned()),
            (_, None) => {}
        }
    }
    parts::set_text(&mut message, &lines.join("\n"));
    Some(message)
}

fn changed_line(old: &str, new: &str, whole: &str) -> Option<String> {
    if old == new {
        return Some(whole.to_owned());
    }
    if old == whole {
        return Some(new.to_owned());
    }
    // Only a part of this line is in the copy, so the same words are looked for in all of it.
    let start = old.bytes().zip(new.bytes()).take_while(|(one, other)| one == other).count();
    let rest = (old.len().min(new.len())) - start;
    let end = old.bytes().rev().zip(new.bytes().rev()).take(rest).take_while(|(one, other)| one == other);
    let end = end.count();
    let from = (0..=start).rev().find(|at| {
        // Some words before, so that the right place is found.
        start - at >= 10 && old.is_char_boundary(*at) && new.is_char_boundary(*at)
    });
    let from = from.unwrap_or(0);
    let to = (0..=end)
        .rev()
        .find(|end| old.is_char_boundary(old.len() - end) && new.is_char_boundary(new.len() - end))?;
    let (removed, added) = (old.get(from..old.len() - to)?, new.get(from..new.len() - to)?);
    (whole.matches(removed).count() == 1).then(|| whole.replacen(removed, added, 1))
}

/// Whether an answer goes wrong like the recorded one: with the same tools and, if it names a number, with one of the same.
fn is_alike(recorded: &ModelAnswer, answer: &ModelAnswer, chat: &Chat) -> bool {
    let names =
        |answer: &ModelAnswer| answer.calls.iter().map(|call| call.name.clone()).collect::<BTreeSet<_>>();
    let asked =
        parts::question(chat).and_then(|index| text_of(chat.messages.get(index)?)).unwrap_or_default();
    let numbers = |text: &str| -> BTreeSet<String> {
        words(text).filter(|word| word.bytes().any(|letter| letter.is_ascii_digit())).collect()
    };
    let known = numbers(&asked);
    let wrong: BTreeSet<_> = numbers(&recorded.text).difference(&known).cloned().collect();
    names(recorded) == names(answer) && (wrong.is_empty() || !wrong.is_disjoint(&numbers(&answer.text)))
}

/// Whether a server without a fast graphics card reads this for minutes.
pub(super) fn is_long(chat: &Chat) -> bool {
    letters(chat) >= LONG
}

fn letters(chat: &Chat) -> usize {
    chat.messages.iter().chain(&chat.tools).map(|value| value.to_string().len()).sum()
}

impl Investigation<'_> {
    /// For a long conversation: finds the cause in a copy that is quickly read, and tries the same change in all of it.
    pub(super) fn search_short_copy(&mut self) -> Result<bool, Failure> {
        const ANSWERS: u32 = 3;
        /// The whole conversation needs the rest of the time.
        const COPIES: u32 = 2;
        let all = letters(&self.chat);
        if self.is_copy
            || all < LONG
            || self.lab.mistake == Mistake::NoTool
            || has_images(&self.chat.messages)
        {
            return Ok(false);
        }
        let mut size = FIRST;
        let mut searched = 0;
        while searched < COPIES && size * 5 < all * 3 && !self.is_known_from_copy {
            let recorded = self.lab.recorded.clone();
            let Some(short) = shortened(&self.chat, recorded.as_ref(), self.question, size) else {
                return Ok(false);
            };
            size = size * GROWTH / 2;
            if letters(&short) * 2 > all {
                // This would take as long as a change in the whole conversation.
                break;
            }
            let change = "In a short copy with only what belongs to the mistake";
            self.say(Progress::Trying(change));
            let mut is_alike_every_time = true;
            for seed in 1..=ANSWERS {
                let (answer, is_wrong) = self.lab.judged_answer(&short, seed)?;
                self.say(Progress::Answer { is_wrong });
                let is_same = recorded.as_ref().is_none_or(|recorded| is_alike(recorded, &answer, &short));
                if !is_wrong || !is_same {
                    is_alike_every_time = false;
                    break;
                }
            }
            if !is_alike_every_time {
                continue;
            }
            self.note(change, (ANSWERS, ANSWERS));
            if self.search_copy(&short)? {
                return Ok(true);
            }
            searched += 1;
            // One that is only a little longer would show the same.
            size *= 2;
        }
        Ok(false)
    }

    /// Whether a copy still has what the answer needs. For words that the model has to work out, nobody can tell.
    fn has_what_it_needs(&self, short: &Chat) -> bool {
        let Mistake::Lacks(words) = &self.lab.mistake else { return true };
        // A name from a program that the request does not have either cannot be worked out from anything.
        is_tool(short, words)
            || parts::has_words(short, words)
            || (is_code(words)
                && words.contains(char::is_alphabetic)
                && !words.contains(' ')
                && !parts::has_words(&self.chat, words))
    }

    fn search_copy(&mut self, short: &Chat) -> Result<bool, Failure> {
        let mut request = Value::Object(short.extra.clone());
        if let Some(fields) = request.as_object_mut() {
            fields.insert("messages".into(), short.messages.clone().into());
            if !short.tools.is_empty() {
                fields.insert("tools".into(), short.tools.clone().into());
            }
            if let Some(stream) = self.turn.request.get("stream") {
                fields.insert("stream".into(), stream.clone());
            }
        }
        let turn = Turn { request, ..self.turn.clone() };
        let known = Explanation {
            cause: None,
            fix: None,
            trials: Vec::new(),
            ruled_out: Vec::new(),
            also: Vec::new(),
            ..self.result.clone()
        };
        let mut found = known;
        let progress = self.lab.progress;
        let mut copy = Investigation::new(
            self.engine,
            self.lab.transport,
            (&turn, &[]),
            self.question,
            progress,
            &mut found,
        )?;
        copy.is_copy = true;
        copy.listed_tool.clone_from(&self.listed_tool);
        copy.is_unknown_name = self.is_unknown_name;
        let ended = copy.run_and_tell();
        for trial in &mut found.trials {
            if let Some(rest) = trial.change.strip_prefix("As your app sent it") {
                trial.change = format!("The short copy as it is{rest}");
            }
        }
        let own = self.result.trials.len();
        self.result.trials.append(&mut found.trials);
        let (helped, mut useless) = match ended {
            Ok(ended) => ended,
            Err(failure) => {
                // The time is over, so what was seen until then is all there is.
                self.result.also.append(&mut found.also);
                return Err(failure);
            }
        };
        let is_about_model = |kind: CauseKind| {
            matches!(kind, CauseKind::Chance | CauseKind::Model | CauseKind::OtherModel | CauseKind::Broken)
        };
        // What the answer needs can be missing in the copy, and then nothing could help there.
        if self.has_what_it_needs(short) {
            self.is_known_from_copy |= found.cause.is_none();
            // Without a cause, the search ends with this copy. With one that does not help in the whole conversation, the
            // texts of the copy say nothing about the longer ones there, but its settings are the same.
            useless.retain(|change| is_about_settings(change));
            self.lab.known.append(&mut useless);
        }
        let Some(cause) = found.cause.filter(|cause| !is_about_model(cause.kind)) else { return Ok(false) };
        if cause.kind == CauseKind::Tools && self.listed_tool.is_some() {
            // Whether the app sends a tool does not depend on the conversation, and a tool more makes the server read all of
            // it again.
            self.result.cause = Some(cause);
            self.result.fix = found.fix;
            self.is_only_likely();
            return Ok(true);
        }
        let Some(helped) = helped else {
            // No change of the request helped, but another way to the model or its own words did. The server treats the whole
            // conversation in the same way, and it has already read it.
            return self.compare_with_written();
        };
        let short = turn.chat();
        let Some(whole) = carry_over(&short, &helped, &self.chat) else { return Ok(false) };
        let change = "The whole conversation with the same change";
        let in_copy = self
            .result
            .trials
            .iter()
            .skip(own)
            .rev()
            .find(|trial| trial.mistakes == 0)
            .map(|trial| &trial.change);
        self.unchecked = in_copy.map(|change| format!("{change}, in a short copy of the conversation"));
        let after = self.lab.count(&whole, change)?;
        self.note(change, after);
        let is_better = is_fewer(self.lab.before, after) && self.is_back()?;
        self.unchecked = None;
        if !is_better {
            return Ok(false);
        }
        self.result.cause = Some(cause);
        self.result.fix = found.fix;
        self.result.quote = found.quote;
        self.result.corrected_template = found.corrected_template;
        self.result.also.append(&mut found.also);
        Ok(true)
    }
}

/// Whether a change is only about settings and the form of tools, so that it has the same effect on a short copy as on the
/// whole conversation.
fn is_about_settings(change: &str) -> bool {
    const BEGINNINGS: [&str; 7] = [
        "With other fields allowed in the tool",
        "With every field of",
        "Without the setting",
        "Without the types and limits of",
        "Without any penalty",
        "On a second way to the model",
        "With the same settings",
    ];
    BEGINNINGS.iter().any(|beginning| change.starts_with(beginning))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use std::slice::from_ref;

    use serde_json::json;

    use super::*;
    use crate::why::parts::{Unit, without};

    fn chat(messages: Value, tools: Value) -> Chat {
        let request = json!({"messages": messages, "tools": tools, "temperature": 0.5});
        Turn { path: "/v1/chat/completions".into(), request, answer: None, duration_ms: 1 }.chat()
    }

    fn filler(count: usize) -> String {
        (0..count).map(|line| format!("Shelf {line} holds plain boxes, sorted by size.\n")).collect()
    }

    fn library() -> Chat {
        let rules = format!(
            "You help in a library.\n{}The reading room closes at 17:00.\n{}",
            filler(200),
            filler(200)
        );
        let rows: Vec<_> = (0..300).map(|row| json!({"book": format!("B{row}"), "shelf": row})).collect();
        let row = json!({"room": "reading room", "closes": "17:00"});
        let result = json!([rows.clone(), row, rows]).to_string();
        let call = json!([{"id": "1", "function": {"name": "look", "arguments": json!({"text": filler(50)}).to_string()}}]);
        let tool =
            |name: &str| json!({"type": "function", "function": {"name": name, "description": filler(20)}});
        chat(
            json!([
                {"role": "system", "content": rules},
                {"role": "user", "content": "Tell me about the shelves."},
                {"role": "assistant", "content": null, "tool_calls": call},
                {"role": "tool", "tool_call_id": "1", "content": result},
                {"role": "user", "content": "When does the reading room close?"}
            ]),
            json!([tool("look"), tool("lend"), tool("order"), tool("print")]),
        )
    }

    fn short(whole: &Chat) -> Chat {
        let recorded = ModelAnswer { text: "It closes at 17:00.".into(), ..ModelAnswer::default() };
        let question = Question { expected: Some("18:30".into()), ..Question::default() };
        shortened(whole, Some(&recorded), &question, 1500).unwrap()
    }

    #[test]
    fn keeps_what_belongs_to_the_mistake_in_its_place() {
        let whole = library();
        let short = short(&whole);
        assert!(letters(&short) < 6000, "{}", letters(&short));
        let text = |chat: &Chat, index: usize| text_of(&chat.messages[index]).unwrap();
        let line = |chat: &Chat, at: usize| text(chat, 0).lines().nth(at).unwrap().to_owned();
        assert_eq!(line(&short, 0), "You help in a library.");
        assert_eq!(line(&short, 201), "The reading room closes at 17:00.");
        assert_eq!(text(&short, 0).split('\n').count(), text(&whole, 0).split('\n').count());
        assert!(text(&short, 3).contains("\"room\":\"reading room\""));
        assert_eq!(short.messages[4], whole.messages[4]);
        assert_eq!(tool_name(&short.tools[0]), Some("look"));
        assert!(short.tools.len() < 4);
    }

    #[test]
    fn makes_the_same_change_in_the_whole_conversation() {
        let whole = library();
        let short = short(&whole);
        // Nobody minds an empty line at the end.
        let texts = |chat: &Chat| -> Vec<_> {
            chat.messages
                .iter()
                .map(|message| text_of(message).map(|text| text.trim_end().to_owned()))
                .collect()
        };
        for unit in [Unit::Lines(0, 201, 202), Unit::Lines(0, 0, 1), Unit::Message(3)] {
            let carried = carry_over(&short, &without(&short, from_ref(&unit)), &whole).unwrap();
            assert_eq!(texts(&carried), texts(&without(&whole, &[unit])));
        }
        let tool = [Unit::Tool(0)];
        assert_eq!(
            carry_over(&short, &without(&short, &tool), &whole).unwrap().tools,
            without(&whole, &tool).tools
        );

        let mut changed = short.clone();
        let text = |index: usize| text_of(&changed.messages[index]).unwrap().replace("17:00", "18:30");
        let (rules, result) = (text(0), text(3));
        parts::set_text(&mut changed.messages[0], &rules);
        parts::set_text(&mut changed.messages[3], &result);
        changed.extra.remove("temperature");
        let whole_changed = carry_over(&short, &changed, &whole).unwrap();
        for index in [0, 3] {
            let expected = text_of(&whole.messages[index]).unwrap().replace("17:00", "18:30");
            assert_eq!(text_of(&whole_changed.messages[index]).unwrap().trim_end(), expected.trim_end());
        }
        assert!(!whole_changed.extra.contains_key("temperature"));
        assert_eq!(whole_changed.tools, whole.tools);
    }

    #[test]
    fn a_change_of_a_shortened_call_is_not_guessed() {
        let whole = library();
        let short = short(&whole);
        let mut changed = short.clone();
        changed.messages[2]["tool_calls"][0]["function"]["arguments"] = json!("{\"text\":\"short\"}");
        assert!(carry_over(&short, &changed, &whole).is_none());
        changed.messages.remove(2);
        changed.messages.remove(2);
        let mut expected = whole.messages.clone();
        expected.drain(2..4);
        assert_eq!(carry_over(&short, &changed, &whole).unwrap().messages, expected);
    }
}
