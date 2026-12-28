//! `lmcheck why`: explains one answer of a recorded session.

use std::io::{IsTerminal, stderr};
use std::path::{Path, PathBuf};

use lmcheck_core::{
    ErrorCode, Explanation, InvalidOption, Question, RunError, Session, Trial, answer_to_explain, clean,
    visibly_wrong,
};

use crate::arguments::{Format, WhyArguments};
use crate::output;
use crate::page::{FAULT, GOOD, PLAIN, Page, QUIET, STRONG};
use crate::report;
use crate::search_log::SearchLog;
use crate::session::{Reply, ask, can_ask, last_session, list, list_all, say, why_command};
use crate::terminal::Terminal;

const INDENT: usize = 7;

pub fn run(arguments: &WhyArguments, terminal: Terminal) -> Result<(String, bool), InvalidOption> {
    let (answer, named) = arguments.place()?;
    let path = named.map_or_else(last_session, |path| Ok(path.to_owned()))?;
    let session = read(&path, named.is_some())?;
    if arguments.list {
        return Ok((list_all(&session, terminal), true));
    }
    let question = arguments.question(answer);
    let is_open = question.turn.is_none() && question.wrong.is_none() && question.expected.is_none();
    let mut reply = Reply { answer, wrong: question.wrong, expected: question.expected };
    if is_open
        && arguments.format != Some(Format::Json)
        && can_ask()
        && session.turns.len() > 1
        && visibly_wrong(&session).is_none()
    {
        say(&(list(&session, Terminal::of_stderr()) + "\n"));
        match ask(&session) {
            Some(given) => reply = given,
            None => return Ok((String::new(), true)),
        }
        say("\n");
    }
    explain(arguments, &path, reply, terminal)
}

/// Explains the answer that the person named. Returns the text, and whether the search was completed.
pub fn explain(
    arguments: &WhyArguments,
    path: &Path,
    reply: Reply,
    terminal: Terminal,
) -> Result<(String, bool), InvalidOption> {
    let session = read(path, true)?;
    let options = arguments.options(session.server.as_deref())?;
    if let Some(turn) = reply.answer.filter(|turn| *turn > session.turns.len()) {
        let count = session.turns.len();
        return Err(InvalidOption::new(format!("there is no answer {turn}; the session has {count}")));
    }
    let question =
        Question { wrong: reply.wrong, expected: reply.expected, ..arguments.question(reply.answer) };
    let format = arguments.format.unwrap_or(if terminal.is_terminal { Format::Text } else { Format::Json });
    report::start();
    let shows_progress = stderr().is_terminal() && terminal.is_terminal;
    let number = answer_to_explain(&session, &question).unwrap_or(session.turns.len());
    let log = SearchLog::new(&session, number, arguments, terminal);
    let explanation = lmcheck_core::explain(&options, &session, &question, &|progress| {
        if shows_progress {
            log.add(progress);
        }
    });
    if shows_progress {
        log.finish();
    }
    // A search that was cut short does not replace the last result.
    let is_result = explanation.error.is_none() || explanation.cause.is_some();
    let can_report = is_result && explanation.mistake.is_some() && report::keep(&explanation).is_ok();
    let text = match format {
        Format::Json => output::pretty(&explanation),
        Format::Text => {
            let template = explanation.corrected_template.as_deref().map(write_template).transpose()?;
            let is_last = last_session().is_ok_and(|last| last == path);
            let mut text = text(&explanation, template.as_deref(), (!is_last).then_some(path), terminal);
            if can_report {
                text += &report::invitation(terminal);
            }
            text
        }
    };
    Ok((text, explanation.error.is_none()))
}

pub fn read(path: &Path, is_named: bool) -> Result<Session, InvalidOption> {
    let bytes = std::fs::read(path).map_err(|error| {
        if !is_named && error.kind() == std::io::ErrorKind::NotFound {
            InvalidOption::new(
                "nothing has been recorded yet\n\n  lmcheck record 11434 -- opencode    start your app and write down its answers",
            )
        } else {
            InvalidOption::new(format!("cannot read {}: {error}", path.display()))
        }
    })?;
    let text = decode(&bytes)
        .ok_or_else(|| InvalidOption::new(format!("{} is not a text file in UTF-8", path.display())))?;
    let session =
        Session::parse(&text).map_err(|error| InvalidOption::new(format!("{} {error}", path.display())))?;
    if session.turns.is_empty() {
        return Err(InvalidOption::new(
            "the recorded session is empty: no chat request came through the address that lmcheck record showed",
        ));
    }
    Ok(session)
}

