//! The report as text for people: the verdict first, then what is wrong and how to fix it, then what was not checked.

use std::net::Ipv4Addr;

use lmcheck_core::{ErrorCode, Evidence, Finding, Fix, FixKind, Level, Report, RunError, clean};

use crate::page::{FAULT, GOOD, LIKELY, NOTE, PLAIN, Page, QUIET, STRONG, Span};
use crate::terminal::Terminal;
use crate::topics::{Place, TOOLS, place, topics};

/// Column where the text next to a label starts.
const INDENT: usize = 10;

/// What the caller asked for, as far as the text depends on it.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    /// Full address of the server.
    pub url: &'a str,
    pub with_own_tools: bool,
}

pub fn report(report: &Report, asked: Asked, terminal: Terminal) -> String {
    let mut page = Page::new(terminal.width);
    let ran = report.passed.len() + found_ids(report).count();
    if let (Some(error), 0) = (&report.error, ran) {
        page.text(&[(STRONG, "Could not check the server.")]);
        page.gap();
        write_error(&mut page, error, asked.url);
        return page.finish();
    }
    write_verdict(&mut page, report, ran);
    page.gap();
    write_setup(&mut page, report, asked.url, terminal);
    page.gap();
    let (notes, faults): (Vec<_>, Vec<_>) =
        report.findings.iter().partition(|finding| finding.level == Level::Different);
    for group in by_fix(&faults).iter().chain(&by_fix(&notes)) {
        write_group(&mut page, group);
        page.gap();
    }
    if let Some(error) = &report.error {
        write_error(&mut page, error, asked.url);
        page.gap();
    }
    write_coverage(&mut page, report, asked);
    page.finish()
}

/// Ids of the checks that found something, including faults that are reported as a consequence of another one.
fn found_ids(report: &Report) -> impl Iterator<Item = &str> {
    report.findings.iter().flat_map(|finding| {
        std::iter::once(finding.id.as_str()).chain(finding.related.iter().map(String::as_str))
    })
}

fn counted(count: usize, noun: &str) -> String {
    if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
}

fn write_verdict(page: &mut Page, report: &Report, ran: usize) {
    if ran == 0 {
        let reason = if model_is_not_loaded(report) { ": the model is not loaded." } else { "." };
        page.text(&[(STRONG, &format!("Nothing was checked{reason}"))]);
        return;
    }
    let count = |level, noun: &str| {
        let count = report.findings.iter().filter(|finding| finding.level == level).count();
        (count > 0).then(|| counted(count, noun))
    };
    let faults = count(Level::Proven, "fault");
    let likely = count(Level::Likely, "likely fault");
    let notes = count(Level::Different, "note").map(|notes| notes + ".");
    let ended_early = report.error.is_some();

    let mut spans: Vec<Span> = Vec::new();
    if ended_early {
        spans.push((STRONG, "The run ended early."));
    }
    match (&faults, &likely) {
        (None, None) => spans.push((if ended_early { STRONG } else { GOOD }, "No fault")),
        (Some(faults), None) => spans.push((FAULT, faults)),
        (None, Some(likely)) => spans.push((LIKELY, likely)),
        (Some(faults), Some(likely)) => spans.extend([(FAULT, &**faults), (STRONG, "and"), (LIKELY, likely)]),
    }
    // Something that could have been checked was not, so this must not sound like a clean bill of health.
    let is_partial = faults.is_none()
        && likely.is_none()
        && report.skipped.iter().any(|skipped| {
            let remedy = remedy(&skipped.reason, report);
            skipped.reason == NEEDS_MIN_CONTEXT
                || remedy.is_some_and(|remedy| remedy != Remedy::None(NOT_REPORTED))
        });
    spans.push(match (ended_early, is_partial) {
        (true, _) => (STRONG, "found before that."),
        (false, true) => (STRONG, "found in what was checked."),
        (false, false) => (STRONG, "found."),
    });
    if let Some(notes) = &notes {
        spans.push((NOTE, notes));
    }
    page.text(&spans);
}

