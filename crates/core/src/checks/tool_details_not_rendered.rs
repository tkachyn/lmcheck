use super::probes::{Probes, Sample};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::account::{Role, helps, lost, repeat_in_tool_descriptions};
use crate::engine::Chat;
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

const KINDS: [(Role, &str); 6] = [
    (Role::ToolDescription, "descriptions of tools"),
    (Role::FieldName { nested: false }, "names of fields"),
    (Role::FieldName { nested: true }, "names of fields inside other fields"),
    (Role::FieldDescription { nested: false }, "descriptions of fields"),
    (Role::FieldDescription { nested: true }, "descriptions of fields inside other fields"),
    (Role::AllowedValue, "allowed values"),
];

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.tools_unusable()? {
        return Ok(Outcome::Skipped(reason));
    }
    if !probes.shows_tools()? {
        return Ok(Outcome::Skipped("tools not rendered"));
    }
    let own;
    let sample = if probes.options.tools.is_empty() {
        match probes.samples()? {
            Ok(samples) => samples.first(),
            Err(reason) => return Ok(Outcome::Skipped(reason)),
        }
    } else {
        let chat = Chat {
            messages: vec![super::probes::question()],
            tools: probes.options.tools.clone(),
            ..Chat::default()
        };
        own = probes.account(&chat)?.ok().map(|account| Sample { chat, account });
        own.as_ref()
    };
    let Some(sample) = sample else { return Ok(Outcome::Skipped("the server refused the tools")) };
    let is_detail = |role: Role| KINDS.iter().any(|(kind, _)| *kind == role);
    let details = sample.account.iter().filter(|(part, _)| is_detail(part.role)).count();
    let missing = lost(&sample.account, is_detail);
    if missing.is_empty() {
        return Ok(Outcome::Passed);
    }
    let kinds = KINDS.iter().filter(|(kind, _)| !lost(&sample.account, |role| role == *kind).is_empty());
    let kinds = kinds.map(|(_, name)| *name).collect::<Vec<_>>().join(", ");
    let whose = if probes.options.tools.is_empty() { "a sample tool" } else { "the tools of this app" };
    let repeat = |chat: &Chat| repeat_in_tool_descriptions(chat, &missing);
    let tried = helps(&sample.chat, &missing, repeat, &|chat| probes.engine.render(chat))?;
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The model does not see all details of your tools",
        detail: format!(
            "The prompt that the server builds leaves out {} of {} details of {whose}: {kinds}. The model has to guess \
             them.",
            missing.len(),
            details
        ),
        evidence: vec![
            ("details_sent", details.into()),
            ("details_missing", missing.len().into()),
            ("missing", kinds.as_str().into()),
        ],
        fix: Fix::in_request("In the app, repeat these details in the description of the tool.", tried),
    }))
}
