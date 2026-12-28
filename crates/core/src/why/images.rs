//! Images that the app sent and the model never got. Some servers leave them out without a word.

use serde_json::{Value, json};

use super::investigation::{Investigation, advice};
use super::{CauseKind, parts};
use crate::Progress;
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::{Fix, FixKind};
use crate::session::role;

/// Tokens that a new message can take without its image.
const MESSAGE: u64 = 16;
/// How many messages with images are looked at, from the end.
const MOST: usize = 4;

impl Investigation<'_> {
    /// Whether the prompt has the same length without an image. This takes no whole answer.
    pub(super) fn is_image_lost(&mut self) -> Result<bool, Failure> {
        let places = self.chat.messages.iter().enumerate().rev().filter(|(_, message)| has_image(message));
        let places: Vec<usize> = places.map(|(index, _)| index).take(MOST).collect();
        if places.is_empty() {
            return Ok(false);
        }
        self.say(Progress::Step("looking whether the images reach the model"));
        let Some(whole) = self.lab.prompt_tokens(&self.chat)? else { return Ok(false) };
        let mut lost = Vec::new();
        for index in places {
            let Some(rest) = self.lab.prompt_tokens(&without_images(&self.chat, index))? else {
                return Ok(false);
            };
            // Some servers count only what they had not read before, and then this says nothing.
            if rest > 0 && rest == whole {
                lost.push(index);
            }
        }
        let Some(&last) = lost.first() else {
            self.rule_out("The images reached the model: the prompt is shorter without them.");
            return Ok(false);
        };
        if self.arrives_alone(last)? {
            // The conversation is too long, and that is looked at next.
            return Ok(false);
        }
        let name = parts::name_of_message(&self.chat, last);
        let summary =
            format!("The image in {name} never reached the model: the prompt is as long without it.");
        if parts::question(&self.chat).is_some_and(|question| last < question) {
            // This step may be about something else.
            self.result.also.push(summary);
            return Ok(false);
        }
        let fix = self.other_place(last, whole)?;
        self.conclude(CauseKind::NeverArrived, summary, fix);
        Ok(true)
    }

    /// Whether the same image of the user arrives without the rest of the conversation, which was too long then.
    fn arrives_alone(&self, index: usize) -> Result<bool, Failure> {
        let Some(message) = self.chat.messages.get(index).filter(|message| role(message) == "user") else {
            return Ok(false);
        };
        let mut message = message.clone();
        parts::set_text(&mut message, "The image:");
        let alone = Chat { messages: vec![message], tools: Vec::new(), ..self.chat.clone() };
        let (with, without) =
            (self.lab.prompt_tokens(&alone)?, self.lab.prompt_tokens(&without_images(&alone, 0))?);
        Ok(with.zip(without).is_some_and(|(with, without)| with > without))
    }

    /// Some servers leave out only the images in the results of tools.
    fn other_place(&self, index: usize, whole: u64) -> Result<Fix, Failure> {
        if self.chat.messages.get(index).is_some_and(|message| role(message) != "user") {
            let moved = self.lab.prompt_tokens(&with_images_of_user(&self.chat, index))?;
            if moved.is_some_and(|tokens| tokens > whole + MESSAGE) {
                let text =
                    "Send the image in a message of the user, after this one. There the server passes it on.";
                return Ok(advice(FixKind::Request, text, true));
            }
        }
        let text = "Use a model that can see, with everything that belongs to it: llama-server needs the file for --mmproj, and \
                    in Ollama, `ollama show` has to list vision.";
        Ok(advice(FixKind::Model, text, false))
    }
}

/// Takes the images out of a message and returns them, the pieces of its content first.
fn take_images(message: &mut Value) -> (Vec<Value>, Option<Value>) {
    let mut pieces = Vec::new();
    if let Some(Value::Array(content)) = message.get_mut("content") {
        pieces = content.iter().filter(|piece| is_image(piece)).cloned().collect();
        content.retain(|piece| !is_image(piece));
        if content.is_empty() {
            content.push(json!({"type": "text", "text": ""}));
        }
    }
    (pieces, message.as_object_mut().and_then(|message| message.shift_remove("images")))
}

fn has_image(message: &Value) -> bool {
    let pieces = message.get("content").and_then(Value::as_array).into_iter().flatten();
    message.get("images").and_then(Value::as_array).is_some_and(|images| !images.is_empty())
        || pieces.into_iter().any(is_image)
}

/// Apps also send thoughts, sounds and files as pieces of a message.
fn is_image(piece: &Value) -> bool {
    piece.get("type").and_then(Value::as_str).is_some_and(|kind| kind.contains("image"))
}

fn without_images(chat: &Chat, index: usize) -> Chat {
    let mut chat = chat.clone();
    if let Some(message) = chat.messages.get_mut(index) {
        take_images(message);
    }
    chat
}

/// The same images in a new message of the user, after all results that belong to the same step.
fn with_images_of_user(chat: &Chat, index: usize) -> Chat {
    let mut chat = chat.clone();
    let Some(message) = chat.messages.get_mut(index) else { return chat };
    let (pieces, list) = take_images(message);
    let new = match list {
        Some(list) => json!({"role": "user", "content": "The image:", "images": list}),
        None => {
            let content: Vec<_> =
                [json!({"type": "text", "text": "The image:"})].into_iter().chain(pieces).collect();
            json!({"role": "user", "content": content})
        }
    };
    let later = chat.messages.iter().skip(index + 1).take_while(|message| role(message) == "tool").count();
    chat.messages.insert(index + 1 + later, new);
    chat
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{with_images_of_user, without_images};
    use crate::engine::Chat;

    #[test]
    fn moves_an_image_behind_the_results_of_its_step() {
        let image = json!({"type": "image_url", "image_url": {"url": "data:,"}});
        let text = json!({"type": "text", "text": "A page"});
        let messages = vec![
            json!({"role": "tool", "content": [text, image]}),
            json!({"role": "tool", "content": "ok"}),
            json!({"role": "user", "content": "Go on"}),
        ];
        let chat = Chat { messages, ..Chat::default() };
        assert_eq!(without_images(&chat, 0).messages[0], json!({"role": "tool", "content": [text]}));
        let moved = with_images_of_user(&chat, 0).messages;
        assert_eq!(moved[2]["content"][1], image);
        assert_eq!(moved[3], json!({"role": "user", "content": "Go on"}));
    }

    #[test]
    fn knows_the_images_of_ollama() {
        let messages = vec![json!({"role": "tool", "content": "A page", "images": ["AA=="]})];
        let chat = Chat { messages, ..Chat::default() };
        assert_eq!(without_images(&chat, 0).messages, [json!({"role": "tool", "content": "A page"})]);
        assert_eq!(with_images_of_user(&chat, 0).messages[1]["images"], json!(["AA=="]));
    }
}
