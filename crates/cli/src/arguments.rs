use std::fs::File;
use std::io::{Read, stdin};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::builder::{NonEmptyStringValueParser, Styles};
use clap::{ArgAction, Parser, ValueEnum};
use lmcheck_core::{EngineChoice, InvalidOption, Options, clean};
use serde_json::Value;

use crate::page::{FAULT, STRONG};

const API_KEY_VARIABLE: &str = "LMCHECK_API_KEY";
const MAX_TOOLS_FILE: u64 = 16 * 1024 * 1024;

/// Shown by the help and by the error about a missing address.
const EXAMPLES: &str = "  \u{1b}[1mlmcheck 9931\u{1b}[0m                    llama-server
  \u{1b}[1mlmcheck 11434 --model qwen3:4b\u{1b}[0m  Ollama";

const HELP: &str = "{about}\n\n{usage-heading} {usage}\n\n{before-help}{all-args}{after-help}";

const AFTER_HELP: &str = "\u{1b}[1mEnvironment:\u{1b}[0m
  \u{1b}[1mLMCHECK_API_KEY\u{1b}[0m        Key for the server, sent as a bearer token

\u{1b}[1mExit codes:\u{1b}[0m
  0  no fault found
  1  a fault was found
  2  the server could not be checked
  3  bad arguments";

const STYLES: Styles =
    Styles::styled().header(STRONG).usage(STRONG).literal(STRONG).valid(STRONG).invalid(STRONG).error(FAULT);

/// Says what is broken or slow in a local model setup, why, and how to fix it.
#[derive(Debug, Parser)]
#[command(
    name = "lmcheck",
    bin_name = "lmcheck",
    version,
    styles = STYLES,
    max_term_width = 79,
    override_usage = "lmcheck <ADDRESS> [OPTIONS]",
    help_template = HELP,
    before_help = EXAMPLES,
    after_help = AFTER_HELP,
    disable_help_flag = true,
    disable_version_flag = true
)]
pub struct Arguments {
    /// Address of the server, or only the port on this computer
    #[arg(help_heading = "Server", conflicts_with = "url", display_order = 1)]
    address: Option<String>,

    /// Model to check. Ollama needs it, llama-server only if it manages several models
    #[arg(help_heading = "Server", long, value_name = "NAME", display_order = 2)]
    #[arg(value_parser = NonEmptyStringValueParser::new())]
    model: Option<String>,

    /// auto, llama-server or ollama [default: auto]
    #[arg(help_heading = "Server", long, value_enum, default_value_t = Engine::Auto)]
    #[arg(hide_possible_values = true, hide_default_value = true, display_order = 3)]
    engine: Engine,

    /// Limit for each request that does not use the model, in milliseconds
    #[arg(help_heading = "Server", long, value_name = "N", default_value_t = 5000)]
    #[arg(value_parser = milliseconds, display_order = 4)]
    timeout_ms: u64,

    /// The address as an option, for scripts
    #[arg(help_heading = "Server", long, value_name = "URL", display_order = 5)]
    url: Option<String>,

    /// Also run the checks that use the model. A whole run takes at most 30 seconds
    #[arg(help_heading = "Checks", long)]
    pub deep: bool,

    /// Tokens that every conversation of your app needs. Finds out why a model forgets
    #[arg(help_heading = "Checks", long, value_name = "N", value_parser = token_count)]
    min_context: Option<u64>,

    /// JSON array of the tool definitions that your app sends, or - for standard input
    #[arg(help_heading = "Checks", long, value_name = "FILE")]
    pub tools: Option<PathBuf>,

    /// List every check and exit
    #[arg(help_heading = "Checks", long)]
    pub list_checks: bool,

    /// text or json [default: text on a terminal, else json]
    #[arg(help_heading = "Output", long, value_enum, hide_possible_values = true)]
    pub format: Option<Format>,

    /// Print help
    #[arg(help_heading = "Output", short, long, action = ArgAction::Help)]
    help: Option<bool>,

    /// Print version
    #[arg(help_heading = "Output", short = 'V', long, action = ArgAction::Version)]
    version: Option<bool>,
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
    /// The address as it was given.
    fn server(&self) -> Result<&str, InvalidOption> {
        match (&self.address, &self.url) {
            (Some(word), _) if !looks_like_address(word) => {
                Err(InvalidOption::new(format!("'{}' is not an address\n\n{EXAMPLES}", clean(word, 60))))
            }
            (Some(address), _) | (None, Some(address)) => Ok(address),
            (None, None) => Err(InvalidOption::new(format!(
                "no address given\n\n{EXAMPLES}\n\nThese are the usual ports. Older versions of\n\
                 llama-server use 8080. Each server prints its address\n\
                 when it starts. `ollama list` shows the models.\n\nMore: lmcheck --help"
            ))),
        }
    }

    /// Turns the arguments and the environment into options for a run.
    pub fn options(&self) -> Result<Options, InvalidOption> {
        let mut options = Options::new(self.server()?)?;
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

/// Tells an address from a mistyped word, which must not be looked up as the name of a computer.
fn looks_like_address(word: &str) -> bool {
    let is_port = word.bytes().all(|byte| byte.is_ascii_digit());
    is_port || word.eq_ignore_ascii_case("localhost") || word.contains(['.', ':', '/', '@'])
}

fn milliseconds(text: &str) -> Result<u64, &'static str> {
    text.parse().ok().filter(|time| *time > 0).ok_or("give a whole number of milliseconds, such as 5000")
}

fn token_count(text: &str) -> Result<u64, &'static str> {
    text.parse().ok().filter(|tokens| *tokens > 0).ok_or("give a whole number of tokens, such as 32768")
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
