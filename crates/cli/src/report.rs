//! `culp report`: the last result of a search in a form for bug reports. It has names of tools and
//! arguments, but nothing that was said, and not the words that the person looked for.

use std::env::consts::{ARCH, OS};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use culp_core::{CauseKind, Explanation, InvalidOption, Level, clean, group};

use crate::output;
use crate::page::{PLAIN, Page, QUIET};
use crate::session::{cannot_write, create_private, last_session, say};
use crate::terminal::Terminal;

/// Keeps a result, so that nobody has to search again for a report.
pub fn keep(explanation: &Explanation) -> Result<(), InvalidOption> {
    let path = place()?;
    let mut file = create_private(&path)?;
    file.write_all(output::pretty(explanation).as_bytes()).map_err(|error| cannot_write(&path, &error))?;
    let _ = std::fs::remove_file(unfinished()?);
    Ok(())
}

/// Remembers that a search began, so that an older result is not taken for its result.
pub fn start() {
    if let Ok(path) = unfinished() {
        let _ = create_private(&path);
    }
}

fn unfinished() -> Result<PathBuf, InvalidOption> {
    Ok(last_session()?.with_file_name("search-without-result"))
}

fn place() -> Result<PathBuf, InvalidOption> {
    Ok(last_session()?.with_file_name("last-result.json"))
}

/// The last lines below a result. `is_open` tells whether the search ended without a cause.
pub fn invitation(is_open: bool, terminal: Terminal) -> String {
    let mut page = Page::new(terminal.width);
    page.gap();
    if is_open {
        page.text(&[
            (QUIET, "To test an idea, your own or your coding agent's:"),
            (PLAIN, "culp try --help"),
        ]);
    }
    page.text(&[(QUIET, "For a bug report, without the conversation:"), (PLAIN, "culp report")]);
    "\n".to_owned() + &page.finish()
}

pub fn last() -> Result<String, InvalidOption> {
    let path = place()?;
    let text = std::fs::read_to_string(&path).map_err(|error| {
        InvalidOption::new(if error.kind() == ErrorKind::NotFound {
            "there is no result yet; culp why looks for the reason of a wrong answer".to_owned()
        } else {
            format!("cannot read {}: {error}", path.display())
        })
    })?;
    let explanation = serde_json::from_str(&text).map_err(|_| {
        InvalidOption::new(format!("{} is not a result of this version of culp", path.display()))
    })?;
    if unfinished()?.exists() {
        say("note: the last search ended without a result, so this is the result of an earlier one\n\n");
    }
    Ok(markdown(&explanation))
}

fn markdown(explanation: &Explanation) -> String {
    let cell = |text: &str| clean(text, 600).replace('|', "\\|");
    let mistake = explanation.mistake.as_ref().map_or("made a mistake", |mistake| &mistake.summary);
    let mut text = format!("**The model {}**\n\n| | |\n| --- | --- |\n", cell(mistake));
    let mut row = |name: &str, value: &str| text += &format!("| {name} | {} |\n", cell(value));
    if let Some(cause) = &explanation.cause {
        row(if cause.level == Level::Proven { "Cause" } else { "Likely cause" }, &cause.summary);
        let place = place_seen(cause.kind).unwrap_or("A change there helped. There can be other reasons");
        let numbers = if explanation.trials.len() > 1 { ". What was tried is below" } else { "" };
        row("How it is known", &format!("{place}{numbers}"));
    } else {
        let is_helped = is_helped(explanation);
        row("Cause", if is_helped { "Not found. One change helps, see below" } else { "Not found" });
    }
    if let Some(fix) = &explanation.fix {
        let tried = if fix.tried { " Worked in the count below." } else { "" };
        let command = fix.command.as_ref().map(|command| format!(" `{command}`")).unwrap_or_default();
        let is_sure = explanation.cause.is_some() || is_helped(explanation);
        let name = if is_sure { "Advice" } else { "Worth a try" };
        row(name, &format!("{}{tried}{command}", fix.summary));
    }
    if let Some(turn) = explanation.turn {
        row("Looked at", &format!("answer {turn} of {}", explanation.turns));
    }
    if let Some(model) = &explanation.model {
        let quantization = explanation.quantization.as_ref().map(|name| format!(" ({name})"));
        row("Model", &format!("{model}{}", quantization.unwrap_or_default()));
    }
    if let Some(engine) = &explanation.engine {
        row("Server", &format!("{} {}", engine.name, engine.version.as_deref().unwrap_or_default()));
    }
    if let Some(context) = explanation.context {
        row("Context", &format!("{} tokens", group(context)));
    }
    if !explanation.settings.is_empty() {
        let settings = explanation.settings.iter().map(|(name, value)| format!("{name} {value}"));
        row("Settings of the app", &settings.collect::<Vec<_>>().join(", "));
    }
    row("culp", &format!("{} on {} {}", explanation.tool_version, OS, ARCH));
    if let Some(error) = &explanation.error {
        row("Stopped early", &error.message);
    }
    text += "\n| Request | Wrong answers |\n| --- | --- |\n";
    for trial in &explanation.trials {
        text += &format!("| {} | {} of {} |\n", cell(&trial.change), trial.mistakes, trial.answers);
    }
    let is_open = explanation.cause.is_none();
    let notes: Vec<_> = explanation
        .ruled_out
        .iter()
        .filter(|_| is_open)
        .chain(&explanation.also)
        .map(|note| cell(note))
        .collect();
    if !notes.is_empty() {
        text += &format!("\n- {}\n", notes.join("\n- "));
    }
    text
}

/// Whether a change helps although no cause was found.
pub fn is_helped(explanation: &Explanation) -> bool {
    explanation.cause.is_none()
        && explanation.mistake.is_some()
        && explanation.fix.as_ref().is_some_and(|fix| fix.tried)
}

/// Whoever reads a report was not there, and has to know what was seen and what is only a conclusion.
fn place_seen(kind: CauseKind) -> Option<&'static str> {
    match kind {
        CauseKind::NeverArrived | CauseKind::ContextFull => Some("Seen in what the server gave to the model"),
        CauseKind::AnswerChanged => Some("Seen by comparing what the model wrote with what the app received"),
        CauseKind::Refused | CauseKind::Stored | CauseKind::Ignored | CauseKind::OtherModel => {
            Some("Seen in the answers of the server")
        }
        CauseKind::Chance => Some("The same request was sent again"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::invitation;
    use crate::terminal::Terminal;

    #[test]
    fn a_search_without_a_cause_shows_how_to_go_on() {
        let terminal = Terminal { width: 80, unicode: false, is_terminal: false };
        let lines = |is_open| invitation(is_open, terminal).trim().lines().count();
        assert_eq!((lines(false), lines(true)), (1, 2));
        assert!(invitation(true, terminal).contains("culp try --help"));
    }
}
