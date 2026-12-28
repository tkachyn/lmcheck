//! `culp try`: tests an idea about the cause of a mistake. `culp show`: the parts of a request that an idea can change.

use std::path::{Path, PathBuf};

use culp_core::{Attempt, Idea, InvalidOption, Session, Turn, Verdict, clean, try_idea_with};
use serde::Serialize;
use serde_json::Value;

use crate::arguments::{Format, ShowArguments, TryArguments, read_text};
use crate::output;
use crate::page::{FAULT, GOOD, PLAIN, Page, STRONG};
use crate::remembered::Remembered;
use crate::session::last_session;
use crate::terminal::Terminal;
use crate::why::{decode, read, write_trials};

const INDENT: usize = 8;

/// The result for programs.
#[derive(Serialize)]
struct Tested<'a> {
    #[serde(flatten)]
    attempt: &'a Attempt,
    /// Of many ideas, some help only by luck.
    ideas_tested: usize,
    /// What to do now.
    next: String,
}

fn place(session: Option<&Path>) -> Result<PathBuf, InvalidOption> {
    session.map_or_else(last_session, |path| Ok(path.to_owned()))
}

pub fn run(arguments: &TryArguments, terminal: Terminal) -> Result<(String, bool), InvalidOption> {
    let path = place(arguments.session.as_deref())?;
    let session = read(&path, arguments.session.is_some())?;
    let words = read_text(&arguments.edit)?;
    let words = decode(&words).ok_or_else(|| InvalidOption::new("the edit is not a text file in UTF-8"))?;
    let mut idea = Idea::parse(&words)?;
    let options = arguments.options(session.server.as_deref())?;
    let format = arguments.format.unwrap_or(if terminal.is_terminal { Format::Text } else { Format::Json });
    // Only a person can wait for as long as it takes.
    let limit = arguments.limit(terminal.is_terminal);
    let bytes = std::fs::read(&path).unwrap_or_default();
    let store = last_session()?.with_file_name("tries.jsonl");
    let mut server = Remembered::open(&store, &bytes, &options, limit)?;
    let question = arguments.question();
    let name = format!("{:?} {:?} {:?} {:?}", idea.edits, question.turn, question.wrong, question.expected);
    idea.number = u32::try_from(server.position(&name)).unwrap_or(u32::MAX);
    let attempt = try_idea_with(&server, &options, &session, &question, &idea, &|_| {})?;
    let is_complete = attempt.error.is_none();
    let next = next(&attempt);
    let text = match format {
        Format::Json => output::pretty(&Tested { attempt: &attempt, ideas_tested: server.ideas(), next }),
        Format::Text => text(&attempt, server.ideas(), &next, terminal),
    };
    Ok((text, is_complete))
}

fn next(attempt: &Attempt) -> String {
    match attempt.verdict {
        Verdict::Running => "Run the same command again. It goes on where it stopped.",
        Verdict::Likely => "Tell the person what was changed, and that it is likely and not certain.",
        Verdict::Helps => "This is no cause. Tell the person that it helps, or test another idea.",
        Verdict::No => "Test another idea.",
        Verdict::Unsure => "Do not call this a cause.",
    }
    .to_owned()
}

fn text(attempt: &Attempt, ideas: usize, next: &str, terminal: Terminal) -> String {
    let mut page = Page::new(terminal.width);
    let (style, word) = match attempt.verdict {
        Verdict::Likely => (GOOD, "Likely"),
        Verdict::Helps => (STRONG, "Helps"),
        Verdict::No => (FAULT, "No"),
        Verdict::Unsure => (STRONG, "Unsure"),
        Verdict::Running => (STRONG, "Not done"),
    };
    page.labelled((style, word), INDENT + 2, &[(PLAIN, &attempt.say)]);
    page.gap();
    write_trials(&mut page, &attempt.trials);
    if let Some(answer) = &attempt.example_answer {
        page.labelled((STRONG, "Now"), INDENT, &[(PLAIN, &format!("\"{}\"", clean(answer, 200)))]);
        page.gap();
    }
    if let Some(error) = &attempt.error {
        page.labelled((FAULT, "Error"), INDENT, &[(PLAIN, &format!("{}.", clean(&error.message, 400)))]);
    } else {
        page.labelled((STRONG, "Next"), INDENT, &[(PLAIN, next)]);
    }
    if ideas > 1 {
        let text = format!("{ideas} ideas tested so far. The more there are, the more of them help by luck.");
        page.labelled((PLAIN, ""), INDENT, &[(PLAIN, &text)]);
    }
    page.finish()
}

