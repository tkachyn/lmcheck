//! Starts an app so that it reaches its server through lmcheck.
//!
//! The address is replaced only where the app already uses this server. Nothing that would go elsewhere, such as a key
//! for a service in the internet, is sent here. The files of the app stay as they are.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lmcheck_core::{InvalidOption, clean};
use serde_json::{Map, Value, json};

/// Names of this computer in an address. Clients of Ollama also accept 0.0.0.0.
const THIS_COMPUTER: [&str; 4] = ["127.0.0.1", "localhost", "[::1]", "0.0.0.0"];
/// Where a client of Ollama looks if nothing else is set.
const OLLAMA_PORT: &str = "11434";
const OLLAMA_VARIABLE: &str = "OLLAMA_HOST";
const OPENCODE_VARIABLE: &str = "OPENCODE_CONFIG_CONTENT";
/// OpenCode may have to install something first.
const OPENCODE_TIME: Duration = Duration::from_secs(60);
/// Where Codex looks for the two servers that it knows itself, whichever of them it uses.
const CODEX_VARIABLE: &str = "CODEX_OSS_BASE_URL";
/// Another port of these servers, if the variable above is not set.
const CODEX_PORT_VARIABLE: &str = "CODEX_OSS_PORT";
const LM_STUDIO_PORT: &str = "1234";
const CODEX_TIME: Duration = Duration::from_secs(30);
/// Enough for Codex to put its files in order after it has shown its settings.
const CODEX_END_TIME: Duration = Duration::from_secs(5);

/// An app that is ready to be started.
#[derive(Debug)]
pub struct App {
    name: String,
    program: OsString,
    arguments: Vec<OsString>,
    variables: Vec<(OsString, OsString)>,
    /// What leads to lmcheck instead of the server, for a sentence.
    pub replaced: String,
}

/// Replaces the address of the server by that of the relay.
struct Detour {
    /// The server without the scheme, in every way to write it.
    places: Vec<String>,
    relay: String,
    is_usual_ollama: bool,
}

impl Detour {
    fn new(server: &str, relay: &str) -> Self {
        let address = server.trim_start_matches("http://");
        let (authority, prefix) = address.find('/').map_or((address, ""), |start| address.split_at(start));
        let host = THIS_COMPUTER.into_iter().find(|host| {
            authority.strip_prefix(host).is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        });
        let places = match host {
            Some(host) => {
                let port = authority.strip_prefix(host).unwrap_or_default();
                THIS_COMPUTER.iter().map(|name| format!("{name}{port}{prefix}")).collect()
            }
            None => vec![address.to_owned()],
        };
        let is_usual_ollama = host.is_some() && authority.ends_with(&format!(":{OLLAMA_PORT}"));
        Self { places, relay: relay.trim_start_matches("http://").to_owned(), is_usual_ollama }
    }

    /// The text with the address of the relay, or nothing if it does not contain the server.
    fn replace(&self, text: &str) -> Option<String> {
        let is_part_of_name =
            |character: char| character.is_ascii_alphanumeric() || ".-_".contains(character);
        let mut replaced = String::new();
        let mut rest = text;
        let mut is_found = false;
        while let Some((start, place)) =
            self.places.iter().filter_map(|place| Some((rest.find(place.as_str())?, place))).min()
        {
            let (before, found) = rest.split_at(start);
            let after = found.get(place.len()..).unwrap_or_default();
            // The relay does not speak TLS. A longer name or number is another server.
            let is_other = before.ends_with("https://")
                || before.ends_with(is_part_of_name)
                || after.starts_with(is_part_of_name);
            replaced.push_str(before);
            replaced.push_str(if is_other { place } else { &self.relay });
            is_found |= !is_other;
            rest = after;
        }
        is_found.then(|| replaced + rest)
    }
}

