//! Forms in which models are trained to read a conversation. A server that uses the form of another model still gets
//! answers, only worse ones.

use serde_json::Value;

use crate::engine::{Chat, Engine};
use crate::http::Failure;
use crate::session::{role, text_of};

pub(crate) struct Format {
    pub name: &'static str,
    /// Marks that models with this form know as one token each.
    marks: [&'static str; 2],
    /// Around a message, with the role between the first two.
    turn: [&'static str; 3],
    /// What the model is called.
    model: &'static str,
    has_system: bool,
}

const FORMATS: [Format; 4] = [
    Format {
        name: "ChatML",
        marks: ["<|im_start|>", "<|im_end|>"],
        turn: ["<|im_start|>", "\n", "<|im_end|>\n"],
        model: "assistant",
        has_system: true,
    },
    Format {
        name: "Llama 3",
        marks: ["<|start_header_id|>", "<|eot_id|>"],
        turn: ["<|start_header_id|>", "<|end_header_id|>\n\n", "<|eot_id|>"],
        model: "assistant",
        has_system: true,
    },
    Format {
        name: "Gemma",
        marks: ["<start_of_turn>", "<end_of_turn>"],
        turn: ["<start_of_turn>", "\n", "<end_of_turn>\n"],
        model: "model",
        has_system: false,
    },
    Format {
        name: "Granite",
        marks: ["<|start_of_role|>", "<|end_of_role|>"],
        turn: ["<|start_of_role|>", "<|end_of_role|>", "<|end_of_text|>\n"],
        model: "assistant",
        has_system: true,
    },
];

/// The form that the model knows but the server does not use. Nothing if the server uses it, or if that cannot be told.
pub(crate) fn unused(engine: &dyn Engine, prompt: &str) -> Result<Option<&'static Format>, Failure> {
    let mut found = None;
    for format in &FORMATS {
        if !are_known(engine, &format.marks)? {
            continue;
        }
        // Some models know the marks of several forms, and then any of them can be right.
        if format.marks.iter().all(|mark| prompt.contains(mark)) || found.is_some() {
            return Ok(None);
        }
        found = Some(format);
    }
    // Models that were trained further keep the marks of the first form, although they use another one now.
    if found.is_some() && uses_known_marks(engine, prompt)? {
        return Ok(None);
    }
    Ok(found)
}

/// Whether the prompt has marks around its messages that the model knows.
fn uses_known_marks(engine: &dyn Engine, prompt: &str) -> Result<bool, Failure> {
    const MAX_MARKS: usize = 12;
    // Marks for the start and the end of the whole text say nothing about the messages in it.
    let is_end = |mark: &str| {
        ["begin", "end_of_text", "endoftext", "startoftext"].iter().any(|word| mark.contains(word))
    };
    let mut marks: Vec<&str> = prompt
        .match_indices('<')
        .filter_map(|(start, _)| prompt.get(start..)?.split_inclusive('>').next())
        .filter(|mark| mark.starts_with("<|") || mark.starts_with("<\u{ff5c}") || mark.contains("_of_"))
        .filter(|mark| {
            mark.ends_with('>') && mark.len() <= 40 && !mark.contains(char::is_whitespace) && !is_end(mark)
        })
        .collect();
    marks.sort_unstable();
    marks.dedup();
    for mark in marks.into_iter().take(MAX_MARKS) {
        if are_known(engine, &[mark])? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether each mark is one token. For a model that was not trained with it, it is a few letters like any other text.
pub(crate) fn are_known(engine: &dyn Engine, marks: &[&str]) -> Result<bool, Failure> {
    for mark in marks {
        // Servers can put a mark of their own in front.
        let (one, two) = (engine.count(mark)?, engine.count(&mark.repeat(2))?);
        if one.zip(two).is_none_or(|(one, two)| two != one + 1) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The tools as a part of the instructions, for a prompt that no template writes.
pub(crate) fn tools_in_words(chat: &Chat) -> Option<String> {
    let tools = chat.tools.iter().filter_map(|tool| tool.get("function")).map(Value::to_string);
    let tools = tools.collect::<Vec<_>>().join("\n");
    (!tools.is_empty()).then(|| {
        format!(
            "You can call these tools:\n{tools}\nTo call one, write only {{\"name\": its name, \"arguments\": its \
             arguments}}."
        )
    })
}

impl Format {
    /// The conversation in this form. The tools stand in the system prompt.
    pub fn write(&self, chat: &Chat) -> String {
        let mut rules = Vec::new();
        let mut turns = Vec::new();
        for message in &chat.messages {
            let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
            let calls = calls.filter_map(|call| call.get("function")).map(Value::to_string);
            let text = text_of(message).into_iter().chain(calls).collect::<Vec<_>>().join("\n");
            match role(message) {
                "system" | "developer" => rules.push(text),
                "assistant" => turns.push((self.model, text)),
                "tool" => turns.push(("user", format!("Result of the tool:\n{text}"))),
                _ => turns.push(("user", text)),
            }
        }
        rules.extend(tools_in_words(chat));
        let rules = rules.join("\n\n");
        if self.has_system && !rules.is_empty() {
            turns.insert(0, ("system", rules));
        } else if let Some((_, first)) = turns.first_mut().filter(|_| !rules.is_empty()) {
            *first = format!("{rules}\n\n{first}");
        }
        let [start, middle, end] = self.turn;
        let turns = turns.iter().map(|(role, text)| format!("{start}{role}{middle}{text}{end}"));
        format!("{}{start}{}{middle}", turns.collect::<String>(), self.model)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::FORMATS;
    use crate::engine::Chat;

    #[test]
    fn writes_a_conversation_in_each_form() {
        let chat = Chat {
            messages: vec![
                json!({"role": "system", "content": "Be kind."}),
                json!({"role": "user", "content": "Hi"}),
            ],
            ..Chat::default()
        };
        let texts = FORMATS.map(|format| format.write(&chat));
        assert_eq!(
            texts[0],
            "<|im_start|>system\nBe kind.<|im_end|>\n<|im_start|>user\nHi<|im_end|>\n<|im_start|>assistant\n"
        );
        assert_eq!(texts[2], "<start_of_turn>user\nBe kind.\n\nHi<end_of_turn>\n<start_of_turn>model\n");
        let with_tool = Chat { tools: vec![json!({"function": {"name": "read"}})], ..chat };
        assert!(FORMATS[1].write(&with_tool).contains("{\"name\":\"read\"}"));
    }
}
