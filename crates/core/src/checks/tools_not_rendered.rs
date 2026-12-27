use super::probes::{Probes, Sample, TOOL_MARKER};
use super::system_prompt_not_rendered::move_system_message;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "tools-not-rendered",
        kind: CheckKind::Quick,
        summary: "The server accepts tools but leaves them out of the prompt",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.tools_unusable()? {
        return Ok(Outcome::Skipped(reason));
    }
    if let Ok(prompt) = probes.marker_tool()?
        && !prompt.contains(TOOL_MARKER)
    {
        return Ok(Outcome::Found(Fault {
            level: Level::Proven,
            title: "The model never sees your tools",
            detail: "The server accepted the tools, but the prompt it builds does not contain them."
                .to_owned(),
            evidence: vec![("tools_sent", 1_u64.into()), ("tools_in_prompt", 0_u64.into())],
            fix: probes.engine.fix(&Remedy::UseToolTemplate),
        }));
    }
    if let Some(fault) = lost_in_a_conversation(probes)? {
        return Ok(Outcome::Found(fault));
    }
    let Some(Ok(prompt)) = probes.app_tools()? else { return Ok(Outcome::Passed) };
    let sent = probes.options.tools.len();
    let missing = probes.options.tools.iter().filter_map(tool_name).filter(|name| is_missing(prompt, name));
    let missing = missing.count();
    if missing == 0 {
        return Ok(Outcome::Passed);
    }
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The model does not see all of your tools",
        detail: format!(
            "The prompt that the server builds does not contain {missing} of the {sent} tools of this app."
        ),
        evidence: vec![("tools_sent", sent.into()), ("tools_in_prompt", (sent - missing).into())],
        fix: probes.engine.fix(&Remedy::CorrectTemplate),
    }))
}

/// Finds out whether the tools disappear from the prompt in a longer request, although a question alone keeps them.
fn lost_in_a_conversation(probes: &Probes) -> Result<Option<Fault>, Failure> {
    let samples = &probes.samples()?.accepted;
    let affected: Vec<&Sample> = samples.iter().filter(|sample| sample.loses_tools()).collect();
    if affected.is_empty() {
        return Ok(None);
    }
    let (title, detail) = if affected.len() == samples.len() {
        (
            "The model does not see your tools if there is a system prompt",
            "The prompt that the server builds contains the tools for a question alone, but not if the request also has \
             a system message.",
        )
    } else if affected.iter().all(|sample| sample.ends_with_tool_result()) {
        (
            "The model loses your tools after a tool call",
            "Right after a tool has answered, the prompt that the server builds no longer contains the tools, so the \
             model cannot call another one.",
        )
    } else {
        (
            "The model sometimes loses your tools",
            "At some points of a normal conversation, the prompt that the server builds does not contain the tools.",
        )
    };
    let moved = move_system_message(probes, &affected, |part| part.tool.is_some())?;
    Ok(Some(Fault {
        level: Level::Proven,
        title,
        detail: detail.to_owned(),
        evidence: vec![
            ("requests_sent", samples.len().into()),
            ("requests_without_tools", affected.len().into()),
        ],
        fix: moved.unwrap_or_else(|| probes.engine.fix(&Remedy::CorrectTemplate)),
    }))
}

/// Names with characters that a template could escape are given the benefit of the doubt.
fn is_missing(prompt: &str, name: &str) -> bool {
    let is_plain = name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte));
    is_plain && !prompt.contains(name)
}

#[cfg(test)]
mod tests {
    use super::is_missing;

    #[test]
    fn judges_only_names_that_are_written_as_they_are() {
        assert!(is_missing("tools: write_file", "read_file"));
        assert!(!is_missing("tools: read_file", "read_file"));
        assert!(!is_missing("tools: a\\u0026b", "a&b"));
    }
}
