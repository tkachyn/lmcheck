# Checking a server

`lmcheck 9931` asks a running llama-server or Ollama what it really does, and names the faults. It needs no session of an
app and usually takes a few milliseconds.

```sh
lmcheck 9931                              # llama-server on this computer: its port is enough
lmcheck 11434 --model qwen3:4b --deep     # Ollama: also name the model, as `ollama list` shows it
lmcheck http://192.168.1.20:8080          # a server somewhere else
```

The first line of the result is the verdict. If something stops on its way to the model, the next line shows where:

```text
2 faults found.

your app ─×─ llama-server ─×─ model.gguf
```

A mark before the server means that the server refuses something. A mark after it means that the server accepts it, but
the model never gets it. `×` is a proven fault and `?` a likely one. The end of the result lists what passed, and which
option checks the rest.

If the model forgets what was said, add `--min-context` with the number of tokens your app needs. The program cannot
know that number, and without it a context that is too small is not a fault. For a coding agent, 32768 is a reasonable
start.

Useful options:

| Option | Effect |
| --- | --- |
| `--deep` | Also runs the checks that generate text. They use the model, and Ollama loads it if necessary |
| `--format text` | Prints text instead of JSON, for example into a file. This is the default on a terminal |
| `--min-context 32768` | Checks that every conversation gets this many tokens |
| `--tools tools.json` | Also checks the tool definitions of your app: a JSON array in the format of the chat completions API |

If the server needs a key, set `LMCHECK_API_KEY`. The key is sent only to that server and is never printed.
`lmcheck --help` lists everything else. Colours are left out if `NO_COLOR` is set.

## The checks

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
repository](sweep.md): 85 templates loaded and 33 of them had a finding, 10 of these only because they do not take a
second system message. All quick checks together took 25 ms in the median. A test also compares the checks for lost
parts with an independent count on 150 other templates from Hugging Face, which were not used to write the checks. Both
agree on every one of them.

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
