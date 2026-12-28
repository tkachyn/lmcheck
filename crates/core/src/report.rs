//! The JSON report. These types are the source of the published schema.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::{Deserialize, Serialize};

use crate::VERSION;
use crate::http::Failure;
use crate::text::clean;

/// Version of the report format.
pub const SCHEMA_VERSION: u32 = 1;

const MAX_TEXT: usize = 300;

/// The result of one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Report {
    /// Version of this format. Fields can be added within a version, but never removed or changed.
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema: u32,
    /// Version of the tool that wrote the report.
    pub tool_version: String,
    /// The engine that answered, or null if none was recognised.
    pub engine: Option<EngineInfo>,
    /// The model that was checked, if known.
    pub model: Option<String>,
    /// The context of the model, or null if the server does not report it, for example because the model is not
    /// loaded.
    pub context: Option<ContextInfo>,
    /// How long the run took.
    pub duration_ms: u64,
    /// Faults, most important first.
    pub findings: Vec<Finding>,
    /// Ids of checks that found no fault.
    pub passed: Vec<String>,
    /// Checks that did not run.
    pub skipped: Vec<Skipped>,
    /// Why the run could not be completed, or null.
    pub error: Option<RunError>,
}

/// The program that serves the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EngineInfo {
    pub name: String,
    pub version: Option<String>,
}

/// How long conversations can be, in tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContextInfo {
    /// What one conversation gets.
    pub per_conversation: u64,
    /// What the model supports, if known.
    pub supported_by_model: Option<u64>,
}

/// One fault.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Finding {
    /// Permanent id of the check.
    pub id: String,
    pub level: Level,
    /// One line for a notification.
    pub title: String,
    /// What was observed and what it means.
    pub detail: String,
    /// Measured values behind the finding. Never contains prompts, messages or tool contents.
    pub evidence: BTreeMap<String, Evidence>,
    pub fix: Fix,
    /// Ids of checks whose fault is a consequence of this one.
    pub related: Vec<String>,
}

/// How certain a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    /// Observed directly in what the running engine produced.
    Proven,
    /// Inferred from what the engine produced.
    Likely,
    /// Does not match a reference, which can be deliberate.
    Different,
}

/// A measured value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Evidence {
    Count(u64),
    Ratio(f64),
    Text(String),
}

impl From<u64> for Evidence {
    fn from(value: u64) -> Self {
        Self::Count(value)
    }
}

impl From<usize> for Evidence {
    fn from(value: usize) -> Self {
        Self::Count(value as u64)
    }
}

impl From<f64> for Evidence {
    fn from(value: f64) -> Self {
        Self::Ratio(value)
    }
}

impl From<&str> for Evidence {
    fn from(value: &str) -> Self {
        Self::Text(clean(value, MAX_TEXT))
    }
}

/// How to correct a fault. The tool never applies it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Fix {
    pub kind: FixKind,
    pub summary: String,
    /// Options or a setting to use, with placeholders in angle brackets. Null if there is no single one.
    pub command: Option<String>,
    /// Whether the server has to be started again.
    pub needs_restart: bool,
    /// Whether the fix was tried on this server and worked: the prompt then contained what had been missing or, for the
    /// cause of a wrong answer, the mistake was gone.
    #[serde(default)]
    pub tried: bool,
}

impl Fix {
    /// The model cannot hold what the app needs, whatever the settings.
    pub(crate) fn longer_context_model(supported: u64) -> Self {
        Self {
            kind: FixKind::Model,
            summary: format!(
                "The model supports at most {supported} tokens. Choose one with a longer context."
            ),
            command: None,
            needs_restart: true,
            tried: false,
        }
    }

    /// Something that the calling app can change in its requests and that helped when it was tried, and what else to
    /// do.
    pub(crate) fn tried_in_request(advice: &str, otherwise: &str) -> Self {
        let summary = format!("{advice} Tried on this server: it then reaches the model. {otherwise}");
        Self {
            kind: FixKind::Request,
            summary: summary.trim_end().to_owned(),
            command: None,
            needs_restart: false,
            tried: true,
        }
    }
}

/// What has to change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(transform = open_list)]
#[serde(rename_all = "kebab-case")]
pub enum FixKind {
    /// The chat template.
    Template,
    /// An option of the server.
    Option,
    /// The choice of model.
    Model,
    /// The request the calling app sends.
    Request,
    /// The cause is not known.
    Unknown,
}

/// A check that did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Skipped {
    pub id: String,
    pub reason: String,
}

/// Why a run could not be completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(transform = open_list)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    /// Nothing accepted the connection.
    Unreachable,
    /// The connection broke before the reply was complete.
    ConnectionLost,
    /// A request or the whole run took too long.
    Timeout,
    /// The server refused the API key, or needs one.
    Unauthorized,
    /// The reply was not in the expected format, or was too large.
    BadReply,
    /// The server is not an engine this tool knows.
    UnknownEngine,
    /// The server is a known engine that this tool cannot check.
    UnsupportedEngine,
    /// The server is still starting or loading a model.
    NotReady,
    /// The server holds several models and none was chosen.
    ModelRequired,
    /// The chosen model does not exist or is not loaded.
    ModelNotAvailable,
    /// The recorded session does not contain what is needed to explain the answer.
    BadSession,
}

/// Lets a list of values grow within a version of the format, without breaking programs that check the schema.
pub(crate) fn open_list(schema: &mut schemars::Schema) {
    let Some(serde_json::Value::Array(mut values)) = schema.remove("oneOf") else { return };
    values.push(serde_json::json!({
        "description": "Later versions can add values. Treat one that you do not know as the most general case.",
        "type": "string"
    }));
    schema.insert("anyOf".to_owned(), values.into());
}

/// The JSON schema of [`Report`].
#[must_use]
pub fn report_schema() -> serde_json::Value {
    let settings = SchemaSettings::draft2020_12().for_serialize();
    settings.into_generator().into_root_schema_for::<Report>().to_value()
}

impl Report {
    pub(crate) fn new(engine: Option<EngineInfo>, model: Option<String>) -> Self {
        Self {
            schema: SCHEMA_VERSION,
            tool_version: VERSION.to_owned(),
            engine,
            model,
            context: None,
            duration_ms: 0,
            findings: Vec::new(),
            passed: Vec::new(),
            skipped: Vec::new(),
            error: None,
        }
    }

    /// A report for a run that ended before any check could start.
    pub(crate) fn not_checked(failure: &Failure) -> Self {
        let mut report = Self::new(None, None);
        report.skipped = crate::checks::list_checks()
            .map(|check| Skipped { id: check.id.to_owned(), reason: "could not check the server".to_owned() })
            .collect();
        report.error = Some(failure.into());
        report
    }
}

impl From<&Failure> for RunError {
    fn from(failure: &Failure) -> Self {
        Self { code: failure.code, message: clean(&failure.message, MAX_TEXT) }
    }
}
