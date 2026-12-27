//! `lmcheck record`: stands between an app and its server and writes down the session.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use lmcheck_core::{InvalidOption, Relay, Session, Turn};

use crate::app::App;
use crate::arguments::{RecordArguments, WhyArguments};
use crate::page::{PLAIN, Page, QUIET, STRONG};
use crate::session::{ask, can_ask, describe, last_session, last_wrong, list, say, why_command};
use crate::terminal::Terminal;
use crate::{print, why};

const USUAL_PORT: u16 = 9940;
/// The last answer can still be on its way into the file when the app has ended.
const SETTLING_TIME: Duration = Duration::from_millis(300);
/// The usual exit code of a program that was stopped with Ctrl-C.
const STOPPED: i32 = 130;

/// Everything that was recorded so far.
struct Log {
    turns: Vec<Turn>,
    file: File,
    path: PathBuf,
    /// Whether each answer is shown at once. An app in the same terminal must not be disturbed.
    is_live: bool,
    trouble: Option<String>,
}

/// Returns the exit code.
pub fn run(arguments: &RecordArguments) -> Result<u8, InvalidOption> {
    let options = arguments.options()?;
    let starts_app = !arguments.app.is_empty();
    let port = arguments.port.unwrap_or(if starts_app { 0 } else { USUAL_PORT });
    let relay = Relay::open(&options, port)?;
    let url = relay.url();
    // Before the last session is replaced, because the app may not be one that can be started.
    let app = starts_app.then(|| App::prepare(&arguments.app, options.url(), &url)).transpose()?;
    let named = arguments.save.as_deref();
    let path = named.map_or_else(last_session, |path| Ok(path.to_owned()))?;
    let file = create(&path, options.url())?;
    let log = Log { turns: Vec::new(), file, path, is_live: !starts_app, trouble: None };
    let log = Arc::new(Mutex::new(log));
    let interrupts = Interrupts::watch(starts_app)?;
    let writer = Arc::clone(&log);
    // It ends together with the program.
    std::thread::spawn(move || {
        relay.run(&|turn| writer.lock().unwrap_or_else(PoisonError::into_inner).add(turn));
    });
    let status = if let Some(app) = &app {
        say(&introduce_app(app));
        let status = app.run()?;
        std::thread::sleep(SETTLING_TIME);
        Some(status)
    } else {
        say(&introduce_address(&url));
        interrupts.wait();
        None
    };
    interrupts.leave_at_the_next();
    let log = log.lock().unwrap_or_else(PoisonError::into_inner);
    finish(&log, app.as_ref(), named, arguments)?;
    Ok(status.map_or(0, exit_code))
}

/// Ctrl-C ends the recording, but not the program.
struct Interrupts {
    state: Arc<AtomicU8>,
    receiver: mpsc::Receiver<()>,
}

impl Interrupts {
    /// The app in the same terminal gets the signal too, and decides itself what to do.
    const APP_DECIDES: u8 = 0;
    const ENDS_RECORDING: u8 = 1;
    const LEAVES: u8 = 2;

    fn watch(starts_app: bool) -> Result<Self, InvalidOption> {
        let (sender, receiver) = mpsc::channel();
        let state =
            Arc::new(AtomicU8::new(if starts_app { Self::APP_DECIDES } else { Self::ENDS_RECORDING }));
        let shared = Arc::clone(&state);
        ctrlc::set_handler(move || match shared.load(Ordering::SeqCst) {
            Self::APP_DECIDES => {}
            Self::ENDS_RECORDING => {
                shared.store(Self::LEAVES, Ordering::SeqCst);
                let _ = sender.send(());
            }
            _ => {
                say("\n");
                std::process::exit(STOPPED);
            }
        })
        .map_err(|error| InvalidOption::new(format!("cannot watch for Ctrl-C: {error}")))?;
        Ok(Self { state, receiver })
    }

    fn wait(&self) {
        let _ = self.receiver.recv();
    }

    fn leave_at_the_next(&self) {
        self.state.store(Self::LEAVES, Ordering::SeqCst);
    }
}

