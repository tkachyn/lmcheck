//! What a chat template puts into a prompt by itself, such as a date or rules for the model.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::engine::Chat;

/// Shorter texts of a request can be part of any sentence.
const LONG_ENOUGH: usize = 8;
/// Fewer words are only marks, such as the name of a role.
const MIN_WORDS: usize = 3;
/// Every definition of a tool has these words, and so has every template that explains to the model what a tool is.
const USUAL: [&str; 6] =
    ["function", "parameters", "properties", "required", "description", "additionalProperties"];

/// Positions of the lines that have nothing from the request in them. `other` is the prompt for the same request with
/// other words, because templates can write a text in another form than the app sent it.
pub(crate) fn lines(prompt: &str, other: &str, chat: &Chat) -> Vec<usize> {
    let stays: BTreeSet<_> = other.lines().collect();
    let mut known = BTreeSet::new();
    chat.messages.iter().chain(&chat.tools).for_each(|value| collect(value, &mut known));
    USUAL.iter().for_each(|word| _ = known.remove(*word));
    let is_own = |line: &str| {
        known.iter().any(|text| {
            text.contains(line) || (text.chars().count() >= LONG_ENOUGH && line.contains(text.as_str()))
        })
    };
    let lines = prompt.lines().enumerate().filter(|(_, line)| stays.contains(line));
    let lines = lines.map(|(index, line)| (index, plain(line)));
    lines
        .filter(|(_, line)| count_words(line) >= MIN_WORDS && !is_own(line))
        .map(|(index, _)| index)
        .collect()
}

/// Leaves out the names and signs of a definition that is written over several lines.
fn count_words(line: &str) -> usize {
    let is_word = |word: &&str| word.chars().any(char::is_alphanumeric) && !word.starts_with(['"', '{', '[']);
    line.split_whitespace().filter(is_word).count()
}

/// Every line of every text, and the names of all fields.
fn collect(value: &Value, known: &mut BTreeSet<String>) {
    let mut add = |text: &str| known.extend(text.lines().map(|line| line.trim().to_owned()));
    match value {
        Value::String(text) => add(text),
        Value::Array(items) => items.iter().for_each(|item| collect(item, known)),
        Value::Object(fields) => {
            fields.keys().for_each(|key| add(key));
            fields.values().for_each(|field| collect(field, known));
        }
        _ => {}
    }
}

/// A line without the marks around it.
fn plain(line: &str) -> &str {
    let mut line = line.trim();
    while let Some((_, rest)) = line.strip_prefix('<').and_then(|rest| rest.split_once('>')) {
        line = rest.trim();
    }
    while let Some((rest, _)) = line.strip_suffix('>').and_then(|rest| rest.rsplit_once('<')) {
        line = rest.trim();
    }
    line
}

/// The prompt without these lines. Marks that stand in them stay.
pub(crate) fn without(prompt: &str, lines: &[usize]) -> String {
    let keep = |(index, line): (usize, &str)| {
        if !lines.contains(&index) {
            return Some(line.to_owned());
        }
        let rest = line.replacen(plain(line), "", 1);
        (!rest.trim().is_empty()).then_some(rest)
    };
    let text: Vec<_> = prompt.split('\n').enumerate().filter_map(keep).collect();
    text.join("\n")
}

/// The texts of these lines.
pub(crate) fn texts<'a>(prompt: &'a str, lines: &[usize]) -> Vec<&'a str> {
    lines.iter().filter_map(|index| prompt.split('\n').nth(*index)).map(plain).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{lines, texts, without};
    use crate::engine::Chat;

    #[test]
    fn a_template_can_speak_of_functions() {
        let chat = Chat {
            messages: vec![json!({"role": "user", "content": "What is the capital of France?"})],
            tools: vec![
                json!({"type": "function", "function": {"name": "search", "description": "Search the web.",
                "parameters": {"type": "object", "required": ["query"], "properties": {"query": {"type": "string"}}}}}),
            ],
            ..Chat::default()
        };
        let told = [
            "Given the following functions, please respond with a JSON for a function call.",
            "Respond in the format {\"name\": function name, \"parameters\": dictionary of argument name and its value}.",
        ];
        let prompt = format!(
            "<|user|>\n{}\n{}\n{{\n  \"type\": \"function\", \"function\": {{ \"parameters\": {{ \"type\": \"object\",\n}}\n\
             {}\nQuestion: What is the capital of France?<|end|>",
            told[0], told[1], chat.tools[0]
        );
        assert_eq!(texts(&prompt, &lines(&prompt, &prompt, &chat)), told);
    }

    #[test]
    fn finds_what_the_template_says_by_itself() {
        let chat = Chat {
            messages: vec![
                json!({"role": "system", "content": "Be kind.\nToday is Monday."}),
                json!({"role": "user", "content": "Go on now please"}),
            ],
            tools: vec![json!({"function": {"name": "read_file", "description": "Reads a file."}})],
            ..Chat::default()
        };
        let prompt = "<|start|>system\nBe kind.\nToday is Monday.\nThe date is 26 Jul 2024<|end|>\n\
                      {\"name\": \"read_file\", \"description\": \"Reads a file.\"}\n<|start|>user\nGo on now please<|end|>\n";
        let added = lines(prompt, prompt, &chat);
        assert_eq!(texts(prompt, &added), ["The date is 26 Jul 2024"]);
        assert_eq!(without(prompt, &added), prompt.replace("The date is 26 Jul 2024", ""));
        assert_eq!(without(prompt, &[]), prompt);
        let other = prompt.replace("The date is 26 Jul 2024", "The date is qzv");
        assert!(lines(prompt, &other, &chat).is_empty());
    }
}
