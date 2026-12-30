//! Says how good an explanation is for a person who has to correct the fault.

use culp_core::{CauseKind, Explanation};
use serde_json::Value;

use super::Case;
use super::faults::{At, Group, Kind::*, group_of, is_gateway, is_setting, is_template, spec};
use crate::{Verdict, named};

fn messages_of(request: &Value) -> &[Value] {
    request["messages"].as_array().map_or(&[], Vec::as_slice)
}

fn text_of(message: &Value) -> &str {
    message["content"].as_str().unwrap_or_default()
}

/// Everything that a person reads about the cause, in small letters. The words about the attempts themselves say nothing
/// about what is wrong.
fn shown(explanation: &Explanation) -> String {
    let cause = explanation.cause.as_ref().map(|cause| cause.summary.clone()).unwrap_or_default();
    let fix = explanation.fix.as_ref();
    let command = fix.and_then(|fix| fix.command.clone()).unwrap_or_default();
    let fix = fix.map(|fix| fix.summary.clone()).unwrap_or_default();
    let mut text = format!("{cause}\n{fix}\n{command}").to_lowercase();
    for (from, to) in ATTEMPTS {
        text = text.replace(from, to);
    }
    text
}

/// Phrases that sound like a statement about the fault, but only tell what was tried or leave open what is wrong.
const ATTEMPTS: [(&str, &str); 5] = [
    ("wrong answer", "answer"),
    ("look whether this text is right", "look at this text"),
    ("draws the wrong conclusion", "is misled"),
    ("if it is wrong or out of date", ""),
    ("if it is right but about something else", ""),
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    Right,
    /// The right one, among many others.
    Vague,
    None,
    Other,
}

fn place(case: &Case, explanation: &Explanation, text: &str) -> Place {
    let step = &case.steps[case.asked];
    let messages = messages_of(&step.turn.request);
    let has = |words: &[&str]| words.iter().any(|words| text.contains(words));
    let (words, is_message) = match spec(case.kind()).at {
        At::Message(words) => (words, !step.touched.is_empty()),
        At::Words(words) => (words, false),
    };
    let lengths: Vec<_> = messages.iter().map(|message| text_of(message).lines().count().max(1)).collect();
    let summary = explanation.cause.as_ref().map_or("", |cause| cause.summary.as_str());
    let mut numbers: Vec<_> = named(summary, &lengths).into_iter().map(|(message, _)| message).collect();
    numbers.sort_unstable();
    numbers.dedup();
    if summary.contains("he last message") {
        numbers.push(messages.len());
    }
    if !is_message {
        return match (has(words), numbers.is_empty()) {
            (true, _) => Place::Right,
            (false, true) => Place::None,
            (false, false) => Place::Other,
        };
    }
    // A call belongs to its result.
    let is_near = |number: usize| {
        let is_call =
            |at: usize| messages.get(at - 1).is_some_and(|message| !message["tool_calls"].is_null());
        step.touched.contains(&number)
            || is_call(number) && step.touched.iter().any(|touched| (number..number + 4).contains(touched))
    };
    if !numbers.is_empty() {
        let hits = numbers.iter().filter(|number| is_near(**number)).count();
        return match hits {
            0 => Place::Other,
            _ if numbers.len() > hits + 1 && numbers.len() > step.touched.len() + 1 => Place::Vague,
            _ => Place::Right,
        };
    }
    let is_quoted = explanation.quote.as_ref().is_some_and(|quote| {
        let quote: String = quote.trim().chars().take(30).collect();
        quote.len() > 5 && step.touched.iter().any(|number| text_of(&messages[number - 1]).contains(&quote))
    });
    let is_tool = step.tools.iter().any(|tool| text.contains(tool.as_str()));
    if is_quoted || is_tool || has(words) { Place::Right } else { Place::None }
}

pub fn judge(case: &Case, explanation: &Explanation) -> Verdict {
    let Some(cause) = &explanation.cause else { return Verdict::Open };
    if cause.kind == CauseKind::Chance {
        return Verdict::Chance;
    }
    let Some(kind) = case.world.fault else { return Verdict::Wrong };
    let text = shown(explanation);
    let is_on_the_way = [
        CauseKind::NeverArrived,
        CauseKind::ContextFull,
        CauseKind::OnTheWay,
        CauseKind::Added,
        CauseKind::WrongFormat,
        CauseKind::Ignored,
    ]
    .contains(&cause.kind);
    let is_in_app = [CauseKind::Conversation, CauseKind::Rewritten, CauseKind::Tools].contains(&cause.kind);
    let is_about_model = [CauseKind::Model, CauseKind::OtherModel].contains(&cause.kind);
    let is_side_right = match (group_of(kind), kind) {
        (_, GatewaySmallModel | AsksSmallModel) => is_about_model || cause.kind == CauseKind::Settings,
        (Group::Server, GatewayLimits | GatewayHeats) => is_on_the_way || cause.kind == CauseKind::Settings,
        (Group::Server, _) => is_on_the_way,
        (Group::App, OrphanResult) => is_in_app || cause.kind == CauseKind::Refused,
        (Group::App, _) => is_in_app,
        (Group::Back, StoredAnswer) if cause.kind == CauseKind::Stored => true,
        (Group::Back, _) if is_setting(kind) => cause.kind == CauseKind::Settings,
        (Group::Back, _) => [CauseKind::AnswerChanged, CauseKind::OnTheWay].contains(&cause.kind),
    };
    if !is_side_right {
        return Verdict::Wrong;
    }
    let has = |words: &[&str]| words.iter().any(|words| text.contains(words));
    // Whoever hears that the template is wrong or what stands between knows where to look, and what to replace.
    if is_template(kind) && has(&["template"]) {
        return Verdict::Right;
    }
    if is_gateway(kind) && cause.kind != CauseKind::OnTheWay && has(&["between", "in front of"]) {
        return Verdict::Right;
    }
    if is_gateway(kind) || cause.kind == CauseKind::OnTheWay {
        return Verdict::InPart;
    }
    let is_said = spec(kind).what.iter().any(|words| words.iter().any(|words| text.contains(words)));
    match (place(case, explanation, &text), is_said) {
        (Place::Other, _) | (Place::None, false) => Verdict::Wrong,
        (Place::Right, true) => Verdict::Right,
        _ => Verdict::InPart,
    }
}
