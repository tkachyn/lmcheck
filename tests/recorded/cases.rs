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
    pub deep: bool,
    pub min_context: Option<u64>,
    pub tools: fn() -> Value,
}

const QUICK: Case = Case {
    name: "",
    server: &[],
    template: Some("healthy"),
    deep: false,
    min_context: None,
    tools: no_tools,
};

pub const CASES: &[Case] = &[
    Case { name: "healthy", deep: true, min_context: Some(8192), tools: app_tools, ..QUICK },
    Case { name: "templates-off", server: &["--no-jinja"], ..QUICK },
    Case { name: "refuses-tools", template: Some("refuses-tools"), ..QUICK },
    Case { name: "refuses-app-tools", tools: unusable_tools, ..QUICK },
    Case { name: "ignores-tools", template: Some("ignores-tools"), ..QUICK },
    Case { name: "first-tool-only", template: Some("first-tool-only"), tools: app_tools, ..QUICK },
    Case { name: "refuses-history", template: Some("refuses-history"), ..QUICK },
    Case { name: "no-turn", template: Some("no-turn"), ..QUICK },
    Case { name: "context-too-small", min_context: Some(65536), ..QUICK },
    Case { name: "four-slots", server: &["-np", "4"], min_context: Some(8192), ..QUICK },
    Case { name: "two-slots", server: &["-np", "2"], min_context: Some(8192), ..QUICK },
    Case { name: "clock", template: Some("clock"), deep: true, ..QUICK },
    Case { name: "no-cache", server: &["--no-cache-prompt"], deep: true, ..QUICK },
];

impl Case {
    pub fn options(&self, url: &str) -> Options {
        let mut options = Options::new(url).expect("a valid URL");
        options.deep = self.deep;
        options.min_context = self.min_context;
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

/// The server cannot turn this pattern into a grammar.
fn unusable_tools() -> Value {
    json!([tool("find_text", &json!({"type": "object", "properties": {"q": {"type": "no-such-type"}}}))])
}
