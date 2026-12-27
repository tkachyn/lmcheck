//! Whether the model works at all.

use serde_json::json;

use super::lab::Lab;
use crate::engine::Chat;
use crate::http::Failure;

/// Every model that can hold a conversation knows these, also the smallest ones.
const QUESTIONS: [(&str, &[&str]); 3] = [
    ("What is the capital of France? Answer with one word.", &["paris"]),
    ("How many legs does a cat have? Answer with one number.", &["4", "four"]),
    ("Repeat this word: banana", &["banana"]),
];

/// Only a model that gets all of them wrong is called broken.
pub(crate) fn knows_simple_things(lab: &Lab) -> Result<bool, Failure> {
    for (question, answers) in QUESTIONS {
        (lab.progress)("asking simple questions");
        // The settings of the app are left out, because they were looked at before.
        let model = lab.model.iter().map(|model| ("model".to_owned(), json!(model)));
        let messages = vec![json!({"role": "user", "content": question})];
        let chat = Chat { messages, extra: model.collect(), ..Chat::default() };
        let answer = lab.answer(&chat, 1)?;
        let said = format!("{} {}", answer.reasoning, answer.text).to_lowercase();
        if answers.iter().any(|word| said.contains(word)) {
            return Ok(true);
        }
    }
    Ok(false)
}
