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
    cause: None,
    run,
};

const QUESTION: &str = "zq7_question";
const REPLY: &str = "zq7_reply";
const NEXT_QUESTION: &str = "zq7_next";

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.engine.cannot_render() {
        return Ok(Outcome::Skipped(reason));
    }
    let render = |messages: Vec<Value>, add| {
        probes.engine.render(&Chat { messages, add_generation_prompt: Some(add), ..Chat::default() })
    };
    let question = || user(QUESTION);
    let (Ok(with), Ok(without)) = (render(vec![question()], true)?, render(vec![question()], false)?) else {
        return Ok(Outcome::Skipped("the server refused a plain message"));
    };
    if with != without {
        return Ok(Outcome::Passed);
    }

    // Many templates ignore the setting because they always announce the reply, or because the end of the user's
    // message is the announcement. A conversation with a reply shows what the model expects in front of one.
    let reply = json!({"role": "assistant", "content": REPLY});
    let answered = render(vec![question(), reply, user(NEXT_QUESTION)], false)?;
    let unanswered = render(vec![question(), user(NEXT_QUESTION)], false)?;
    let (Ok(answered), Ok(unanswered)) = (answered, unanswered) else {
        return Ok(Outcome::Skipped("the template does not show how a reply begins"));
    };
    let (Some(now), Some(before_reply), Some(before_user)) = (
        with.rsplit_once(QUESTION).map(|(_, end)| end),
        between(&answered, QUESTION, REPLY),
        between(&unanswered, QUESTION, NEXT_QUESTION),
    ) else {
        return Ok(Outcome::Skipped("the template does not show how a reply begins"));
    };
    let Some(missing) = missing_announcement(now, before_reply, before_user) else {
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
        fix: probes.engine.fix(&Remedy::CorrectTemplate),
    }))
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(start)?;
    rest.split_once(end).map(|(found, _)| found)
}

/// What the template writes between a question and an earlier reply, but not after the last question.
///
/// `now` is the text after the last question, `before_reply` the text between a question and its reply, and
/// `before_user` the text between two questions.
fn missing_announcement<'a>(now: &str, before_reply: &'a str, before_user: &str) -> Option<&'a str> {
    let missing = before_reply.strip_prefix(now)?;
    // Everything up to here follows a question whoever speaks next. What comes after it announces the model.
    let shared: usize = before_reply
        .chars()
        .zip(before_user.chars())
        .take_while(|(reply, user)| reply == user)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (!missing.trim().is_empty() && now.len() <= shared).then_some(missing)
}

#[cfg(test)]
mod tests {
    use super::missing_announcement;

    #[test]
    fn announcement_left_out() {
        let missing = missing_announcement(
            "<|im_end|>\n",
            "<|im_end|>\n<|im_start|>assistant\n",
            "<|im_end|>\n<|im_start|>user\n",
        );
        assert_eq!(missing, Some("<|im_start|>assistant\n"));
    }

    #[test]
    fn end_of_the_question_is_the_announcement() {
        assert_eq!(missing_announcement("[/INST]", "[/INST]", "[/INST][INST]"), None);
        assert_eq!(missing_announcement("[/INST]", "[/INST] ", "[/INST][INST]"), None);
    }

    #[test]
    fn announcement_always_present() {
        // Earlier replies carry an extra marker for their content.
        assert_eq!(
            missing_announcement(
                "<|end|><|begin|>assistant",
                "<|end|><|begin|>assistant<|content|>",
                "<|end|><|begin|>user<|content|>",
            ),
            None
        );
        // The last reply starts with a reasoning block that earlier replies do not have.
        assert_eq!(missing_announcement("\n\nAssistant: <think>", "\n\nAssistant: ", "\n\nUser: "), None);
    }
}
