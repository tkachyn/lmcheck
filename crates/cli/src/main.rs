//! Command line of culp.

mod app;
mod arguments;
mod attempt;
mod brief;
mod output;
mod page;
mod record;
mod remembered;
mod report;
mod search_log;
mod session;
mod terminal;
mod text;
mod topics;
mod why;

use std::io::{IsTerminal, Write, stderr, stdout};
use std::process::ExitCode;

use clap::Parser;
use clap::error::ContextKind;
use culp_core::{InvalidOption, Level, Report};

use arguments::{Arguments, Command, Format, OVERVIEW};
use page::{FAULT, STRONG};
use terminal::Terminal;
use text::Asked;

/// The run finished and found nothing.
const HEALTHY: u8 = 0;
/// The run finished and found at least one fault.
const FAULTY: u8 = 1;
/// The run could not be finished.
const NOT_CHECKED: u8 = 2;
const BAD_ARGUMENTS: u8 = 3;

fn main() -> ExitCode {
    if std::env::args_os().len() == 1 {
        let text = format!(
            "Finds out why a local AI model gives wrong answers.\n\n{OVERVIEW}\n\nMore: culp --help\n"
        );
        print(anstream::stderr(), &text);
        // An app that forgot the address must notice.
        return ExitCode::from(BAD_ARGUMENTS);
    }
    // With more words behind it, the error about a mistyped command would be about those.
    if let Some(word) = std::env::args().nth(1).filter(|word| !arguments::is_known(word)) {
        let _ = writeln!(anstream::stderr(), "{FAULT}error:{FAULT:#} {}", arguments::unknown_word(&word));
        return ExitCode::from(BAD_ARGUMENTS);
    }
    match Arguments::try_parse() {
        Ok(arguments) => start(&arguments).unwrap_or_else(|error| {
            // Nothing useful can be done when standard error is closed.
            let _ = writeln!(anstream::stderr(), "{FAULT}error:{FAULT:#} {error}");
            ExitCode::from(BAD_ARGUMENTS)
        }),
        Err(mut message) => {
            if let Some(command) = arguments::with_dashes(&message) {
                let text = format!("to start an app, put -- in front of it\n\n  {STRONG}{command}{STRONG:#}");
                let _ = writeln!(anstream::stderr(), "{FAULT}error:{FAULT:#} {text}");
                return ExitCode::from(BAD_ARGUMENTS);
            }
            // This would suggest to pass a mistyped option as the address.
            message.remove(ContextKind::Suggested);
            let _ = message.print();
            ExitCode::from(if message.use_stderr() { BAD_ARGUMENTS } else { HEALTHY })
        }
    }
}

fn start(arguments: &Arguments) -> Result<ExitCode, InvalidOption> {
    let terminal = Terminal::of_stdout();
    match &arguments.command {
        Some(Command::Record(arguments)) => {
            return record::run(arguments).map(ExitCode::from);
        }
        Some(Command::Why(arguments)) => {
            let (text, is_complete) = why::run(arguments, terminal)?;
            print(anstream::stdout(), &text);
            return Ok(ExitCode::from(if is_complete { HEALTHY } else { NOT_CHECKED }));
        }
        Some(Command::Try(arguments)) => {
            let (text, is_complete) = attempt::run(arguments, terminal)?;
            print(anstream::stdout(), &text);
            return Ok(ExitCode::from(if is_complete { HEALTHY } else { NOT_CHECKED }));
        }
        Some(Command::Show(arguments)) => {
            print(anstream::stdout(), &attempt::show(arguments, terminal)?);
            return Ok(ExitCode::from(HEALTHY));
        }
        Some(Command::Brief(arguments)) => {
            print(stdout(), &brief::run(arguments)?);
            return Ok(ExitCode::from(HEALTHY));
        }
        Some(Command::Report(_)) => {
            print(stdout(), &report::last()?);
            return Ok(ExitCode::from(HEALTHY));
        }
        None => {}
    }
    let format = arguments.format.unwrap_or(if terminal.is_terminal { Format::Text } else { Format::Json });
    if arguments.list_checks {
        match format {
            Format::Json => print(stdout(), &output::check_list_json()),
            Format::Text => print(anstream::stdout(), &output::check_list_text(terminal)),
        }
        return Ok(ExitCode::from(HEALTHY));
    }
    let options = arguments.options()?;
    if arguments.deep && format == Format::Text && terminal.is_terminal && stderr().is_terminal() {
        let notice = "Running the checks that use the model. This can take up to 30 seconds.\n\n";
        print(stderr(), notice);
    }
    let report = culp_core::run(&options);
    match format {
        Format::Json => print(stdout(), &output::json(&report)),
        Format::Text => {
            let asked = Asked { url: options.url(), with_own_tools: arguments.tools.is_some() };
            print(anstream::stdout(), &text::report(&report, asked, terminal));
        }
    }
    Ok(ExitCode::from(exit_code(&report)))
}

fn exit_code(report: &Report) -> u8 {
    if report.error.is_some() {
        NOT_CHECKED
    } else if report.findings.iter().any(|finding| finding.level != Level::Different) {
        FAULTY
    } else {
        HEALTHY
    }
}

/// The reader may have closed the pipe, which must not change the exit code.
fn print(mut out: impl Write, text: &str) {
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}
