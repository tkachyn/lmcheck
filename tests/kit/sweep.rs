//! Runs the quick checks on every chat template in the llama.cpp checkout and writes the result to `docs/sweep.md`.
//! Needs `tests/kit/setup.sh` to have run.
//!
//! Usage: `cargo run --release -p lmcheck-core --example sweep`
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod server;

use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lmcheck_core::{HttpTransport, Options, Report, Request, Transport, run_with};
use serde_json::Value;
use server::{Server, kit_dir, repo_root, upstream_template};

struct Row {
    template: String,
    /// Missing if the server refused to start with the template.
    result: Option<Checked>,
}

struct Checked {
    report: Report,
    duration: Duration,
    /// What the server itself concludes about the template.
    supports_tools: bool,
}

fn sweep(template: &str) -> Row {
    let path = upstream_template(template);
    let arguments = ["--jinja", "--chat-template-file", path.to_str().unwrap()];
    let name = format!("sweep-{template}");
    let result = Server::try_start(&name, &arguments).ok().map(|server| {
        let options = Options::new(&server.url()).unwrap();
        let transport = HttpTransport::new(&options);
        let started = Instant::now();
        let report = run_with(&transport, &options);
        let duration = started.elapsed();
        let props = transport.send(&Request::get("/props")).unwrap();
        let props: Value = serde_json::from_slice(&props.body).unwrap();
        let supports_tools = props.pointer("/chat_template_caps/supports_tools").and_then(Value::as_bool);
        server.stop();
        Checked { report, duration, supports_tools: supports_tools.unwrap() }
    });
    Row { template: template.to_owned(), result }
}

fn templates() -> Vec<String> {
    let folder = std::fs::read_dir(kit_dir().join("llama.cpp/models/templates")).unwrap();
    let mut names: Vec<_> = folder
        .filter_map(|entry| entry.unwrap().file_name().to_str()?.strip_suffix(".jinja").map(str::to_owned))
        .collect();
    names.sort_unstable_by_key(|name| name.to_lowercase());
    names
}

fn sweep_all(templates: &[String]) -> Vec<Row> {
    let workers = std::thread::available_parallelism().map_or(1, |cores| cores.get().div_ceil(2));
    let next = AtomicUsize::new(0);
    let rows = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(template) = templates.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let row = sweep(template);
                    rows.lock().unwrap().push(row);
                }
            });
        }
    });
    let mut rows = rows.into_inner().unwrap();
    rows.sort_unstable_by_key(|row| templates.iter().position(|name| *name == row.template));
    rows
}

fn main() {
    let rows = sweep_all(&templates());
    let checked: Vec<_> = rows.iter().filter_map(|row| Some((row, row.result.as_ref()?))).collect();
    let with = |id: &str| {
        checked.iter().filter(|(_, result)| result.report.findings.iter().any(|f| f.id == id)).count()
    };
    let mut times: Vec<_> = checked.iter().map(|(_, result)| result.duration).collect();
    times.sort_unstable();
    let (Some(median), Some(slowest)) = (times.get(times.len() / 2), times.last()) else {
        panic!("no template could be checked");
    };

    let mut table = String::new();
    for row in &rows {
        let findings = match &row.result {
            None => "the server does not load this template".to_owned(),
            Some(result) => {
                assert_eq!(result.report.error, None, "{}", row.template);
                let ids: Vec<_> = result.report.findings.iter().map(|f| format!("`{}`", f.id)).collect();
                if ids.is_empty() { "none".to_owned() } else { ids.join(", ") }
            }
        };
        writeln!(table, "| {} | {findings} |", row.template).unwrap();
    }
    let commit = include_str!("llama-cpp-commit.txt").trim();
    let text = format!(
        "\
# Template sweep

The quick checks on every chat template in the llama.cpp repository, each loaded into a live llama-server with a tiny
random model. A finding describes the template, not the model: many models were never built for tools.

| | |
| --- | --- |
| llama.cpp commit | `{commit}` |
| Templates | {total}, of which {loaded} loaded |
| Tools left out of the prompt | {no_tools} |
| Tools refused | {rejected} |
| Finished tool call refused | {history} |
| Tool result left out of the prompt | {no_results} |
| System prompt left out | {no_system} |
| Messages left out | {no_messages} |
| Details of tools left out | {no_details} |
| Second system message refused or left out | {second_system} |
| Model not told that it is its turn | {no_turn} |
| Time for all quick checks | median {median:.0} ms, slowest {slowest:.0} ms |

Generated with `cargo run --release -p lmcheck-core --example sweep`.

| Template | Findings |
| --- | --- |
{table}",
        total = rows.len(),
        loaded = checked.len(),
        no_tools = with("tools-not-rendered"),
        rejected = with("tools-rejected"),
        history = with("tool-history-rejected"),
        no_results = with("tool-results-not-rendered"),
        no_system = with("system-prompt-not-rendered"),
        no_messages = with("messages-not-rendered"),
        no_details = with("tool-details-not-rendered"),
        second_system = with("second-system-message"),
        no_turn = with("no-generation-prompt"),
        median = median.as_secs_f64() * 1000.0,
        slowest = slowest.as_secs_f64() * 1000.0,
    );

    std::fs::write(repo_root().join("docs/sweep.md"), text).unwrap();

    // The server's own view of the template is a second opinion on the most important check.
    let disagreements: Vec<_> = checked
        .iter()
        .filter(|(_, result)| {
            let missing = result.report.findings.iter().any(|f| f.id == "tools-not-rendered");
            missing == result.supports_tools
        })
        .map(|(row, _)| &row.template)
        .collect();
    assert!(disagreements.is_empty(), "the server disagrees about tools: {disagreements:?}");
}
