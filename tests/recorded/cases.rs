//! The runs that are recorded from a live server and replayed in tests.
#![allow(dead_code, reason = "the replay does not start servers")]

use lmcheck_core::Options;
use serde_json::{Value, json};

pub struct Case {
    pub name: &'static str,
    /// Arguments of the server, besides the model, address and context.
    pub server: &'static [&'static str],
    /// A file in `tests/kit/templates`, without its extension.
    pub template: Option<&'static str>,
    /// A model of `tests/kit/models.txt` instead of the tiny one.
    pub model: Option<&'static str>,
    pub deep: bool,
    pub min_context: Option<u64>,
    pub tools: fn() -> Value,
    /// Set for runs against Ollama instead of llama-server.
    pub ollama: Option<Ollama>,
}

#[derive(Clone, Copy)]
pub struct Ollama {
    pub environment: &'static [(&'static str, &'static str)],
    /// Whether the model is in memory before the run.
    pub loaded: bool,
}

const LOADED: Option<Ollama> =
    Some(Ollama { environment: &[("OLLAMA_CONTEXT_LENGTH", "4096")], loaded: true });
const NOT_LOADED: Option<Ollama> = Some(Ollama { environment: &[], loaded: false });
const UNLOADS: Option<Ollama> = Some(Ollama { environment: &[("OLLAMA_KEEP_ALIVE", "0")], loaded: false });

const QUICK: Case = Case {
    name: "",
    server: &[],
    template: Some("healthy"),
    model: None,
    deep: false,
    min_context: None,
    tools: no_tools,
    ollama: None,
};

pub const CASES: &[Case] = &[
    Case { name: "healthy", deep: true, min_context: Some(8192), tools: app_tools, ..QUICK },
    Case { name: "templates-off", server: &["--no-jinja"], ..QUICK },
    Case { name: "refuses-tools", template: Some("refuses-tools"), ..QUICK },
    Case { name: "refuses-app-tools", tools: unusable_tools, ..QUICK },
    Case { name: "ignores-tools", template: Some("ignores-tools"), ..QUICK },
    Case { name: "first-tool-only", template: Some("first-tool-only"), tools: app_tools, ..QUICK },
    Case { name: "refuses-history", template: Some("refuses-history"), ..QUICK },
    Case { name: "loses-details", template: Some("loses-details"), ..QUICK },
    Case { name: "loses-app-details", template: Some("loses-details"), tools: nested_tools, ..QUICK },
    Case { name: "system-or-tools", template: Some("system-or-tools"), ..QUICK },
    Case { name: "one-system-message", template: Some("one-system-message"), ..QUICK },
    Case { name: "no-turn", template: Some("no-turn"), ..QUICK },
    Case { name: "context-too-small", min_context: Some(65536), ..QUICK },
    Case { name: "four-slots", server: &["-np", "4"], min_context: Some(8192), ..QUICK },
    Case { name: "two-slots", server: &["-np", "2"], min_context: Some(8192), ..QUICK },
    Case { name: "clock", template: Some("clock"), deep: true, ..QUICK },
    Case { name: "no-cache", server: &["--no-cache-prompt"], deep: true, ..QUICK },
    Case {
        name: "call-as-text",
        server: &["--skip-chat-parsing"],
        template: None,
        model: Some("granite4-350m"),
        deep: true,
        ..QUICK
    },
    Case {
        name: "other-model",
        template: Some("other-model"),
        model: Some("granite4-350m"),
        deep: true,
        ..QUICK
    },
    Case {
        name: "ollama-healthy",
        deep: true,
        min_context: Some(4096),
        tools: app_tools,
        ollama: LOADED,
        ..QUICK
    },
    Case { name: "ollama-context", deep: true, min_context: Some(32768), ollama: LOADED, ..QUICK },
    Case { name: "ollama-no-tools", template: None, ollama: LOADED, ..QUICK },
    Case { name: "ollama-not-loaded", ollama: NOT_LOADED, ..QUICK },
    Case { name: "ollama-unloads", deep: true, ollama: UNLOADS, ..QUICK },
];

impl Case {
    pub fn options(&self, url: &str) -> Options {
        let mut options = Options::new(url).expect("a valid URL");
        options.deep = self.deep;
        options.min_context = self.min_context;
        options.model = self.ollama.map(|_| "test".to_owned());
        options.set_tools((self.tools)()).expect("valid tools");
        options
    }
}

fn no_tools() -> Value {
    json!([])
}

fn tool(name: &str, parameters: &Value) -> Value {
    json!({"type": "function", "function": {"name": name, "description": "For tests.", "parameters": parameters}})
}

fn app_tools() -> Value {
    let path = json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]});
    json!([tool("read_file", &path), tool("list_folder", &path)])
}

/// The description in the first tool names the values that the template leaves out.
fn nested_tools() -> Value {
    let unit = json!({"type": "string", "description": "Either metric or imperial.", "enum": ["metric", "imperial"]});
    let order = json!({"type": "object", "properties": {
        "customer": {"type": "object", "description": "Who pays.", "properties": {"id": {"type": "string"}}},
        "items": {"type": "array", "description": "What is sent.", "items": {
            "type": "object", "properties": {"sku": {"type": "string", "description": "Eight digits."}}}},
        "copy_of": {"description": "An earlier order.", "$ref": "#/properties/customer"}}});
    json!([
        tool("measure", &json!({"type": "object", "properties": {"unit": unit}})),
        tool("create_order", &order)
    ])
}

/// The server cannot turn this pattern into a grammar.
fn unusable_tools() -> Value {
    json!([tool("find_text", &json!({"type": "object", "properties": {"q": {"type": "no-such-type"}}}))])
}
