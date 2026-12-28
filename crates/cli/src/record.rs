//! `lmcheck record`: stands between an app and its server and writes down the session.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use lmcheck_core::{InvalidOption, Relay, RelayEvent, Session, Turn, clean, visibly_wrong};

use crate::app::App;
use crate::arguments::{RecordArguments, WhyArguments};
use crate::page::{PLAIN, Page, QUIET, STRONG};
use crate::session::{
    ask, can_ask, cannot_write, create_private, describe, last_session, list, say, size, why_command,
};
use crate::terminal::Terminal;
use crate::{print, why};

const USUAL_PORT: u16 = 9940;
/// How the first line of every recorded session begins.
const SESSION_START: &str = "{\"lmcheck_session\"";

/// The last answer can still be on its way into the file when the app has ended.
const SETTLING_TIME: Duration = Duration::from_millis(200);
const MAX_SETTLING_TIME: Duration = Duration::from_secs(3);
/// Answers that are kept in memory, to see whether the server had to read a conversation again. Apps that ask for a
/// title or a summary in between need more than one.
const COMPARED: usize = 4;
/// The usual exit code of a program that was stopped with Ctrl-C.
const STOPPED: i32 = 130;

/// Everything that was recorded so far.
struct Log {
    /// The last answers. Each request repeats the whole conversation, so the others are only in the file.
    recent: Vec<Turn>,
    count: usize,
    /// Requests that wait for the end of their answer.
    open: usize,
    not_recorded: BTreeSet<String>,
    /// Only once there is an answer, so that a recording without any does not replace the last one.
    file: Option<File>,
    path: PathBuf,
    server: String,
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
    let log = Arc::new(Mutex::new(Log::create(path, options.url(), !starts_app)?));
    let interrupts = Interrupts::watch(starts_app)?;
    let writer = Arc::clone(&log);
    // It ends together with the program.
    std::thread::spawn(move || {
        relay.run(&|event| writer.lock().unwrap_or_else(PoisonError::into_inner).add(event));
    });
    let status = if let Some(app) = &app {
        say(&introduce_app(app));
        Some(app.run()?)
    } else {
        say(&introduce_address(&url));
        interrupts.wait();
        None
    };
    interrupts.leave_at_the_next();
    settle(&log);
    let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
    // What still arrives must not mix with what follows.
    log.is_live = false;
    finish(&log, app.as_ref(), named, &format!("{url}/v1"), arguments)?;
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
    fn create(path: PathBuf, server: &str, is_live: bool) -> Result<Self, InvalidOption> {
        // Now rather than at the first answer, when the app is already in use.
        if !can_replace(&path) {
            return Err(InvalidOption::new(format!(
                "{} is not a recorded session, so it is not replaced; give --save the name of a new file",
                path.display()
            )));
        }
        let draft = draft_of(&path);
        drop(create_private(&draft)?);
        std::fs::remove_file(&draft).map_err(|error| cannot_write(&draft, &error))?;
        Ok(Self {
            recent: Vec::new(),
            count: 0,
            open: 0,
            not_recorded: BTreeSet::new(),
            file: None,
            path,
            server: server.to_owned(),
            is_live,
            trouble: None,
        })
    }

    fn add(&mut self, event: RelayEvent) {
        match event {
            RelayEvent::Asked(request) => {
                self.open += 1;
                self.show(&format!("     asked: {}\n", size(request)));
            }
            RelayEvent::NotRecorded(path) => {
                let path = clean(path, 60);
                if !self.not_recorded.contains(&path) {
                    self.show(&format!("     not recorded: {path} is not a form that lmcheck can explain\n"));
                    self.not_recorded.insert(path);
                }
            }
            RelayEvent::Finished(turn) => {
                self.open = self.open.saturating_sub(1);
                // More lines after an incomplete one would make the file unreadable.
                if self.trouble.is_some() {
                    return;
                }
                if let Err(error) = self.write(&turn) {
                    let trouble = format!("{error}\n");
                    self.show(&trouble);
                    self.trouble = Some(trouble);
                    return;
                }
                self.count += 1;
                self.show(&describe(&self.recent, &turn, self.count, Terminal::of_stderr()));
                self.recent.push(*turn);
                if self.recent.len() > COMPARED {
                    self.recent.remove(0);
                }
            }
        }
    }

