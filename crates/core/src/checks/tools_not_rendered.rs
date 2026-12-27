use super::probes::{Probes, TOOL_MARKER};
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
