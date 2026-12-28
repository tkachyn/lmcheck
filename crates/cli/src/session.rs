//! What a person sees of a recorded session, and the question which of its answers was wrong.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, IsTerminal, Write, stderr, stdin, stdout};
use std::path::{Path, PathBuf};
use std::time::Duration;

use lmcheck_core::{
    InvalidOption, Pace, Session, Turn, clean, group, visible_mistake, visibly_wrong, why_read_again,
};
use serde_json::Value;

use crate::app::in_shell;
use crate::page::{FAULT, LIKELY, PLAIN, Page, QUIET, STRONG};
use crate::terminal::Terminal;

const FILE_NAME: &str = "last-session.jsonl";
/// Where the time went is only of interest if it was noticeable.
const SLOW_MS: u64 = 2000;
/// The wrong answer is usually one of the last.
const LISTED: usize = 12;

/// Where the text next to the number of an answer starts.
const INDENT: usize = 5;

/// Where the session is kept if no file is named. Each recording replaces the one before.
pub fn last_session() -> Result<PathBuf, InvalidOption> {
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    let base = if cfg!(windows) {
        folder("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        folder("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        folder("XDG_STATE_HOME").or_else(|| Some(folder("HOME")?.join(".local/state")))
    };
    base.map(|base| base.join("lmcheck").join(FILE_NAME))
        .ok_or_else(|| InvalidOption::new("found no folder for the session; name a file with --save"))
}

/// Only the owner may read the file, because conversations are private.
pub fn create_private(path: &Path) -> Result<File, InvalidOption> {
    let failed = |error: std::io::Error| cannot_write(path, &error);
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    // A file that others can read would keep its permissions.
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(failed(error)),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map_err(failed)
}

pub fn cannot_write(path: &Path, error: &std::io::Error) -> InvalidOption {
    InvalidOption::new(format!("cannot write to {}: {error}", path.display()))
}

/// The command that explains an answer. `file` is given if it is not the last session.
pub fn why_command(answer: Option<usize>, file: Option<&Path>) -> String {
    let mut command = "lmcheck why".to_owned();
    if let Some(answer) = answer {
        command += &format!(" {answer}");
    }
    if let Some(file) = file {
        command += &format!(" {}", in_shell(&[file.as_os_str().to_owned()]));
    }
    command
}

/// Whether there is a person who sees a question and can answer it.
pub fn can_ask() -> bool {
    stdin().is_terminal() && stderr().is_terminal() && stdout().is_terminal()
}

/// What the person said about the answers.
#[derive(Default)]
pub struct Reply {
    /// Counted from 1. Nothing if the person is not sure.
    pub answer: Option<usize>,
    pub wrong: Option<String>,
    pub expected: Option<String>,
}

/// Asks which answer was wrong. Nothing if the person leaves.
pub fn ask(session: &Session) -> Option<Reply> {
    let turns = &session.turns;
    let usual = if turns.len() == 1 { Some(1) } else { visibly_wrong(session) };
    let number =
        if turns.len() > LISTED { "Its number, \"all\" to see every answer," } else { "Its number," };
    let text = match usual {
        Some(_) if turns.len() == 1 => "Press Enter to find out why, or Ctrl-C to leave: ".to_owned(),
        Some(usual) => format!("Which answer do you want explained? {number} or Enter for answer {usual}: "),
        None => format!("Which answer was wrong? {number} or Enter if you are not sure: "),
    };
    let answer = loop {
        let word = question(&text)?;
        if word.is_empty() {
            match usual {
                Some(number) => break number,
                None => return Some(Reply::default()),
            }
        }
        if word == "all" {
            say(&("\n".to_owned() + &list_all(session, Terminal::of_stderr()) + "\n"));
            continue;
        }
        match word.parse::<usize>() {
            Ok(number) if (1..=turns.len()).contains(&number) => break number,
            _ => say(&format!("Give a number from 1 to {}.\n", turns.len())),
        }
    };
    let turn = turns.get(answer - 1)?;
    let mut reply = Reply { answer: Some(answer), ..Reply::default() };
    if visible_mistake(turn).is_some() {
        return Some(reply);
    }
    let called = turn.answer.as_ref().and_then(|answer| answer.calls.first()).map(|call| call.name.clone());
    let text = match &called {
        Some(tool) => format!(
            "What should it have done? A word such as the name of a tool, or Enter for \"not {}\": ",
            clean(tool, 40)
        ),
        None => "What should be in it, such as the name of a tool? Enter if you do not know: ".to_owned(),
    };
    let words = question(&text)?;
    if words.is_empty() {
        reply.wrong = called;
    } else {
        reply.expected = Some(words);
    }
    Some(reply)
}

fn question(text: &str) -> Option<String> {
    say(text);
    let mut line = String::new();
    match stdin().lock().read_line(&mut line) {
        Ok(count) if count > 0 => Some(line.trim().to_owned()),
        _ => {
            say("\n");
            None
        }
    }
}

/// Writes to standard error, because nothing here is a result.
pub fn say(text: &str) {
    let mut out = anstream::stderr();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

/// The last answers with their numbers, and the one that is visibly wrong.
pub fn list(session: &Session, terminal: Terminal) -> String {
    let count = session.turns.len();
    let first = count.saturating_sub(LISTED) + 1;
    let wrong = visibly_wrong(session).filter(|number| *number < first);
    let mut page = Page::new(terminal.width);
    if first > 1 {
        let and = wrong.map(|number| format!("Answer {number}, and the")).unwrap_or("The".to_owned());
        page.text(&[(PLAIN, &format!("{and} last {LISTED} of {count} answers:"))]);
        page.gap();
    }
    write_turns(&mut page, &session.turns, wrong.into_iter().chain(first..=count));
    page.finish()
}

/// Every answer with its number.
pub fn list_all(session: &Session, terminal: Terminal) -> String {
    let mut page = Page::new(terminal.width);
    write_turns(&mut page, &session.turns, 1..=session.turns.len());
    page.finish()
}

fn write_turns(page: &mut Page, turns: &[Turn], numbers: impl Iterator<Item = usize>) {
    let offers_tools = |turn: &Turn| {
        turn.request.get("tools").and_then(Value::as_array).is_some_and(|tools| !tools.is_empty())
    };
    let uses_tools = turns.iter().any(offers_tools);
    for number in numbers {
        let (earlier, rest) = turns.split_at(number - 1);
        let Some(turn) = rest.first() else { continue };
        write_turn(page, earlier, turn, number, false);
        if uses_tools && !offers_tools(turn) {
            let text = "a side request of the app without tools, such as for a title";
            page.labelled((PLAIN, ""), INDENT, &[(QUIET, text)]);
        }
    }
}

/// One answer as it is shown while it is recorded. `earlier` are the ones just before it.
pub fn describe(earlier: &[Turn], turn: &Turn, number: usize, terminal: Terminal) -> String {
    let mut page = Page::new(if terminal.is_terminal { terminal.width } else { usize::MAX });
    write_turn(&mut page, earlier, turn, number, true);
    page.finish()
}

/// How much an app sends with a request.
pub fn size(request: &Value) -> String {
    let count = |key: &str, noun: &str| {
        let count = request.get(key).and_then(Value::as_array).map_or(0, Vec::len);
        format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
    };
    format!("{}, {}", count("messages", "message"), count("tools", "tool"))
}

fn write_turn(page: &mut Page, earlier: &[Turn], turn: &Turn, number: usize, shows_pace: bool) {
    let answer = match &turn.answer {
        None => "no complete answer".to_owned(),
        Some(answer) if answer.refusal.is_some() => "refused by the server".to_owned(),
        Some(answer) if answer.calls.is_empty() => {
            let text = clean(&answer.text, 50);
            if text.is_empty() { "empty answer".to_owned() } else { format!("\"{text}\"") }
        }
        Some(answer) => {
            let calls = answer.calls.iter().map(|call| {
                let arguments = clean(&call.arguments, 40);
                let is_plain = arguments.is_empty() || arguments == "{}";
                clean(&call.name, 40) + &if is_plain { String::new() } else { format!(" {arguments}") }
            });
            format!("calls {}", calls.collect::<Vec<_>>().join(", "))
        }
    };
    let size = format!("({}, {})", size(&turn.request), seconds(turn.duration_ms));
    page.labelled((STRONG, &format!("{number:>3}")), INDENT, &[(PLAIN, &answer), (QUIET, &size)]);
    let pace = turn.answer.as_ref().and_then(|answer| answer.pace);
    if let Some(pace) = pace.filter(|_| shows_pace && turn.duration_ms >= SLOW_MS) {
        page.labelled((PLAIN, ""), INDENT, &[(QUIET, &describe_pace(&pace))]);
    }
    if let Some(mistake) = visible_mistake(turn) {
        page.labelled((PLAIN, ""), INDENT, &[(FAULT, "wrong:"), (PLAIN, &format!("the model {mistake}"))]);
    }
    if let Some(reason) = why_read_again(earlier, turn) {
        let text = format!("read again, because {reason}");
        page.labelled((PLAIN, ""), INDENT, &[(LIKELY, "slow:"), (PLAIN, &text)]);
    }
}

fn describe_pace(pace: &Pace) -> String {
    let mut parts = Vec::new();
    if let Some(time) = pace.loading_ms.filter(|time| *time >= 1000) {
        parts.push(format!("loaded the model in {}", seconds(time)));
    }
    let known = pace.known_tokens.filter(|known| *known > 0);
    let known = known.map(|known| format!(" (knew {})", group(known))).unwrap_or_default();
    let plural = if pace.read_tokens == 1 { "" } else { "s" };
    parts.push(format!("read {} token{plural} in {}{known}", group(pace.read_tokens), seconds(pace.read_ms)));
    parts.push(format!("wrote {} in {}", group(pace.written_tokens), seconds(pace.written_ms)));
    parts.join(", ")
}

pub fn seconds(milliseconds: u64) -> String {
    format!("{:.1} s", Duration::from_millis(milliseconds).as_secs_f64())
}
