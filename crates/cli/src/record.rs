//! `lmcheck record`: stands between an app and its server and writes down the session.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use lmcheck_core::{InvalidOption, Relay, Session, Turn, clean, visible_mistake};

use crate::arguments::RecordArguments;
use crate::page::{FAULT, PLAIN, Page, QUIET, STRONG};
use crate::terminal::Terminal;

const FILE_NAME: &str = "last-session.jsonl";

pub fn run(arguments: &RecordArguments) -> Result<(), InvalidOption> {
    let options = arguments.options()?;
    let relay = Relay::open(&options, arguments.port)?;
    let path = arguments.save.clone().map_or_else(last_session, Ok)?;
    let file = create(&path, options.url())?;
    print(&introduction(&relay.url(), &path, arguments.save.is_some()));
    // The number of the turn and the file change together.
    let state = Mutex::new((0, file));
    relay.run(&|turn| {
        let Ok(mut state) = state.lock() else { return };
        state.0 += 1;
        let line = serde_json::to_string(&turn).unwrap_or_default() + "\n";
        if let Err(error) = state.1.write_all(line.as_bytes()) {
            print(&format!("cannot write to {}: {error}\n", path.display()));
        }
        print(&describe(state.0, &turn));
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

fn describe(number: usize, turn: &Turn) -> String {
    let count = |key: &str, noun: &str| {
        let count = turn.request.get(key).and_then(serde_json::Value::as_array).map_or(0, Vec::len);
        format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
    };
    let size = format!("{}, {}", count("messages", "message"), count("tools", "tool"));
    let time = format!("{:.1} s", std::time::Duration::from_millis(turn.duration_ms).as_secs_f64());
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
        (STRONG, &format!("{number:>3}")),
        (PLAIN, &format!("  {answer}  ")),
        (QUIET, &format!("{size}, {time}")),
    ]);
    if let Some(mistake) = visible_mistake(turn) {
        page.line(&[(PLAIN, "     "), (FAULT, "wrong:"), (PLAIN, &format!(" the model {mistake}"))]);
    }
    page.finish()
}

/// Standard output stays empty, because nothing here is a result.
fn print(text: &str) {
    let _ = anstream::stderr().write_all(text.as_bytes());
}
