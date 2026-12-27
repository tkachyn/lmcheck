# lmcheck

Says what is broken or slow in a local AI model setup, why, and how to fix it.

A local model server can answer every request with success while the model never sees your tools, forgets the start of
the conversation, or reads all of it again for each message. Nothing reports an error; the model just seems bad.
lmcheck asks the running server what it really does and names the fault. It works with llama-server (llama.cpp) and
Ollama, on Linux, macOS and Windows.

![A server that hides tools from the model, the fix, and the check again](docs/demo/demo.gif)

The recording uses a tiny model with random weights. The first template is the one that llama.cpp ships for SmolLM3, the
second is the model's own.

## Try it

You need [Rust](https://rustup.rs) 1.88 or later and a running llama-server or Ollama.

```sh
cargo install --locked --git https://github.com/tkachyn/lmcheck lmcheck

# llama-server on this computer: its port is enough (9931, or 8080 for older versions)
lmcheck 9931

# Ollama: also name the model, as `ollama list` shows it
lmcheck 11434 --model qwen3:4b --deep

# a server somewhere else
lmcheck http://192.168.1.20:8080
```

The first line of the result is the verdict. If something stops on its way to the model, the next line shows where:

```text
2 faults found.

your app ─×─ llama-server ─×─ model.gguf
```

A mark before the server means that the server refuses something. A mark after it means that the server accepts it, but
the model never gets it. `×` is a proven fault and `?` a likely one. The end of the result lists what passed, and which
option checks the rest.

There are no released packages yet, and building takes one to three minutes. If no server is running, start one with
`llama-server -m model.gguf`, `ollama serve` or the Ollama app.

If the model forgets what was said, add `--min-context` with the number of tokens your app needs. The program cannot
know that number, and without it a context that is too small is not a fault. For a coding agent, 32768 is a reasonable start.

Useful options:

| Option | Effect |
| --- | --- |
| `--deep` | Also runs the checks that generate text. They use the model, and Ollama loads it if necessary |
| `--format text` | Prints text instead of JSON, for example into a file. This is the default on a terminal |
| `--min-context 32768` | Checks that every conversation gets this many tokens |
| `--tools tools.json` | Also checks the tool definitions of your app: a JSON array in the format of the chat completions API |

If the server needs a key, set `LMCHECK_API_KEY`. The key is sent only to that server and is never printed.
`lmcheck --help` lists everything else. Colours are left out if `NO_COLOR` is set.

## What it checks

| Check | Kind | Fault |
| --- | --- | --- |
| `tools-disabled` | quick | The server rejects tools because chat templates are switched off |
| `tools-rejected` | quick | The server returns an error when tools are sent |
| `tools-not-rendered` | quick | The server accepts tools but leaves them out of the prompt |
| `tool-history-rejected` | quick | A finished tool call in the conversation causes an error |
| `tool-results-not-rendered` | quick | The result of a tool call is missing from the prompt |
| `system-prompt-not-rendered` | quick | The system prompt is missing from the prompt, always or at one point of a conversation |
| `messages-not-rendered` | quick | Messages or tool calls of the conversation are missing from the prompt |
| `tool-details-not-rendered` | quick | The prompt contains the tools, but not all of their descriptions, fields and allowed values |
| `second-system-message` | quick | The server refuses or loses a second system message |
| `tool-call-as-text` | deep | The model calls a tool, but the app receives the call as ordinary text |
| `no-generation-prompt` | quick | The prompt never tells the model that it is its turn |
| `template-marks-in-reply` | deep | The model writes marks of the chat template into its answers, and may not stop |
| `forgets-long-text` | deep | The model cannot repeat a list that it has just read, because a setting damages it |
| `context-split` | quick | The context would be large enough if it were not divided between slots |
| `context-too-small` | quick | The context is smaller than the app needs |
| `cpu-offload` | quick | Part of the model runs on the CPU because it does not fit in graphics memory |
| `model-reload` | deep | The server loads the model again for every request |
| `prompt-unstable` | deep | The same conversation gives a different prompt a second later |
| `prompt-reread` | deep | A follow-up message makes the server read the whole conversation again |

The checks from `system-prompt-not-rendered` to `second-system-message` send a sample conversation of a coding agent and
account for every part of it. They do not search the prompt for the text that was sent, because templates escape and
trim it. They change one part of the request and look at the prompt again: a part is lost only if the prompt stays
exactly the same whatever that part contains. Advice for the app is given only after it was tried on the server and
worked; `fix.tried` is `true` then.

A detail that is missing from a sample tool is only a likely fault, because your tools may not have such details. With
`--tools`, your own definitions are checked instead, and the result names the fields that the model does not see. What a
model says next to a tool call is not checked: many are trained without it.

Quick checks never generate text. `cpu-offload` and `model-reload` apply to Ollama; llama-server does not report where
the model is and always keeps it loaded.

False alarms are treated as bugs. The quick checks were run on [every chat template in the llama.cpp
repository](docs/sweep.md): 85 templates loaded, 12 of them had a finding, and each finding was confirmed by hand. All
quick checks together took 6 ms in the median. A test also compares the checks for lost parts with an independent count on
150 other templates from Hugging Face, which were not used to write the checks. Both agree on every one of them.

## Use it in an app

The program is made to be started by other programs. When its output does not go to a terminal, it prints one JSON
report on standard output. Pass the address with `--url`, which takes the same forms as the address without it:

```json
{
  "schema": 1,
  "tool_version": "0.1.0",
  "engine": { "name": "llama-server", "version": "b13729-a7309679f" },
  "model": "model.gguf",
  "context": { "per_conversation": 32768, "supported_by_model": 131072 },
  "duration_ms": 6,
  "findings": [
    {
      "id": "tools-not-rendered",
      "level": "proven",
      "title": "The model never sees your tools",
      "detail": "The server accepted the tools, but the prompt it builds does not contain them.",
      "evidence": { "tools_in_prompt": 0, "tools_sent": 1 },
      "fix": {
        "kind": "template",
        "summary": "If the original model supports tools, use its own chat template: start the server without --chat-template-file, or give it the template from the model's page with these options. Otherwise choose a model built for tools.",
        "command": "--jinja --chat-template-file <file>",
        "needs_restart": true,
        "tried": false
      },
      "related": []
    }
  ],
  "passed": ["tools-disabled", "tools-rejected"],
  "skipped": [{ "id": "prompt-reread", "reason": "needs --deep" }],
  "error": null
}
```

`passed` and `skipped` are shortened here. The format is described by a [JSON schema](schema/report.v1.json).

- `findings` starts with the most important fault. `title` fits in a notification.
- `level` is `proven` if the fault was observed, `likely` if it was inferred, and `different` if the setup is unusual but
  may be deliberate.
- `related` lists checks whose fault is a consequence of this one.
- `context` is `null` if the server does not report it. Ollama does so only for a model that is loaded.
- Check ids are permanent. New checks, fields and values can be added, so ignore those you do not know.
- Prompts, messages and tool definitions never appear in a report.

| Exit code | Meaning |
| --- | --- |
| 0 | No fault found. If `passed` and `findings` are both empty, nothing could be checked, for example because an Ollama model is not loaded |
| 1 | At least one fault that is `proven` or `likely` |
| 2 | The server could not be checked; `error` says why |
| 3 | Bad arguments. There is no report then, only a message on standard error |

A server that cannot be checked still gives a report. All checks are then in `skipped`, and `error` has a permanent
`code`, listed in the schema, and a message for people:

```json
{ "code": "unreachable", "message": "could not connect to http://127.0.0.1:8080; check the address and that the server is running" }
```

A run ends after about 30 seconds at the latest. `--timeout-ms` limits every request that does not use the model.

For JavaScript and TypeScript there is a [wrapper](packages/npm), and for OpenCode a [plugin](packages/opencode) that
warns when the selected local model is set up wrong. Both will be available with the first release.

## Limits

- The checks show whether the setup works, not whether the model is good.
- lmcheck never changes anything. It only suggests fixes.
- It talks to one server and one model at a time. For a llama-server that manages several models, name one that is
  already loaded with `--model`.
- With more than one slot, llama-server does not reveal whether the context is divided between them, so `context-split`
  is only `likely`.
- The checks that let the model answer need up to 30 seconds. A model that is too slow for that skips them.
- `--deep` can push another conversation out of the server's cache.
- Ollama 0.40.26 counts ordinary memory as graphics memory on Intel server processors with AMX, so `cpu-offload` can be
  wrong on such a computer without a graphics card. It is only `likely` for that reason.
- If an app loaded an Ollama model with its own `num_gpu`, `num_batch` or `num_thread`, a check can make Ollama load the
  model again. Ollama does not reveal these values.
- A certificate that is not signed by a public authority is refused.

## Development

```sh
cargo test --workspace                  # everything that needs no server
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings

tests/kit/setup.sh                      # builds llama-server and tiny models in .kit/
cargo test --test matrix -- --ignored   # live tests with llama-server
tests/kit/setup-unseen.sh               # downloads templates that are used in no other test
cargo test --test unseen -- --ignored   # compares the checks with an independent count
tests/kit/setup-ollama.sh               # downloads Ollama to .kit/, on Linux x64 only
cargo test --test ollama -- --ignored   # live tests with Ollama
tests/kit/setup-models.sh               # downloads three small real models to .kit/, 1.4 GB
cargo test --test models -- --ignored   # live tests with these models

npm ci && npm run build && npm test     # the packages; needs `cargo build` first
```

The live tests start a real server for every fault and expect exactly the right findings, and none for a healthy setup.
They need no graphics card. The kit takes about 500 MB, plus 400 MB for Ollama. It needs Git, CMake, a C++ compiler and
Python 3, and for Ollama also curl, tar and zstd. `LMCHECK_KIT` names a kit in another folder.

To add a check:

1. Create a file in `crates/core/src/checks/` with a `CHECK` constant and a `run` function. Copy the closest existing
   one.
2. Add it to `CHECKS` in `crates/core/src/checks/mod.rs`, after any check that finds its cause.
3. If it needs something new from the server, add it to the `Engine` trait and to both engines. If no existing fix fits,
   add one to `Remedy`, and its text to `fix` of both engines.
4. Add a live case with the fault to `tests/matrix.rs` or `tests/ollama.rs`, and a healthy case that could be mistaken
   for it.
5. Record the replies of the server for the tests that run without one: add a case to `tests/recorded/cases.rs`, run
   `cargo run -p lmcheck-core --example record -- <case>`, and test it in `tests/recorded.rs`. A new request in an
   existing check needs its recordings made again.
6. Give the check a topic in `crates/cli/src/topics.rs`. Add it to the table above, to the expected output in
   `tests/command_line.rs` and to the changelog.
7. Run the sweep, `cargo run --release -p lmcheck-core --example sweep`, and look at every new finding.

A check should report only what it can show. If there is another harmless explanation, it needs a lower level or does not
belong here. [Planned checks](docs/planned-checks.md) describes the next ones.

## License

[MIT](LICENSE)