/// Shows where something stops on its way from the app to the model, and what is known about the server.
fn write_setup(page: &mut Page, report: &Report, url: &str, terminal: Terminal) {
    let Some(engine) = &report.engine else { return };
    let name = visible(&engine.name);
    let model = report.model.as_deref().map(visible);
    if !write_route(page, report, &name, model.as_deref().unwrap_or("model"), terminal) {
        let model = model.map(|model| format!(", model {model}")).unwrap_or_default();
        page.text(&[(PLAIN, &(name + &model))]);
    }
    let version = engine.version.as_deref().map(|version| format!(", version {}", visible(version)));
    page.text(&[(PLAIN, &(visible(url) + &version.unwrap_or_default()))]);
    if let Some(context) = &report.context {
        let supported = context.supported_by_model.map(|tokens| format!("; the model supports {tokens}"));
        let each = format!("Each conversation gets {} tokens", context.per_conversation);
        let context = each + &supported.unwrap_or_default() + ".";
        page.text(&[(PLAIN, &context)]);
        if has_context_hint(report) {
            page.text(&[
                (PLAIN, "If the model forgets things, add"),
                (STRONG, &format!("--min-context {USUAL_CONTEXT}")),
                (PLAIN, "(or what your app needs)."),
            ]);
        }
    }
}

/// Enough for most apps. Only an example: the program cannot know what an app needs.
const USUAL_CONTEXT: u64 = 32768;

/// Forgetting is the most common complaint, and "no fault" next to a small context would send people away with it.
fn has_context_hint(report: &Report) -> bool {
    report.context.as_ref().is_some_and(|context| context.per_conversation < USUAL_CONTEXT)
        && report.findings.iter().all(|finding| finding.level == Level::Different)
        && report.skipped.iter().any(|skipped| skipped.reason == NEEDS_MIN_CONTEXT)
}

/// Draws the way from the app to the model, if a fault has a place on it and there is room. A way without a mark
/// would look as if everything worked.
fn write_route(page: &mut Page, report: &Report, engine: &str, model: &str, terminal: Terminal) -> bool {
    const APP: &str = "your app";
    let marks = [mark(report, Place::BeforeServer, terminal), mark(report, Place::BeforeModel, terminal)];
    // Two links of three characters, each with a space on both sides.
    let length = [APP, engine, model].iter().map(|part| part.chars().count()).sum::<usize>() + 10;
    if length > terminal.width || marks.iter().all(Option::is_none) {
        return false;
    }
    let line = if terminal.unicode { "─" } else { "-" };
    let mut spans: Vec<Span> = vec![(PLAIN, APP)];
    for (mark, next) in marks.into_iter().zip([engine, model]) {
        spans.push((PLAIN, " "));
        spans.extend([(QUIET, line), mark.unwrap_or((QUIET, line)), (QUIET, line)]);
        spans.extend([(PLAIN, " "), (PLAIN, next)]);
    }
    page.line(&spans);
    true
}

/// How a link is marked if a fault stops something there.
fn mark(report: &Report, at: Place, terminal: Terminal) -> Option<Span<'static>> {
    let stops = |level| {
        report.findings.iter().any(|finding| finding.level == level && place(&finding.id) == Some(at))
    };
    if stops(Level::Proven) {
        Some((FAULT, if terminal.unicode { "×" } else { "x" }))
    } else if stops(Level::Likely) {
        Some((LIKELY, "?"))
    } else {
        None
    }
}

/// Puts findings with the same fix together, in the place of the first one.
fn by_fix<'a>(findings: &[&'a Finding]) -> Vec<Vec<&'a Finding>> {
    let mut groups: Vec<Vec<&Finding>> = Vec::new();
    for &finding in findings {
        // The same words about an unknown cause do not mean that the cause is the same.
        let is_known = finding.fix.kind != FixKind::Unknown;
        let same = |group: &&mut Vec<&Finding>| group.first().is_some_and(|first| first.fix == finding.fix);
        match groups.iter_mut().find(same).filter(|_| is_known) {
            Some(group) => group.push(finding),
            None => groups.push(vec![finding]),
        }
    }
    groups
}

fn write_group(page: &mut Page, group: &[&Finding]) {
    for finding in group {
        write_finding(page, finding);
        if group.len() > 1 {
            page.gap();
        }
    }
    if let Some(first) = group.first() {
        write_fix(page, &first.fix, first.level, group.len());
    }
}

