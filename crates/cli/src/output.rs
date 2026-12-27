//! What the program writes to standard output, except for the report as text.

use lmcheck_core::{CheckInfo, CheckKind, Report, list_checks};
use serde::Serialize;

use crate::page::{PLAIN, Page, STRONG};
use crate::terminal::Terminal;
use crate::topics::{CONTEXT, topic};

pub fn json(report: &Report) -> String {
    pretty(report)
}

pub fn check_list_json() -> String {
    pretty(&list_checks().collect::<Vec<_>>())
}

/// Lists the checks by what they need. Outside of a terminal every check stays on one line, which suits other tools.
pub fn check_list_text(terminal: Terminal) -> String {
    let checks: Vec<_> = list_checks().collect();
    let width = checks.iter().map(|check| check.id.len()).max().unwrap_or(0);
    let mut page = Page::new(if terminal.is_terminal { terminal.width } else { usize::MAX });
    // Next to the ids, only a few words would fit on a line.
    let is_narrow = terminal.width < 65;
    for need in ["Every run", "With --min-context N", "With --deep"] {
        page.gap();
        page.line(&[(STRONG, need)]);
        for check in checks.iter().filter(|check| when(check) == need) {
            let id = format!("  {}", check.id);
            if is_narrow {
                page.line(&[(PLAIN, &id)]);
                page.labelled((PLAIN, ""), 4, &[(PLAIN, check.summary)]);
            } else {
                page.labelled((PLAIN, &id), width + 4, &[(PLAIN, check.summary)]);
            }
        }
    }
    page.finish()
}

fn when(check: &CheckInfo) -> &'static str {
    match check.kind {
        CheckKind::Deep => "With --deep",
        CheckKind::Quick if topic(check.id) == CONTEXT => "With --min-context N",
        CheckKind::Quick => "Every run",
    }
}

pub fn pretty(value: &impl Serialize) -> String {
    // Only maps with keys that are not strings can fail, and no output type has one.
    serde_json::to_string_pretty(value).unwrap_or_default() + "\n"
}
