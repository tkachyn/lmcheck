use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, stdin};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::builder::{NonEmptyStringValueParser, Styles};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use culp_core::{EngineChoice, InvalidOption, Options, Question, clean};
use serde_json::Value;

use crate::app::in_shell;
use crate::page::{FAULT, STRONG};
use crate::session::Reply;
use crate::text::is_this_computer;
use crate::why::Search;

const API_KEY_VARIABLE: &str = "CULP_API_KEY";
const DEFAULT_RUNS: u32 = 5;
const DEFAULT_MINUTES: u64 = 15;
/// For someone who can stop the program.
const NO_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_TOOLS_FILE: u64 = 16 * 1024 * 1024;

/// The three things to do, for the help and for someone who types only the name of the program.
pub const OVERVIEW: &str =
    "  \u{1b}[1mculp record 11434 -- opencode\u{1b}[0m  start your app and write down its answers
  \u{1b}[1mculp why\u{1b}[0m                       find out why one of them was wrong
  \u{1b}[1mculp 11434 --model qwen3:4b\u{1b}[0m    check only the server, without an app

11434 is the usual port of Ollama. llama-server uses 9931, older versions 8080.";

/// Shown by the errors about an address.
const EXAMPLES: &str = "  \u{1b}[1mculp 9931\u{1b}[0m                    llama-server
  \u{1b}[1mculp 11434 --model qwen3:4b\u{1b}[0m  Ollama";

const HELP: &str = "{about}\n\n{before-help}{all-args}{after-help}";

const COMMAND_HELP: &str = "{about}\n\n{usage-heading} {usage}\n\n{all-args}{after-help}";

const RECORD_HELP: &str = "\
Your app talks to culp, and culp passes everything on to the server and
back. It keeps the requests and answers in a file on this computer, but no keys.

With an app after --, culp starts it and replaces the address of the server
for this run: in the settings of OpenCode and Codex, in the arguments of the app
and in the variables it gets. Its files are not changed. The exit code is that
of the app.

Without an app, set the address that culp shows in your app, and press
Ctrl-C here when you are done.

  \u{1b}[1mculp record 11434 -- opencode\u{1b}[0m
  \u{1b}[1mculp record 11434 -- codex --oss\u{1b}[0m
  \u{1b}[1mculp record 11434 -- ollama run qwen3:4b\u{1b}[0m
  \u{1b}[1mculp record 9931\u{1b}[0m";

const WHY_HELP: &str = "\
It sends the same request to the server again to see how often the answer is
wrong. Then it changes one thing at a time and counts again. This can take
minutes, because the model has to answer many times. Nothing on the server is
changed.

A search that was stopped or ran out of time goes on with culp why --continue.
After a change to the server, start a new one instead.

\u{1b}[1mExit codes:\u{1b}[0m
  0  finished
  2  could not finish
  3  bad arguments";

const BRIEF_HELP: &str = "\
Start your coding agent with it:

  claude \"$(culp brief 3 --expected read_file)\"
  codex \"$(culp brief 3 --expected read_file)\"

The task names the file of the recording and has no words of the conversation.
But the agent reads that file, so a model in the cloud gets the conversation.";

const TRY_HELP: &str = "\
That a change ends the mistake proves little: it can give the answer away, or
any other change would do the same. So culp also tests controls, and says likely
only if they do not help.

\u{1b}[1mThe edit\u{1b}[0m is JSON, in one of these forms:
  {\"in\": \"m3\", \"replace\": \"exact old text\", \"with\": \"new text\"}
  {\"in\": \"m1\", \"add\": \"text\", \"after\": \"exact old text\"}
  {\"in\": \"t2\", \"set\": \"/function/parameters/required\", \"to\": [\"path\"]}
  {\"set\": \"temperature\", \"to\": 0.2}      without \"to\", it is taken away
  {\"remove\": \"t4\"}
  {\"move\": \"m7\", \"after\": \"m9\"}
m3 is the third message and t2 the second tool, as in culp show. An idea that
needs several edits is {\"edits\": [...]} with a list of them.

\u{1b}[1mVerdicts:\u{1b}[0m
  likely   probably the cause
  helps    ends the mistake, but a control failed, so it is no cause
  no       the mistake stays
  unsure   the mistake is too rare, or the difference too small
  running  the time was over; run the same command again

\u{1b}[1mExit codes:\u{1b}[0m
  0  tested
  2  not finished; the output says whether to run the same command again
  3  bad arguments or a bad edit";

const AFTER_HELP: &str = "\u{1b}[1mEnvironment:\u{1b}[0m
  \u{1b}[1mCULP_API_KEY\u{1b}[0m        Key for the server, sent as a bearer token

\u{1b}[1mExit codes:\u{1b}[0m
  0  no fault found
  1  a fault was found
  2  the server could not be checked
  3  bad arguments";

const STYLES: Styles =
    Styles::styled().header(STRONG).usage(STRONG).literal(STRONG).valid(STRONG).invalid(STRONG).error(FAULT);

/// Finds out why a local AI model gives wrong answers.
#[derive(Debug, Parser)]
#[command(
    name = "culp",
    bin_name = "culp",
    version,
    styles = STYLES,
    max_term_width = 79,
    override_usage = "culp <ADDRESS> [OPTIONS]",
    help_template = HELP,
    before_help = OVERVIEW,
    after_help = AFTER_HELP,
    disable_help_flag = true,
    disable_version_flag = true,
    disable_help_subcommand = true,
    args_conflicts_with_subcommands = true
)]
pub struct Arguments {
    #[command(subcommand)]
    pub command: Option<Command>,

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

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Write down what an app and its model server say to each other
    #[command(override_usage = "culp record <ADDRESS> [OPTIONS] [-- <APP>...]")]
    #[command(help_template = COMMAND_HELP, after_help = RECORD_HELP)]
    Record(RecordArguments),
    /// Find out why the model gave a wrong answer, and try to correct it
    #[command(override_usage = "culp why [ANSWER] [SESSION] [OPTIONS]")]
    #[command(help_template = COMMAND_HELP, after_help = WHY_HELP)]
    Why(WhyArguments),
    /// Test your own idea about the cause: a change to the request that should end the mistake
    #[command(override_usage = "culp try <ANSWER> <EDIT> [OPTIONS]")]
    #[command(help_template = COMMAND_HELP, after_help = TRY_HELP)]
    Try(TryArguments),
    /// Show the parts of the request that led to an answer, for culp try
    #[command(override_usage = "culp show <ANSWER> [PART] [OPTIONS]", help_template = COMMAND_HELP)]
    Show(ShowArguments),
    /// Print a wrong answer as a task for your coding agent
    #[command(override_usage = "culp brief [ANSWER] [SESSION] [OPTIONS]")]
    #[command(help_template = COMMAND_HELP, after_help = BRIEF_HELP)]
    Brief(BriefArguments),
    /// Print the last result of culp why as Markdown for a bug report, without the conversation
    #[command(override_usage = "culp report", help_template = COMMAND_HELP)]
    Report(ReportArguments),
}

#[derive(Debug, Args)]
pub struct TryArguments {
    /// Number of the answer, as culp why --list shows it
    #[arg(value_parser = position)]
    answer: usize,

    /// JSON file with the change, or - for standard input
    pub edit: PathBuf,

    /// Words that should be in a good answer, such as the name of a tool
    #[arg(long, value_name = "WORDS", value_parser = NonEmptyStringValueParser::new())]
    expected: Option<String>,

    /// Words that should not be in it
    #[arg(long, value_name = "WORDS", value_parser = NonEmptyStringValueParser::new())]
    wrong: Option<String>,

    /// A recorded session [default: the last one]
    #[arg(long, value_name = "FILE")]
    pub session: Option<PathBuf>,

    /// Return after this time. The same command goes on [default: 90 if the output is not a terminal]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..=86400))]
    seconds: Option<u64>,

    /// How often to try each change
    #[arg(long, value_name = "N", default_value_t = DEFAULT_RUNS, value_parser = clap::value_parser!(u32).range(4..=100))]
    runs: u32,

    /// Address of the server [default: the one that was recorded]
    #[arg(long, value_name = "ADDRESS")]
    server: Option<String>,

    /// text or json [default: text on a terminal, else json]
    #[arg(long, value_enum, hide_possible_values = true)]
    pub format: Option<Format>,

    /// Print help
    #[arg(short, long, action = ArgAction::Help)]
    help: Option<bool>,
}

impl TryArguments {
    pub fn options(&self, recorded: Option<&str>) -> Result<Options, InvalidOption> {
        let mut options = options_for(self.server.as_deref(), recorded)?;
        // The limit is looked at between two answers, because one that is cut off is lost.
        options.time_limit = NO_LIMIT;
        Ok(options)
    }

    pub fn limit(&self, is_terminal: bool) -> Duration {
        /// Programs that run commands for an agent often stop them after two minutes.
        const USUAL: Duration = Duration::from_secs(90);
        self.seconds.map_or(if is_terminal { NO_LIMIT } else { USUAL }, Duration::from_secs)
    }

    pub fn question(&self) -> Question {
        Question {
            turn: Some(self.answer),
            wrong: self.wrong.clone(),
            expected: self.expected.clone(),
            runs: self.runs,
        }
    }
}

#[derive(Debug, Args)]
pub struct ShowArguments {
    /// Number of the answer, as culp why --list shows it
    #[arg(value_parser = position)]
    pub answer: usize,

    /// Name of a part, such as m3 for the third message or t1 for the first tool. Shows all of it
    pub part: Option<String>,

    /// A recorded session [default: the last one]
    #[arg(long, value_name = "FILE")]
    pub session: Option<PathBuf>,

    /// text or json. A single part is always shown as it is
    #[arg(long, value_enum, default_value = "text", hide_possible_values = true)]
    pub format: Format,

    /// Print help
    #[arg(short, long, action = ArgAction::Help)]
    help: Option<bool>,
}

#[derive(Debug, Args)]
pub struct BriefArguments {
    /// Number of the answer, as culp record shows it [default: the first that is visibly wrong, else the last]
    answer: Option<PathBuf>,

    /// A recorded session [default: the last session]
    session: Option<PathBuf>,

    /// Words that should not be in the answer
    #[arg(long, value_name = "WORDS", value_parser = NonEmptyStringValueParser::new())]
    pub wrong: Option<String>,

    /// Words that should be in the answer, such as the name of a tool
    #[arg(long, value_name = "WORDS", value_parser = NonEmptyStringValueParser::new())]
    pub expected: Option<String>,

    /// Print help
    #[arg(short, long, action = ArgAction::Help)]
    help: Option<bool>,
}

impl BriefArguments {
    pub fn place(&self) -> Result<(Option<usize>, Option<&Path>), InvalidOption> {
        place(self.answer.as_deref(), self.session.as_deref())
    }

    pub fn question(&self, turn: Option<usize>) -> Question {
        Question { turn, wrong: self.wrong.clone(), expected: self.expected.clone(), runs: DEFAULT_RUNS }
    }
}

#[derive(Debug, Args)]
pub struct ReportArguments {
    /// Print help
    #[arg(short, long, action = ArgAction::Help)]
    help: Option<bool>,
}

#[derive(Debug, Args)]
pub struct RecordArguments {
    /// Address of the server, or only the port on this computer
    address: String,

    /// The app to start, with its arguments. Everything after -- belongs to it
    #[arg(last = true, value_name = "APP")]
    pub app: Vec<OsString>,

    /// Port for your app [default: 9940, or any free one if culp starts the app]
    #[arg(long, value_name = "PORT")]
    pub port: Option<u16>,

    /// Keep the session in this file, instead of replacing the last one
    #[arg(long, value_name = "FILE")]
    pub save: Option<PathBuf>,

    /// Print help
    #[arg(short, long, action = ArgAction::Help)]
    help: Option<bool>,
}

#[derive(Debug, Clone, Args)]
pub struct WhyArguments {
    /// Number of the answer, as culp record shows it [default: the first that is visibly wrong after your last question]
    answer: Option<PathBuf>,

    /// A recorded session, or one chat request as JSON [default: the last session]
    session: Option<PathBuf>,

    /// The number of the answer as an option
    #[arg(long, hide = true, value_name = "N", value_parser = position)]
    turn: Option<usize>,

    /// Words that should not be in the answer
    #[arg(long, value_name = "WORDS", value_parser = NonEmptyStringValueParser::new())]
    wrong: Option<String>,

    /// Words that should be in the answer, such as the name of a tool
    #[arg(long, value_name = "WORDS", value_parser = NonEmptyStringValueParser::new())]
    expected: Option<String>,

    /// Go on with the last search if it was stopped or ran out of time
    #[arg(long = "continue", conflicts_with_all = ["answer", "session", "turn", "wrong", "expected", "list", "runs", "server"])]
    pub goes_on: bool,

    /// Show every answer of the session with its number, and exit
    #[arg(long, conflicts_with_all = ["wrong", "expected", "turn", "format"])]
    pub list: bool,

    /// How often to try each change
    #[arg(long, value_name = "N", default_value_t = DEFAULT_RUNS, value_parser = clap::value_parser!(u32).range(4..=100))]
    runs: u32,

    /// Stop after this many minutes
    #[arg(long, value_name = "N", default_value_t = DEFAULT_MINUTES, value_parser = clap::value_parser!(u64).range(1..=1440))]
    minutes: u64,

    /// Show every step of the search on its own line
    #[arg(short, long)]
    pub verbose: bool,

    /// Address of the server [default: the one that was recorded]
    #[arg(long, value_name = "ADDRESS")]
    server: Option<String>,

    /// text or json [default: text on a terminal, else json]
    #[arg(long, value_enum, hide_possible_values = true)]
    pub format: Option<Format>,

    /// Print help
    #[arg(short, long, action = ArgAction::Help)]
    help: Option<bool>,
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
            (Some(address), _) => as_address(address),
            (None, Some(address)) => Ok(address),
            (None, None) => Err(InvalidOption::new(format!(
                "no address given\n\n{EXAMPLES}\n\nThese are the usual ports. Older versions of\n\
                 llama-server use 8080. Each server prints its address\n\
                 when it starts. `ollama list` shows the models.\n\nMore: culp --help"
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
        set_api_key(&mut options)?;
        Ok(options)
    }
}

impl RecordArguments {
    pub fn address(&self) -> String {
        clean(&self.address, 200)
    }

    pub fn options(&self) -> Result<Options, InvalidOption> {
        Options::new(as_address(&self.address)?)
    }
}

impl WhyArguments {
    /// The search for the cause of one answer, with everything else as usual.
    pub fn after_recording(session: &Path) -> Self {
        Self {
            answer: None,
            session: Some(session.to_owned()),
            turn: None,
            wrong: None,
            expected: None,
            goes_on: false,
            list: false,
            verbose: false,
            runs: DEFAULT_RUNS,
            minutes: DEFAULT_MINUTES,
            server: None,
            format: Some(Format::Text),
            help: None,
        }
    }

    pub fn place(&self) -> Result<(Option<usize>, Option<&Path>), InvalidOption> {
        let (answer, session) = place(self.answer.as_deref(), self.session.as_deref())?;
        Ok((self.turn.or(answer), session))
    }

    pub fn options(&self, recorded: Option<&str>) -> Result<Options, InvalidOption> {
        let mut options = options_for(self.server.as_deref(), recorded)?;
        options.time_limit = Duration::from_secs(self.minutes * 60);
        Ok(options)
    }

    /// Everything that decides which requests a search sends, except for the session.
    pub fn search(&self, reply: &Reply) -> Search {
        Search {
            answer: reply.answer,
            wrong: reply.wrong.clone(),
            expected: reply.expected.clone(),
            runs: self.runs,
            server: self.server.clone(),
            ..Search::default()
        }
    }

    /// The arguments of an earlier search, with the time and the output of this command.
    pub fn going_on_with(&self, search: &Search) -> Self {
        Self { runs: search.runs, server: search.server.clone(), ..self.clone() }
    }

    pub fn minutes(&self) -> u64 {
        self.minutes
    }

    /// What was asked about the answer with this number.
    pub fn question(&self, turn: Option<usize>) -> Question {
        Question { turn, wrong: self.wrong.clone(), expected: self.expected.clone(), runs: self.runs }
    }
}

/// Options for the server of a recorded session, or for the one that the person named.
fn options_for(named: Option<&str>, recorded: Option<&str>) -> Result<Options, InvalidOption> {
    let server = match named {
        Some(address) => as_address(address)?,
        None => match recorded {
            Some(address) if is_this_computer(address) => address,
            // The file can come from somebody else, who should not decide where the API key goes.
            Some(address) => {
                let address = clean(address, 200);
                return Err(InvalidOption::new(format!(
                    "the session is for a server on another computer; add --server {address} to send it there"
                )));
            }
            None => {
                let text = "the file does not say which server it was for; add --server and its address";
                return Err(InvalidOption::new(text));
            }
        },
    };
    let mut options = Options::new(server)?;
    set_api_key(&mut options)?;
    Ok(options)
}

fn set_api_key(options: &mut Options) -> Result<(), InvalidOption> {
    match std::env::var(API_KEY_VARIABLE) {
        Ok(key) if !key.trim().is_empty() => options.set_api_key(&key),
        Ok(_) | Err(std::env::VarError::NotPresent) => Ok(()),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(InvalidOption::new(format!("{API_KEY_VARIABLE} is not valid text")))
        }
    }
}

fn as_address(word: &str) -> Result<&str, InvalidOption> {
    if looks_like_address(word) { Ok(word) } else { Err(unknown_word(word)) }
}

pub fn unknown_word(word: &str) -> InvalidOption {
    InvalidOption::new(format!("'{}' is neither a command nor an address\n\n{OVERVIEW}", clean(word, 60)))
}

/// The command with `--` in front of the app, if that is what is missing from a call of `culp record`.
pub fn with_dashes(error: &clap::Error) -> Option<String> {
    let words: Vec<_> = std::env::args_os().skip(1).collect();
    if error.kind() != ErrorKind::UnknownArgument || words.first()? != "record" {
        return None;
    }
    let Some(ContextValue::String(unexpected)) = error.get(ContextKind::InvalidArg) else { return None };
    // An option of the app comes after its name, so an option in this place is one that culp does not have.
    let start = words.iter().position(|word| word == unexpected.as_str()).filter(|start| *start > 1)?;
    let (own, app) = words.split_at(start);
    let is_app = !unexpected.starts_with('-') && !own.iter().any(|word| word == "--");
    is_app.then(|| format!("culp {} -- {}", in_shell(own), in_shell(app)))
}

/// The number of the answer and the file of the session, in the order in which they were typed.
fn place<'a>(
    first: Option<&'a Path>,
    second: Option<&'a Path>,
) -> Result<(Option<usize>, Option<&'a Path>), InvalidOption> {
    let number = |word: &Path| word.to_str()?.parse().ok().filter(|number: &usize| *number > 0);
    if [first, second].contains(&Some(Path::new("0"))) {
        return Err(InvalidOption::new("there is no answer 0; the first one is answer 1"));
    }
    Ok(match (first, second) {
        (Some(first), second) if number(first).is_some() => (number(first), second),
        (Some(first), None) => (None, Some(first)),
        (Some(first), Some(second)) if number(second).is_some() => (number(second), Some(first)),
        (Some(first), Some(_)) => {
            let word = clean(&first.display().to_string(), 60);
            return Err(InvalidOption::new(format!("'{word}' is not the number of an answer")));
        }
        (None, second) => (None, second),
    })
}

/// Whether the first word can be the start of a command line.
pub fn is_known(word: &str) -> bool {
    word.starts_with('-')
        || ["record", "why", "try", "show", "brief", "report"].contains(&word)
        || looks_like_address(word)
}

/// Tells an address from a mistyped word, which must not be looked up as the name of a computer.
fn looks_like_address(word: &str) -> bool {
    let is_port = word.bytes().all(|byte| byte.is_ascii_digit());
    is_port || word.eq_ignore_ascii_case("localhost") || word.contains(['.', ':', '/', '@'])
}

fn milliseconds(text: &str) -> Result<u64, &'static str> {
    text.parse().ok().filter(|time| *time > 0).ok_or("give a whole number of milliseconds, such as 5000")
}

fn position(text: &str) -> Result<usize, &'static str> {
    text.parse().ok().filter(|number| *number > 0).ok_or("give a whole number, counted from 1")
}

fn token_count(text: &str) -> Result<u64, &'static str> {
    text.parse().ok().filter(|tokens| *tokens > 0).ok_or("give a whole number of tokens, such as 32768")
}

/// The content of a file, or of standard input for `-`.
pub fn read_text(path: &Path) -> Result<Vec<u8>, InvalidOption> {
    let is_stdin = path.as_os_str() == "-";
    let name = name_of(path);
    let mut text = Vec::new();
    let source: std::io::Result<Box<dyn Read>> =
        if is_stdin { Ok(Box::new(stdin())) } else { File::open(path).map(|file| Box::new(file) as _) };
    source
        .and_then(|source| source.take(MAX_TOOLS_FILE + 1).read_to_end(&mut text))
        .map_err(|error| InvalidOption::new(format!("cannot read {name}: {error}")))?;
    if text.len() as u64 > MAX_TOOLS_FILE {
        return Err(InvalidOption::new(format!("{name} is larger than {} MB", MAX_TOOLS_FILE >> 20)));
    }
    Ok(text)
}

fn name_of(path: &Path) -> String {
    if path.as_os_str() == "-" { "standard input".into() } else { path.display().to_string() }
}

fn read_tools(path: &Path) -> Result<Value, InvalidOption> {
    let text = read_text(path)?;
    let name = name_of(path);
    // Windows editors and PowerShell add a byte order mark.
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&text);
    serde_json::from_slice(text)
        .map_err(|error| InvalidOption::new(format!("{name} is not valid JSON: {error}")))
}
