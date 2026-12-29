//! What a server, or a program in front of it, can make of a good answer: it ends the answer too early, goes on after its
//! end, cuts a value in a call, or sends an error in its place.

use serde_json::Value;

use super::investigation::{Investigation, advice};
use super::lab::could_not_read;
use super::mistake::{contains, said};
use super::{CauseKind, parts};
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{Call, ModelAnswer, has_images};
use crate::text::{clean, group};

/// How many answers a comparison reads.
const SAMPLES: u32 = 3;

/// A value in a call of which only the start arrived.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct CutValue {
    tool: String,
    field: String,
    /// What the model wrote right after the part that arrived.
    next: char,
}

impl Investigation<'_> {
    /// Whether the server ends answers by itself before the model is done, although neither the app nor the context asks for
    /// it. The attempts of a search have a limit of their own, so it would never show in them.
    pub(super) fn has_limit_of_server(&mut self, recorded: &ModelAnswer) -> Result<bool, Failure> {
        const EXACT: &str = "As your app sent it, without a limit for the length";
        const RAISED: &str = "With a higher limit for the length of the answer";
        /// Tokens more than before that no two answers differ by if both were cut off at the same limit.
        const MORE: u64 = 16;
        let all = parts::settings(&self.chat);
        let has_limit = all.iter().any(|unit| parts::limit(&self.chat, std::slice::from_ref(unit)).is_some());
        if !recorded.is_cut_off || has_limit || self.lab.mistake.unwanted_words().is_some() {
            return Ok(false);
        }
        let mut limit = None;
        for seed in 1..=2 {
            self.lab.is_unlimited = true;
            let answer = self.lab.answer(&self.chat, seed);
            self.lab.is_unlimited = false;
            let answer = answer?;
            let written = answer.pace.filter(|_| answer.is_cut_off).map(|pace| pace.written_tokens);
            // Every answer ends after the same number of tokens, or it is not a limit.
            if written.is_none() || limit.is_some_and(|limit| Some(limit) != written) {
                return Ok(false);
            }
            limit = written;
        }
        let Some(limit) = limit else { return Ok(false) };
        // The attempts allow several times as much as the recorded answer had.
        let longer = self.lab.answer(&self.chat, 1)?;
        if longer.pace.is_none_or(|pace| pace.written_tokens < limit + MORE) {
            return Ok(false);
        }
        // With a higher limit, a model that never stops only writes more.
        if longer.is_cut_off && self.never_stops()? {
            return Ok(true);
        }
        self.note(EXACT, (2, 2));
        let is_wrong = longer.is_cut_off || !self.lab.mistake.is_corrected_by(&longer, &self.chat);
        self.note(RAISED, (u32::from(is_wrong), 1));
        if is_wrong && !longer.is_cut_off {
            self.result.also.push(format!(
                "The server ends every answer after {} tokens, and your app sets no limit. A longer answer was wrong as well, \
                 so this is not the only reason.",
                group(limit)
            ));
            return Ok(false);
        }
        let thoughts = if share_of_thoughts(recorded).is_some_and(|share| share > 50) {
            " The model thinks first, and its thoughts count as well."
        } else {
            ""
        };
        self.conclude(
            CauseKind::Settings,
            format!(
                "The server ends every answer after {} tokens. Your app sets no limit, so this is one of the server \
                 itself.{thoughts}",
                group(limit)
            ),
            advice(
                FixKind::Option,
                "Raise the limit that the server was started with, such as -n for llama-server or num_predict in a \
                 Modelfile. Or let the app send its own, such as \"max_tokens\": 2048.",
                !is_wrong,
            ),
        );
        Ok(true)
    }

    /// What happens to the answer after the model wrote it, if a look at both texts shows it. `prompt` is the one that the
    /// server builds.
    pub(super) fn describe_spoiled(&self, prompt: &str) -> Result<Option<(String, &'static str)>, Failure> {
        let Some(recorded) = &self.lab.recorded else { return Ok(None) };
        let calls = &recorded.calls;
        for seed in 1..=SAMPLES {
            let writing = self.lab.writing(&self.chat, seed, false);
            let Ok(text) = self.engine.write(prompt, &writing)? else { return Ok(None) };
            if let Some(cut) = calls.iter().find_map(|call| cut_value(call, &text)) {
                return Ok(Some((
                    format!(
                        "The model writes this call right, but only the start of {} in {} arrives: it ends where the model \
                         wrote {}. The server, or a program between it and your app, reads the call wrongly.",
                        clean(&cut.field, 60),
                        clean(&cut.tool, 60),
                        name_of(cut.next)
                    ),
                    "Update the server, or use another parser for tool calls if it has one, and look at any program between it \
                     and your app.",
                )));
            }
        }
        Ok(None)
    }

    /// Whether the server sends an error every time because it cannot read what the model wrote, although the model came to
    /// the end of its answer.
    pub(super) fn fails_at_reading(&mut self) -> Result<bool, Failure> {
        const CHANGE: &str = "What the model wrote, before the server read it";
        if self.engine.cannot_render(&self.chat).is_some() || has_images(&self.chat.messages) {
            return Ok(false);
        }
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        for seed in 1..=SAMPLES {
            let writing = self.lab.writing(&self.chat, seed, true);
            let Ok(text) = self.engine.write(&prompt, &writing)? else { return Ok(false) };
            let Some(tokens) = self.engine.count(&text)? else { return Ok(false) };
            // An answer that reached the limit ended in the middle, and that is another reason.
            if text.trim().is_empty() || tokens + 16 >= writing.max_tokens {
                return Ok(false);
            }
        }
        let mut is_named = false;
        for seed in 1..=SAMPLES {
            let answer = self.lab.answer(&self.chat, seed)?;
            if answer.status < 500 {
                return Ok(false);
            }
            is_named |= could_not_read(&answer);
        }
        // A server that refuses the request itself does so before the first word.
        if !is_named && self.lab.shortest_answer(&self.chat)?.refusal.is_some() {
            return Ok(false);
        }
        self.note("As your app sent it", (SAMPLES, SAMPLES));
        self.note(CHANGE, (0, SAMPLES));
        self.blame_reader();
        Ok(true)
    }

    pub(super) fn blame_reader(&mut self) {
        let summary = "The model writes an answer to the end, but the server cannot read it and sends an error in its place, \
                       every time. So asking again does not help.";
        let text = "Update the server, or go back to the last version that worked. If you have changed its chat template or \
                    its parser for tool calls, take the usual ones for this model.";
        self.conclude(CauseKind::AnswerChanged, summary.to_owned(), advice(FixKind::Option, text, false));
    }

    /// Whether the text goes on behind the end of what the model wrote. The end is a token of its own that the server has to
    /// respect, and some lose it, such as when a smaller model drafts several words at once.
    pub(super) fn goes_on_after_end(&mut self) -> Result<bool, Failure> {
        const CHANGE: &str = "What the model wrote, before the server read it";
        /// More than for other questions, because the model may write these words only sometimes.
        const SAMPLES: u32 = 5;
        let Some(words) = self.lab.mistake.unwanted_words().map(str::to_owned) else { return Ok(false) };
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        if self.engine.cannot_render(&self.chat).is_some() || !self.chat.tools.is_empty() {
            return Ok(false);
        }
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        let mut written = Vec::new();
        for seed in 1..=SAMPLES {
            let writing = self.lab.writing(&self.chat, seed, true);
            let Ok(text) = self.engine.write(&prompt, &writing)? else { return Ok(false) };
            if !is_fine(&text) {
                return Ok(false);
            }
            written.push(text);
        }
        // Exactly the same request, because the model may write another word after another question.
        let varies = std::mem::replace(&mut self.lab.varies, false);
        let answers: Result<Vec<_>, _> =
            (1..=SAMPLES).map(|seed| self.lab.answer(&self.chat, seed)).collect();
        self.lab.varies = varies;
        let is_longer = |answer: &ModelAnswer| written.iter().any(|text| goes_on(answer, text, &words));
        if !answers?.iter().all(is_longer) {
            return Ok(false);
        }
        self.note(CHANGE, (0, SAMPLES));
        self.conclude(
            CauseKind::AnswerChanged,
            "The model ends its answer in the right place, but the server goes on after that. What comes then is not part \
             of the answer."
                .to_owned(),
            advice(
                FixKind::Option,
                "Update the server, or start it without a draft model (speculative decoding), which can hide the end of an \
                 answer. Until then, give the app a word at which the answer stops.",
                false,
            ),
        );
        Ok(true)
    }
}

