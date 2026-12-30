//! What is missing from a prompt, worked out from its length alone.
//!
//! A program in front of the server can leave out a part of the request. The server then says a smaller number of tokens
//! than the prompt of the whole request has. Requests without one part or another can be counted without the model, and
//! the part whose length is missing is the one that got lost. That takes no time, however long the conversation is.

use serde_json::Value;

use crate::account::Part;
use crate::count::Count;
use crate::engine::Chat;
use crate::http::Failure;
use crate::session::{is_rules, role};

/// Messages and tools, by their positions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Gone {
    pub messages: Vec<usize>,
    pub tools: Vec<usize>,
}

impl Gone {
    pub fn has(&self, part: &Part) -> bool {
        match part.tool {
            Some(tool) => self.tools.contains(&tool),
            None => part.message().is_some_and(|message| self.messages.contains(&message)),
        }
    }

    fn apply(&self, chat: &Chat) -> Chat {
        let kept = |all: &[Value], gone: &[usize]| {
            let kept = all.iter().enumerate().filter(|(index, _)| !gone.contains(index));
            kept.map(|(_, one)| one.clone()).collect()
        };
        Chat {
            messages: kept(&chat.messages, &self.messages),
            tools: kept(&chat.tools, &self.tools),
            ..chat.clone()
        }
    }
}

/// The only part that is as long as what is missing from a prompt that would have `all` tokens. `size` counts prompts
/// without the model. Nothing if there is no such part, or if it could be one of several.
pub(super) fn find(size: &Count, chat: &Chat, all: u64, missing: u64) -> Result<Option<Gone>, Failure> {
    /// Requests that are counted at most.
    const MOST: usize = 60;
    let mut found: Option<Gone> = None;
    for gone in guesses(chat, all, missing).into_iter().take(MOST) {
        if size(&gone.apply(chat))? != all.checked_sub(missing) {
            continue;
        }
        if found.as_ref().is_some_and(|other| *other != gone) {
            return Ok(None);
        }
        found = Some(gone);
    }
    Ok(found)
}

/// Parts that are about as long as what is missing: everything of one kind, or some that stand together.
fn guesses(chat: &Chat, all: u64, missing: u64) -> Vec<Gone> {
    let size = |value: &Value| value.to_string().len() as u64;
    let letters: u64 = chat.messages.iter().chain(&chat.tools).map(size).sum();
    // The same words take more tokens in one language than in another, and a table more than a sentence.
    let tokens = |letters_of: u64| letters_of * all / letters.max(1);
    let is_near = |sum: u64| sum <= missing * 2 + 40 && sum * 2 + 40 >= missing;
    let distance = |sum: u64| sum.abs_diff(missing);
    let last = chat.messages.len().saturating_sub(1);
    let mut guesses: Vec<(u64, Gone)> = Vec::new();
    let kinds: [&dyn Fn(&Value) -> bool; 4] = [
        &is_rules,
        &|message| role(message) == "tool",
        &|message| role(message) == "assistant",
        &|message| message.get("tool_calls").is_some() || role(message) == "tool",
    ];
    for is_kind in kinds {
        let messages = chat.messages.iter().enumerate().filter(|(_, message)| is_kind(message));
        let messages: Vec<usize> = messages.map(|(index, _)| index).collect();
        if !messages.is_empty() {
            guesses.push((0, Gone { messages, tools: Vec::new() }));
        }
    }
    if !chat.tools.is_empty() {
        guesses.push((0, Gone { messages: Vec::new(), tools: (0..chat.tools.len()).collect() }));
    }
    let runs = |values: &[Value], end: usize| -> Vec<(u64, Vec<usize>)> {
        let sizes: Vec<u64> = values.iter().map(|value| tokens(size(value))).collect();
        let mut runs = Vec::new();
        for first in 0..end {
            let mut sum = 0;
            for (index, size) in sizes.iter().enumerate().take(end).skip(first) {
                sum += size;
                if is_near(sum) {
                    runs.push((distance(sum), (first..=index).collect()));
                }
            }
        }
        runs
    };
    let some = runs(&chat.messages, last).into_iter();
    guesses.extend(some.map(|(distance, messages)| (distance, Gone { messages, tools: Vec::new() })));
    let some = runs(&chat.tools, chat.tools.len()).into_iter();
    guesses.extend(some.map(|(distance, tools)| (distance, Gone { messages: Vec::new(), tools })));
    guesses.sort_by_key(|(distance, _)| *distance);
    let mut single: Vec<Gone> = Vec::new();
    for (_, gone) in guesses {
        if !single.contains(&gone) {
            single.push(gone);
        }
    }
    single
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Gone, find};
    use crate::account::Fate;
    use crate::count::{Count, Counter};
    use crate::engine::Chat;

    /// Every message has another length.
    fn chat() -> Chat {
        let text = |index: usize| "word ".repeat(20 + index * index);
        let role = |index| if index % 2 == 0 { "user" } else { "assistant" };
        let messages = (0..12).map(|index| json!({"role": role(index), "content": text(index)})).collect();
        Chat { messages, ..Chat::default() }
    }

    fn words(chat: &Chat) -> u64 {
        let words = |text: String| text.split_whitespace().count() as u64;
        chat.messages.iter().map(|message| words(message.to_string())).sum()
    }

    fn size<'a>() -> Count<'a> {
        Box::new(|chat| Ok(Some(words(chat))))
    }

    /// What arrives if a program drops the messages from the fourth to the seventh.
    fn arrives(chat: &Chat) -> u64 {
        let gone = Gone { messages: vec![3, 4, 5, 6], tools: Vec::new() };
        words(&gone.apply(chat))
    }

    #[test]
    fn finds_the_messages_by_their_length() {
        let chat = chat();
        let (all, got) = (words(&chat), arrives(&chat));
        let gone = find(&size(), &chat, all, all - got).unwrap().unwrap();
        assert_eq!(gone, Gone { messages: vec![3, 4, 5, 6], tools: Vec::new() });
        let count: Count = Box::new(|chat| Ok(Some(arrives(chat))));
        let counter = Counter::with_missing(&chat, count, &|part| gone.has(part), &size()).unwrap().unwrap();
        for (part, fate) in counter.account(&chat).unwrap().unwrap() {
            let is_gone = part.message().is_some_and(|message| (3..7).contains(&message));
            assert_eq!(fate, if is_gone { Fate::Lost } else { Fate::Arrived });
        }
    }

    #[test]
    fn does_not_choose_between_parts_of_the_same_length() {
        let mut chat = chat();
        for message in &mut chat.messages {
            message["content"] = json!("the same words every time");
        }
        let all = words(&chat);
        assert_eq!(find(&size(), &chat, all, words(&chat) / 12).unwrap(), None);
    }

    #[test]
    fn a_length_that_no_part_has_says_nothing() {
        let chat = chat();
        assert_eq!(find(&size(), &chat, words(&chat), 7).unwrap(), None);
    }

    /// Another part can have the same length by chance. Then the prompt gets longer with it.
    #[test]
    fn a_part_that_still_counts_is_not_missing() {
        let chat = chat();
        let gone = Gone { messages: vec![8], tools: Vec::new() };
        let count: Count = Box::new(|chat| Ok(Some(arrives(chat))));
        assert!(Counter::with_missing(&chat, count, &|part| gone.has(part), &size()).unwrap().is_none());
    }
}
