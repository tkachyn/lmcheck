use std::time::Duration;

use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::report::{Evidence, Level};

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "model-reload",
        kind: CheckKind::Deep,
        summary: "The server loads the model again for every request",
    },
    causes: &[],
    is_slow: false,
    run,
};

/// Ollama 0.40.26 took about 1 ms for a request to a loaded model, and at least 560 ms to load a model of 40 MB.
const LOAD_LIMIT: Duration = Duration::from_millis(250);

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let evidence = match probes.engine.unloads_at_once() {
        None => return Ok(Outcome::Skipped("this engine keeps the model loaded")),
        Some(true) => vec![("loaded_after_request", Evidence::from("no"))],
        Some(false) => {
            let (first, second) = match probes.two_turns()? {
                Ok(turns) => turns,
                Err(reason) => return Ok(Outcome::Skipped(reason)),
            };
            let (Some(first), Some(second)) = (first.load, second.load) else {
                return Ok(Outcome::Skipped("the server does not report how long it loads the model"));
            };
            if first < LOAD_LIMIT || second < LOAD_LIMIT {
                return Ok(Outcome::Passed);
            }
            let milliseconds = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
            vec![
                ("first_load_ms", milliseconds(first).into()),
                ("second_load_ms", milliseconds(second).into()),
            ]
        }
    };
    Ok(Outcome::Found(Fault {
        level: Level::Likely,
        title: "The server loads the model again for every request",
        detail: "The model does not stay in memory between requests, so every reply starts with loading it."
            .to_owned(),
        evidence,
        fix: probes.engine.fix(&Remedy::KeepLoaded),
    }))
}
