//! `lmcheck why`: explains one answer of a recorded session.

use std::io::{IsTerminal, Write, stderr};
use std::path::{Path, PathBuf};

use lmcheck_core::{Explanation, InvalidOption, Session, Trial, clean, explain};

use crate::arguments::{Format, WhyArguments};
use crate::output;
use crate::page::{FAULT, GOOD, PLAIN, Page, QUIET, STRONG};
use crate::record::last_session;
use crate::terminal::Terminal;

const INDENT: usize = 7;

pub fn run(arguments: &WhyArguments, terminal: Terminal) -> Result<(String, bool), InvalidOption> {
    let is_named = arguments.session.is_some();
    let path = arguments.session.clone().map_or_else(last_session, Ok)?;
    let session = read(&path, is_named)?;
    let options = arguments.options(session.server.as_deref())?;
    if let Some(turn) = arguments.turn.filter(|turn| *turn > session.turns.len()) {
        let count = session.turns.len();
        return Err(InvalidOption::new(format!("there is no answer {turn}; the session has {count}")));
    }
    let format = arguments.format.unwrap_or(if terminal.is_terminal { Format::Text } else { Format::Json });
    let shows_progress = stderr().is_terminal() && terminal.is_terminal;
    let progress = |step: &str| {
        if shows_progress {
            let _ = write!(stderr(), "\r\x1b[K{}", clean(step, terminal.width));
            let _ = stderr().flush();
        }
    };
    let explanation = explain(&options, &session, &arguments.question(), &progress);
    if shows_progress {
        let _ = write!(stderr(), "\r\x1b[K");
    }
    let text = match format {
        Format::Json => output::pretty(&explanation),
        Format::Text => {
            let template = explanation.corrected_template.as_deref().map(write_template).transpose()?;
            text(&explanation, template.as_deref(), terminal)
        }
    };
    Ok((text, explanation.error.is_none()))
}

fn read(path: &Path, is_named: bool) -> Result<Session, InvalidOption> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        if !is_named && error.kind() == std::io::ErrorKind::NotFound {
            InvalidOption::new(
                "nothing has been recorded yet\n\n  lmcheck record 9931    then use your app with the address it shows",
            )
        } else {
            InvalidOption::new(format!("cannot read {}: {error}", path.display()))
        }
    })?;
    let session =
        Session::parse(&text).map_err(|error| InvalidOption::new(format!("{} {error}", path.display())))?;
    if session.turns.is_empty() {
        return Err(InvalidOption::new(
            "the recorded session is empty: no chat request came through the address that lmcheck record showed",
        ));
    }
    Ok(session)
}

/// Keeps the corrected template next to the last session. Returns its path.
fn write_template(template: &str) -> Result<PathBuf, InvalidOption> {
    let path = last_session()?.with_file_name("corrected-template.jinja");
    let failed =
        |error: std::io::Error| InvalidOption::new(format!("cannot write to {}: {error}", path.display()));
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    std::fs::write(&path, template).map_err(failed)?;
    Ok(path)
}