/// How much of an answer the thoughts take, in per cent of its letters. Nothing if there are none.
pub(super) fn share_of_thoughts(answer: &ModelAnswer) -> Option<usize> {
    let calls = answer.calls.iter().map(|call| call.arguments.len()).sum::<usize>();
    let thoughts = answer.reasoning.len() + answer.text.len() - said(answer).len();
    (thoughts > 0).then(|| thoughts * 100 / (answer.reasoning.len() + answer.text.len() + calls))
}

/// Whether an answer begins with all that the model wrote, and goes on with the wrong words.
fn goes_on(answer: &ModelAnswer, written: &str, words: &str) -> bool {
    let (text, written) = (answer.text.trim(), written.trim());
    let end = written.rfind(['<', '[']).filter(|_| written.ends_with(['>', ']']));
    let written = end.and_then(|end| written.get(..end)).unwrap_or(written).trim_end();
    let more = text.strip_prefix(written).filter(|_| !written.is_empty());
    let only = |text: &str| ModelAnswer { text: text.to_owned(), ..ModelAnswer::default() };
    more.is_some_and(|more| contains(&only(more), words)) && !contains(&only(written), words)
}

/// A text among the arguments of a call that goes on in what the model wrote.
fn cut_value(call: &Call, text: &str) -> Option<CutValue> {
    /// Shorter values can be the start of anything.
    const LEAST: usize = 8;
    let arguments: Value = serde_json::from_str(&call.arguments).ok()?;
    let mut values =
        arguments.as_object()?.iter().filter_map(|(field, value)| Some((field, value.as_str()?)));
    let (_, text) = text.split_once(&call.name)?;
    values.find_map(|(field, value)| {
        let rest = || text.split(value).skip(1);
        // Where the value ends in every place, it is whole.
        let next = rest().next()?.chars().next()?;
        let is_whole = |next: char| "\"'`<>)}]|\\\n".contains(next);
        let is_cut = value.chars().count() >= LEAST
            && !is_whole(next)
            && !rest().any(|rest| rest.starts_with(is_whole));
        is_cut.then(|| CutValue { tool: call.name.clone(), field: field.clone(), next })
    })
}

