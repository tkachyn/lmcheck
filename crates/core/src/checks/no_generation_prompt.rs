use serde_json::{Value, json};

use super::probes::{Probes, user};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "no-generation-prompt",
        kind: CheckKind::Quick,
        summary: "The prompt never tells the model that it is its turn",
    },
    causes: &[],
    run,
};

const QUESTION: &str = "zq7_question";
const REPLY: &str = "zq7_reply";
const NEXT_QUESTION: &str = "zq7_next";

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let engine = probes.engine;
    let chat = |messages: Vec<Value>, add| Chat { messages, add_generation_prompt: add, ..Chat::default() };
    let question = || user(QUESTION);
    if let Some(reason) = engine.cannot_render(&chat(vec![question()], None)) {
        return Ok(Outcome::Skipped(reason));
    }
    let Ok(prompt) = engine.render(&chat(vec![question()], Some(true)))? else {
        return Ok(Outcome::Skipped("the server refused a plain message"));
    };
    if engine.has_optional_generation_prompt()
        && engine.render(&chat(vec![question()], Some(false)))?.is_ok_and(|without| without != prompt)
    {
        return Ok(Outcome::Passed);
    }

    // Many templates ignore the setting because they always announce the reply, or because the end of the user's
    // message is the announcement. A conversation with a reply shows what the model expects in front of one.
    let reply = json!({"role": "assistant", "content": REPLY});
    let answered = engine.render(&chat(vec![question(), reply, user(NEXT_QUESTION)], Some(false)))?;
    let unanswered = engine.render(&chat(vec![question(), user(NEXT_QUESTION)], Some(false)))?;
    let (Ok(answered), Ok(unanswered)) = (answered, unanswered) else {
        return Ok(Outcome::Skipped("the template does not show how a reply begins"));
    };
    let (Some(now), Some(before_reply), Some(after_reply), Some(before_user)) = (
        prompt.rsplit_once(QUESTION).map(|(_, end)| end),
        between(&answered, QUESTION, REPLY),
        between(&answered, REPLY, NEXT_QUESTION),
        between(&unanswered, QUESTION, NEXT_QUESTION),
    ) else {
        return Ok(Outcome::Skipped("the template does not show how a reply begins"));
    };
    let Some(missing) = missing_announcement(now, before_reply, [before_user, after_reply]) else {
        return Ok(Outcome::Passed);
    };
    Ok(Outcome::Found(Fault {
        level: Level::Likely,
        title: "The prompt does not tell the model that it is its turn",
        detail: "The chat template marks the start of earlier replies, but not of the one the model has to write. The \
                 model may continue the user's message instead of answering it. A few models are trained to write the \
                 marker themselves."
            .to_owned(),
        evidence: vec![("missing_marker", missing.into())],
        fix: engine.fix(&Remedy::CorrectTemplate),
    }))
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(start)?;
    rest.split_once(end).map(|(found, _)| found)
}

/// What the template writes between a question and an earlier reply, but not after the last question.
///
/// `now` is the text after the last question, and `before_reply` the text between a question and its reply. Both texts
/// in `before_question` lead to a question: the first from another question, which some engines merge into one
/// message, and the second from a reply.
fn missing_announcement<'a>(now: &str, before_reply: &'a str, before_question: [&str; 2]) -> Option<&'a str> {
    let missing = before_reply.strip_prefix(now)?;
    // Everything up to here follows a message whoever speaks next. What comes after it announces the model.
    let shared = before_question.iter().map(|text| shared_start(before_reply, text)).max().unwrap_or(0);
    (!missing.trim().is_empty() && now.len() <= shared).then_some(missing)
}

/// The length of the start that two texts have in common, in bytes.
fn shared_start(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum()
}

#[cfg(test)]
mod tests {
    use super::missing_announcement;

    #[test]
    fn announcement_left_out() {
        let now = "<|im_end|>\n";
        let before_reply = "<|im_end|>\n<|im_start|>assistant\n";
        let before_question = "<|im_end|>\n<|im_start|>user\n";
        let missing = Some("<|im_start|>assistant\n");
        assert_eq!(missing_announcement(now, before_reply, [before_question; 2]), missing);
        assert_eq!(missing_announcement(now, before_reply, ["\n\n", before_question]), missing);
    }

    #[test]
    fn end_of_the_question_is_the_announcement() {
        let before_question = ["[/INST][INST]", "</s>[INST]"];
        assert_eq!(missing_announcement("[/INST]", "[/INST]", before_question), None);
        assert_eq!(missing_announcement("[/INST]", "[/INST] ", before_question), None);
    }

    #[test]
    fn announcement_always_present() {
        // Earlier replies carry an extra marker for their content.
        let now = "<|end|><|begin|>assistant";
        let before_reply = "<|end|><|begin|>assistant<|content|>";
        let before_question = "<|end|><|begin|>user<|content|>";
        assert_eq!(missing_announcement(now, before_reply, [before_question; 2]), None);
        // The last reply starts with a reasoning block that earlier replies do not have.
        let now = "\n\nAssistant: <think>";
        assert_eq!(missing_announcement(now, "\n\nAssistant: ", ["\n\nUser: "; 2]), None);
    }
}