fn write_finding(page: &mut Page, finding: &Finding) {
    let label = match finding.level {
        Level::Proven => (FAULT, "Fault"),
        Level::Likely => (LIKELY, "Likely"),
        Level::Different => (NOTE, "Note"),
    };
    let id = format!("[{}]", visible(&finding.id));
    page.labelled(label, INDENT, &[(STRONG, &visible(&finding.title)), (QUIET, &id)]);
    page.labelled((PLAIN, ""), INDENT, &[(PLAIN, &visible(&finding.detail))]);
    if let Some(Evidence::Text(message)) = finding.evidence.get("server_error") {
        page.labelled((PLAIN, ""), INDENT, &[(PLAIN, "Server error:"), (PLAIN, &visible(message))]);
    }
}

fn write_fix(page: &mut Page, fix: &Fix, level: Level, faults: usize) {
    let label = match faults {
        // These do not promise that the problem goes away.
        _ if level == Level::Different || fix.kind == FixKind::Unknown => "Advice".to_owned(),
        0 | 1 => "Fix".to_owned(),
        2 => "Fix both".to_owned(),
        _ => format!("Fix all {faults}"),
    };
    page.labelled((PLAIN, &label), INDENT, &[(PLAIN, &visible(&fix.summary))]);
    if let Some(command) = &fix.command {
        let command = visible(command);
        let label = format!("{:INDENT$}", command_label(&command));
        page.line(&[(PLAIN, &label), (STRONG, &command)]);
    }
}

/// Says what to do with the command of a fix: it can be options for the server or a variable, not only a command.
fn command_label(command: &str) -> &'static str {
    let is_variable = command.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    });
    match command {
        _ if command.starts_with('-') => "Options",
        _ if is_variable => "Variable",
        _ => "Use",
    }
}

fn write_error(page: &mut Page, error: &RunError, url: &str) {
    page.labelled((PLAIN, "Reason"), INDENT, &[(PLAIN, &visible(&error.message))]);
    let advice = match error.code {
        ErrorCode::Unauthorized => "Set the environment variable LMCHECK_API_KEY to the key of the server.",
        ErrorCode::Unreachable => match unreachable_advice(url) {
            Some(advice) => advice,
            None => return,
        },
        _ => return,
    };
    page.labelled((PLAIN, "Advice"), INDENT, &[(PLAIN, advice)]);
}

fn unreachable_advice(url: &str) -> Option<&'static str> {
    let is_encrypted = url.starts_with("https:");
    match port(url) {
        None => Some(
            "The address has no port. The usual ones are 9931 for llama-server, 8080 for older versions of it, and 11434 \
             for Ollama. A model is named with --model.",
        ),
        // The reason says what went wrong. The usual ports have no encryption, and on another computer they are a guess.
        Some(_) if is_encrypted || !is_this_computer(url) => None,
        Some("11434") => Some(
            "This is the usual port of Ollama. Start the Ollama app or `ollama serve`, then run this again.",
        ),
        Some(_) => Some(
            "The usual ports are 9931 for llama-server, 8080 for older versions of it, and 11434 for Ollama.",
        ),
    }
}

