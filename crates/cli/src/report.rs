//! `lmcheck report`: the last result of a search in a form for bug reports. It has names of tools and
//! arguments, but nothing that was said, and not the words that the person looked for.

use std::env::consts::{ARCH, OS};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;

use lmcheck_core::{CauseKind, Explanation, InvalidOption, clean, group};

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

/// The last line below a result.
pub fn invitation(terminal: Terminal) -> String {
    let mut page = Page::new(terminal.width);
    page.gap();
    page.text(&[(QUIET, "For a bug report, without the conversation:"), (PLAIN, "lmcheck report")]);
    "\n".to_owned() + &page.finish()
}

pub fn last() -> Result<String, InvalidOption> {
    let path = place()?;
    let text = std::fs::read_to_string(&path).map_err(|error| {
        InvalidOption::new(if error.kind() == ErrorKind::NotFound {
            "there is no result yet; lmcheck why looks for the reason of a wrong answer".to_owned()
        } else {
            format!("cannot read {}: {error}", path.display())
        })
    })?;
    let explanation = serde_json::from_str(&text).map_err(|_| {
        InvalidOption::new(format!("{} is not a result of this version of lmcheck", path.display()))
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
        row("Cause", &cause.summary);
        row("How it is known", how_it_is_known(cause.kind));
    } else {
        row("Cause", "Not found");
    }
    if let Some(fix) = &explanation.fix {
        let tried = if fix.tried { " Worked in the count below." } else { "" };
        let command = fix.command.as_ref().map(|command| format!(" `{command}`")).unwrap_or_default();
        let name = if explanation.cause.is_some() { "Advice" } else { "Worth a try" };
        row(name, &format!("{}{tried}{command}", fix.summary));
    }
    if let Some(turn) = explanation.turn {
        row("Looked at", &format!("answer {turn} of {}", explanation.turns));
    }
    if let Some(model) = &explanation.model {
        row("Model", model);
    }
    if let Some(engine) = &explanation.engine {
        row("Server", &format!("{} {}", engine.name, engine.version.as_deref().unwrap_or_default()));
    }
    if let Some(context) = explanation.context {
        row("Context", &format!("{} tokens", group(context)));
    }
    row("lmcheck", &format!("{} on {} {}", explanation.tool_version, OS, ARCH));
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

/// Whoever reads a report was not there, and has to know what was seen and what is only a conclusion.
fn how_it_is_known(kind: CauseKind) -> &'static str {
    match kind {
        CauseKind::NeverArrived | CauseKind::ContextFull => {
            "Seen in what the server gave to the model. Whether it matters was tried, see below"
        }
        CauseKind::Refused => "Seen in the answer of the server",
        CauseKind::Chance => "The same request was sent again, see below",
        _ => "A conclusion from what was tried, see below. There can be other reasons",
    }
}
