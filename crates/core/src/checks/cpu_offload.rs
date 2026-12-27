use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Remedy, Residency};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "cpu-offload",
        kind: CheckKind::Quick,
        summary: "Part of the model runs on the CPU because it does not fit in graphics memory",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let residency = match probes.engine.residency() {
        Ok(residency) => residency,
        Err(reason) => return Ok(Outcome::Skipped(reason)),
    };
    let Some(percent) = percent_on_cpu(residency) else { return Ok(Outcome::Passed) };
    let evidence = vec![
        ("percent_on_cpu", percent.into()),
        ("model_mb", (residency.total / 1_000_000).into()),
        ("graphics_memory_mb", (residency.on_gpu / 1_000_000).into()),
    ];
    Ok(Outcome::Found(if residency.on_gpu == 0 {
        Fault {
            // Many computers have no graphics card that the engine could use.
            level: Level::Different,
            title: "The model runs entirely on the CPU",
            detail:
                "No part of the model is in graphics memory. Replies are much slower than on a graphics card."
                    .to_owned(),
            evidence,
            fix: probes.engine.fix(&Remedy::EnableGpu),
        }
    } else {
        Fault {
            // Ollama 0.40.26 takes the memory of Intel processors with AMX for graphics memory, and nothing in its API
            // shows the difference.
            level: Level::Likely,
            title: "Part of the model runs on the CPU",
            detail: format!(
                "The server reports that {percent}% of the model is not in graphics memory. This part runs on the CPU, \
                 which slows down every reply. If this computer has no graphics card, ignore this: some versions of \
                 Ollama count ordinary memory as graphics memory on server processors with AMX."
            ),
            evidence,
            fix: probes.engine.fix(&Remedy::FitOnGpu),
        }
    }))
}

/// The share outside graphics memory, rounded up so that a small part is not reported as nothing.
fn percent_on_cpu(residency: Residency) -> Option<u64> {
    let on_cpu = residency.total.saturating_sub(residency.on_gpu);
    let percent = u128::from(on_cpu).saturating_mul(100).div_ceil(u128::from(residency.total.max(1)));
    u64::try_from(percent).ok().filter(|percent| *percent > 0)
}

#[cfg(test)]
mod tests {
    use super::{Residency, percent_on_cpu};

    #[test]
    fn share_on_the_cpu() {
        let percent = |total, on_gpu| percent_on_cpu(Residency { total, on_gpu });
        assert_eq!(percent(1000, 1000), None);
        assert_eq!(percent(1000, 1200), None);
        assert_eq!(percent(1000, 999), Some(1));
        assert_eq!(percent(1000, 700), Some(30));
        assert_eq!(percent(u64::MAX, 0), Some(100));
    }
}
