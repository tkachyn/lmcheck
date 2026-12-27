use super::probes::{Probes, question};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "no-generation-prompt",
        kind: CheckKind::Quick,
        summary: "The prompt never tells the model that it is its turn",
    },
    cause: None,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.engine.cannot_render() {
        return Ok(Outcome::Skipped(reason));
    }
    let render = |add| {
        let chat = Chat { messages: vec![question()], add_generation_prompt: Some(add), ..Chat::default() };
        probes.engine.render(&chat)
    };
    let (Ok(with), Ok(without)) = (render(true)?, render(false)?) else {
        return Ok(Outcome::Skipped("the server refused a plain message"));
    };
    if with != without {
        return Ok(Outcome::Passed);
    }
    Ok(Outcome::Found(Fault {
        level: Level::Likely,
        title: "The prompt does not tell the model that it is its turn",
        detail:
            "The chat template ignores the request to open the model's reply, so the model may continue the \
                 user's message instead of answering it. A few models need no such marker."
                .to_owned(),
        evidence: vec![("characters_added", 0_u64.into())],
        fix: probes.engine.fix(&Remedy::CorrectTemplate),
    }))
}
