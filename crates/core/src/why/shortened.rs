//! Prompts that a server shortens after it has built them.
//!
//! Ollama leaves out the oldest messages if a conversation is too long. If the rest is still too long, it cuts off the
//! beginning of the finished prompt, which holds the system prompt and the tools. The prompt that it shows is the one
//! before this second step, so only the number of tokens tells what was left of it.

use crate::engine::{Chat, Engine, Overflow};
use crate::http::Failure;

/// Hardly any text has more letters for one token, so a longer prompt has probably been cut.
const MANY_LETTERS: u64 = 5;
/// Letters of a sample that surely fit into as many tokens as the model got.
const SAMPLE_LETTERS: u64 = 2;

pub(crate) struct Shortened {
    /// Letters for one token, measured at the end of the prompt.
    letters: f64,
    /// Tokens that the model got.
    pub got: u64,
    /// About how many tokens the whole prompt has.
    pub all: u64,
    pub context: u64,
}

impl Shortened {
    /// Nothing if the model got the whole prompt. `got` is the number of tokens that the server reports for the request.
    pub fn find(engine: &dyn Engine, chat: &Chat, got: u64) -> Result<Option<Self>, Failure> {
        let context = match engine.context() {
            Ok(context) if context.overflow == Overflow::DropsOldest => {
                chat.own_context().unwrap_or(context.per_slot)
            }
            _ => return Ok(None),
        };
        let Ok(prompt) = engine.render(chat)? else { return Ok(None) };
        if got == 0 || prompt.len() as u64 <= got * MANY_LETTERS {
            return Ok(None);
        }
        let sample = last(&prompt, got * SAMPLE_LETTERS);
        let Some(count) = engine.count(sample)?.filter(|count| *count > 0) else { return Ok(None) };
        let letters = approximate(sample.len() as u64) / approximate(count);
        let all = whole(approximate(prompt.len() as u64) / letters);
        Ok((all > context).then_some(Self { letters, got, all, context }))
    }

    /// What the model gets of a prompt.
    pub fn apply(&self, chat: &Chat, prompt: String) -> String {
        let context = chat.own_context().unwrap_or(self.context);
        if approximate(prompt.len() as u64) / self.letters <= approximate(context) {
            return prompt;
        }
        // The server keeps the same share of every context.
        let kept = approximate(self.got) * approximate(context) / approximate(self.context);
        last(&prompt, whole(kept * self.letters)).to_owned()
    }
}

fn last(text: &str, letters: u64) -> &str {
    let start = text.len().saturating_sub(usize::try_from(letters).unwrap_or(usize::MAX));
    let start = (start..=text.len()).find(|start| text.is_char_boundary(*start)).unwrap_or(0);
    text.get(start..).unwrap_or(text)
}

#[allow(clippy::cast_precision_loss)]
fn approximate(number: u64) -> f64 {
    number as f64
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole(number: f64) -> u64 {
    number.max(0.0) as u64
}
