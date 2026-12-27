//! What a person sees of a recorded session, and the question which of its answers was wrong.

use std::io::{BufRead, IsTerminal, Write, stderr, stdin, stdout};
use std::path::{Path, PathBuf};
use std::time::Duration;

use lmcheck_core::{InvalidOption, Pace, Turn, clean, visible_mistake, why_read_again};
use serde_json::Value;

use crate::page::{FAULT, LIKELY, PLAIN, Page, QUIET, STRONG};
use crate::terminal::Terminal;

const FILE_NAME: &str = "last-session.jsonl";
/// Where the time went is only of interest if it was noticeable.
const SLOW_MS: u64 = 2000;
/// The wrong answer is usually one of the last.
const LISTED: usize = 12;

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

/// The command that explains an answer. `file` is given if it is not the last session.
pub fn why_command(answer: Option<usize>, file: Option<&Path>) -> String {
    let mut command = "lmcheck why".to_owned();
    if let Some(answer) = answer {
        command += &format!(" {answer}");
    }
    if let Some(file) = file {
        let file = file.display().to_string();
        command += &if file.contains(' ') { format!(" \"{file}\"") } else { format!(" {file}") };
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
pub fn ask(turns: &[Turn]) -> Option<Reply> {
    let usual = if turns.len() == 1 { Some(1) } else { last_wrong(turns) };
    let text = match usual {
        Some(_) if turns.len() == 1 => "Press Enter to find out why, or Ctrl-C to leave: ".to_owned(),
        Some(number) => {
            format!("Which answer do you want explained? Its number, or Enter for answer {number}: ")
        }
        None => "Which answer was wrong? Its number, or Enter if you are not sure: ".to_owned(),
    };
    let answer = loop {
        let word = question(&text)?;
        if word.is_empty() {
            match usual {
                Some(number) => break number,
                None => return Some(Reply::default()),
            }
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

/// The last answer that is wrong whatever the app wanted, counted from 1.
pub fn last_wrong(turns: &[Turn]) -> Option<usize> {
    turns.iter().rposition(|turn| visible_mistake(turn).is_some()).map(|index| index + 1)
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

/// The last answers with their numbers.
pub fn list(turns: &[Turn], terminal: Terminal) -> String {
    let mut page = Page::new(terminal.width);
    let hidden = turns.len().saturating_sub(LISTED);
    if hidden > 0 {
        let text = format!("The last {LISTED} of {} answers:", turns.len());
        page.text(&[(PLAIN, &text)]);
        page.gap();
    }
    for number in hidden + 1..=turns.len() {
        write_turn(&mut page, turns, number);
    }
    page.finish()
}

/// One answer of a session, counted from 1, as it is shown while it is recorded.
pub fn describe(turns: &[Turn], number: usize, terminal: Terminal) -> String {
    let mut page = Page::new(if terminal.is_terminal { terminal.width } else { usize::MAX });
    write_turn(&mut page, turns, number);
    page.finish()
}

fn write_turn(page: &mut Page, turns: &[Turn], number: usize) {
    const INDENT: usize = 5;
    let (earlier, rest) = turns.split_at((number - 1).min(turns.len()));
    let Some(turn) = rest.first() else { return };
    let count = |key: &str, noun: &str| {
        let count = turn.request.get(key).and_then(Value::as_array).map_or(0, Vec::len);
        format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
    };
    let size = format!("{}, {}", count("messages", "message"), count("tools", "tool"));
    let answer = match &turn.answer {
        None => "no complete answer".to_owned(),
        Some(answer) if answer.refusal.is_some() => "refused by the server".to_owned(),
        Some(answer) if answer.calls.is_empty() => {
            let text = clean(&answer.text, 50);
            if text.is_empty() { "empty answer".to_owned() } else { format!("\"{text}\"") }
        }
        Some(answer) => {
            let names: Vec<_> = answer.calls.iter().map(|call| clean(&call.name, 40)).collect();
            format!("calls {}", names.join(", "))
        }
    };
    let size = format!("({size}, {})", seconds(turn.duration_ms));
    page.labelled((STRONG, &format!("{number:>3}")), INDENT, &[(PLAIN, &answer), (QUIET, &size)]);
    let pace = turn.answer.as_ref().and_then(|answer| answer.pace);
    if let Some(pace) = pace.filter(|_| turn.duration_ms >= SLOW_MS) {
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
    parts.push(format!("read {} tokens in {}{known}", group(pace.read_tokens), seconds(pace.read_ms)));
    parts.push(format!("wrote {} in {}", group(pace.written_tokens), seconds(pace.written_ms)));
    parts.join(", ")
}

/// 12,345 is easier to read than 12345.
fn group(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.char_indices() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn seconds(milliseconds: u64) -> String {
    format!("{:.1} s", Duration::from_millis(milliseconds).as_secs_f64())
}