fn authority(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

pub fn is_this_computer(url: &str) -> bool {
    let host = authority(url);
    let name = host.strip_suffix(&format!(":{}", port(url).unwrap_or_default())).unwrap_or(host);
    // Only whole names count: 127.example.com is somewhere else.
    let is_loopback = |name: &str| name.parse::<Ipv4Addr>().is_ok_and(|address| address.is_loopback());
    ["localhost", "[::1]"].contains(&name) || is_loopback(name)
}

fn port(url: &str) -> Option<&str> {
    // An IPv6 address has colons too, but ends with a bracket.
    authority(url).rsplit_once(':').map(|(_, port)| port).filter(|port| !port.ends_with(']'))
}

const NEEDS_DEEP: &str = "needs --deep";
const NEEDS_MIN_CONTEXT: &str = "needs --min-context";
const NOT_LOADED: &str = "the model is not loaded; needs --deep to load it";
const NOT_REPORTED: &str = "llama-server does not report where the model is";
const ASLEEP: &str = "the server is asleep and checking would load the model";
const ALWAYS_LOADED: &str = "this engine keeps the model loaded";

/// Reasons to skip a check because of the fault that another check found.
const BLOCKED: [(&str, &str); 5] = [
    ("tools disabled", "tools-disabled"),
    ("tools rejected", "tools-rejected"),
    ("tools not rendered", "tools-not-rendered"),
    ("tool history rejected", "tool-history-rejected"),
    ("the server unloads the model after every request", "model-reload"),
];

/// Whether the model is not in memory, and --deep would load it.
fn model_is_not_loaded(report: &Report) -> bool {
    report.skipped.iter().any(|skipped| skipped.reason == NOT_LOADED)
}

/// What to do about a skipped check, in the order it is shown.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Remedy<'a> {
    FixFirst,
    Deep,
    MinContext,
    /// There is none, or this program does not know it.
    None(&'a str),
}

/// Says what the skipped check needs, or nothing if the reader does not have to know about it.
fn remedy<'a>(reason: &'a str, report: &Report) -> Option<Remedy<'a>> {
    let blocking = BLOCKED.iter().find(|(known, _)| *known == reason);
    Some(match reason {
        _ if blocking.is_some_and(|(_, id)| found_ids(report).any(|found| found == *id)) => Remedy::FixFirst,
        // It does not wake the server.
        NEEDS_DEEP if report.skipped.iter().any(|skipped| skipped.reason == ASLEEP) => Remedy::None(ASLEEP),
        NEEDS_DEEP | NOT_LOADED => Remedy::Deep,
        "the model is not loaded" if model_is_not_loaded(report) => Remedy::Deep,
        // The hint next to the context says it.
        NEEDS_MIN_CONTEXT if has_context_hint(report) => return None,
        NEEDS_MIN_CONTEXT => Remedy::MinContext,
        // There is nothing to check, or the report says it in another place.
        ALWAYS_LOADED | "the run ended early" => return None,
        _ if reason.starts_with("reported as ") || reason.starts_with("a consequence of ") => return None,
        _ => Remedy::None(reason),
    })
}

/// Lists by topic what works, what was not checked, and how to check it.
fn write_coverage(page: &mut Page, report: &Report, asked: Asked) {
    let mut rows: Vec<(Remedy, Vec<&str>)> = Vec::new();
    for skipped in &report.skipped {
        let Some(remedy) = remedy(&skipped.reason, report) else { continue };
        match rows.iter_mut().find(|(known, _)| *known == remedy) {
            Some((_, ids)) => ids.push(&skipped.id),
            None => rows.push((remedy, vec![&skipped.id])),
        }
    }
    rows.sort_by(|(one, _), (other, _)| one.cmp(other));

    // A topic counts as passed only if nothing about it is wrong or open.
    let skipped = report.skipped.iter().filter(|skipped| skipped.reason != ALWAYS_LOADED);
    let open = topics(found_ids(report).chain(skipped.map(|skipped| skipped.id.as_str())));
    let mut passed = topics(report.passed.iter().map(String::as_str));
    passed.retain(|topic| !open.contains(topic));
    if !passed.is_empty() {
        page.labelled((PLAIN, "Passed"), INDENT, &[(PLAIN, &visible(&passed.join(", ")))]);
    }

    let loads = model_is_not_loaded(report);
    let mut lines: Vec<(String, Vec<Span>)> = Vec::new();
    for (remedy, ids) in &rows {
        let advice = match remedy {
            Remedy::FixFirst => vec![(PLAIN, "run again after the fix")],
            Remedy::Deep if loads => {
                vec![(PLAIN, "add"), (STRONG, "--deep"), (PLAIN, "(loads and uses the model)")]
            }
            Remedy::Deep => vec![(PLAIN, "add"), (STRONG, "--deep"), (PLAIN, "(uses the model)")],
            Remedy::MinContext => vec![
                (PLAIN, if loads { "also add" } else { "add" }),
                (STRONG, "--min-context N"),
                (PLAIN, "(tokens your app needs)"),
            ],
            Remedy::None(reason) => vec![(PLAIN, *reason)],
        };
        lines.push((topics(ids.iter().copied()).join(", "), advice));
    }
    if passed.contains(&TOOLS) && !asked.with_own_tools {
        // Directly after the rows that also need an option.
        let end = rows.iter().take_while(|(remedy, _)| !matches!(remedy, Remedy::None(_))).count();
        let advice = vec![(PLAIN, "add"), (STRONG, "--tools FILE"), (PLAIN, "with their definitions")];
        lines.insert(end, ("your app's own tools".to_owned(), advice));
    }
    for (index, (topics, advice)) in lines.iter().enumerate() {
        let label = if index == 0 { "Skipped" } else { "" };
        let topics = visible(topics) + ":";
        let advice: Vec<_> = advice.iter().map(|(style, text)| (*style, visible(text))).collect();
        let advice = advice.iter().map(|(style, text)| (*style, text.as_str()));
        let spans: Vec<Span> = std::iter::once((PLAIN, topics.as_str())).chain(advice).collect();
        page.labelled((PLAIN, label), INDENT, &spans);
    }
}

