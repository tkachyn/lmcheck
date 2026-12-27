//! Whether a model can still use what it read a while ago.
//!
//! A server can damage a model without any error, for example by storing what the model has read in too few bits. The
//! model still writes good sentences, but it loses track of longer texts. Repeating a list needs no knowledge and no
//! skill, so every healthy model can do it, also the smallest ones.

use serde_json::json;

use crate::engine::{Chat, Engine, Writing};
use crate::http::Failure;

/// Everyday words, which every model knows.
const WORDS: [&str; 40] = [
    "apple", "river", "stone", "cloud", "garden", "window", "yellow", "doctor", "music", "paper", "silver",
    "market", "winter", "bridge", "candle", "forest", "letter", "orange", "pocket", "rabbit", "school",
    "table", "ticket", "valley", "wagon", "button", "circle", "dinner", "engine", "finger", "guitar",
    "hammer", "island", "jacket", "kitchen", "ladder", "mirror", "needle", "ocean", "pencil",
];
pub(crate) const LONG: usize = 600;
/// Words that the answer starts with, if the model gets a second chance.
const HEAD_START: usize = 30;
/// Only this many words count. The end of the list is close by, and damaged models can still repeat that.
const FAR: usize = 300;
/// Words in a row. Damaged models got at most 9 right, and healthy ones 16 or more in one of the two ways.
const ENOUGH: usize = 12;
/// Room for enough words, and a few before them.
pub(crate) const ANSWER_TOKENS: u32 = 80;
/// The server must have room for the long list, or it leaves out a part itself.
const NEEDED_CONTEXT: u64 = 2048;

/// Smaller models sometimes lose their place in the list although nothing is wrong with them.
const MIN_PARAMETERS: u64 = 400_000_000;

/// Why this model cannot be judged, if that is the case.
pub(crate) fn cannot_judge(engine: &dyn Engine) -> Option<&'static str> {
    if engine.parameters().is_none_or(|count| count < MIN_PARAMETERS) {
        return Some("the model is too small, or the server does not say how large it is");
    }
    let has_room = engine.context().is_ok_and(|context| context.per_slot >= NEEDED_CONTEXT);
    (!has_room).then_some("the context is too small for a long text")
}

/// What the model wrote, or nothing if the server did not take the whole request.
type Answer = Result<Option<String>, Failure>;

/// Two ways to have a list repeated. Very small models do not always do what they are asked, but every one goes on with
/// a list that has already begun.
pub(crate) struct Tasks<'a> {
    pub ask: &'a dyn Fn(&Chat) -> Answer,
    /// Lets the model go on with an answer that starts like this.
    pub go_on: &'a dyn Fn(&Chat, &str) -> Answer,
}

/// Every model that can hold a conversation knows these, also the smallest ones.
const QUESTIONS: [(&str, &[&str]); 3] = [
    ("What is the capital of France? Answer with one word.", &["paris"]),
    ("How many legs does a cat have? Answer with one number.", &["4", "four"]),
    ("Repeat this word: banana", &["banana"]),
];

