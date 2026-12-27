use std::fmt::Write as _;

use lmcheck_core::{CheckKind, Finding, Level, Report, clean, list_checks};
use serde::Serialize;

use crate::arguments::Format;

pub fn report(report: &Report, format: Format) -> String {
    match format {
        Format::Json => json(report),
        Format::Text => text(report),
    }
}

pub fn check_list(format: Format) -> String {
    match format {
        Format::Json => json(&list_checks().collect::<Vec<_>>()),
        Format::Text => {
            let width = list_checks().map(|check| check.id.len()).max().unwrap_or(0);
            list_checks().fold(String::new(), |mut out, check| {
                let kind = match check.kind {
                    CheckKind::Quick => "quick",
                    CheckKind::Deep => "deep",
                };
                let _ = writeln!(out, "{:width$}  {kind:5}  {}", check.id, check.summary);
                out
            })
        }
    }
}

fn json(value: &impl Serialize) -> String {
    // Only maps with keys that are not strings can fail, and no output type has one.
    serde_json::to_string_pretty(value).unwrap_or_default() + "\n"
}

fn text(report: &Report) -> String {
    let mut out = String::new();
    if let Some(engine) = &report.engine {
        out += &visible(&engine.name);
        if let Some(version) = &engine.version {
            let _ = write!(out, " {}", visible(version));
        }
        if let Some(model) = &report.model {
            let _ = write!(out, ", model {}", visible(model));
        }
        out += "\n\n";
    }
    for finding in &report.findings {
        write_finding(&mut out, finding);
    }
    if let Some(error) = &report.error {
        let _ = writeln!(out, "Could not check the server: {}", visible(&error.message));
        return out;
    }
    let checks = |count: usize| if count == 1 { "1 check".to_owned() } else { format!("{count} checks") };
    if report.findings.is_empty() && report.passed.is_empty() {
        out += "No check could run.\n";
    } else if report.findings.is_empty() {
        let _ = writeln!(out, "No fault found. {} passed.", checks(report.passed.len()));
    } else {
        let _ = writeln!(out, "{} passed.", checks(report.passed.len()));
    }
    if !report.skipped.is_empty() {
        let width = report.skipped.iter().map(|skipped| skipped.id.len()).max().unwrap_or(0);
        out += "Skipped:\n";
        for skipped in &report.skipped {
            let _ = writeln!(out, "  {:width$}  {}", skipped.id, visible(&skipped.reason));
        }
    }
    out
}

fn write_finding(out: &mut String, finding: &Finding) {
    let level = match finding.level {
        Level::Proven => "Fault",
        Level::Likely => "Likely fault",
        Level::Different => "Difference",
    };
    let _ = writeln!(out, "{level}: {} [{}]", visible(&finding.title), finding.id);
    let _ = writeln!(out, "  {}", visible(&finding.detail));
    if let Some(lmcheck_core::Evidence::Text(message)) = finding.evidence.get("server_error") {
        let _ = writeln!(out, "  Server error: {}", visible(message));
    }
    let _ = writeln!(out, "  Fix: {}", visible(&finding.fix.summary));
    if let Some(command) = &finding.fix.command {
        let _ = writeln!(out, "       {}", visible(command));
    }
    out.push('\n');
}

/// Everything that can hold text from the server goes through here before it reaches a terminal.
fn visible(text: &str) -> String {
    clean(text, 1000)
}