/// Shows what can be changed in the request of an answer. The text of a part is shown as it is, so that it can be quoted.
pub fn show(arguments: &ShowArguments, terminal: Terminal) -> Result<String, InvalidOption> {
    let session = read(&place(arguments.session.as_deref())?, arguments.session.is_some())?;
    let turn = turn(&session, arguments.answer)?;
    match arguments.part.as_deref() {
        Some(name) => part(turn, name),
        None => Ok(overview(turn, terminal)),
    }
}

fn turn(session: &Session, number: usize) -> Result<&Turn, InvalidOption> {
    let count = session.turns.len();
    let turn = number.checked_sub(1).and_then(|index| session.turns.get(index));
    turn.ok_or_else(|| InvalidOption::new(format!("there is no answer {number}; the session has {count}")))
}

fn list<'a>(turn: &'a Turn, key: &str) -> &'a [Value] {
    turn.request.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// The text of a message, or everything else as JSON.
fn said(value: &Value) -> String {
    let is_only_text = value.get("tool_calls").is_none();
    match value.get("content").and_then(Value::as_str).filter(|_| is_only_text) {
        Some(text) => text.to_owned(),
        None => output::pretty(value),
    }
}

fn part(turn: &Turn, name: &str) -> Result<String, InvalidOption> {
    let find = |key: &str, digits: &str| {
        let index = digits.parse::<usize>().ok()?.checked_sub(1)?;
        list(turn, key).get(index)
    };
    let found = match (name.strip_prefix('m'), name.strip_prefix('t')) {
        (Some(digits), _) => find("messages", digits),
        (_, Some(digits)) => find("tools", digits),
        _ => None,
    };
    let found = found.ok_or_else(|| {
        InvalidOption::new(format!(
            "the request has no part {}; culp show without a part lists them",
            clean(name, 20)
        ))
    })?;
    let text = said(found);
    Ok(if text.ends_with('\n') { text } else { text + "\n" })
}

fn overview(turn: &Turn, terminal: Terminal) -> String {
    const LETTERS: usize = 60;
    let mut page = Page::new(if terminal.is_terminal { terminal.width } else { usize::MAX });
    let mut row = |name: &str, kind: &str, text: &str| {
        let size = text.chars().count();
        let label = format!("{name:<5}{kind:<11}{size:>7}");
        page.labelled((STRONG, &label), 25, &[(PLAIN, &clean(text, LETTERS))]);
    };
    for (index, message) in list(turn, "messages").iter().enumerate() {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("?");
        let is_text = message.get("tool_calls").is_none();
        let text = if is_text { said(message) } else { message["tool_calls"].to_string() };
        row(&format!("m{}", index + 1), if is_text { role } else { "calls" }, &text);
    }
    for (index, tool) in list(turn, "tools").iter().enumerate() {
        let name = tool.pointer("/function/name").and_then(Value::as_str).unwrap_or("?");
        let about = tool.pointer("/function/description").and_then(Value::as_str).unwrap_or_default();
        row(&format!("t{}", index + 1), "tool", &format!("{name}: {about}"));
    }
    let settings = turn.request.as_object().into_iter().flatten();
    let settings = settings
        .filter(|(key, _)| !["messages", "tools", "stream", "stream_options"].contains(&key.as_str()));
    for (key, value) in settings {
        page.labelled((STRONG, key), 25, &[(PLAIN, &clean(&value.to_string(), 200))]);
    }
    if let Some(answer) = &turn.answer {
        page.gap();
        let calls = answer.calls.iter().map(|call| format!("{} {}", call.name, call.arguments));
        let said: Vec<_> = std::iter::once(answer.text.clone()).chain(calls).collect();
        page.labelled((STRONG, "answer"), 25, &[(PLAIN, &clean(&said.join(" "), 1000))]);
    }
    page.finish()
}
