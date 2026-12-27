//! Requests and replies in the form that all supported engines share: JSON over HTTP.

use serde_json::Value;

use super::{Answer, Refusal, RefusalReason};
use crate::http::{Failure, Reply, Request, Transport};
use crate::report::ErrorCode;

pub(super) struct Api<'a> {
    pub transport: &'a dyn Transport,
    /// What it means when this engine answers with status 503.
    pub unavailable: &'static str,
}

impl Api<'_> {
    /// Sends a request. Replies that end the run for every engine become failures.
    pub fn send(&self, request: &Request) -> Result<Reply, Failure> {
        let reply = self.transport.send(request)?;
        match reply.status {
            401 | 403 => Err(unauthorized()),
            503 => Err(Failure::new(ErrorCode::NotReady, self.unavailable)),
            _ => Ok(reply),
        }
    }

    pub fn get(&self, path: &str) -> Result<Value, Failure> {
        let reply = self.send(&Request::get(path))?;
        if !reply.is_success() {
            return Err(Failure::bad_reply(format!(
                "the server answered {path} with status {}",
                reply.status
            )));
        }
        parse(&reply)
    }

    /// Sends a request that the server may refuse. `error` finds the message in the body of a refusal, and `reason`
    /// interprets it.
    pub fn post(
        &self,
        path: &str,
        body: Value,
        error: fn(&Value) -> Option<&str>,
        reason: fn(&str) -> RefusalReason,
    ) -> Result<Answer<Value>, Failure> {
        let reply = self.send(&Request::post(path, body))?;
        let value = parse(&reply)?;
        if reply.is_success() {
            return Ok(Ok(value));
        }
        let message = error(&value).unwrap_or_default();
        let refusal =
            Refusal { status: reply.status, message: essence(message).to_owned(), reason: reason(message) };
        Ok(Err(refusal))
    }
}

pub(super) fn unauthorized() -> Failure {
    Failure::new(ErrorCode::Unauthorized, "the server needs a valid API key")
}

pub(super) fn parse(reply: &Reply) -> Result<Value, Failure> {
    reply.json().ok_or_else(|| Failure::bad_reply("the server sent a reply that is not JSON"))
}

/// Template errors quote the template over several lines and end with the cause.
fn essence(message: &str) -> &str {
    let last = message.trim_end().lines().next_back().unwrap_or(message);
    last.strip_prefix("Error: ").unwrap_or(last)
}

#[cfg(test)]
mod tests {
    use super::essence;

    #[test]
    fn keeps_the_cause_of_a_template_error() {
        assert_eq!(
            essence("While executing\n  ^\nError: Jinja Exception: no tools"),
            "Jinja Exception: no tools"
        );
        assert_eq!(essence("one line"), "one line");
        assert_eq!(essence(""), "");
    }
}