fn name_of(letter: char) -> String {
    match letter {
        ',' => "a comma".to_owned(),
        ' ' => "a space".to_owned(),
        ':' => "a colon".to_owned(),
        letter => format!("\"{letter}\""),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn call(arguments: &str) -> Call {
        Call { name: "send_sms".to_owned(), arguments: arguments.to_owned() }
    }

    fn answer(text: &str) -> ModelAnswer {
        ModelAnswer { text: text.to_owned(), ..ModelAnswer::default() }
    }

    #[test]
    fn sees_a_value_that_arrived_only_in_part() {
        let text = "[send_sms(phone='+44 1', text='Biscuit is awake, please come at four')]";
        let cut = cut_value(&call("{\"phone\": \"+44 1\", \"text\": \"Biscuit is awake\"}"), text).unwrap();
        assert_eq!((cut.field.as_str(), cut.next), ("text", ','));
        let whole = call("{\"phone\": \"+44 1\", \"text\": \"Biscuit is awake, please come at four\"}");
        assert_eq!(cut_value(&whole, text), None);
        // The same words can stand in the thoughts as well.
        let twice = "send_sms: Biscuit is awake now. send_sms(text=\"Biscuit is awake\")";
        assert_eq!(cut_value(&call("{\"text\": \"Biscuit is awake\"}"), twice), None);
        assert_eq!(cut_value(&call("{\"text\": \"Other words\"}"), text), None);
    }

    #[test]
    fn sees_words_after_the_end_of_an_answer() {
        assert!(goes_on(&answer("plumberassistant\n\n<form>"), "plumber<|eot_id|>", "assistant"));
        assert!(!goes_on(&answer("plumber"), "plumber", "assistant"));
        assert!(!goes_on(&answer("the assistant plumber"), "the assistant", "assistant"));
        assert!(!goes_on(&answer("An assistant"), "A plumber", "assistant"));
        assert!(!goes_on(&answer("An assistant"), "", "assistant"));
    }

    #[test]
    fn knows_how_much_the_thoughts_take() {
        assert_eq!(share_of_thoughts(&answer("Yes.")), None);
        let thinks = ModelAnswer { reasoning: "Hm. Hm.".to_owned(), ..answer("Yes") };
        assert_eq!(share_of_thoughts(&thinks), Some(70));
        assert_eq!(share_of_thoughts(&answer("<think>All that")), Some(100));
    }
}
