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

    /// Whether this is one of the messages beside those that are missing.
    pub fn is_beside(&self, part: &Part) -> bool {
        let is_near = |message: usize| self.messages.iter().any(|gone| gone.abs_diff(message) <= 2);
        !self.has(part) && part.message().is_some_and(is_near)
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

/// The parts that are as long as what is missing from a prompt that would have `all` tokens. `size` counts prompts without
/// the model. Several can have the same length by chance. Nothing if there are too many of them to tell them apart.
pub(super) fn find(
    size: &Count,
    weights: &Weights,
    chat: &Chat,
    all: u64,
    missing: u64,
) -> Result<Vec<Gone>, Failure> {
    /// Each one that is not missing costs time, because the server reads the conversation again.
    const FEW: usize = 3;
    /// Requests that are counted at most.
    const MOST: usize = 60;
    let mut found = Vec::new();
    for gone in guesses(chat, weights, missing).into_iter().take(MOST) {
        if size(&gone.apply(chat))? == all.checked_sub(missing) {
            found.push(gone);
        }
    }
    Ok(if found.len() > FEW { Vec::new() } else { found })
}

/// About how many tokens each message and each tool adds to the prompt.
pub(super) struct Weights {
    messages: Vec<u64>,
    tools: Vec<u64>,
}

impl Weights {
    pub fn of(size: &Count, chat: &Chat, all: u64) -> Result<Self, Failure> {
        let letters = |value: &Value| value.to_string().len() as u64;
        let sum: u64 = chat.messages.iter().chain(&chat.tools).map(letters).sum();
        // The same number of letters is more tokens in a table than in a sentence, so this is only for a part that the
        // template cannot do without.
        let weigh = |gone: &Gone, value: &Value| -> Result<u64, Failure> {
            let weight = size(&gone.apply(chat))?.and_then(|rest| all.checked_sub(rest));
            Ok(weight.unwrap_or_else(|| letters(value) * all / sum.max(1)))
        };
        let messages = chat.messages.iter().enumerate();
        let tools = chat.tools.iter().enumerate();
        Ok(Self {
            messages: messages
                .map(|(index, value)| weigh(&Gone { messages: vec![index], tools: Vec::new() }, value))
                .collect::<Result<_, _>>()?,
            tools: tools
                .map(|(index, value)| weigh(&Gone { messages: Vec::new(), tools: vec![index] }, value))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// What programs leave out of long conversations, if they put something else in its place, so that no part is as long as what
/// is missing. The last part of each guess is not in it, because nobody can tell whether it is gone as well.
pub(super) fn likely(weights: &Weights, chat: &Chat, all: u64, missing: u64) -> Vec<Gone> {
    /// Tokens. Less than that, or only a small part of the conversation, can be anything.
    const FEWEST: u64 = 300;
    const PART: u64 = 8;
    if missing < FEWEST || missing * PART < all {
        return Vec::new();
    }
    let weights = &weights.messages;
    let last = chat.messages.len().saturating_sub(1);
    let kind = |wanted: &dyn Fn(&Value) -> bool| -> Vec<usize> {
        let messages = chat.messages.iter().enumerate().take(last);
        messages.filter(|(_, message)| wanted(message)).map(|(index, _)| index).collect()
    };
    let oldest = kind(&|message| !is_rules(message));
    let results = kind(&|message| role(message) == "tool");
    // From the middle to both sides.
    let middle = chat.messages.len() / 2;
    let mut around = oldest.clone();
    around.sort_by_key(|index| (index.abs_diff(middle), *index));
    let mut guesses: Vec<Gone> = Vec::new();
    for (order, unsure) in [(oldest, 1), (around, 2), (results, 1)] {
        let mut sum = 0;
        let enough = order.iter().position(|index| {
            sum += weights.get(*index).copied().unwrap_or_default();
            sum >= missing
        });
        let Some(count) = enough.and_then(|at| (at + 1).checked_sub(unsure)) else { continue };
        let mut messages: Vec<usize> = order.into_iter().take(count).collect();
        messages.sort_unstable();
        let sum: u64 = messages.iter().filter_map(|index| weights.get(*index)).sum();
        let gone = Gone { messages, tools: Vec::new() };
        if gone.messages.len() > 1 && sum * 2 >= missing && !guesses.contains(&gone) {
            guesses.push(gone);
        }
    }
    guesses
}

/// Parts that are about as long as what is missing: everything of one kind, or some that stand together.
fn guesses(chat: &Chat, weights: &Weights, missing: u64) -> Vec<Gone> {
    let is_near = |sum: u64| sum <= missing * 2 + 40 && sum * 2 + 40 >= missing;
    let distance = |sum: u64| sum.abs_diff(missing);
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
    let runs = |sizes: &[u64]| -> Vec<(u64, Vec<usize>)> {
        let mut runs = Vec::new();
        for first in 0..sizes.len() {
            let mut sum = 0;
            for (index, size) in sizes.iter().enumerate().skip(first) {
                sum += size;
                if is_near(sum) {
                    runs.push((distance(sum), (first..=index).collect()));
                }
            }
        }
        runs
    };
    let some = runs(&weights.messages).into_iter();
    guesses.extend(some.map(|(distance, messages)| (distance, Gone { messages, tools: Vec::new() })));
    let some = runs(&weights.tools).into_iter();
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

    use super::{Gone, Weights, find, likely};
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

    fn found(chat: &Chat, all: u64, missing: u64) -> Vec<Gone> {
        find(&size(), &Weights::of(&size(), chat, all).unwrap(), chat, all, missing).unwrap()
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
        let gone = found(&chat, all, all - got).remove(0);
        assert_eq!(gone, Gone { messages: vec![3, 4, 5, 6], tools: Vec::new() });
        let count: Count = Box::new(|chat| Ok(Some(arrives(chat))));
        let counter =
            Counter::with_missing(&chat, count, &|part| gone.has(part), None, &size()).unwrap().unwrap();
        for (part, fate) in counter.account(&chat).unwrap().unwrap() {
            let is_gone = part.message().is_some_and(|message| (3..7).contains(&message));
            assert_eq!(fate, if is_gone { Fate::Lost } else { Fate::Arrived });
        }
    }

    /// A table has more tokens than a sentence with as many letters.
    #[test]
    fn finds_them_in_a_long_conversation_with_texts_of_all_kinds() {
        let text = |index: usize| {
            let word = if (18..27).contains(&index) { "7 " } else { "incomprehensibilities " };
            word.repeat(10 + index * 13 % 47)
        };
        let messages = (0..60).map(|index| json!({"role": "user", "content": text(index)})).collect();
        let chat = Chat { messages, ..Chat::default() };
        let gone = Gone { messages: (18..27).collect(), tools: Vec::new() };
        let all = words(&chat);
        let missing = all - words(&gone.apply(&chat));
        assert!(found(&chat, all, missing).contains(&gone));
    }

    #[test]
    fn does_not_choose_between_parts_of_the_same_length() {
        let mut chat = chat();
        for message in &mut chat.messages {
            message["content"] = json!("the same words every time");
        }
        let all = words(&chat);
        assert_eq!(found(&chat, all, words(&chat) / 12), []);
    }

    /// A program can also write how much it has left out.
    #[test]
    fn finds_messages_that_something_else_replaces() {
        let text = |index: usize| "word ".repeat(100 + index * 17 % 31);
        let role = |index| ["user", "assistant", "tool"][index % 3];
        let messages = (0..24).map(|index| json!({"role": role(index), "content": text(index)})).collect();
        let chat = Chat { messages, ..Chat::default() };
        let all = words(&chat);
        for gone in [(0..9).collect::<Vec<_>>(), (8..15).collect(), vec![2, 5, 8, 11]] {
            let count = |chat: &Chat| {
                let gone = Gone { messages: gone.clone(), tools: Vec::new() };
                words(&gone.apply(chat)) + 9
            };
            let missing = all - count(&chat);
            assert_eq!(found(&chat, all, missing), [], "{gone:?}");
            let guesses = likely(&Weights::of(&size(), &chat, all).unwrap(), &chat, all, missing);
            let is_lost = |guess: &&Gone| {
                let count: Count = Box::new(|chat| Ok(Some(count(chat))));
                let has = |part: &_| guess.has(part);
                Counter::with_missing(&chat, count, &has, Some(&|_| false), &size()).unwrap().is_some()
            };
            let found = guesses.iter().find(is_lost).unwrap();
            assert!(found.messages.iter().all(|message| gone.contains(message)), "{gone:?} {found:?}");
            assert!(found.messages.len() + 2 >= gone.len(), "{gone:?} {found:?}");
        }
    }

    /// The beginnings of long results are still there.
    #[test]
    fn results_that_are_cut_are_not_gone() {
        let role = |index| ["user", "assistant", "tool"][index % 3];
        let text = |index: usize| "word ".repeat(if index % 3 == 2 { 400 } else { 30 });
        let messages = (0..18).map(|index| json!({"role": role(index), "content": text(index)})).collect();
        let chat = Chat { messages, ..Chat::default() };
        let arrives = |chat: &Chat| {
            let cut = chat.messages.iter().map(|message| {
                let text = message["content"].as_str().unwrap();
                text.split_whitespace().take(100).count() as u64 + 2
            });
            cut.sum::<u64>()
        };
        let all = words(&chat);
        for guess in likely(&Weights::of(&size(), &chat, all).unwrap(), &chat, all, all - arrives(&chat)) {
            let count: Count = Box::new(|chat| Ok(Some(arrives(chat))));
            let has = |part: &_| guess.has(part);
            let counter = Counter::with_missing(&chat, count, &has, Some(&|_| false), &size()).unwrap();
            assert!(counter.is_none(), "{guess:?}");
        }
    }

    #[test]
    fn a_length_that_no_part_has_says_nothing() {
        let chat = chat();
        assert_eq!(found(&chat, words(&chat), 7), []);
    }

    /// Another part can have the same length by chance. Then the prompt gets longer with it.
    #[test]
    fn a_part_that_still_counts_is_not_missing() {
        let chat = chat();
        let gone = Gone { messages: vec![8], tools: Vec::new() };
        let count: Count = Box::new(|chat| Ok(Some(arrives(chat))));
        assert!(
            Counter::with_missing(&chat, count, &|part| gone.has(part), None, &size()).unwrap().is_none()
        );
    }
}
