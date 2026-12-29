//! Results of tools that do not tell the model whether its call worked, so that it makes the call again.

use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_same_call, known_call};
use super::{CauseKind, parts};
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{role, text_of};
use crate::text::clean;

/// Words in the first lines of a result that say that something went wrong.
const FAILURES: [&str; 14] = [
    "error",
    "fail",
    "exception",
    "traceback",
    "not found",
    "no such",
    "denied",
    "refused",
    "rejected",
    "invalid",
    "unknown",
    "cannot",
    "could not",
    "unable",
];

/// Words that say that a call worked.
pub(super) const SUCCESSES: [&str; 11] = [
    "success", "saved", "done", "written", "wrote", "created", "updated", "deleted", "sent", "complete",
    "finished",
];

impl Investigation<'_> {
    /// Says clearly how the call ended that the model makes once more. A text that only says that there was a result must
    /// not help as well, or the model is led by something else in the result.
    pub(super) fn is_result_unclear(&mut self) -> Result<bool, Failure> {
        let Some((index, tool)) = self.repeated_result() else { return Ok(false) };
        let text = self.chat.messages.get(index).and_then(text_of).unwrap_or_default();
        let place = parts::name_of_message(&self.chat, index);
        let has_failed = says_failure(&text);
        if !has_failed && has_word(&text, &SUCCESSES) {
            // It says so already.
            return Ok(false);
        }
        let (clear, change) = if has_failed {
            let more = "The same call will fail again. Change its arguments, or tell the user what is wrong.";
            (
                format!("{text}\n{more}"),
                format!("With words in {place} that say that the same call will fail again"),
            )
        } else {
            let more = format!("The call of {tool} worked. This step is done and must not be repeated.");
            (format!("{text}\n{more}"), format!("With words in {place} that say that the call worked"))
        };
        let with = |text: &str| {
            let mut chat = self.chat.clone();
            if let Some(message) = chat.messages.get_mut(index) {
                parts::set_text(message, text);
            }
            chat
        };
        let (clear, silent) = (with(&clear), with("The tool has answered."));
        if !self.try_change(&clear, change)? {
            return Ok(false);
        }
        if self.lab.may_help(&silent, &format!("With nothing in {place} but that there was an answer"))? {
            return Ok(false);
        }
        let (summary, text) = if has_failed {
            (
                format!(
                    "The error in {place} does not tell the model that the same call must fail again, so it sends it once \
                     more."
                ),
                "Let the error say what has to be different, or that there is no use in another attempt. After the same call \
                 fails twice, let the app stop.",
            )
        } else {
            (
                format!(
                    "The text in {place} does not tell the model that its call worked, so it sends it once more."
                ),
                "Let the tool say in words what it has done and that nothing is left to do, not only \"ok\" or its data.",
            )
        };
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// The last result of the tool that the model calls again, and the name of the tool.
    fn repeated_result(&self) -> Option<(usize, String)> {
        let again = match &self.lab.mistake {
            Mistake::Repeated(call) => call.name.clone(),
            Mistake::Contains(words) => {
                let calls = &self.lab.recorded.as_ref()?.calls;
                let call = calls.iter().find(|call| call.name == *words)?;
                let earlier =
                    self.chat.messages.iter().filter_map(|one| one.get("tool_calls")?.as_array()).flatten();
                earlier.filter_map(known_call).find(|earlier| is_same_call(earlier, call))?.name
            }
            _ => return None,
        };
        let index = last_result_of(&self.chat, &again)?;
        Some((index, clean(&again, 60)))
    }
}

/// The last result of a tool in the step that the model has just made.
fn last_result_of(chat: &Chat, tool: &str) -> Option<usize> {
    let last = chat.messages.iter().rposition(|message| message.get("tool_calls").is_some())?;
    let calls = chat.messages.get(last)?.get("tool_calls")?.as_array()?;
    let mut results = chat.messages.iter().enumerate().skip(last + 1);
    let results: Vec<_> = results.by_ref().take_while(|(_, message)| role(message) == "tool").collect();
    if last + 1 + results.len() != chat.messages.len() {
        // Somebody has said something since then.
        return None;
    }
    let is_of_tool = |message: &serde_json::Value, place: usize| {
        let id = message.get("tool_call_id").filter(|id| id.is_string());
        let call =
            calls.iter().find(|call| id.is_some() && call.get("id") == id).or_else(|| calls.get(place));
        call.and_then(known_call).is_some_and(|call| call.name == tool)
    };
    let mut found = results.iter().enumerate().rev();
    found.find(|(place, (_, message))| is_of_tool(message, *place)).map(|(_, (index, _))| *index)
}

pub(super) fn says_failure(text: &str) -> bool {
    has_word(text, &FAILURES)
}

/// Whether the beginning of a text has one of these words.
pub(super) fn has_word(text: &str, words: &[&str]) -> bool {
    let start = text.chars().take(300).collect::<String>().to_lowercase();
    words.iter().any(|word| start.contains(word))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{last_result_of, says_failure};
    use crate::engine::Chat;

    #[test]
    fn finds_the_result_of_the_call_by_its_id() {
        let call = |id: &str, name: &str| json!({"id": id, "function": {"name": name, "arguments": "{}"}});
        let result = |id: &str| json!({"role": "tool", "tool_call_id": id, "content": "ok"});
        let calls = json!({"role": "assistant", "tool_calls": [call("a", "save"), call("b", "read")]});
        let mut chat = Chat { messages: vec![calls, result("b"), result("a")], ..Chat::default() };
        assert_eq!(last_result_of(&chat, "save"), Some(2));
        assert_eq!(last_result_of(&chat, "read"), Some(1));
        assert_eq!(last_result_of(&chat, "look"), None);
        chat.messages.push(json!({"role": "user", "content": "Again"}) as Value);
        assert_eq!(last_result_of(&chat, "save"), None);
    }

    #[test]
    fn tells_an_error_from_data() {
        assert!(says_failure("Error: ENOENT, open 'a'"));
        assert!(!says_failure("{\"id\": 4, \"state\": \"queued\"}"));
    }
}
