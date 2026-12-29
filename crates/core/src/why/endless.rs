//! Models that do not end their answers. They fill every context and reach every limit, so more room does not help them.

use serde_json::json;

use super::investigation::{Investigation, advice};
use super::{CauseKind, Progress};
use crate::engine::{Chat, Remedy, Writing};
use crate::http::Failure;
use crate::report::{Fix, FixKind};

/// Tokens in which a model that ends its answers has said hello, even if it thinks first.
const MOST: u32 = 512;

/// What a model writes after a short question that culp puts to it in the right form.
enum End {
    /// It stops.
    Good,
    /// It writes the mark that ends an answer, and the server lets it go on.
    Ignored,
    Never,
}

impl Investigation<'_> {
    /// Whether not even the answer to a simple question comes to its end. Then this says why.
    pub(super) fn never_stops(&mut self) -> Result<bool, Failure> {
        const CHANGE: &str = "A short question, with nothing of what your app sent";
        const TIMES: u32 = 2;
        self.say(Progress::Trying(CHANGE));
        let messages = vec![json!({"role": "user", "content": "Say hello."})];
        let mut chat = Chat { messages, tools: Vec::new(), ..Chat::default() };
        chat.extra.extend(self.lab.model.iter().map(|model| ("model".to_owned(), json!(model))));
        self.lab.limit(&mut chat, MOST);
        for seed in 1..=TIMES {
            let answer = self.lab.answer(&chat, seed)?;
            // Some models think for a long time about everything.
            let thinks = !answer.reasoning.is_empty() || answer.text.contains("<think>");
            let is_endless = answer.refusal.is_none() && answer.is_cut_off && !thinks;
            self.say(Progress::Answer { is_wrong: is_endless });
            if !is_endless {
                return Ok(false);
            }
        }
        self.note(CHANGE, (TIMES, TIMES));
        let (summary, fix) = match self.end_of_hello(&chat)? {
            Some(End::Good) => (
                "The model does not stop, not even after a short question, because the server does not write the \
                 conversation in the form that it was trained with. In that form, it stops.",
                self.engine.fix(&Remedy::CorrectTemplate),
            ),
            Some(End::Ignored) => (
                "The model does not stop, not even after a short question. It writes the mark that ends an answer, but \
                 the server ignores the mark and lets it go on.",
                advice(
                    FixKind::Option,
                    "Start the server without an option that ignores the end of an answer, such as --ignore-eos. If it has \
                     none, the file of the model names a wrong mark for the end, so take another file.",
                    false,
                ),
            ),
            Some(End::Never) | None => (
                "The model does not stop, not even after a short question. So neither your request nor the length of the \
                 context is the reason.",
                advice(
                    FixKind::Option,
                    "Start the server without options that change how an answer ends, such as --ignore-eos, and with the \
                     chat template of this model. If that does not help, take another file of the model.",
                    false,
                ),
            ),
        };
        self.conclude(CauseKind::WrongFormat, summary.to_owned(), Fix { needs_restart: true, ..fix });
        Ok(true)
    }

    /// Nothing if the server takes no prompt, or if the right form is not known.
    fn end_of_hello(&self, chat: &Chat) -> Result<Option<End>, Failure> {
        let Some((family, thinks)) = self.family()? else { return Ok(None) };
        let prompt = family.write(chat, thinks);
        let writing = Writing { seed: 1, temperature: 0.7, max_tokens: MOST.into(), is_neutral: true };
        let Ok(text) = self.engine.write(&prompt, &writing)? else { return Ok(None) };
        // The mark can be the last thing that it writes.
        if text.split_once(family.end()).is_some_and(|(_, rest)| !rest.trim().is_empty()) {
            return Ok(Some(End::Ignored));
        }
        let Some(tokens) = self.engine.count(&text)? else { return Ok(None) };
        // The same text can have a few tokens fewer if it is read again.
        Ok(Some(if tokens < u64::from(MOST) * 9 / 10 { End::Good } else { End::Never }))
    }
}
