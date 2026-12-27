use std::fs::File;
use std::io::{Read, stdin};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, ValueEnum};
use lmcheck_core::{EngineChoice, InvalidOption, Options};
use serde_json::Value;

const API_KEY_VARIABLE: &str = "LMCHECK_API_KEY";
const MAX_TOOLS_FILE: u64 = 16 * 1024 * 1024;

/// Says what is broken or slow in a local model setup, why, and how to fix it.
#[derive(Debug, Parser)]
#[command(
    name = "lmcheck",
    version,
    after_help = "Environment:\n  LMCHECK_API_KEY  key for the server, sent as a bearer token\n\n\
                  Exit codes:\n  0  no fault found\n  1  at least one fault found\n  2  the server could not be \
                  checked\n  3  bad arguments"
)]
pub struct Arguments {
    /// Address of the server, for example http://127.0.0.1:8080
    #[arg(long, value_name = "URL", required_unless_present = "list_checks")]
    url: Option<String>,

    /// Engine to expect at the address
    #[arg(long, value_enum, default_value_t = Engine::Auto)]
    engine: Engine,

    /// Model to check. Ollama needs it, llama-server only if it manages several models
    #[arg(long, value_name = "NAME")]
    model: Option<String>,

    /// Also run checks that generate text
    #[arg(long)]
    deep: bool,

    /// Tokens that every conversation should get, to find out why a model forgets
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    min_context: Option<u64>,

    /// JSON file with an array of the tool definitions that the app sends, or - for standard input
    #[arg(long, value_name = "FILE")]
    tools: Option<PathBuf>,

    /// Time limit for each request that does not use the model, in milliseconds. A whole run takes at most 30 seconds
    #[arg(long, value_name = "N", default_value_t = 5000, value_parser = clap::value_parser!(u64).range(1..))]
    timeout_ms: u64,

    /// Output format [default: text on a terminal, json otherwise]
    #[arg(long, value_enum)]
    pub format: Option<Format>,

    /// List every check and exit
    #[arg(long)]
    pub list_checks: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Json,
    Text,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Engine {
    Auto,
    LlamaServer,
    Ollama,
}

impl From<Engine> for EngineChoice {
    fn from(engine: Engine) -> Self {
        match engine {
            Engine::Auto => Self::Auto,
            Engine::LlamaServer => Self::LlamaServer,
            Engine::Ollama => Self::Ollama,
        }
    }
}

impl Arguments {
    /// Turns the arguments and the environment into options for a run.
    pub fn options(&self) -> Result<Options, InvalidOption> {
        let mut options = Options::new(self.url.as_deref().unwrap_or_default())?;
        options.engine = self.engine.into();
        options.model.clone_from(&self.model);
        options.deep = self.deep;
        options.min_context = self.min_context;
        options.timeout = Duration::from_millis(self.timeout_ms);
        if let Some(path) = &self.tools {
            options.set_tools(read_tools(path)?)?;
        }
        match std::env::var(API_KEY_VARIABLE) {
            Ok(key) if !key.trim().is_empty() => options.set_api_key(&key)?,
            Ok(_) | Err(std::env::VarError::NotPresent) => {}
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(InvalidOption::new(format!("{API_KEY_VARIABLE} is not valid text")));
            }
        }
        Ok(options)
    }
}

fn read_tools(path: &Path) -> Result<Value, InvalidOption> {
    let is_stdin = path.as_os_str() == "-";
    let name = if is_stdin { "standard input".into() } else { path.display().to_string() };
    let mut text = Vec::new();
    let source: std::io::Result<Box<dyn Read>> =
        if is_stdin { Ok(Box::new(stdin())) } else { File::open(path).map(|file| Box::new(file) as _) };
    source
        .and_then(|source| source.take(MAX_TOOLS_FILE + 1).read_to_end(&mut text))
        .map_err(|error| InvalidOption::new(format!("cannot read {name}: {error}")))?;
    if text.len() as u64 > MAX_TOOLS_FILE {
        return Err(InvalidOption::new(format!("{name} is larger than {} MB", MAX_TOOLS_FILE >> 20)));
    }
    // Windows editors and PowerShell add a byte order mark.
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&text);
    serde_json::from_slice(text)
        .map_err(|error| InvalidOption::new(format!("{name} is not valid JSON: {error}")))
}
