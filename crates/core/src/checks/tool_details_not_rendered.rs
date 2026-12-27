use serde_json::Value;

use super::probes::{Probes, Sample, UNCLEAR, question};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::account::{Fate, Level as Depth, Part, Role, helps, missing_details, repeat_in_tool_descriptions};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::report::{Fix, Level};

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "tool-details-not-rendered",
        kind: CheckKind::Quick,
        summary: "The prompt contains the tools, but not all of their descriptions, fields and allowed values",
    },
    causes: &["tools-not-rendered"],
    is_slow: false,
    run,
};

const KINDS: [(Role, &str); 8] = [
    (Role::ToolDescription, "descriptions of tools"),
    (Role::FieldName(Depth::Top), "names of fields"),
    (Role::FieldName(Depth::InField), "names of fields inside other fields"),
    (Role::FieldName(Depth::InList), "names of fields inside lists"),
    (Role::FieldDescription(Depth::Top), "descriptions of fields"),
    (Role::FieldDescription(Depth::InField), "descriptions of fields inside other fields"),
    (Role::FieldDescription(Depth::InList), "descriptions of fields inside lists"),
    (Role::AllowedValue, "allowed values"),
];

/// How many of the missing details are named.
const EXAMPLES: usize = 5;

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.tools_unusable()? {
        return Ok(Outcome::Skipped(reason));
    }
    if !probes.shows_tools()? {
        return Ok(Outcome::Skipped("tools not rendered"));
    }
    let is_own = !probes.options.tools.is_empty();
    let own;
    // Samples that lose all tools are found by another check.
    let samples = probes.samples()?.accepted.iter().filter(|sample| !sample.loses_tools());
    let sample = if is_own {
        let tools = probes.options.tools.clone();
        let chat = Chat { messages: vec![question()], tools, ..Chat::default() };
        own = probes.account(&chat)?.ok().map(|account| Sample { chat, account });
        own.as_ref()
    } else {
        samples.max_by_key(|sample| missing_details(&sample.chat, &sample.account).len())
    };
    let Some(Sample { chat, account }) = sample else {
        return Ok(Outcome::Skipped(if is_own {
            "the server refused the tools"
        } else {
            "tools not rendered"
        }));
    };
    let details = account.iter().filter(|(part, _)| part.tool.is_some());
    let missing = missing_details(chat, account);
    if missing.is_empty() {
        let is_unclear = details.clone().any(|(_, fate)| *fate == Fate::Unclear);
        return Ok(if is_unclear { Outcome::Skipped(UNCLEAR) } else { Outcome::Passed });
    }
    let sent = details.count();
    let parts: Vec<&(Part, Fate)> = missing.iter().filter_map(|index| account.get(*index)).collect();
    let kinds = KINDS.iter().filter(|(kind, _)| parts.iter().any(|(part, _)| part.role == *kind));
    let kinds = kinds.map(|(_, name)| *name).collect::<Vec<_>>().join(", ");
    let verb = match parts.iter().filter(|(_, fate)| *fate == Fate::Cut).count() {
        0 => "leaves out",
        cut if cut == parts.len() => "cuts off",
        _ => "leaves out or cuts off",
    };
    let count = format!("{verb} {} of {sent} details", parts.len());
    let detail = if is_own {
        let examples = examples(chat, &parts);
        format!(
            "The prompt that the server builds {count} of the tools of this app: {kinds}. The model has to guess \
             them. Affected: {examples}."
        )
    } else {
        format!(
            "Seen with a sample tool: the prompt that the server builds {count}: {kinds}. The model has to guess them. \
             Tools without such details are not affected."
        )
    };
    let repeat = |chat: &Chat| repeat_in_tool_descriptions(chat, &missing);
    let helped = helps(chat, account, &missing, repeat, &|chat| probes.engine.render(chat))?;
    Ok(Outcome::Found(Fault {
        // The tools of the app may not have such details.
        level: if is_own { Level::Proven } else { Level::Likely },
        title: "The model does not see all details of your tools",
        detail,
        evidence: vec![
            ("details_sent", sent.into()),
            ("details_missing", parts.len().into()),
            ("missing", kinds.as_str().into()),
        ],
        fix: if helped {
            Fix::tried_in_request(
                "In the app, repeat these details in the description of the tool.",
                "If you cannot change the app, use another model.",
            )
        } else {
            probes.engine.fix(&Remedy::CorrectTemplate)
        },
    }))
}

/// Names the first tools and fields that are affected.
fn examples(chat: &Chat, parts: &[&(Part, Fate)]) -> String {
    let mut names: Vec<String> = Vec::new();
    for (part, _) in parts {
        let tool = part.tool.and_then(|index| chat.tools.get(index));
        let tool = tool.and_then(|tool| tool.pointer("/function/name")).and_then(Value::as_str);
        let tool = tool.unwrap_or("a tool without a name");
        let name = if part.field.is_empty() { tool.to_owned() } else { format!("{} of {tool}", part.field) };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let others = names.len().saturating_sub(EXAMPLES);
    names.truncate(EXAMPLES);
    let shown = names.join(", ");
    if others == 0 { shown } else { format!("{shown} and {others} more") }
}
