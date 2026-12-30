//! `culp why`: explains one answer of a recorded session.

use std::io::{IsTerminal, stderr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use culp_core::{
    ErrorCode, Explanation, Fix, HttpTransport, InvalidOption, Level, Options, Question, RunError, Session,
    Transport, Trial, answer_to_explain, clean, explain_with, visibly_wrong,
};
use serde::{Deserialize, Serialize};

use crate::arguments::{Format, WhyArguments};
use crate::output;
use crate::page::{FAULT, GOOD, PLAIN, Page, QUIET, STRONG};
use crate::remembered::{Remembered, number_of};
use crate::report;
use crate::search_log::SearchLog;
use crate::session::{Reply, ask, can_ask, last_session, list, list_all, say, why_command};
use crate::terminal::Terminal;

const INDENT: usize = 7;

/// What a search was started with, as the first line of the file that keeps its answers.
#[derive(Default, Serialize, Deserialize)]
pub struct Search {
    /// The version of this program, and a number that stands for the content of the session.
    pub culp_search: String,
    pub session: PathBuf,
    pub answer: Option<usize>,
    pub wrong: Option<String>,
    pub expected: Option<String>,
    pub runs: u32,
    pub server: Option<String>,
}

/// Where the answers of a search are kept until it is finished.
fn store() -> Result<PathBuf, InvalidOption> {
    Ok(last_session()?.with_file_name("search.jsonl"))
}

/// The search that was not finished.
fn last_search() -> Result<Search, InvalidOption> {
    let text = std::fs::read_to_string(store()?).unwrap_or_default();
    let search: Option<Search> = text.lines().next().and_then(|line| serde_json::from_str(line).ok());
    let search = search.ok_or_else(|| {
        InvalidOption::new("there is no search to go on with; the last one is finished, or none was started")
    })?;
    let content = std::fs::read(&search.session).unwrap_or_default();
    if search.culp_search != identity(&content) {
        return Err(InvalidOption::new(
            "the session or the version of culp has changed since that search; start a new one with culp why",
        ));
    }
    Ok(search)
}

/// The same as long as neither the session nor the program changes.
fn identity(session: &[u8]) -> String {
    format!("{}-{:x}", culp_core::VERSION, number_of(session))
}

pub fn run(arguments: &WhyArguments, terminal: Terminal) -> Result<(String, bool), InvalidOption> {
    if arguments.goes_on {
        let search = last_search()?;
        let arguments = arguments.going_on_with(&search);
        let reply = Reply { answer: search.answer, wrong: search.wrong, expected: search.expected };
        return explain(&arguments, &search.session, reply, terminal);
    }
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
    let remembered = remember(arguments, path, &reply, &options);
    let direct;
    let server: &dyn Transport = if let Some(remembered) = &remembered {
        remembered
    } else {
        direct = HttpTransport::new(&options);
        &direct
    };
    let known = remembered.as_ref().map_or(0, Remembered::answers);
    let question =
        Question { wrong: reply.wrong, expected: reply.expected, ..arguments.question(reply.answer) };
    let format = arguments.format.unwrap_or(if terminal.is_terminal { Format::Text } else { Format::Json });
    report::start();
    let shows_progress = stderr().is_terminal() && terminal.is_terminal;
    let number = answer_to_explain(&session, &question).unwrap_or(session.turns.len());
    let log = SearchLog::new(&session, number, arguments, known, terminal);
    let explanation = explain_with(server, &options, &session, &question, &|progress| {
        if shows_progress {
            log.add(progress);
        }
    });
    if shows_progress {
        log.finish();
    }
    let goes_on = remembered.is_some_and(|remembered| known > 0 || remembered.has_begun());
    if explanation.error.is_none()
        && let Ok(store) = store()
    {
        // It is private, and there is nothing left to go on with.
        _ = std::fs::remove_file(store);
    }
    // A search that was cut short does not replace the last result.
    let is_result = explanation.error.is_none() || explanation.cause.is_some();
    let can_report = is_result && explanation.mistake.is_some() && report::keep(&explanation).is_ok();
    let text = match format {
        Format::Json => output::pretty(&explanation),
        Format::Text => {
            let template = write_template(&explanation)?;
            let is_last = last_session().is_ok_and(|last| last == path);
            let file = (!is_last).then_some(path);
            let mut text = text(&explanation, template.as_deref(), file, goes_on, terminal);
            if can_report {
                let is_open = explanation.cause.is_none() && explanation.error.is_none();
                text += &report::invitation(is_open, terminal);
            }
            text
        }
    };
    Ok((text, explanation.error.is_none()))
}

/// Keeps the answers of a search, and uses those that it already has. Nothing if they cannot be kept, for example without
/// a place to write to. Then a search that is stopped has to start again.
fn remember(arguments: &WhyArguments, path: &Path, reply: &Reply, options: &Options) -> Option<Remembered> {
    let session = std::path::absolute(path).ok()?;
    let search =
        Search { culp_search: identity(&std::fs::read(path).ok()?), session, ..arguments.search(reply) };
    let first = serde_json::to_string(&search).ok()?;
    let store = store().ok()?;
    if !arguments.goes_on {
        _ = std::fs::remove_file(&store);
    }
    // The server is not asked for anything after the time of the options either.
    Remembered::open(&store, &first, options, Duration::MAX).ok()
}

pub fn read(path: &Path, is_named: bool) -> Result<Session, InvalidOption> {
    let bytes = std::fs::read(path).map_err(|error| {
        if !is_named && error.kind() == std::io::ErrorKind::NotFound {
            InvalidOption::new(
                "nothing has been recorded yet\n\n  culp record 11434 -- opencode    start your app and write down its answers",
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
            "the recorded session is empty: no chat request came through the address that culp record showed",
        ));
    }
    Ok(session)
}

/// The text of a file, without the byte order mark. PowerShell writes UTF-16 when a command's output goes to a file.
pub fn decode(bytes: &[u8]) -> Option<String> {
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
/// Where a command needs the name of the file with the corrected template.
const PLACES: [&str; 2] = ["<file>", "<Modelfile>"];

/// Writes the corrected template into a file that the server can use, if there is one.
fn write_template(explanation: &Explanation) -> Result<Option<PathBuf>, InvalidOption> {
    let Some(template) = &explanation.corrected_template else { return Ok(None) };
    let is_ollama = explanation.engine.as_ref().is_some_and(|engine| engine.name == "ollama");
    let (name, text) = match &explanation.model {
        // The marks around a template in a Modelfile cannot be written in it.
        Some(model) if is_ollama && !template.contains("\"\"\"") => {
            ("corrected.Modelfile", format!("FROM {model}\nTEMPLATE \"\"\"{template}\"\"\"\n"))
        }
        _ if is_ollama => return Ok(None),
        _ => ("corrected-template.jinja", template.clone()),
    };
    let path = last_session()?.with_file_name(name);
    let failed =
        |error: std::io::Error| InvalidOption::new(format!("cannot write to {}: {error}", path.display()));
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    std::fs::write(&path, text).map_err(failed)?;
    Ok(Some(path))
}

/// `template` is where the corrected template was written, and `file` the session if it is not the last one. `goes_on`
/// says whether another command can go on with the search.
fn text(
    explanation: &Explanation,
    template: Option<&Path>,
    file: Option<&Path>,
    goes_on: bool,
    terminal: Terminal,
) -> String {
    let mut page = Page::new(terminal.width);
    write_verdict(&mut page, explanation, file);
    page.gap();
    if let Some(cause) = &explanation.cause {
        // That a change helps does not prove that the changed part is the whole reason.
        let label = if cause.level == Level::Proven { "Why" } else { "Likely" };
        page.labelled((STRONG, label), INDENT, &[(PLAIN, &clean(&cause.summary, 600))]);
        if let Some(quote) = &explanation.quote {
            page.labelled((PLAIN, ""), INDENT, &[(QUIET, &format!("\"{}\"", clean(quote, 200)))]);
        }
        page.gap();
    } else if report::is_helped(explanation) {
        let text = "culp did not find out why, but one change helps.";
        page.labelled((STRONG, "Unsure"), INDENT, &[(PLAIN, text)]);
        page.gap();
    } else if explanation.error.is_none() && explanation.mistake.is_some() {
        let text = "culp cannot tell. None of the changes that it tried made a clear difference. It can be the \
                    model, the wording of the question, or something that affects every request to this server. More \
                    attempts can show smaller differences: --runs 20";
        page.labelled((STRONG, "Why"), INDENT, &[(PLAIN, text)]);
        page.gap();
    }
    write_trials(&mut page, &explanation.trials);
    if let Some(fix) = &explanation.fix {
        write_fix(&mut page, fix, explanation.cause.is_some(), template);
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
        let is_out_of_time = error.code == ErrorCode::Timeout && (goes_on || !explanation.trials.is_empty());
        if is_out_of_time {
            if goes_on {
                let advice = "To go on from here:";
                page.labelled((STRONG, "Stopped"), INDENT + 2, &[(PLAIN, &message), (PLAIN, advice)]);
                page.gap();
                page.line(&[(PLAIN, &" ".repeat(INDENT + 2)), (STRONG, "culp why --continue")]);
            } else {
                let advice = "To give the search more time, use --minutes.";
                page.labelled((STRONG, "Stopped"), INDENT + 2, &[(PLAIN, &message), (PLAIN, advice)]);
            }
        } else {
            page.labelled((FAULT, "Error"), INDENT, &[(PLAIN, &message)]);
        }
    }
    page.finish()
}

/// `template` is where the corrected template was written.
fn write_fix(page: &mut Page, fix: &Fix, is_certain: bool, template: Option<&Path>) {
    let tried = if fix.tried { "Worked in the count above." } else { "" };
    let label = if is_certain { "Fix" } else { "Try" };
    page.labelled((STRONG, label), INDENT, &[(PLAIN, &clean(&fix.summary, 600)), (GOOD, tried)]);
    // The path can contain spaces.
    let path = template.map(|path| format!("\"{}\"", path.display()));
    let mut is_named = false;
    if let Some(command) = &fix.command {
        let mut command = to_type(&clean(command, 300), cfg!(windows));
        for (place, path) in PLACES.iter().zip(path.iter().cycle()) {
            is_named |= command.contains(place);
            command = command.replace(place, path);
        }
        page.gap();
        page.line(&[(PLAIN, &" ".repeat(INDENT)), (STRONG, &command)]);
        if cfg!(target_os = "linux")
            && let Some(variable) = fix.command.as_deref().filter(|command| is_variable(command))
        {
            page.gap();
            let text = format!(
                "If Ollama runs as a service, use sudo systemctl edit ollama.service instead, add \
                 Environment=\"{}\" below [Service], and restart it.",
                clean(variable, 300)
            );
            page.labelled((PLAIN, ""), INDENT, &[(PLAIN, &text)]);
        }
    }
    page.gap();
    if let Some(path) = path.filter(|_| !is_named) {
        let advice = "Or correct it for every app: start the server with this chat template, which culp has \
                      written for you.";
        page.labelled((PLAIN, ""), INDENT, &[(PLAIN, advice)]);
        page.gap();
        let option = format!("--jinja --chat-template-file {path}");
        page.line(&[(PLAIN, &" ".repeat(INDENT)), (STRONG, &option)]);
        page.gap();
    }
}

fn is_variable(command: &str) -> bool {
    command.starts_with("OLLAMA_") && command.contains('=') && !command.contains(' ')
}

/// A variable for Ollama, as part of the line that starts it. PowerShell sets variables in another way.
fn to_type(command: &str, is_windows: bool) -> String {
    match command.split_once('=').filter(|_| is_variable(command)) {
        Some((name, value)) if is_windows => format!("$env:{name}=\"{value}\"; ollama serve"),
        Some(_) => format!("{command} ollama serve"),
        None => command.to_owned(),
    }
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
pub fn write_trials(page: &mut Page, trials: &[Trial]) {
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use culp_core::{Fix, FixKind};

    use super::{to_type, write_fix};
    use crate::page::Page;

    fn shown(command: &str) -> String {
        let fix = Fix {
            kind: FixKind::Template,
            summary: "Correct it.".to_owned(),
            command: Some(command.to_owned()),
            needs_restart: false,
            tried: true,
        };
        let mut page = Page::new(80);
        write_fix(&mut page, &fix, true, Some(Path::new("/a b/corrected.Modelfile")));
        page.finish()
    }

    #[test]
    fn a_command_names_the_file_that_was_written() {
        let text = shown("ollama create x-fixed -f <Modelfile>");
        assert!(text.contains("ollama create x-fixed -f \"/a b/corrected.Modelfile\""), "{text}");
        assert!(!text.contains("Or correct it"), "{text}");
        let text = shown("--option");
        assert!(text.contains("--jinja --chat-template-file \"/a b/corrected.Modelfile\""), "{text}");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_service_gets_its_variable_in_another_way() {
        assert!(shown("OLLAMA_CONTEXT_LENGTH=8192").contains("Environment=\"OLLAMA_CONTEXT_LENGTH=8192\""));
        assert!(!shown("ollama create x -f <Modelfile>").contains("Environment"));
    }

    #[test]
    fn a_variable_can_be_copied_into_a_shell() {
        let command = "OLLAMA_CONTEXT_LENGTH=8192";
        assert_eq!(to_type(command, false), "OLLAMA_CONTEXT_LENGTH=8192 ollama serve");
        assert_eq!(to_type(command, true), "$env:OLLAMA_CONTEXT_LENGTH=\"8192\"; ollama serve");
        assert_eq!(to_type("ollama create a -f b=c", true), "ollama create a -f b=c");
    }
}
