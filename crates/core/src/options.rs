use std::fmt;
use std::time::Duration;

use serde_json::Value;
use ureq::http::{HeaderValue, Uri};

use crate::engine::EngineChoice;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_TIME_LIMIT: Duration = Duration::from_secs(30);

/// What to check and how.
#[derive(Clone)]
pub struct Options {
    pub(crate) base_url: String,
    pub(crate) api_key: Option<HeaderValue>,
    pub(crate) tools: Vec<Value>,
    /// Which engine to expect.
    pub engine: EngineChoice,
    /// The model to check, for servers that hold more than one.
    pub model: Option<String>,
    /// Also run checks that generate text.
    pub deep: bool,
    /// Tokens of context the calling app needs.
    pub min_context: Option<u64>,
    /// Limit for each request that does not need the model.
    pub timeout: Duration,
    /// Limit for everything together.
    pub time_limit: Duration,
}

/// Explains which option is not usable. The text is meant for the person who set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidOption(String);

impl InvalidOption {
    /// `message` completes the sentence "error: ...".
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for InvalidOption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidOption {}

impl Options {
    /// Default options for the server at `url`. A trailing `/v1` or `/v1/chat/completions` is accepted, because many
    /// apps store these forms. A port alone, such as `8080`, means `http://127.0.0.1:8080`.
    ///
    /// # Errors
    /// The URL is not a plain `http` or `https` address, or its port is not valid.
    pub fn new(url: &str) -> Result<Self, InvalidOption> {
        Ok(Self {
            base_url: normalise_url(url)?,
            api_key: None,
            tools: Vec::new(),
            engine: EngineChoice::Auto,
            model: None,
            deep: false,
            min_context: None,
            timeout: DEFAULT_TIMEOUT,
            time_limit: DEFAULT_TIME_LIMIT,
        })
    }

    /// The full address of the server, without the forms that apps add to it.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.base_url
    }

    /// Sets the key that is sent as a bearer token.
    ///
    /// # Errors
    /// The key contains characters that are not allowed in a header.
    pub fn set_api_key(&mut self, key: &str) -> Result<(), InvalidOption> {
        let mut header = HeaderValue::from_str(&format!("Bearer {}", key.trim())).map_err(|_| {
            InvalidOption("the API key contains characters that cannot be sent in a header".into())
        })?;
        header.set_sensitive(true);
        self.api_key = Some(header);
        Ok(())
    }

    /// Sets the calling app's own tool definitions, in the format of the chat completions API.
    ///
    /// # Errors
    /// `tools` is not an array of objects that each have a function name.
    pub fn set_tools(&mut self, tools: Value) -> Result<(), InvalidOption> {
        let Value::Array(tools) = tools else {
            return Err(InvalidOption("the tools must be a JSON array".into()));
        };
        if let Some(index) = tools.iter().position(|tool| tool_name(tool).is_none()) {
            return Err(InvalidOption(format!(
                "tool {} does not have the form {{\"type\": \"function\", \"function\": {{\"name\": ...}}}}",
                index + 1
            )));
        }
        self.tools = tools;
        Ok(())
    }
}

pub(crate) fn tool_name(tool: &Value) -> Option<&str> {
    tool.pointer("/function/name")?.as_str().filter(|name| !name.is_empty())
}

fn normalise_url(url: &str) -> Result<String, InvalidOption> {
    let invalid = |reason: &str| InvalidOption(format!("the address {reason}"));
    let url = url.trim();
    let without_host = url.strip_prefix(':').unwrap_or(url);
    let port = without_host.split('/').next().unwrap_or_default();
    let url = if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) {
        // Not localhost, which can mean ::1 while the server listens on 127.0.0.1 only.
        format!("http://127.0.0.1:{without_host}")
    } else if url.contains("://") {
        url.to_owned()
    } else {
        format!("http://{url}")
    };
    let uri: Uri = url.parse().map_err(|_| invalid("is not valid"))?;
    if !matches!(uri.scheme_str(), Some("http" | "https")) {
        return Err(invalid("must start with http:// or https://"));
    }
    let host = uri.host().unwrap_or_default();
    if host.is_empty() {
        return Err(invalid("has no host"));
    }
    let authority = uri.authority().map_or("", |authority| authority.as_str());
    if authority.contains('@') {
        return Err(invalid("must not contain a user name or password"));
    }
    if authority != host && uri.port_u16().is_none_or(|port| port == 0) {
        return Err(invalid(
            "has no valid port; ports go from 1 to 65535, and a model is named with --model",
        ));
    }
    if uri.query().is_some() || url.contains('#') {
        return Err(invalid("must not contain a query or fragment"));
    }
    let base = url.trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    Ok(base.strip_suffix("/v1").unwrap_or(base).trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Options, normalise_url};

    #[test]
    fn accepts_the_forms_apps_store() {
        for (given, expected) in [
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:8080/", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:8080/v1", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:8080/v1/", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:8080/v1/chat/completions", "http://127.0.0.1:8080"),
            ("localhost:8080", "http://localhost:8080"),
            ("http://[::1]:8080", "http://[::1]:8080"),
            ("https://host/llm/v1", "https://host/llm"),
            ("8080", "http://127.0.0.1:8080"),
            (":8080", "http://127.0.0.1:8080"),
            (" 11434 ", "http://127.0.0.1:11434"),
            ("8080/v1", "http://127.0.0.1:8080"),
            (":8080/", "http://127.0.0.1:8080"),
        ] {
            assert_eq!(normalise_url(given).as_deref(), Ok(expected), "{given}");
        }
    }

    #[test]
    fn rejects_unusable_urls() {
        for url in [
            "",
            "ftp://host",
            "http://",
            "http://user:secret@host",
            "http://host/?a=b",
            "http://host/#a",
            "a b",
            "0",
            "65536",
            ":",
            "localhost:99999",
            "localhost:abc",
            "http://user:secret@host:abc",
            "qwen3:4b",
        ] {
            let error = normalise_url(url).expect_err(url);
            assert!(!error.to_string().contains("secret"));
        }
    }

    #[test]
    fn rejects_tools_without_a_name() {
        let mut options = Options::new("http://localhost").unwrap();
        assert!(options.set_tools(json!({})).is_err());
        assert!(options.set_tools(json!([{"type": "function", "function": {}}])).is_err());
        assert!(options.set_tools(json!([{"type": "function", "function": {"name": "read"}}])).is_ok());
    }

    #[test]
    fn rejects_keys_that_would_break_the_header() {
        let mut options = Options::new("http://localhost").unwrap();
        assert!(options.set_api_key("a\r\nX-Other: b").is_err());
        assert!(options.set_api_key("key\n").is_ok());
    }
}
