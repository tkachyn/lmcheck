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

# llama-server: use the address that it prints when it starts
lmcheck --url http://127.0.0.1:8080

# Ollama: name the model, as `ollama list` shows it
lmcheck --url http://127.0.0.1:11434 --model qwen3:4b --deep
```

There are no released packages yet. Building takes about a minute.

Useful options:

| Option | Effect |
| --- | --- |
| `--deep` | Also runs the checks that generate text. They use the model, and Ollama loads it if necessary |
| `--min-context 32768` | Checks that every conversation gets this many tokens |
| `--tools tools.json` | Also checks the tool definitions of your app: a JSON array in the format of the chat completions API |

If the server needs a key, set `LMCHECK_API_KEY`. The key is sent only to that server and is never printed.
`lmcheck --help` lists everything else.

## What it checks

| Check | Kind | Fault |
| --- | --- | --- |
| `tools-disabled` | quick | The server rejects tools because chat templates are switched off |
| `tools-rejected` | quick | The server returns an error when tools are sent |
| `tools-not-rendered` | quick | The server accepts tools but leaves them out of the prompt |
| `tool-history-rejected` | quick | A finished tool call in the conversation causes an error |
| `tool-results-not-rendered` | quick | The result of a tool call is missing from the prompt |
| `no-generation-prompt` | quick | The prompt never tells the model that it is its turn |
| `context-split` | quick | The context would be large enough if it were not divided between slots |
| `context-too-small` | quick | The context is smaller than the app needs |
| `context-truncated` | deep | The server leaves out the oldest messages of a long conversation without an error |
| `cpu-offload` | quick | Part of the model runs on the CPU because it does not fit in graphics memory |
| `model-reload` | deep | The server loads the model again for every request |
| `prompt-unstable` | deep | The same conversation gives a different prompt a second later |
| `prompt-reread` | deep | A follow-up message makes the server read the whole conversation again |

Quick checks never generate text. `cpu-offload` and `model-reload` apply to Ollama; llama-server does not report where
the model is and always keeps it loaded.

False alarms are treated as bugs. The quick checks were run on [every chat template in the llama.cpp
repository](docs/sweep.md): 85 templates loaded, 12 of them had a finding, and each finding was confirmed by hand. All
quick checks together took 6 ms in the median.

## Use it in an app

The program is made to be started by other programs. When its output does not go to a terminal, it prints one JSON
report:

```json
{
  "schema": 1,
  "tool_version": "0.1.0",
  "engine": { "name": "llama-server", "version": "b13729-a7309679f" },
  "model": "model.gguf",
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
        "summary": "If the original model supports tools, start the server with its own chat template. Otherwise choose a model built for tools.",
        "command": "--jinja --chat-template-file <file>",
        "needs_restart": true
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
- Check ids are permanent. New checks, fields and values can be added, so ignore those you do not know.
- Prompts, messages and tool definitions never appear in a report.

| Exit code | Meaning |
| --- | --- |
| 0 | No fault found |
| 1 | At least one fault that is `proven` or `likely` |
| 2 | The server could not be checked; `error` says why |
| 3 | Bad arguments |

For JavaScript and TypeScript there is a [wrapper](packages/npm), and for OpenCode a [plugin](packages/opencode) that
warns when the selected local model is set up wrong. Both will be available with the first release.

## Limits

- The checks show whether the setup works, not whether the model is good.
- lmcheck never changes anything. It only suggests fixes.
- It talks to one server and one model at a time. For a llama-server that manages several models, name one that is
  already loaded with `--model`.
- With four slots, llama-server does not reveal whether the context is divided between them, so `context-split` is only
  `likely` then.
- `--deep` can push another conversation out of the server's cache.
- If an app loaded an Ollama model with its own `num_gpu`, `num_batch` or `num_thread`, `--deep` can make Ollama load
  the model again. Ollama does not reveal these values.
- A certificate that is not signed by a public authority is refused.

## Development

```sh
cargo test --workspace             # everything that needs no server
tests/kit/setup.sh                 # builds llama-server and a tiny model in .kit/
tests/kit/setup-ollama.sh          # downloads Ollama to .kit/ (Linux x64)
cargo test --workspace -- --ignored  # live tests with both servers
```

The live tests start a real server for every fault and expect exactly the right findings, and none for a healthy setup.
The kit needs Git, CMake, a C++ compiler and Python, and no graphics card.

To add a check:

1. Create a file in `crates/core/src/checks/` with a `CHECK` constant and a `run` function. Copy the closest existing
   one.
2. Add it to `CHECKS` in `crates/core/src/checks/mod.rs`, after any check that finds its cause.
3. If it needs something new from the server, add it to the `Engine` trait and to both engines.
4. Add a live case with the fault to `tests/matrix.rs` or `tests/ollama.rs`, and a healthy case that could be mistaken
   for it.
5. Run the sweep, `cargo run --release -p lmcheck-core --example sweep > docs/sweep.md`, and look at every new finding.

A check should report only what it can show. If there is another harmless explanation, it needs a lower level or does not
belong here. [Planned checks](docs/planned-checks.md) describes the next ones.

## License

[MIT](LICENSE)