/// Only a model that gets all of them wrong knows nothing.
pub(crate) fn knows_simple_things(ask: &dyn Fn(&Chat) -> Answer) -> Result<bool, Failure> {
    for (question, answers) in QUESTIONS {
        // A server that refuses the question says nothing about the model.
        let Some(answer) = ask(&chat(question))? else { return Ok(true) };
        let answer = answer.to_lowercase();
        if answers.iter().any(|word| answer.contains(word)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the model can use what it read a while ago. Nothing if the server does not take the request, or if the model
/// knows nothing at all.
pub(crate) fn remembers(tasks: &Tasks) -> Result<Option<bool>, Failure> {
    // The second list is for the case that something about the first one was unlucky.
    for start in [1, 2] {
        let words = list(start);
        let chat = request(&words);
        let Some(answer) = (tasks.ask)(&chat)? else { return Ok(None) };
        if repeats(&answer, words.get(..FAR).unwrap_or_default()) {
            return Ok(Some(true));
        }
        let (beginning, rest) = words.split_at(HEAD_START);
        // Without a space at the end, which models take for a word of its own.
        let Some(answer) = (tasks.go_on)(&chat, &beginning.join(" "))? else { return Ok(None) };
        if repeats(&answer, rest.get(..FAR).unwrap_or_default()) {
            return Ok(Some(true));
        }
    }
    Ok(knows_simple_things(tasks.ask)?.then_some(false))
}

/// Lets the model go on with an answer. Nothing if the server cannot do that.
pub(crate) fn go_on(engine: &dyn Engine, chat: &Chat, beginning: &str) -> Answer {
    let Ok(prompt) = engine.render(chat)? else { return Ok(None) };
    let settings = Writing { seed: 1, temperature: 0.0, max_tokens: ANSWER_TOKENS.into() };
    Ok(engine.write(&(prompt + beginning), &settings)?.ok())
}

fn request(words: &[&str]) -> Chat {
    let text = format!(
        "{}\n\nWrite this list of words again, from the beginning, word for word and nothing else.",
        words.join(" ")
    );
    chat(&text)
}

fn chat(text: &str) -> Chat {
    // Otherwise a model that reasons would spend all its tokens on that. Servers that do not know this ignore it.
    let extra =
        [("chat_template_kwargs".to_owned(), json!({"enable_thinking": false}))].into_iter().collect();
    Chat { messages: vec![json!({"role": "user", "content": text})], extra, ..Chat::default() }
}

/// Words in an order without a pattern, which is the same every time.
fn list(start: u64) -> Vec<&'static str> {
    let mut state = start;
    let mut words: Vec<&'static str> = Vec::with_capacity(LONG);
    while words.len() < LONG {
        // A small generator of pseudo-random numbers (xorshift).
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let index = usize::try_from(state % WORDS.len() as u64).unwrap_or_default();
        if let Some(word) = WORDS.get(index).filter(|word| words.last() != Some(*word)) {
            words.push(word);
        }
    }
    words
}

/// Whether enough words of the list are in the text, one directly after the other.
fn repeats(text: &str, words: &[&str]) -> bool {
    let text = text.to_lowercase();
    let written: Vec<&str> =
        text.split(|letter: char| !letter.is_alphabetic()).filter(|word| !word.is_empty()).collect();
    written.windows(ENOUGH).any(|run| words.windows(ENOUGH).any(|other| run == other))
}

#[cfg(test)]
mod tests {
    use super::{HEAD_START, LONG, Tasks, list, remembers, repeats};
    use crate::engine::Chat;

    fn words_of(chat: &Chat) -> Vec<&str> {
        chat.messages[0]["content"].as_str().unwrap().split("\n\n").next().unwrap().split(' ').collect()
    }

    /// Repeats 20 words of the list.
    fn copy(chat: &Chat, from: usize) -> String {
        words_of(chat)[from..from + 20].join(", ")
    }

    fn is_list(chat: &Chat) -> bool {
        words_of(chat).len() == LONG
    }

    fn judge(ask: &dyn Fn(&Chat) -> String, go_on: &dyn Fn(&Chat) -> String) -> Option<bool> {
        remembers(&Tasks { ask: &|chat| Ok(Some(ask(chat))), go_on: &|chat, _| Ok(Some(go_on(chat))) })
            .unwrap()
    }

    #[test]
    fn tells_a_damaged_model_from_one_that_does_something_else() {
        assert_eq!(judge(&|chat| copy(chat, 0), &|_| panic!("not needed")), Some(true));
        // Prefers to talk about a list, but goes on with one that has begun.
        assert_eq!(judge(&|_| "Nice list!".to_owned(), &|chat| copy(chat, HEAD_START)), Some(true));
        let nonsense = |_: &Chat| "window ".repeat(40);
        let damaged = |chat: &Chat| if is_list(chat) { nonsense(chat) } else { "Paris.".to_owned() };
        assert_eq!(judge(&damaged, &nonsense), Some(false));
        assert_eq!(judge(&nonsense, &nonsense), None);
    }

    #[test]
    fn says_nothing_if_the_server_does_not_take_the_request() {
        let refuses = Tasks { ask: &|_| Ok(None), go_on: &|_, _| Ok(None) };
        assert_eq!(remembers(&refuses).unwrap(), None);
        let cannot_go_on = Tasks { ask: &|_| Ok(Some("Paris".to_owned())), go_on: &|_, _| Ok(None) };
        assert_eq!(remembers(&cannot_go_on).unwrap(), None);
    }

    #[test]
    fn words_from_the_end_of_the_list_prove_nothing() {
        let near = |chat: &Chat| if is_list(chat) { copy(chat, 500) } else { "Paris.".to_owned() };
        assert_eq!(judge(&near, &near), Some(false));
    }

    #[test]
    fn lists_have_no_pattern_and_never_change() {
        let words = list(1);
        assert_eq!(words.len(), LONG);
        assert!(words.windows(2).all(|pair| pair[0] != pair[1]));
        assert_eq!(words, list(1));
        assert!(!repeats(&list(3).join(" "), &words));
        assert!(repeats(&words.join("\n").to_uppercase(), &words));
    }
}