/// Everything that can hold text from the server goes through here before it reaches a terminal.
fn visible(text: &str) -> String {
    clean(text, 1000)
}

#[cfg(test)]
mod tests {
    use insta::assert_snapshot;
    use lmcheck_core::{Report, list_checks};
    use serde_json::{Value, json};

    use super::{Asked, command_label, is_this_computer, port, report, unreachable_advice};
    use crate::terminal::Terminal;

    const WINDOW: Terminal = Terminal { width: 79, unicode: true, is_terminal: true };

    fn finding(id: &str, level: &str, fix: &Value) -> Value {
        json!({
            "id": id, "level": level, "title": format!("Title of {id}"), "detail": "What was observed.",
            "evidence": {}, "fix": fix, "related": [],
        })
    }

    fn fix(kind: &str, command: &str) -> Value {
        json!({"kind": kind, "summary": "What to do.", "command": command, "needs_restart": true})
    }

    /// A report with these findings. Every other check passed, except for those in `skipped`.
    fn build(findings: &[Value], skipped: &[(&str, &str)], error: &Value) -> Report {
        let reported: Vec<&str> = findings.iter().map(|finding| finding["id"].as_str().unwrap()).collect();
        let skipped_ids: Vec<&str> = skipped.iter().map(|(id, _)| *id).collect();
        let passed: Vec<&str> = list_checks()
            .map(|check| check.id)
            .filter(|id| !reported.contains(id) && !skipped_ids.contains(id))
            .collect();
        let skipped: Vec<Value> =
            skipped.iter().map(|(id, reason)| json!({"id": id, "reason": reason})).collect();
        serde_json::from_value(json!({
            "schema": 1, "tool_version": "0.1.0", "engine": {"name": "ollama", "version": "0.40.26"},
            "model": "qwen3:4b", "context": {"per_conversation": 4096, "supported_by_model": null},
            "duration_ms": 1, "findings": findings, "passed": passed, "skipped": skipped, "error": error,
        }))
        .unwrap()
    }

    fn show(shown: &Report, terminal: Terminal) -> String {
        let asked = Asked { url: "http://127.0.0.1:11434", with_own_tools: true };
        anstream::adapter::strip_str(&report(shown, asked, terminal)).to_string()
    }

    #[test]
    fn marks_the_route_where_a_request_stops() {
        let unknown = fix("unknown", "");
        let route = |findings: &[Value], terminal| {
            let text = show(&build(findings, &[], &Value::Null), terminal);
            text.lines().nth(2).unwrap().to_owned()
        };
        let refused = finding("tools-rejected", "proven", &unknown);
        let hidden = finding("tools-not-rendered", "proven", &unknown);
        let likely = finding("no-generation-prompt", "likely", &unknown);
        let elsewhere = finding("context-too-small", "proven", &unknown);
        assert_eq!(route(&[], WINDOW), "ollama, model qwen3:4b");
        assert_eq!(route(std::slice::from_ref(&refused), WINDOW), "your app ─×─ ollama ─── qwen3:4b");
        assert_eq!(route(&[hidden, likely.clone()], WINDOW), "your app ─── ollama ─×─ qwen3:4b");
        assert_eq!(route(std::slice::from_ref(&likely), WINDOW), "your app ─── ollama ─?─ qwen3:4b");
        assert_eq!(route(&[elsewhere], WINDOW), "ollama, model qwen3:4b");
        assert_eq!(route(&[refused, likely], Terminal::NONE), "your app -x- ollama -?- qwen3:4b");
    }

    #[test]
    fn a_model_name_that_does_not_fit_is_written_out() {
        let fault = finding("tools-not-rendered", "proven", &fix("template", "--jinja"));
        let mut long = build(&[fault], &[], &Value::Null);
        long.model = Some("hf.co/someone/a-model-with-a-very-long-name-GGUF:Q4_K_M".to_owned());
        let text = show(&long, Terminal { width: 50, ..WINDOW });
        assert!(text.contains("\nollama, model\nhf.co/someone/"), "{text}");
    }

