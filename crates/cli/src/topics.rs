//! What each check is about, in words that need no knowledge of the checks.

/// Topics with their checks, in the order they are shown. A check that is missing here is shown with its id.
const TOPICS: [(&str, &[&str]); 11] = [
    ("tools", &["tools-disabled", "tools-rejected", "tools-not-rendered", "tool-details-not-rendered"]),
    ("tool calls", &["tool-call-as-text"]),
    ("tool results", &["tool-history-rejected", "tool-results-not-rendered"]),
    ("system prompt", &["system-prompt-not-rendered", "second-system-message"]),
    ("messages", &["messages-not-rendered"]),
    ("start of reply", &["no-generation-prompt"]),
    ("end of reply", &["template-marks-in-reply"]),
    ("long texts", &["forgets-long-text"]),
    ("context size", &["context-split", "context-too-small"]),
    ("graphics memory", &["cpu-offload"]),
    ("reply speed", &["model-reload", "prompt-unstable", "prompt-reread"]),
];

pub const TOOLS: &str = "tools";
pub const CONTEXT: &str = "context size";

/// Where something stops on its way from the app to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The server does not accept it.
    BeforeServer,
    /// The server accepts it, and the model does not get it.
    BeforeModel,
}

pub fn topic(id: &str) -> &str {
    TOPICS.iter().find(|(_, ids)| ids.contains(&id)).map_or(id, |(name, _)| name)
}

/// The topics of the checks, each once and in a fixed order.
pub fn topics<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut found: Vec<&str> = Vec::new();
    for id in ids {
        if !found.contains(&topic(id)) {
            found.push(topic(id));
        }
    }
    found.sort_by_key(|name| TOPICS.iter().position(|(known, _)| known == name).unwrap_or(TOPICS.len()));
    found
}

/// Where the fault of this check stops a request, if it stops one.
pub fn place(id: &str) -> Option<Place> {
    match id {
        "tools-disabled" | "tools-rejected" | "tool-history-rejected" => Some(Place::BeforeServer),
        "tools-not-rendered"
        | "tool-details-not-rendered"
        | "tool-results-not-rendered"
        | "system-prompt-not-rendered"
        | "messages-not-rendered"
        | "no-generation-prompt" => Some(Place::BeforeModel),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use lmcheck_core::list_checks;

    use super::{topic, topics};

    #[test]
    fn every_check_has_a_topic() {
        for check in list_checks() {
            assert_ne!(topic(check.id), check.id, "add {} to TOPICS", check.id);
        }
    }

    #[test]
    fn unknown_checks_come_last_with_their_id() {
        assert_eq!(
            topics(["new-check", "prompt-reread", "tools-disabled", "tools-rejected"]),
            ["tools", "reply speed", "new-check"]
        );
    }
}
