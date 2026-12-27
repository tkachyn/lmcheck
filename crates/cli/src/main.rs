//! Command line of lmcheck.

mod arguments;
mod output;

use std::io::{IsTerminal, Write, stderr, stdout};
use std::process::ExitCode;

use clap::Parser;
use lmcheck_core::{InvalidOption, Level, Report};

use arguments::{Arguments, Format};

/// The run finished and found nothing.
const HEALTHY: u8 = 0;
/// The run finished and found at least one fault.
const FAULTY: u8 = 1;
/// The run could not be finished.
const NOT_CHECKED: u8 = 2;
const BAD_ARGUMENTS: u8 = 3;

fn main() -> ExitCode {
    match Arguments::try_parse() {
        Ok(arguments) => start(&arguments).unwrap_or_else(|error| {
            // Nothing useful can be done when standard error is closed.
            let _ = writeln!(stderr(), "error: {error}");
            ExitCode::from(BAD_ARGUMENTS)
        }),
        Err(message) => {
            let _ = message.print();
            ExitCode::from(if message.use_stderr() { BAD_ARGUMENTS } else { HEALTHY })
        }
    }
}

fn start(arguments: &Arguments) -> Result<ExitCode, InvalidOption> {
    let format = arguments.format.unwrap_or(if stdout().is_terminal() { Format::Text } else { Format::Json });
    if arguments.list_checks {
        print(&output::check_list(format));
        return Ok(ExitCode::from(HEALTHY));
    }
    let report = lmcheck_core::run(&arguments.options()?);
    print(&output::report(&report, format));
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
fn print(text: &str) {
    let mut out = stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}
