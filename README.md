# lmcheck

Finds out why a local AI model gave a wrong answer, by asking it again and changing one thing at a time.

I asked [OpenCode](https://opencode.ai) which port a config file sets. The model read the file, and then overwrote it.
Is the model too small? Is it the prompt, one of the tools, a setting, the chat template, the server? Trying that by hand
takes hours, because a model does not make the same mistake every time. lmcheck does it for you:

```sh
lmcheck record 11434 -- opencode    # use the app until something goes wrong
lmcheck why 3 --wrong write         # why did the third answer call write?
```

<img src="docs/why.svg" alt="The output of lmcheck why. As the app sent the request, the model is wrong 5 of 5 times. With a context of 16384 instead of 4096 tokens it is wrong 0 of 5 times. Cause: the question, the system prompt and half of the tools never reached the model, because Ollama kept only the last 2,050 of about 6,700 tokens, without a warning. Fix: OLLAMA_CONTEXT_LENGTH=16384, tried on the server.">

The model never saw the question. Ollama had dropped it without a warning, and nothing in the app shows that. This is a
real session with Qwen2.5 3B and the normal settings of Ollama and OpenCode. The search took 3 minutes on 4 processor
cores without a graphics card. [Try it with the same recording](examples/README.md)

## Install

There is no release yet, so for now it needs [Rust](https://rustup.rs) 1.88 or later:

```sh
cargo install --locked --git https://github.com/tkachyn/lmcheck lmcheck
```

It is one program without dependencies, for Linux, macOS and Windows.

## Use

```sh
lmcheck record 11434 -- opencode    # start your app; 11434 is the port of the model server
lmcheck why                         # look for the reason; asks which answer was wrong
lmcheck why 3 --expected read       # answer 3 should have used the tool read
```

`record` starts the app and leads it through lmcheck for this run, without a change to its files. That works with
OpenCode, `ollama run` and every app that takes the address of the server as an argument or from a variable. For all
others, `lmcheck record 11434` shows an address to set in the app. [More about apps](docs/apps.md)

The model server can be llama-server (llama.cpp), Ollama, or another one with a chat completions API, such as vLLM or LM
Studio. On those it cannot look at the prompt itself, only at its length.

## What it finds

| Where | Examples |
| --- | --- |
| On the way to the model | A template that leaves out your tools or the system prompt. A conversation that no longer fits. A filter that replaces words |
| In what your app sends | One line of a long system prompt, one tool of many, two descriptions that were mixed up, a setting |
| In the server | A tool call that arrives as ordinary text, stored answers, a model that is damaged by a start option |
| In the model | It makes the mistake whatever else is changed, or only now and then |

Where it can, it tries the advice before it gives it, and says so. For a chat template that loses the system prompt, it
writes a corrected one.

## How it works

It is delta debugging, with a model as the test. lmcheck repeats the request to see how often the answer is wrong. It
compares the request with the prompt that the server built. Then it leaves out parts of the request, first many and then
fewer, until a small part is left that makes the difference, and counts once more. A change counts only if a difference
that large would come up by luck in less than 5 of 100 cases. [The method and what it cannot tell](docs/how-it-works.md)

It cannot judge whether a program that the model wrote is correct: you say which answer was wrong, and if it is not
obvious, which word should be in it. To compare models, use a benchmark.

## Check a server without an app

```sh
lmcheck 9931                              # llama-server
lmcheck 11434 --model qwen3:4b --deep     # Ollama
```

This runs [19 checks](docs/checks.md) for known faults in a few milliseconds, or up to 30 seconds with `--deep`. The result
is text on a terminal and JSON for programs, with exit codes and a schema, so that [apps and scripts](docs/integrate.md) can
use it.

## Your data

Everything stays on your computer. lmcheck talks only to the server that you name, has no telemetry and never changes a
setting. While it searches, no tool is run: it only looks at what the model wants to call. The last recorded session is kept in one file that only your account can read, without keys.
[Where it is](docs/how-it-works.md#what-is-stored)

---

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md) · [MIT license](LICENSE)
