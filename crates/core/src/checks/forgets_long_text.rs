use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::recall::{ANSWER_TOKENS, LONG, Tasks, cannot_judge, go_on, remembers};
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "forgets-long-text",
        kind: CheckKind::Deep,
        summary: "The model cannot repeat a list that it has just read, because a setting damages it",
    },
    causes: &["template-marks-in-reply"],
    is_slow: true,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let engine = probes.engine;
    if let Some(reason) = cannot_judge(engine) {
        return Ok(Outcome::Skipped(reason));
    }
    if let Some(reason) = probes.server_busy()? {
        return Ok(Outcome::Skipped(reason));
    }
    let remembers = remembers(&Tasks {
        ask: &|chat| Ok(engine.ask(chat, ANSWER_TOKENS)?.ok().map(|reply| reply.text)),
        go_on: &|chat, beginning| go_on(engine, chat, beginning),
    })?;
    Ok(match remembers {
        Some(true) => Outcome::Passed,
        None => Outcome::Skipped("the model does not answer simple questions"),
        Some(false) => Outcome::Found(Fault {
            level: Level::Likely,
            title: "The model loses track of longer texts",
            detail: format!(
                "It answered a simple question, but failed twice to repeat a list of {LONG} words. Healthy models can \
                 do this, also very small ones. The server probably runs the model with a setting that damages it, such as a \
                 cache with too few bits."
            ),
            evidence: vec![("words", (LONG as u64).into())],
            fix: engine.fix(&Remedy::RestoreModel),
        }),
    })
}
