//! Finds faults in a local model server setup.
//!
//! [`run`] contacts one server, runs every check that applies and returns a [`Report`]. It never prints, never exits
//! the process and never changes anything on the server.

mod account;
mod checks;
mod count;
mod engine;
mod http;
mod options;
mod recall;
mod report;
mod session;
mod text;
mod tools;
mod why;

pub use checks::{CheckInfo, CheckKind, list_checks};
pub use engine::EngineChoice;
pub use http::{Failure, HttpTransport, Method, Reply, Request, Transport};
pub use options::{InvalidOption, Options};
pub use report::{
    ContextInfo, EngineInfo, ErrorCode, Evidence, Finding, Fix, FixKind, Level, Report, RunError,
    SCHEMA_VERSION, Skipped, report_schema,
};
pub use session::{
    Call, InvalidSession, ModelAnswer, Pace, Relay, RelayEvent, Session, Turn, why_read_again,
};
pub use text::{clean, group};
pub use why::{
    ATTEMPT_VERSION, Attempt, Cause, CauseKind, Control, EXPLANATION_VERSION, Edit, Explanation, Idea,
    MistakeInfo, Progress, Question, Trial, Verdict, answer_to_explain, attempt_schema, explain,
    explain_with, explanation_schema, try_idea, try_idea_with, visible_mistake, visibly_wrong,
};

/// Version of this tool, as written in every report.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Checks the server that `options` points to.
#[must_use]
pub fn run(options: &Options) -> Report {
    run_with(&HttpTransport::new(options), options)
}

/// Like [`run`], with a caller-supplied transport. Used to record and replay server replies.
#[must_use]
pub fn run_with(transport: &dyn Transport, options: &Options) -> Report {
    let started = std::time::Instant::now();
    let mut report = match engine::detect(transport, options) {
        Ok(engine) => checks::run_all(engine.as_ref(), transport, options),
        Err(failure) => Report::not_checked(&failure),
    };
    report.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    report
}
