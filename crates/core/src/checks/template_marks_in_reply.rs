use serde_json::json;

use super::probes::{Probes, between, user};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "template-marks-in-reply",
        kind: CheckKind::Deep,
        summary: "The model writes marks of the chat template into its answers, and may not stop",
    },
    causes: &[],
    is_slow: true,
    run,
};

/// Enough for a short answer after some reasoning, and for what a model writes when it should have stopped.
const REPLY_TOKENS: u32 = 200;

/// Both have a short answer, so a model that knows the template stops at once.
const REQUESTS: [&str; 2] = ["Reply with one word: yes.", "Hello!"];

const QUESTION: &str = "zq7_question";
const REPLY: &str = "zq7_reply";
const NEXT_QUESTION: &str = "zq7_next";

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let engine = probes.engine;
    let reply = json!({"role": "assistant", "content": REPLY});
    let chat = Chat { messages: vec![user(QUESTION), reply, user(NEXT_QUESTION)], ..Chat::default() };
    if let Some(reason) = engine.cannot_render(&chat) {
        return Ok(Outcome::Skipped(reason));
    }
    let Ok(prompt) = engine.render(&chat)? else {
        return Ok(Outcome::Skipped("the template does not show how a message ends"));
    };
    let ends = [between(&prompt, QUESTION, REPLY), between(&prompt, REPLY, NEXT_QUESTION)];
    let marks: Vec<&str> = ends.into_iter().flatten().filter_map(first_mark).collect();
    if marks.is_empty() {
        return Ok(Outcome::Skipped("the template does not mark the end of a message"));
    }
    if let Some(reason) = probes.server_busy()? {
        return Ok(Outcome::Skipped(reason));
    }
    for request in REQUESTS {
        let chat = Chat { messages: vec![user(request)], ..Chat::default() };
        let Ok(answer) = engine.ask(&chat, REPLY_TOKENS)? else {
            return Ok(Outcome::Skipped("the server refused a plain message"));
        };
        if let Some(mark) = marks.iter().find(|mark| answer.text.contains(**mark)) {
            return Ok(Outcome::Found(fault(probes, mark, answer.is_cut_off)));
        }
    }
    Ok(Outcome::Passed)
}

fn fault(probes: &Probes, mark: &str, is_cut_off: bool) -> Fault {
    let consequence = if is_cut_off {
        "It did not stop after its answer."
    } else {
        "Answers can contain such text or run on."
    };
    Fault {
        level: Level::Proven,
        title: "The model does not understand its chat template",
        detail: format!(
            "The template ends a message with {mark}, and the model wrote that into its answer as ordinary text. \
             {consequence} The template probably belongs to another model."
        ),
        evidence: vec![("mark", mark.into()), ("tokens_allowed", u64::from(REPLY_TOKENS).into())],
        fix: probes.engine.fix(&Remedy::MatchTemplate),
    }
}

/// The mark that directly follows a message, such as `<|im_end|>` or `[/INST]`. Marks for reasoning do not count,
/// because a server can leave them in the answer of a healthy model.
fn first_mark(after_message: &str) -> Option<&str> {
    let text = after_message.trim_start();
    let close = match text.chars().next()? {
        '<' => '>',
        '[' => ']',
        _ => return None,
    };
    let (inside, _) = text.get(1..)?.split_once(close)?;
    let is_mark = inside.len() >= 2 && !inside.contains(char::is_whitespace) && !inside.contains("think");
    if is_mark { text.get(..inside.len() + 2) } else { None }
}

#[cfg(test)]
mod tests {
    use super::first_mark;

    #[test]
    fn finds_the_end_of_a_message() {
        assert_eq!(first_mark("<|im_end|>\n<|im_start|>assistant\n"), Some("<|im_end|>"));
        assert_eq!(first_mark(" [/INST] "), Some("[/INST]"));
        assert_eq!(first_mark("</s>[INST]"), Some("</s>"));
        assert_eq!(first_mark("<｜Assistant｜>"), Some("<｜Assistant｜>"));
    }

    #[test]
    fn ignores_what_can_be_part_of_an_answer() {
        for text in ["", "\n\nAssistant: ", "\nUSER: <x>", "<think>\n", "</think>", "[ a ]", "<", "[]"] {
            assert_eq!(first_mark(text), None, "{text}");
        }
    }
}