/// `template` is where the corrected template was written.
pub fn text(explanation: &Explanation, template: Option<&Path>, terminal: Terminal) -> String {
    let mut page = Page::new(terminal.width);
    write_verdict(&mut page, explanation);
    page.gap();
    if let Some(cause) = &explanation.cause {
        page.labelled((STRONG, "Why"), INDENT, &[(PLAIN, &clean(&cause.summary, 600))]);
        if let Some(quote) = &explanation.quote {
            page.labelled((PLAIN, ""), INDENT, &[(QUIET, &format!("\"{}\"", clean(quote, 200)))]);
        }
        page.gap();
    } else if explanation.error.is_none() && explanation.mistake.is_some() {
        let text = "No single change made a clear difference. More attempts can show smaller ones: --runs 20";
        page.labelled((STRONG, "Why"), INDENT, &[(PLAIN, text)]);
        page.gap();
    }
    write_trials(&mut page, &explanation.trials);
    if let Some(fix) = &explanation.fix {
        let tried = if fix.tried { "Tried above on your server." } else { "" };
        page.labelled((STRONG, "Fix"), INDENT, &[(PLAIN, &clean(&fix.summary, 600)), (GOOD, tried)]);
        if let Some(command) = &fix.command {
            page.gap();
            page.line(&[(PLAIN, &" ".repeat(INDENT)), (STRONG, &clean(command, 300))]);
        }
        page.gap();
        if let Some(path) = template {
            let advice = "Or correct it for every app: start the server with this chat template, which lmcheck has \
                          written for you.";
            page.labelled((PLAIN, ""), INDENT, &[(PLAIN, advice)]);
            page.gap();
            // The path can contain spaces.
            let option = format!("--jinja --chat-template-file \"{}\"", path.display());
            page.line(&[(PLAIN, &" ".repeat(INDENT)), (STRONG, &option)]);
            page.gap();
        }
    }
    for (index, what) in explanation.ruled_out.iter().enumerate() {
        let label = if index == 0 { "Not" } else { "" };
        page.labelled((STRONG, label), INDENT, &[(PLAIN, &clean(what, 300))]);
    }
    page.gap();
    for also in &explanation.also {
        page.labelled((STRONG, "Also"), INDENT, &[(PLAIN, &clean(also, 600))]);
        page.gap();
    }
    if let Some(error) = &explanation.error {
        page.labelled((FAULT, "Error"), INDENT, &[(PLAIN, &format!("{}.", clean(&error.message, 400)))]);
    }
    page.finish()
}

fn write_verdict(page: &mut Page, explanation: &Explanation) {
    let turns = explanation.turns;
    let answer = explanation.turn.map(|turn| format!("Answer {turn} of {turns}"));
    if let (Some(answer), Some(mistake)) = (&answer, &explanation.mistake) {
        page.text(&[(STRONG, &format!("{answer}: the model {}.", clean(&mistake.summary, 300)))]);
        return;
    }
    if explanation.error.is_some() {
        page.text(&[(STRONG, "Could not look at the session.")]);
        return;
    }
    let is_complete = explanation.cause.is_none();
    match answer {
        Some(answer) if is_complete => {
            page.text(&[(STRONG, &format!("{answer}: nothing is visibly wrong with it."))]);
        }
        Some(answer) => {
            page.text(&[(
                STRONG,
                &format!("{answer}: the model did not get everything that your app sent."),
            )]);
        }
        None => page.text(&[(STRONG, &format!("Nothing is visibly wrong with the {turns} answers."))]),
    }
    if !is_complete {
        return;
    }
    if !explanation.ruled_out.is_empty() || explanation.turn.is_none() {
        page.text(&[(PLAIN, "Everything that your app sent reached the model.")]);
    }
    page.gap();
    page.text(&[(
        PLAIN,
        "If you know which answer was wrong, say what should be in it, or what should not:",
    )]);
    page.gap();
    let turn = explanation.turn.unwrap_or(turns);
    page.line(&[(STRONG, &format!("  lmcheck why --turn {turn} --expected \"npm test\""))]);
    page.line(&[(STRONG, &format!("  lmcheck why --turn {turn} --wrong \"npm publish\""))]);
}

/// How often the answer was wrong, with the numbers below each other.
fn write_trials(page: &mut Page, trials: &[Trial]) {
    let counts: Vec<_> =
        trials.iter().map(|trial| format!("{} of {}", trial.mistakes, trial.answers)).collect();
    let width = counts.iter().map(String::len).max().unwrap_or(0);
    for (index, (trial, count)) in trials.iter().zip(&counts).enumerate() {
        let label = format!("{:<INDENT$}{count}", if index == 0 { "Wrong" } else { "" });
        let style = if trial.mistakes == 0 { GOOD } else { FAULT };
        page.labelled((style, &label), INDENT + width + 2, &[(PLAIN, &clean(&trial.change, 200))]);
    }
    page.gap();
}
