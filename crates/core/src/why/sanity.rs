//! Whether the model works at all.

use serde_json::json;

use super::Progress;
use super::lab::Lab;
use crate::engine::{Chat, Engine};
use crate::http::Failure;
use crate::recall::{self, ANSWER_TOKENS, LONG, Tasks, cannot_judge, go_on, remembers};

/// Only a model that gets every simple question wrong is called broken. Nothing if the server refuses the questions.
pub(crate) fn knows_simple_things(lab: &Lab) -> Result<Option<bool>, Failure> {
    recall::knows_simple_things(&|chat| {
        (lab.progress)(Progress::Step("asking simple questions"));
        // The settings of the app are left out, because they were looked at before.
        let answer = lab.answer(&for_model(lab, chat.clone()), 1)?;
        Ok(answer.refusal.is_none().then(|| format!("{} {}", answer.reasoning, answer.text)))
    })
}

/// Whether the model can use what it read a while ago. Nothing if that cannot be told.
pub(crate) fn remembers_long_text(lab: &Lab, engine: &dyn Engine) -> Result<Option<bool>, Failure> {
    if cannot_judge(engine).is_some() {
        return Ok(None);
    }
    let ask = |chat: &Chat| {
        (lab.progress)(Progress::Step("asking the model to repeat a list"));
        let mut chat = for_model(lab, chat.clone());
        lab.limit(&mut chat, ANSWER_TOKENS);
        let words = chat.messages.iter().map(|message| message.to_string().split(' ').count()).sum::<usize>();
        let answer = lab.answer(&chat, 1)?;
        // A server with little room may have left out the beginning.
        let is_whole = words < LONG || answer.prompt_tokens.is_none_or(|tokens| tokens >= words as u64);
        Ok((answer.refusal.is_none() && is_whole).then_some(answer.text))
    };
    remembers(&Tasks { ask: &ask, go_on: &|chat, beginning| go_on(engine, chat, beginning) })
}

fn for_model(lab: &Lab, mut chat: Chat) -> Chat {
    chat.extra.extend(lab.model.iter().map(|model| ("model".to_owned(), json!(model))));
    chat
}
