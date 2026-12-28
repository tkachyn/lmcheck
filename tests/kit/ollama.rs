//! Runs a private Ollama with its own port, home folder and models.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::server::{free_port, get, kit_dir, post};

static CREATING: Mutex<()> = Mutex::new(());

const START_LIMIT: Duration = Duration::from_secs(60);

/// A model made from one of the files that `tests/kit/setup-ollama.sh` creates.
pub struct Model {
    pub name: &'static str,
    /// `healthy` and `clock` contain the template of that name, `bare` contains none.
    pub file: &'static str,
    /// A template in Ollama's own language.
    pub template: Option<String>,
    /// Sets the context in the Modelfile.
    pub context: Option<u32>,
}

/// Keeps a conversation in the usual form. Each part can be replaced to create a fault.
pub struct Template {
    pub tools: &'static str,
    pub message: &'static str,
    pub turn: &'static str,
}

pub const HEALTHY: Template = Template {
    tools: "{{ if .Tools }}<|im_start|>system\nThese functions are available:\n\
            {{ range .Tools }}{{ .Function }}\n{{ end }}<|im_end|>\n{{ end }}",
    message: "<|im_start|>{{ .Role }}\n{{ .Content }}{{ range .ToolCalls }}\
              <call>{\"name\": \"{{ .Function.Name }}\", \"arguments\": {{ .Function.Arguments }}}</call>\
              {{ end }}<|im_end|>\n",
    turn: "<|im_start|>assistant\n",
};

impl Template {
    pub fn text(&self) -> String {
        format!("{}{{{{ range .Messages }}}}{}{{{{ end }}}}{}", self.tools, self.message, self.turn)
    }
}

pub struct Ollama {
    child: Child,
    port: u16,
}

impl Ollama {
    /// Starts the server and creates the models in it.
    pub fn start(name: &str, environment: &[(&str, &str)], models: &[Model]) -> Self {
        let folder = kit_dir().join("ollama");
        let port = free_port();
        let out = File::create(folder.join(format!("{name}.log"))).unwrap();
        let child = command(port)
            .arg("serve")
            .envs(environment.iter().copied())
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap_or_else(|error| panic!("cannot start Ollama: {error}; run tests/kit/setup-ollama.sh"));
        let server = Self { child, port };
        let started = Instant::now();
        while !get(port, "/").is_some_and(|reply| reply.contains("Ollama is running")) {
            assert!(started.elapsed() < START_LIMIT, "Ollama did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        for model in models {
            server.create(model);
        }
        server
    }

    fn create(&self, model: &Model) {
        let folder = kit_dir().join("ollama");
        let mut text = format!("FROM {}\n", folder.join(format!("{}.gguf", model.file)).display());
        if let Some(template) = &model.template {
            text += &format!("TEMPLATE \"\"\"{template}\"\"\"\n");
        }
        if let Some(context) = model.context {
            text += &format!("PARAMETER num_ctx {context}\n");
        }
        let file = folder.join(format!("{}.Modelfile", model.name));
        std::fs::write(&file, text).unwrap();
        // The servers of all tests share one folder, and Ollama fails if two of them set it up at once.
        let one_at_a_time = CREATING.lock().unwrap_or_else(PoisonError::into_inner);
        let output = command(self.port).args(["create", model.name, "-f"]).arg(file).output().unwrap();
        drop(one_at_a_time);
        assert!(output.status.success(), "{}: {}", model.name, String::from_utf8_lossy(&output.stderr));
    }

    /// Sends a chat request in Ollama's own format, without streaming.
    pub fn ask(&self, body: &Value) -> Value {
        let mut body = body.clone();
        body["stream"] = Value::Bool(false);
        let reply = post(self.port, "/api/chat", &body.to_string()).expect("a reply from Ollama");
        let (_, body) = reply.split_once("\r\n\r\n").unwrap();
        serde_json::from_str(body).unwrap()
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for Ollama {
    fn drop(&mut self) {
        // Ollama stops the processes that run its models only when it is asked to end, not when it is killed.
        let asked = Command::new("kill").arg(self.child.id().to_string()).status();
        if !asked.is_ok_and(|status| status.success()) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn command(port: u16) -> Command {
    let folder: PathBuf = kit_dir().join("ollama");
    let mut command = Command::new(folder.join("dist/bin/ollama"));
    command
        .env("OLLAMA_HOST", format!("127.0.0.1:{port}"))
        .env("OLLAMA_MODELS", folder.join("models"))
        .env("OLLAMA_NO_CLOUD", "1")
        .env("HOME", &folder);
    command
}