    fn write(&mut self, turn: &Turn) -> Result<(), InvalidOption> {
        let line = serde_json::to_string(turn).unwrap_or_default() + "\n";
        if let Some(file) = &mut self.file {
            return file.write_all(line.as_bytes()).map_err(|error| cannot_write(&self.path, &error));
        }
        let draft = draft_of(&self.path);
        let mut file = create_private(&draft)?;
        file.write_all((Session::file_header(&self.server) + "\n" + &line).as_bytes())
            .and_then(|()| std::fs::rename(&draft, &self.path))
            .map_err(|error| {
                let _ = std::fs::remove_file(&draft);
                cannot_write(&self.path, &error)
            })?;
        self.file = Some(file);
        Ok(())
    }

    fn show(&self, text: &str) {
        if self.is_live {
            say(text);
        }
    }
}

/// Whether nothing is lost if a recording takes the place of what is there.
fn can_replace(path: &Path) -> bool {
    let Ok(about) = std::fs::metadata(path) else { return true };
    about.is_file()
        && (about.len() == 0
            || File::open(path).is_ok_and(|file| {
                let mut start = Vec::new();
                file.take(SESSION_START.len() as u64).read_to_end(&mut start).is_ok()
                    && start == SESSION_START.as_bytes()
            }))
}

/// Where a file is until it is complete enough to replace another one.
fn draft_of(path: &Path) -> PathBuf {
    let mut draft = path.as_os_str().to_owned();
    draft.push(".lmcheck-draft");
    PathBuf::from(draft)
}

/// Waits for answers that are still arriving when the recording ends.
fn settle(log: &Mutex<Log>) {
    let started = Instant::now();
    std::thread::sleep(SETTLING_TIME);
    while started.elapsed() < MAX_SETTLING_TIME && log.lock().unwrap_or_else(PoisonError::into_inner).open > 0
    {
        std::thread::sleep(SETTLING_TIME);
    }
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
    address: &str,
    arguments: &RecordArguments,
) -> Result<(), InvalidOption> {
    let terminal = Terminal::of_stderr();
    let mut page = Page::new(terminal.width);
    if let Some(trouble) = log.trouble.as_ref().filter(|_| app.is_some()) {
        page.text(&[(PLAIN, trouble)]);
    }
    if !log.not_recorded.is_empty() {
        let paths: Vec<_> = log.not_recorded.iter().map(String::as_str).collect();
        let text = format!(
            "Requests to {} went through lmcheck, but it can only explain /v1/chat/completions, /v1/responses and \
             /api/chat with the whole conversation in the request.",
            paths.join(" and ")
        );
        page.text(&[(PLAIN, &text)]);
        page.gap();
    }
    if log.count == 0 {
        if let Some(trouble) = &log.trouble {
            return Err(InvalidOption::new(trouble.trim_end()));
        }
        match app {
            Some(app) => {
                let text = format!(
                    "No answer was recorded. {} may use another server or model, or still run in the background. To set \
                     the address in the app yourself, run",
                    app.name()
                );
                page.text(&[(PLAIN, &text)]);
                page.gap();
                page.line(&[(STRONG, &format!("  lmcheck record {}", arguments.address()))]);
            }
            None => {
                let text = format!("No answer was recorded. Does the app use the address {address}?");
                page.text(&[(PLAIN, &text)]);
            }
        }
        say(&("\n".to_owned() + &page.finish()));
        return Ok(());
    }
    let session = why::read(&log.path, true)?;
    if app.is_some() {
        let count = log.count;
        let text = format!("{count} answer{} recorded.", if count == 1 { "" } else { "s" });
        page.text(&[(STRONG, &text)]);
        page.gap();
        say(&("\n".to_owned() + &page.finish() + "\n" + &list(&session, terminal)));
        page = Page::new(terminal.width);
    }
    page.text(&[(
        QUIET,
        &format!("The conversation is kept in {} and goes nowhere else.", log.path.display()),
    )]);
    page.gap();
    if can_ask() {
        say(&("\n".to_owned() + &page.finish() + "\n"));
        let Some(reply) = ask(&session) else { return Ok(()) };
        say("\n");
        let arguments = WhyArguments::after_recording(&log.path);
        let (text, _) = why::explain(&arguments, &log.path, reply, Terminal::of_stdout())?;
        print(anstream::stdout(), &text);
    } else {
        page.line(&[(PLAIN, "Next: "), (STRONG, &why_command(visibly_wrong(&session), named))]);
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
