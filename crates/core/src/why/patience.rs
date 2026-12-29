//! An app, or a program on the way, that closes the connection before the answer is complete.

use std::time::{Duration, Instant};

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, contains};
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{Session, Turn};

/// Seconds after which programs usually give up.
const LIMITS: [u64; 17] = [10, 15, 20, 30, 45, 60, 90, 100, 120, 150, 180, 240, 300, 600, 900, 1200, 1800];

/// Whether nothing came back, or not all of it.
fn has_no_end(turn: &Turn) -> bool {
    turn.answer.as_ref().is_none_or(|answer| answer.is_unfinished && answer.refusal.is_none())
}

/// The limit after which the connection was closed. A person who stops an answer does not do so exactly after a minute, or
/// twice after the same time.
fn limit(turn: &Turn, earlier: &[Turn]) -> Option<Duration> {
    /// What a program needs to notice that the time is up.
    const DELAY: u64 = 300;
    const SHORTEST: u64 = 5000;
    /// Before that, somebody who reads along may have stopped the answer.
    const LONG: u64 = 60_000;
    let time = turn.duration_ms;
    if !has_no_end(turn) || time < SHORTEST {
        return None;
    }
    let usual =
        LIMITS.iter().map(|seconds| seconds * 1000).find(|limit| (*limit..limit + DELAY).contains(&time));
    let usual = usual.filter(|limit| turn.answer.is_none() || *limit >= LONG);
    let is_same = |other: &Turn| has_no_end(other) && other.duration_ms.abs_diff(time) <= time / 100;
    let again = earlier.iter().any(is_same).then_some(time);
    usual.or(again).map(Duration::from_millis)
}

/// The number of the first request whose connection was closed after such a limit.
pub(super) fn given_up(session: &Session) -> Option<usize> {
    let turns = session.turns.iter().enumerate();
    let mut found =
        turns.filter(|(index, turn)| limit(turn, session.turns.get(..*index).unwrap_or_default()).is_some());
    found.next().map(|(index, _)| index + 1)
}

fn in_words(time: Duration) -> String {
    match time.as_secs_f64().round() {
        1.0 => "1 second".to_owned(),
        seconds => format!("{seconds} seconds"),
    }
}

impl Investigation<'_> {
    /// Whether the app did not wait long enough for an answer that the model does give.
    pub(super) fn has_given_up(&mut self) -> Result<bool, Failure> {
        let Some(limit) = limit(self.turn, self.earlier) else { return Ok(false) };
        if self.question.wrong.is_some() {
            return Ok(false);
        }
        let start = Instant::now();
        /// More than most answers have, and an app that waits for the end of more has another problem.
        const MUCH: u64 = 4096;
        let before = self.lab.allow(MUCH);
        let answer = self.lab.answer(&self.chat, 1);
        self.lab.allow(before);
        let answer = answer?;
        let needed = start.elapsed();
        let is_empty =
            answer.calls.is_empty() && answer.text.trim().is_empty() && answer.reasoning.trim().is_empty();
        let is_expected = self.question.expected.as_ref().is_none_or(|words| contains(&answer, words));
        // A model that never stops needs no more time.
        if answer.is_cut_off || answer.refusal.is_some() || answer.is_unfinished || is_empty || !is_expected {
            return Ok(false);
        }
        self.lab.mistake = Mistake::Unfinished;
        self.tell_mistake(&answer);
        let came = if self.turn.answer.is_some() {
            "before the answer was complete"
        } else {
            "before any answer came"
        };
        self.conclude(
            CauseKind::AnswerChanged,
            format!(
                "The connection was closed after {}, {came}. That is a time limit of your app, or of a program between it \
                 and the server. The model does answer this request if somebody waits.",
                in_words(limit)
            ),
            advice(
                FixKind::Request,
                "Raise the time limit for requests in your app, or let it ask for the answer in pieces (\"stream\": true), so \
                 that something arrives early. Long prompts and long answers need the most time.",
                false,
            ),
        );
        self.is_only_likely();
        self.result.also.push(if needed < limit / 2 {
            format!(
                "The same request took {} now. When the session was recorded, the server may have been busy, or was still \
                 loading the model.",
                in_words(needed.max(Duration::from_secs(1)))
            )
        } else {
            format!("The same request took {} now.", in_words(needed))
        });
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::{given_up, limit};
    use crate::session::{ModelAnswer, Session, Turn};

    fn turn(duration_ms: u64, answer: Option<ModelAnswer>) -> Turn {
        Turn {
            path: "/v1/chat/completions".to_owned(),
            request: json!({"messages": []}),
            answer,
            duration_ms,
        }
    }

    #[test]
    fn knows_a_limit_from_its_length_or_from_a_second_time() {
        let stopped = || Some(ModelAnswer { status: 200, is_unfinished: true, ..ModelAnswer::default() });
        assert_eq!(limit(&turn(60_012, None), &[]), Some(Duration::from_secs(60)));
        assert_eq!(limit(&turn(30_100, None), &[]), Some(Duration::from_secs(30)));
        assert_eq!(limit(&turn(120_100, stopped()), &[]), Some(Duration::from_secs(120)));
        // Somebody pressed a key, the server was not there, or the answer came.
        assert_eq!(limit(&turn(37_000, stopped()), &[]), None);
        assert_eq!(limit(&turn(30_100, stopped()), &[]), None);
        assert_eq!(limit(&turn(30_600, None), &[]), None);
        assert_eq!(limit(&turn(3, None), &[]), None);
        assert_eq!(limit(&turn(60_012, Some(ModelAnswer::default())), &[]), None);
        assert_eq!(limit(&turn(37_000, None), &[turn(37_050, None)]), Some(Duration::from_secs(37)));
        assert_eq!(limit(&turn(37_000, None), &[turn(37_050, Some(ModelAnswer::default()))]), None);
        let session = Session { server: None, turns: vec![turn(900, stopped()), turn(120_100, None)] };
        assert_eq!(given_up(&session), Some(2));
    }
}
