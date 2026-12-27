use std::fmt::Write as _;

use lmcheck_core::{CheckKind, Finding, Level, Report, clean, list_checks};
use serde::Serialize;

use crate::arguments::Format;

const LINE_WIDTH: usize = 100;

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
        out.push('\n');
        if let Some(context) = &report.context {
            let _ = write!(out, "Each conversation gets {} tokens", context.per_conversation);
            if let Some(supported) = context.supported_by_model {
                let _ = write!(out, "; the model supports {supported}");
            }
            out += ".\n";
        }
        out.push('\n');
    }
    for finding in &report.findings {
        write_finding(&mut out, finding);
    }
    let checks = |count: usize| if count == 1 { "1 check".to_owned() } else { format!("{count} checks") };
    if let Some(error) = &report.error {
        let message = visible(&error.message);
        if report.findings.is_empty() && report.passed.is_empty() {
            let _ = writeln!(out, "Could not check the server: {message}");
        } else {
            let passed = checks(report.passed.len());
            let _ = writeln!(out, "The run ended early: {message}\n{passed} passed until then.");
        }
        return out;
    }
    let has_fault = report.findings.iter().any(|finding| finding.level != Level::Different);
    if report.findings.is_empty() && report.passed.is_empty() {
        out += "No check could run.\n";
    } else if !has_fault {
        let _ = writeln!(out, "No fault found. {} passed.", checks(report.passed.len()));
    } else {
        let _ = writeln!(out, "{} passed.", checks(report.passed.len()));
    }
    if !report.skipped.is_empty() {
        out += "Skipped:\n";
        let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
        for skipped in &report.skipped {
            match groups.iter_mut().find(|(reason, _)| *reason == skipped.reason) {
                Some((_, ids)) => ids.push(&skipped.id),
                None => groups.push((&skipped.reason, vec![&skipped.id])),
            }
        }
        for (reason, ids) in groups {
            write_paragraph(&mut out, &format!("{}: ", visible(reason)), &ids.join(", "));
        }
    }
    out
}

fn write_finding(out: &mut String, finding: &Finding) {
    let level = match finding.level {
        Level::Proven => "Fault",
        Level::Likely => "Likely fault",
        Level::Different => "Note",
    };
    let _ = writeln!(out, "{level}: {} [{}]", visible(&finding.title), finding.id);
    write_paragraph(out, "", &finding.detail);
    if let Some(lmcheck_core::Evidence::Text(message)) = finding.evidence.get("server_error") {
        write_paragraph(out, "Server error: ", message);
    }
    write_paragraph(out, "Fix: ", &finding.fix.summary);
    if let Some(command) = &finding.fix.command {
        let _ = writeln!(out, "       {}", visible(command));
    }
    out.push('\n');
}

/// Writes a text below its finding. Lines break between words, and continue below the start of the text.
fn write_paragraph(out: &mut String, label: &str, text: &str) {
    let indent = 2 + label.len();
    let mut column = indent;
    let _ = write!(out, "  {label}");
    for (index, word) in visible(text).split_whitespace().enumerate() {
        let length = word.chars().count();
        if index > 0 && column + 1 + length > LINE_WIDTH {
            let _ = write!(out, "\n{:indent$}", "");
            column = indent;
        } else if index > 0 {
            out.push(' ');
            column += 1;
        }
        out.push_str(word);
        column += length;
    }
    out.push('\n');
}

/// Everything that can hold text from the server goes through here before it reaches a terminal.
fn visible(text: &str) -> String {
    clean(text, 1000)
}