impl Log {
    fn add(&mut self, turn: Turn) {
        let line = serde_json::to_string(&turn).unwrap_or_default() + "\n";
        if let Err(error) = self.file.write_all(line.as_bytes()) {
            let trouble = format!("cannot write to {}: {error}\n", self.path.display());
            if self.is_live {
                say(&trouble);
            }
            self.trouble = Some(trouble);
        }
        self.turns.push(turn);
        if self.is_live {
            say(&describe(&self.turns, self.turns.len(), Terminal::of_stderr()));
        }
    }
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

fn introduce_address(url: &str) -> String {
    let mut page = Page::new(Terminal::of_stderr().width);
    page.text(&[(PLAIN, "Set this address in your app and use it as usual:")]);
    page.gap();
    page.line(&[(PLAIN, "  "), (STRONG, &format!("{url}/v1"))]);
    page.gap();
    page.text(&[(PLAIN, "Press Ctrl-C here when the model has done something wrong.")]);
    page.finish() + "\n"
}

fn introduce_app(app: &App) -> String {
    let mut page = Page::new(Terminal::of_stderr().width);
    let text = format!(
        "For this run, {} leads to lmcheck. No file is changed. Use {} as usual, and quit it when the model has done \
         something wrong.",
        app.replaced,
        app.name()
    );
    page.text(&[(PLAIN, &text)]);
    page.finish() + "\n"
}

/// Says what was recorded and goes on with the search, if there is someone to ask.
fn finish(
    log: &Log,
    app: Option<&App>,
    named: Option<&Path>,
    arguments: &RecordArguments,
) -> Result<(), InvalidOption> {
    let terminal = Terminal::of_stderr();
    let mut page = Page::new(terminal.width);
    if let Some(trouble) = log.trouble.as_ref().filter(|_| !log.is_live) {
        page.text(&[(PLAIN, trouble)]);
    }
    if log.turns.is_empty() {
        let text = match app {
            Some(app) => format!(
                "No answer of a model came through lmcheck. {} may use another server or model, or still run in \
                 the background.",
                app.name()
            ),
            None => "No answer of a model came through lmcheck.".to_owned(),
        };
        page.text(&[(PLAIN, &text)]);
        page.gap();
        page.text(&[(PLAIN, "To set the address in the app yourself, run")]);
        page.gap();
        page.line(&[(STRONG, &format!("  lmcheck record {}", arguments.address()))]);
        say(&("\n".to_owned() + &page.finish()));
        return Ok(());
    }
    if app.is_some() {
        let count = log.turns.len();
        let text = format!("{count} answer{} came through lmcheck.", if count == 1 { "" } else { "s" });
        page.text(&[(STRONG, &text)]);
        page.gap();
        say(&("\n".to_owned() + &page.finish() + "\n" + &list(&log.turns, terminal)));
        page = Page::new(terminal.width);
    }
    page.text(&[(
        QUIET,
        &format!("The conversation is kept in {} and goes nowhere else.", log.path.display()),
    )]);
    page.gap();
    if can_ask() {
        say(&("\n".to_owned() + &page.finish() + "\n"));
        let Some(reply) = ask(&log.turns) else { return Ok(()) };
        say("\n");
        let arguments = WhyArguments::after_recording(&log.path);
        let (text, _) = why::explain(&arguments, &log.path, reply, Terminal::of_stdout())?;
        print(anstream::stdout(), &text);
    } else {
        page.line(&[(PLAIN, "Next: "), (STRONG, &why_command(last_wrong(&log.turns), named))]);
        say(&("\n".to_owned() + &page.finish()));
    }
    Ok(())
}

/// The exit code of the app, or 128 and the number of the signal that ended it, as a shell reports it.
fn exit_code(status: ExitStatus) -> u8 {
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status).map(|signal| signal + 128);
    #[cfg(not(unix))]
    let signal = None;
    // Windows has codes that do not fit.
    signal.or_else(|| status.code()).and_then(|code| u8::try_from(code).ok()).unwrap_or(1)
}
