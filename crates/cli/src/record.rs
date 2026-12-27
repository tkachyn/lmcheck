//! `lmcheck record`: stands between an app and its server and writes down the session.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use lmcheck_core::{InvalidOption, Pace, Relay, Session, Turn, clean, visible_mistake, why_read_again};

use crate::arguments::RecordArguments;
use crate::page::{FAULT, LIKELY, PLAIN, Page, QUIET, STRONG};
use crate::terminal::Terminal;

const FILE_NAME: &str = "last-session.jsonl";
/// Where the time went is only of interest if it was noticeable.
const SLOW_MS: u64 = 2000;

pub fn run(arguments: &RecordArguments) -> Result<(), InvalidOption> {
    let options = arguments.options()?;
    let relay = Relay::open(&options, arguments.port)?;
    let path = arguments.save.clone().map_or_else(last_session, Ok)?;
    let file = create(&path, options.url())?;
    print(&introduction(&relay.url(), &path, arguments.save.is_some()));
    // The turns so far and the file change together.
    let state = Mutex::new((Vec::new(), file));
    relay.run(&|turn| {
        let Ok(mut state) = state.lock() else { return };
        let line = serde_json::to_string(&turn).unwrap_or_default() + "\n";
        if let Err(error) = state.1.write_all(line.as_bytes()) {
            print(&format!("cannot write to {}: {error}\n", path.display()));
        }
        print(&describe(&state.0, &turn));
        state.0.push(turn);
    });
    Ok(())
}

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

/// Only the owner may read the file, because it holds whole conversations.
fn create(path: &Path, server: &str) -> Result<File, InvalidOption> {
    let failed =
        |error: std::io::Error| InvalidOption::new(format!("cannot write to {}: {error}", path.display()));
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
    let mut file = options.open(path).map_err(failed)?;
    writeln!(file, "{}", Session::file_header(server)).map_err(failed)?;
    Ok(file)
}

fn introduction(url: &str, path: &Path, is_named: bool) -> String {
    let mut page = Page::new(Terminal::of_stderr().width);
    page.text(&[(PLAIN, "Set this address in your app and use it as usual:")]);
    page.gap();
    page.line(&[(PLAIN, "  "), (STRONG, &format!("{url}/v1"))]);
    page.gap();
    let command = if is_named { format!("lmcheck why {}", path.display()) } else { "lmcheck why".to_owned() };
    page.text(&[
        (PLAIN, "When the model does something wrong, press Ctrl-C here and run"),
        (STRONG, &command),
    ]);
    page.text(&[(QUIET, &format!("The conversation is kept in {} and goes nowhere else.", path.display()))]);
    page.gap();
    page.finish() + "\n"
}

fn describe(earlier: &[Turn], turn: &Turn) -> String {
    let count = |key: &str, noun: &str| {
        let count = turn.request.get(key).and_then(serde_json::Value::as_array).map_or(0, Vec::len);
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
    let mut page = Page::new(usize::MAX);
    page.line(&[
        (STRONG, &format!("{:>3}", earlier.len() + 1)),
        (PLAIN, &format!("  {answer}  ")),
        (QUIET, &format!("{size}, {}", seconds(turn.duration_ms))),
    ]);
    let pace = turn.answer.as_ref().and_then(|answer| answer.pace);
    if let Some(pace) = pace.filter(|_| turn.duration_ms >= SLOW_MS) {
        page.line(&[(PLAIN, "     "), (QUIET, &describe_pace(&pace))]);
    }
    if let Some(mistake) = visible_mistake(turn) {
        page.line(&[(PLAIN, "     "), (FAULT, "wrong:"), (PLAIN, &format!(" the model {mistake}"))]);
    }
    if let Some(reason) = why_read_again(earlier, turn) {
        page.line(&[(PLAIN, "     "), (LIKELY, "slow:"), (PLAIN, &format!(" read again, because {reason}"))]);
    }
    page.finish()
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

/// Standard output stays empty, because nothing here is a result.
fn print(text: &str) {
    let _ = anstream::stderr().write_all(text.as_bytes());
}