/// The text of a file, without the byte order mark. PowerShell writes UTF-16 when a command's output goes to a file.
fn decode(bytes: &[u8]) -> Option<String> {
    let units = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, rest) = bytes.as_chunks();
        let units: Vec<u16> = pairs.iter().map(|pair| unit(*pair)).collect();
        rest.is_empty().then(|| String::from_utf16(&units).ok())?
    };
    if let Some(bytes) = bytes.strip_prefix(b"\xff\xfe") {
        units(bytes, u16::from_le_bytes)
    } else if let Some(bytes) = bytes.strip_prefix(b"\xfe\xff") {
        units(bytes, u16::from_be_bytes)
    } else {
        String::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).to_vec()).ok()
    }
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

/// `template` is where the corrected template was written, and `file` the session if it is not the last one.
fn text(
    explanation: &Explanation,
    template: Option<&Path>,
    file: Option<&Path>,
    terminal: Terminal,
) -> String {
    let mut page = Page::new(terminal.width);
    write_verdict(&mut page, explanation, file);
    page.gap();
    if let Some(cause) = &explanation.cause {
        page.labelled((STRONG, "Why"), INDENT, &[(PLAIN, &clean(&cause.summary, 600))]);
        if let Some(quote) = &explanation.quote {
            page.labelled((PLAIN, ""), INDENT, &[(QUIET, &format!("\"{}\"", clean(quote, 200)))]);
        }
        page.gap();
    } else if explanation.error.is_none() && explanation.mistake.is_some() {
        let text = "lmcheck cannot tell. None of the changes that it tried made a clear difference. It can be the \
                    model, the wording of the question, or something that affects every request to this server. More \
                    attempts can show smaller differences: --runs 20";
        page.labelled((STRONG, "Why"), INDENT, &[(PLAIN, text)]);
        page.gap();
    }
    write_trials(&mut page, &explanation.trials);
    if let Some(fix) = &explanation.fix {
        let tried = if fix.tried { "Worked in the count above." } else { "" };
        let label = if explanation.cause.is_some() { "Fix" } else { "Try" };
        page.labelled((STRONG, label), INDENT, &[(PLAIN, &clean(&fix.summary, 600)), (GOOD, tried)]);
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
    // Next to a cause that was found, what else was tried only distracts.
    let is_open = explanation.cause.is_none();
    for (index, what) in explanation.ruled_out.iter().filter(|_| is_open).enumerate() {
        let label = if index == 0 { "Known" } else { "" };
        page.labelled((STRONG, label), INDENT, &[(PLAIN, &clean(what, 300))]);
    }
    page.gap();
    for also in &explanation.also {
        page.labelled((STRONG, "Also"), INDENT, &[(PLAIN, &clean(also, 600))]);
        page.gap();
    }
    if let Some(error) = &explanation.error {
        let message = format!("{}.", clean(&error.message, 400));
        let is_out_of_time = error.code == ErrorCode::Timeout && !explanation.trials.is_empty();
        if is_out_of_time {
            let advice = "To give the search more time, use --minutes.";
            page.labelled((STRONG, "Stopped"), INDENT + 2, &[(PLAIN, &message), (PLAIN, advice)]);
        } else {
            page.labelled((FAULT, "Error"), INDENT, &[(PLAIN, &message)]);
        }
    }
    page.finish()
}

/// Whether the question does not fit the session, so that nothing was searched.
fn is_refused(error: &RunError) -> bool {
    error.code == ErrorCode::BadSession
}

fn write_verdict(page: &mut Page, explanation: &Explanation, file: Option<&Path>) {
    let turns = explanation.turns;
    let answer = explanation.turn.map(|turn| format!("Answer {turn} of {turns}"));
    if let (Some(answer), Some(mistake)) = (&answer, &explanation.mistake) {
        page.text(&[(
            STRONG,
            &format!(
                "{answer}: the model {}.",
                clean(mistake.detail.as_ref().unwrap_or(&mistake.summary), 300)
            ),
        )]);
        return;
    }
    if let Some(error) = &explanation.error {
        if !is_refused(error) {
            page.text(&[(STRONG, "Could not look at the session.")]);
        }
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
    if !explanation.ruled_out.is_empty() {
        page.text(&[(PLAIN, "Everything that your app sent reached the model.")]);
    }
    page.gap();
    page.text(&[(
        PLAIN,
        "If you know which answer was wrong, say what should be in it, or what should not:",
    )]);
    page.gap();
    let command = why_command(Some(explanation.turn.unwrap_or(turns)), file);
    page.line(&[(STRONG, &format!("  {command} --expected \"npm test\""))]);
    page.line(&[(STRONG, &format!("  {command} --wrong \"npm publish\""))]);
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