    #[test]
    fn colours_mark_the_verdict_and_the_labels() {
        let faults = [
            finding("tools-not-rendered", "proven", &fix("template", "--jinja")),
            finding("cpu-offload", "different", &fix("option", "")),
        ];
        let asked = Asked { url: "http://127.0.0.1:11434", with_own_tools: true };
        let text = report(&build(&faults, &[], &Value::Null), asked, WINDOW);
        for (style, expected) in
            [("31", "1 fault"), ("31", "×"), ("31", "Fault"), ("36", "1 note."), ("36", "Note")]
        {
            assert!(
                text.contains(&format!("\u{1b}[1m\u{1b}[{style}m{expected}\u{1b}[0m")),
                "{expected}: {text:?}"
            );
        }
        assert!(text.contains("\u{1b}[1m--jinja\u{1b}[0m"), "{text:?}");
        let healthy = report(&build(&[], &[], &Value::Null), asked, WINDOW);
        assert!(healthy.starts_with("\u{1b}[1m\u{1b}[32mNo fault\u{1b}[0m"), "{healthy:?}");
    }

    #[test]
    fn groups_faults_with_the_same_fix_but_never_an_unknown_cause_or_a_note() {
        let template = fix("template", "--jinja");
        let unknown = fix("unknown", "");
        let mut findings = vec![
            finding("tools-not-rendered", "proven", &template),
            finding("no-generation-prompt", "likely", &fix("option", "NAME=1")),
            finding("tool-results-not-rendered", "proven", &template),
            finding("cpu-offload", "different", &template),
        ];
        let text = show(&build(&findings, &[], &Value::Null), WINDOW);
        assert_eq!(text.matches("Fix both").count(), 1, "{text}");
        assert_eq!(text.matches("--jinja").count(), 2, "{text}");
        assert!(text.contains("\nVariable  NAME=1\n"), "{text}");
        for finding in &mut findings {
            finding["fix"] = unknown.clone();
        }
        let text = show(&build(&findings, &[], &Value::Null), WINDOW);
        assert_eq!(text.matches("\nAdvice    What to do.").count(), 4, "{text}");
    }

    #[test]
    fn early_end_keeps_the_findings_and_never_sounds_healthy() {
        let ended = "the run ended early";
        let skipped: Vec<(&str, &str)> = list_checks().skip(3).map(|check| (check.id, ended)).collect();
        let error = json!({"code": "timeout", "message": "no complete reply within 5000 ms"});
        let fault = finding("tools-not-rendered", "proven", &fix("template", "--jinja"));
        let text = show(&build(&[fault], &skipped, &error), WINDOW);
        assert!(text.starts_with("The run ended early. 1 fault found before that.\n"), "{text}");
        assert!(text.ends_with("\nReason    no complete reply within 5000 ms\n"), "{text}");
        let asked = Asked { url: "http://127.0.0.1:11434", with_own_tools: true };
        let healthy = report(&build(&[], &skipped, &error), asked, WINDOW);
        assert!(!healthy.contains("\u{1b}[32m"), "{healthy:?}");
    }

    #[test]
    fn unknown_checks_and_reasons_are_shown_as_they_are() {
        let skipped = [("new-check", "some \u{1b}[31mnew reason"), ("prompt-reread", "the server is busy")];
        let text = show(&build(&[], &skipped, &Value::Null), WINDOW);
        assert!(text.contains("new-check: some [31mnew reason\n"), "{text}");
        assert!(text.contains("reply speed: the server is busy\n"), "{text}");
    }