impl App {
    /// Finds out where the app uses the server.
    ///
    /// # Errors
    /// The app does not use the server as far as can be seen, so nothing of it could be recorded.
    pub fn prepare(words: &[OsString], server: &str, relay: &str) -> Result<Self, InvalidOption> {
        let detour = Detour::new(server, relay);
        let Some((program, arguments)) = words.split_first() else {
            return Err(InvalidOption::new("no app given"));
        };
        let name = Path::new(program).file_stem().unwrap_or(program).to_string_lossy();
        let mut app = Self {
            name: clean(&name, 60),
            program: program.clone(),
            arguments: arguments.to_vec(),
            variables: Vec::new(),
            replaced: String::new(),
        };
        if !is_installed(program) {
            let name = clean(&program.to_string_lossy(), 60);
            return Err(InvalidOption::new(format!("there is no program '{name}' to start")));
        }
        let is_codex = app.name.eq_ignore_ascii_case("codex");
        let mut replaced = Vec::new();
        let places = if is_codex {
            // An address in a prompt stays, and one that is not of a provider has nothing to do with the model.
            let is_address = |word: &&mut OsString| word.to_string_lossy().contains("base_url");
            settings_in(&mut app.arguments).into_iter().filter(is_address).collect()
        } else {
            app.arguments.iter_mut().collect::<Vec<_>>()
        };
        for argument in places {
            if let Some(text) = argument.to_str().and_then(|text| detour.replace(text)) {
                *argument = text.into();
                replaced = vec!["the address in its arguments".to_owned()];
            }
        }
        for (key, value) in std::env::vars_os() {
            if let Some(text) = value.to_str().and_then(|text| detour.replace(text)) {
                replaced.push(clean(&key.to_string_lossy(), 60));
                app.variables.push((key, text.into()));
            }
        }
        if app.name.eq_ignore_ascii_case("opencode") {
            replaced.extend(app.redirect_opencode(&detour, server)?);
        } else if is_codex {
            let is_in_arguments = app.arguments != arguments;
            replaced.extend(app.redirect_codex(&detour, server, is_in_arguments)?);
        } else if replaced.is_empty()
            && detour.is_usual_ollama
            && std::env::var_os(OLLAMA_VARIABLE).is_none_or(|value| value.is_empty())
        {
            app.variables.push((OLLAMA_VARIABLE.into(), format!("http://{}", detour.relay).into()));
            replaced.push(OLLAMA_VARIABLE.to_owned());
        }
        if replaced.is_empty() {
            return Err(unknown_address(&app.name, words, server));
        }
        app.replaced = replaced.join(" and ");
        Ok(app)
    }

    /// OpenCode merges the settings in a variable over those in its files.
    fn redirect_opencode(&mut self, detour: &Detour, server: &str) -> Result<Vec<String>, InvalidOption> {
        let settings = self.opencode_settings(server)?;
        let empty = Map::new();
        let providers = settings.get("provider").and_then(Value::as_object).unwrap_or(&empty);
        let address = |provider: &Value| {
            let address = provider.pointer("/options/baseURL").or_else(|| provider.get("api"))?;
            address.as_str().map(str::to_owned)
        };
        let mut changes = Map::new();
        for (id, provider) in providers {
            if let Some(address) = address(provider).and_then(|address| detour.replace(&address)) {
                changes.insert(id.clone(), json!({"options": {"baseURL": address}}));
            }
        }
        if changes.is_empty() {
            // Its own variable may already contain the address.
            return if self.variables.iter().any(|(key, _)| key == OPENCODE_VARIABLE) {
                Ok(Vec::new())
            } else {
                let known = providers.iter().filter_map(|(id, it)| Some((id, address(it)?)));
                Err(no_provider("OpenCode", server, known, "(options.baseURL)."))
            };
        }
        if std::env::var_os(OPENCODE_VARIABLE).is_some_and(|value| !value.is_empty()) {
            return Err(InvalidOption::new(format!(
                "nothing was started, because lmcheck needs the variable\n{OPENCODE_VARIABLE}, which is already set"
            )));
        }
        let names: Vec<_> = changes.keys().map(|id| format!("its provider \"{}\"", clean(id, 60))).collect();
        self.variables.push((OPENCODE_VARIABLE.into(), json!({"provider": changes}).to_string().into()));
        Ok(names)
    }

    /// The settings of OpenCode as it reads them in this folder. They can contain keys, so they are never shown.
    fn opencode_settings(&self, server: &str) -> Result<Value, InvalidOption> {
        let failed = |reason: &str| {
            InvalidOption::new(format!(
                "nothing was started, because `opencode debug config` {reason}\n\n\
                 Run this, and set the address it shows in OpenCode:\n\n  lmcheck record {server}"
            ))
        };
        let mut command = |program: &OsStr| {
            let mut command = Command::new(program);
            command.args(["debug", "config"]).envs(self.variables.iter().cloned());
            command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
            command
        };
        let mut child = spawn(&self.program, &mut command).map_err(|error| self.cannot_start(&error))?;
        let mut output = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut text = Vec::new();
            output.as_mut().map(|output| output.read_to_end(&mut text));
            text
        });
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(None) if started.elapsed() < OPENCODE_TIME => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(Some(_)) => return Err(failed("failed")),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(failed("did not finish"));
                }
            }
        }
        let text = reader.join().unwrap_or_default();
        serde_json::from_slice(&text).map_err(|_| failed("gave an unknown answer"))
    }

    /// Settings in the arguments of Codex win over those in its files. They also keep it from using a server of its own
    /// in the background, which would not know them.
    fn redirect_codex(
        &mut self,
        detour: &Detour,
        server: &str,
        is_in_arguments: bool,
    ) -> Result<Vec<String>, InvalidOption> {
        let words = self.arguments.iter().map_while(|word| word.to_str().filter(|word| *word != "--"));
        let words: Vec<_> = words.map(str::to_owned).collect();
        let is_oss = words.iter().any(|word| word == "--oss");
        let overrides = provider_settings(&mut self.arguments.clone());
        let names_provider = overrides.iter().any(|setting| setting.starts_with("model_provider="));
        let is_profile = |word: &String| {
            word.starts_with("--profile") || word.starts_with("-p") && !word.starts_with("--")
        };
        if !is_oss && !is_in_arguments && !names_provider && words.iter().any(is_profile) {
            return Err(InvalidOption::new(format!(
                "nothing was started, because lmcheck does not see which provider a\nprofile of Codex uses\n\n\
                 Name the provider in the command too:\n\n  \
                 lmcheck record {server} -- codex -c model_provider=NAME --profile ..."
            )));
        }
        let settings = self.codex_settings(server, &overrides)?;
        let built_in = built_in_of_codex(&words, &settings);
        let used = settings.get("model_provider").and_then(Value::as_str).unwrap_or("openai");
        let used = built_in.as_ref().map_or(used, |(provider, _)| provider);
        let empty = Map::new();
        let providers = settings.get("model_providers").and_then(Value::as_object).unwrap_or(&empty);
        let address = |provider: &Value| provider.get("base_url")?.as_str().map(str::to_owned);
        let mut changes = Vec::new();
        let mut names = Vec::new();
        let mut is_led = is_in_arguments;
        for (id, provider) in providers {
            let Some(address) = address(provider).and_then(|address| detour.replace(&address)) else {
                continue;
            };
            // Everybody on this computer can see the arguments of a program.
            if !address.contains(['@', '?']) {
                changes.push(format!("{}={{base_url={}}}", in_toml(id), in_toml(&address)));
                names.push(format!("its provider \"{}\"", clean(id, 60)));
                is_led |= id == used;
            } else if id == used {
                return Err(InvalidOption::new(format!(
                    "nothing was started, because the base_url of the provider \"{}\"\ncontains a key, which others on \
                     this computer could see\n\n\
                     Run this, and set the address it shows in Codex:\n\n  lmcheck record {server}",
                    clean(id, 60)
                )));
            }
        }
        let mut added = Vec::new();
        if !changes.is_empty() {
            // As one table, because an identifier with a dot cannot be a part of the name of a setting.
            added.extend(["-c".to_owned(), format!("model_providers={{{}}}", changes.join(","))]);
        }
        if let Some((provider, port)) = &built_in {
            if std::env::var_os(CODEX_VARIABLE).is_none_or(|value| value.is_empty())
                && let Some(address) = detour.replace(&format!("http://localhost:{port}/v1"))
            {
                self.variables.push((CODEX_VARIABLE.into(), address.into()));
                names.push(CODEX_VARIABLE.to_owned());
            }
            let is_built_in_led = self.variables.iter().any(|(key, _)| key == CODEX_VARIABLE);
            is_led |= is_built_in_led;
            if is_built_in_led && !is_oss {
                // Changes nothing, but without any argument the server in the background would be used.
                added.extend(["-c".to_owned(), format!("model_provider={}", in_toml(provider))]);
            }
        }
        if !is_led && changes.is_empty() {
            let known = providers.iter().filter_map(|(id, it)| Some((id, address(it)?)));
            let advice = "(base_url).\nFor its own provider for Ollama, start it with --oss.";
            return Err(no_provider("Codex", server, known, advice));
        }
        if !is_led {
            return Err(InvalidOption::new(format!(
                "nothing was started, because Codex would use its provider \"{}\",\nbut {server} is the address of {}\n\n\
                 Choose that one for this run, with its name in place of NAME:\n\n  \
                 lmcheck record {server} -- codex -c model_provider=NAME",
                clean(used, 60),
                names.join(" and ")
            )));
        }
        self.arguments.splice(0..0, added.into_iter().map(Into::into));
        Ok(names)
    }

    /// The settings of Codex as it reads them. They can contain keys, so they are never shown.
    fn codex_settings(&self, server: &str, overrides: &[String]) -> Result<Value, InvalidOption> {
        let mut command = |program: &OsStr| {
            let mut command = Command::new(program);
            command.arg("app-server").envs(self.variables.iter().cloned());
            command.args(overrides.iter().flat_map(|setting| ["-c", setting]));
            command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            command
        };
        let mut child = spawn(&self.program, &mut command).map_err(|error| self.cannot_start(&error))?;
        let requests = [
            json!({"id": 0, "method": "initialize", "params":
                {"clientInfo": {"name": "lmcheck", "version": env!("CARGO_PKG_VERSION")}}}),
            json!({"method": "initialized"}),
            json!({"id": 1, "method": "config/read", "params": {}}),
        ];
        let mut input = child.stdin.take();
        if let Some(input) = &mut input {
            // If it does not listen, there is no answer either.
            let _ = input.write_all(requests.map(|request| format!("{request}\n")).concat().as_bytes());
        }
        let output = child.stdout.take();
        let (sender, answer) = mpsc::channel();
        std::thread::spawn(move || {
            let lines =
                output.into_iter().flat_map(|output| BufReader::new(output).lines().map_while(Result::ok));
            let mut messages = lines.filter_map(|line| serde_json::from_str::<Value>(&line).ok());
            let _ = sender.send(messages.find(|message| message.get("id") == Some(&json!(1))));
        });
        let answer = answer.recv_timeout(CODEX_TIME).ok().flatten();
        // It ends when nobody can ask it anything more.
        drop(input);
        let started = Instant::now();
        while matches!(child.try_wait(), Ok(None)) && started.elapsed() < CODEX_END_TIME {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        let settings = answer.and_then(|mut answer| Some(answer.pointer_mut("/result/config")?.take()));
        settings.ok_or_else(|| {
            InvalidOption::new(format!(
                "nothing was started, because `codex app-server` did not show the settings\n\n\
                 Run this, and set the address it shows in Codex:\n\n  lmcheck record {server}"
            ))
        })
    }

    /// Runs the app in this terminal until it ends.
    pub fn run(&self) -> Result<ExitStatus, InvalidOption> {
        let mut command = |program: &OsStr| {
            let mut command = Command::new(program);
            command.args(&self.arguments).envs(self.variables.iter().cloned());
            command
        };
        let failed = |error: std::io::Error| self.cannot_start(&error);
        spawn(&self.program, &mut command).map_err(failed)?.wait().map_err(failed)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn cannot_start(&self, error: &std::io::Error) -> InvalidOption {
        InvalidOption::new(format!("cannot start {}: {error}", self.name))
    }
}

/// The arguments of Codex that contain a setting, which are those of -c and --config.
fn settings_in(arguments: &mut [OsString]) -> Vec<&mut OsString> {
    let mut follows = false;
    let words = arguments.iter_mut().take_while(|word| *word != "--");
    let is_setting = |word: &&mut OsString| {
        let text = word.to_string_lossy();
        let is_value = follows;
        follows = !is_value && ["-c", "--config"].contains(&&*text);
        is_value || text.starts_with("--config=") || text.starts_with("-c") && text.len() > 2
    };
    words.filter(is_setting).collect()
}

/// Those that say which provider Codex uses, without the name of the option.
fn provider_settings(arguments: &mut [OsString]) -> Vec<String> {
    let setting = |word: &mut OsString| {
        let word = word.to_str()?;
        let setting = word.strip_prefix("--config").or_else(|| word.strip_prefix("-c")).unwrap_or(word);
        let setting = setting.trim_start_matches('=').trim_start();
        let is_known = setting.starts_with("model_provider") || setting.starts_with("oss_provider");
        is_known.then(|| setting.to_owned())
    };
    settings_in(arguments).into_iter().filter_map(setting).collect()
}

/// The provider that Codex uses, if it is one of those that it knows itself, with the port where it looks for it.
fn built_in_of_codex(arguments: &[String], settings: &Value) -> Option<(String, String)> {
    let setting = |name: &str| settings.get(name).and_then(Value::as_str);
    let provider = if arguments.iter().any(|word| word == "--oss") {
        let mut words = arguments.iter().map(String::as_str);
        let given = words.find_map(|word| word.strip_prefix("--local-provider"));
        let given = given.and_then(|rest| rest.strip_prefix('=').or_else(|| words.next()));
        // Without a choice, Codex asks. A person who records the port of Ollama means Ollama.
        given.or_else(|| setting("oss_provider")).unwrap_or("ollama")
    } else {
        setting("model_provider")?
    };
    let usual = match provider {
        "ollama" => OLLAMA_PORT,
        "lmstudio" => LM_STUDIO_PORT,
        _ => return None,
    };
    let other = std::env::var(CODEX_PORT_VARIABLE).ok().filter(|port| port.parse::<u16>().is_ok());
    Some((provider.to_owned(), other.unwrap_or_else(|| usual.to_owned())))
}

/// A text as a value or a name in TOML. Double quotes would get lost on the way through a script on Windows.
fn in_toml(text: &str) -> String {
    if text.contains(['\'', '\n']) { Value::from(text).to_string() } else { format!("'{text}'") }
}

/// Looks where the system looks, so that a mistyped name is noticed at once.
fn is_installed(program: &OsStr) -> bool {
    let endings: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd"] } else { &[""] };
    let is_file = |path: &Path| {
        endings.iter().any(|ending| {
            let mut path = path.as_os_str().to_owned();
            path.push(ending);
            Path::new(&path).is_file()
        })
    };
    let path = Path::new(program);
    if path.components().count() > 1 {
        return is_file(path);
    }
    std::env::var_os("PATH")
        .is_some_and(|folders| std::env::split_paths(&folders).any(|folder| is_file(&folder.join(program))))
}

/// On Windows, the programs of npm are scripts, which are found only by their whole name.
fn spawn(program: &OsStr, command: &mut dyn FnMut(&OsStr) -> Command) -> std::io::Result<Child> {
    match command(program).spawn() {
        Err(error) if cfg!(windows) && error.kind() == ErrorKind::NotFound => {
            let mut script = program.to_owned();
            script.push(".cmd");
            command(&script).spawn().map_err(|_| error)
        }
        result => result,
    }
}

/// A shortened command would do something else.
const MAX_COMMAND: usize = 10_000;

/// Words as they are typed in a shell, to be copied.
pub fn in_shell(words: &[OsString]) -> String {
    let is_plain = |word: &str| {
        !word.is_empty()
            && word.chars().all(|character| character.is_alphanumeric() || "-_./:=@+,\\".contains(character))
    };
    let quote = |word: &OsString| {
        // The quotes keep spaces at the ends.
        let word = clean(&format!("'{}'", word.to_string_lossy()), MAX_COMMAND);
        let word =
            word.strip_prefix('\'').and_then(|word| word.strip_suffix('\'')).unwrap_or(&word).to_owned();
        if is_plain(&word) {
            word
        } else if cfg!(windows) {
            format!("\"{word}\"")
        } else {
            format!("'{}'", word.replace('\'', r"'\''"))
        }
    };
    words.iter().map(quote).collect::<Vec<_>>().join(" ")
}

fn unknown_address(name: &str, words: &[OsString], server: &str) -> InvalidOption {
    let command = in_shell(words);
    let command = if cfg!(windows) {
        format!("$env:OPENAI_BASE_URL = \"{server}/v1\"\n  lmcheck record {server} -- {command}")
    } else {
        format!("OPENAI_BASE_URL={server}/v1 \\\n    lmcheck record {server} -- {command}")
    };
    InvalidOption::new(format!(
        "nothing was started, because lmcheck does not see where {name} gets the\naddress of the server from\n\n\
         If {name} takes it as an argument or from a variable, set it as usual.\nlmcheck replaces it for this run:\n\n  \
         {command}\n\n\
         Otherwise run this, and set the address it shows in {name}:\n\n  lmcheck record {server}"
    ))
}

/// Only the server of an address, because the rest can contain a key.
fn place_of(address: &str) -> String {
    let (scheme, rest) = address.split_once("://").unwrap_or(("http", address));
    let (place, path) = rest.find(['/', '?', '#']).map_or((rest, ""), |end| rest.split_at(end));
    match place.rsplit('@').next() {
        Some(place) if !path.contains('@') => format!("{scheme}://{place}"),
        _ => "an address with a key".to_owned(),
    }
}

fn no_provider<'a>(
    app: &str,
    server: &str,
    known: impl Iterator<Item = (&'a String, String)>,
    setting: &str,
) -> InvalidOption {
    let known: Vec<_> = known
        .map(|(id, address)| format!("\n  {}  {}", clean(id, 60), clean(&place_of(&address), 200)))
        .collect();
    let known = if known.is_empty() {
        format!("No provider in its settings has an address {setting}")
    } else {
        format!("Its providers use these:\n{}", known.concat())
    };
    InvalidOption::new(format!(
        "nothing was started, because {app} has no provider with the address\n{server}\n\n{known}"
    ))
}

#[cfg(test)]
mod tests {
    use super::Detour;

    #[cfg(unix)]
    #[test]
    fn writes_commands_that_a_shell_reads_the_same_way() {
        use super::in_shell;

        let words = ["plain", "two words", "it's $HOME `x`", "{\"a\": \"b\"}", "", &"long ".repeat(100)];
        let command = format!("printf '%s|' {}", in_shell(&words.map(Into::into)));
        let output = std::process::Command::new("sh").args(["-c", &command]).output().unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), words.join("|") + "|");
    }

    #[test]
    fn replaces_the_server_in_every_way_to_write_it() {
        let detour = Detour::new("http://127.0.0.1:11434", "http://127.0.0.1:5000");
        for (text, expected) in [
            ("http://127.0.0.1:11434/v1", Some("http://127.0.0.1:5000/v1")),
            ("http://localhost:11434", Some("http://127.0.0.1:5000")),
            ("--api=http://[::1]:11434/v1/", Some("--api=http://127.0.0.1:5000/v1/")),
            ("0.0.0.0:11434", Some("127.0.0.1:5000")),
            ("a localhost:11434, b 127.0.0.1:11434", Some("a 127.0.0.1:5000, b 127.0.0.1:5000")),
            ("http://127.0.0.1:114345", None),
            ("http://my-localhost:11434", None),
            ("https://localhost:11434", None),
            ("http://192.168.1.2:11434", None),
            ("https://api.openai.com/v1", None),
            ("", None),
        ] {
            assert_eq!(detour.replace(text).as_deref(), expected, "{text}");
        }
        assert!(detour.is_usual_ollama);
    }

    #[test]
    fn keeps_a_path_that_belongs_to_the_server() {
        let detour = Detour::new("http://box:8080/llm", "http://127.0.0.1:5000");
        assert_eq!(detour.replace("http://box:8080/llm/v1").as_deref(), Some("http://127.0.0.1:5000/v1"));
        assert_eq!(detour.replace("http://box:8080/other/v1"), None);
        assert_eq!(detour.replace("http://localhost:8080/llm/v1"), None);
        assert!(!Detour::new("http://box:11434", "http://127.0.0.1:5000").is_usual_ollama);
    }
}