    #[test]
    fn narrow_window() {
        let fault =
            finding("tools-not-rendered", "proven", &fix("template", "--jinja --chat-template-file <file>"));
        let skipped = [
            ("tool-results-not-rendered", "a consequence of tools-not-rendered"),
            ("context-split", "needs --min-context"),
            ("context-too-small", "needs --min-context"),
        ];
        let text = show(&build(&[fault], &skipped, &Value::Null), Terminal { width: 40, ..WINDOW });
        assert_snapshot!(text, @"
        1 fault found.

        your app ─── ollama ─×─ qwen3:4b
        http://127.0.0.1:11434, version 0.40.26
        Each conversation gets 4096 tokens.

        Fault     Title of tools-not-rendered
                  [tools-not-rendered]
                  What was observed.
        Fix       What to do.
        Options   --jinja --chat-template-file <file>

        Passed    tool calls, system prompt,
                  messages, start of reply, end
                  of reply, long texts, graphics
                  memory, reply speed
        Skipped   context size: add
                  --min-context N (tokens your
                  app needs)
        ");
    }

    #[test]
    fn labels_a_command_by_its_form() {
        for (command, label) in [
            ("-np 1 -c 8192", "Options"),
            ("OLLAMA_CONTEXT_LENGTH=32768", "Variable"),
            ("PARAMETER num_ctx 8192", "Use"),
            ("{\"num_ctx\": 8192}", "Use"),
            ("a=b", "Use"),
        ] {
            assert_eq!(command_label(command), label, "{command}");
        }
    }

    #[test]
    fn recognises_addresses_of_this_computer_and_ports() {
        for (url, is_local, expected) in [
            ("http://127.0.0.1:8080", true, Some("8080")),
            ("http://localhost", true, None),
            ("http://[::1]", true, None),
            ("http://[::1]:8080/llm", true, Some("8080")),
            ("https://example.com/a:1", false, None),
            ("http://192.168.1.2:80", false, Some("80")),
            ("http://127.example.com:80", false, Some("80")),
            ("http://localhost.example.com", false, None),
        ] {
            assert_eq!((is_this_computer(url), port(url)), (is_local, expected), "{url}");
        }
    }

    #[test]
    fn a_partial_run_does_not_sound_like_a_clean_one() {
        let first = |skipped: &[(&str, &str)]| {
            show(&build(&[], skipped, &Value::Null), WINDOW).lines().next().unwrap().to_owned()
        };
        assert_eq!(first(&[]), "No fault found.");
        assert_eq!(
            first(&[("cpu-offload", "llama-server does not report where the model is")]),
            "No fault found."
        );
        assert_eq!(first(&[("prompt-reread", "needs --deep")]), "No fault found in what was checked.");
        assert_eq!(first(&[("context-split", "needs --min-context")]), "No fault found in what was checked.");
    }

    #[test]
    fn a_model_that_forgets_gets_a_hint_unless_there_is_a_fault() {
        let skipped =
            [("context-split", "needs --min-context"), ("context-too-small", "needs --min-context")];
        let text = show(&build(&[], &skipped, &Value::Null), WINDOW);
        assert!(
            text.contains(
                "\nIf the model forgets things, add --min-context 32768 (or what your app needs).\n"
            ),
            "{text}"
        );
        assert!(!text.contains("Skipped") && !text.contains("context size"), "{text}");
        let mut large = build(&[], &skipped, &Value::Null);
        large.context.as_mut().unwrap().per_conversation = 32768;
        let text = show(&large, WINDOW);
        assert!(text.contains("context size: add --min-context N") && !text.contains("forgets"), "{text}");
        let fault = finding("tools-not-rendered", "proven", &fix("template", "--jinja"));
        let text = show(&build(&[fault], &skipped, &Value::Null), WINDOW);
        assert!(text.contains("context size: add --min-context N") && !text.contains("forgets"), "{text}");
    }

    #[test]
    fn does_not_suggest_an_option_that_would_not_help() {
        let asleep = "the server is asleep and checking would load the model";
        let skipped = [("tools-rejected", asleep), ("prompt-reread", "needs --deep")];
        let text = show(&build(&[], &skipped, &Value::Null), WINDOW);
        assert!(text.starts_with("No fault found in what was checked.\n"), "{text}");
        assert!(
            text.contains("tools, reply speed: the server is asleep") && !text.contains("--deep"),
            "{text}"
        );
    }

    #[test]
    fn advice_for_a_server_that_does_not_answer() {
        for (url, expected) in [
            ("http://127.0.0.1:11434", Some("ollama serve")),
            ("http://localhost:1234", Some("9931 for llama-server")),
            ("http://llama3.2", Some("--model")),
            ("http://192.168.1.2:8080", None),
            ("https://127.0.0.1:8080", None),
        ] {
            let advice = unreachable_advice(url);
            assert_eq!(advice.is_some(), expected.is_some(), "{url}: {advice:?}");
            assert!(advice.unwrap_or_default().contains(expected.unwrap_or_default()), "{url}: {advice:?}");
        }
    }
}
