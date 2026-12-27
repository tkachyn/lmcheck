# lmcheck

Finds out why a local AI model gave a wrong answer. It sends the request again and again with parts of it left out, and
narrows down what makes the difference.

Works with Ollama, llama-server (llama.cpp) and similar servers, and with the apps that use them, such as OpenCode. It
needs no graphics card, sends nothing to anyone else and changes no settings.

An assistant for a shop is told "My ZIP code is 02139", and looks for shops near 0. It does so every time. Is it the
model, the prompt, one of the tools, a setting, the server?

<img src="docs/why.svg" alt="The output of lmcheck why. As the app sent the request, the answer is wrong 5 of 5 times. lmcheck leaves out the temperature: still wrong. It leaves out the rules for all 6 arguments of the tools: good. Then the rules for 3 arguments, for 2, and for one. Result: the app says that zip_code of find_shop is an integer, and without that rule the answer is wrong 0 of 5 times.">

It was one word in the definition of one tool. Numbers in JSON cannot begin with 0, and the server lets the model write
only what the definition allows. lmcheck knows nothing about ZIP codes: it found this by experiment, in about a minute on 4
processor cores. [Try it yourself](examples/README.md)

## With your own agent

```sh
lmcheck record 11434 -- opencode    # start your app and use it until something goes wrong
lmcheck why                         # shows the answers, asks which one was wrong, and looks for the reason
```

11434 is the port of the model server, here Ollama. This is a real session of OpenCode, with the normal settings of both.
I asked which port a config file sets. The model read the file, and then overwrote it:

```text
Answer 3 of 4: the model called write.

Why    Your question, your system prompt, message 3 of 4 and 5 of 10 tools
       never reached the model. The conversation is too long for the context of
       4,096 tokens. The server kept only the last 2,050 of about 6,700 tokens,
       without a warning.

Wrong  5 of 5  As your app sent it
       0 of 5  With a context of 16384 instead of 4096 tokens

Fix    Raise the context length in the settings of the Ollama app, or quit
       Ollama and start it with this environment variable. If the app sends
       num_ctx, raise it there, because it has priority. This uses more memory.
       Tried above on your server.

       OLLAMA_CONTEXT_LENGTH=16384
```

`record` starts the app with the address of lmcheck instead of the server, for this run only and without a change to its
files. That works with OpenCode, `ollama run` and every app that takes the address as an argument or from a variable. For
all others, `lmcheck record 11434` shows an address to set in the app. It does not
understand `/v1/responses` yet, which Codex uses. [More about apps](docs/apps.md)

If the mistake is not obvious, say what the answer should contain, or what it should not:

```sh
lmcheck why 3 --expected read       # answer 3 should have used the tool read
lmcheck why 3 --wrong write         # answer 3 should not have used the tool write
```

`lmcheck report` then prints the result for a bug report: cause, counts, model and versions, but not the conversation.

## Install

There is no release yet, so for now it needs [Rust](https://rustup.rs) 1.88 or later:

```sh
cargo install --locked --git https://github.com/tkachyn/lmcheck lmcheck
```

It is one program without dependencies, for Linux, macOS and Windows.

## What it finds

| Where | Examples |
| --- | --- |
| On the way to the model | A chat template that leaves out your tools or the system prompt. A conversation that no longer fits. A gateway in between that changes requests |
| In what your app sends | One line of a long system prompt, one tool of many, two descriptions that were mixed up, a setting |
| In the server | A tool call that arrives as ordinary text. An old answer from a cache. An option such as `--cache-type-k q4_0` that some models do not stand |
| In the model | It makes the mistake whatever else is changed, or only now and then |

Where it can, it tries the advice before it gives it, and says so. For a chat template that loses the system prompt, it
writes a corrected one.

## How it works

1. It repeats the request, to see how often the answer is wrong. One wrong answer can be bad luck.
2. It compares the request with the prompt that the server made of it. Servers often leave things out without a warning.
3. It leaves out half of the request, then smaller and smaller pieces, until a small part is left that makes the
   difference. This is delta debugging, with the model as the test.
4. It repeats the best change once more with new random numbers, and shows only this count. 5 of 5 wrong answers against
   1 of 5 is enough for a verdict, 5 of 5 against 2 of 5 is not.

[The method, and what it cannot tell](docs/how-it-works.md)

"Good" means that the mistake is gone, not that the answer is the best one. It cannot judge whether a program that the
model wrote is correct. To compare models, use a benchmark.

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
setting. While it searches, no tool is run: it only looks at what the model wants to call. The last recorded session is
kept in one file that only your account can read, without keys.
[Where it is](docs/how-it-works.md#what-is-stored)

---

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md) · [MIT license](LICENSE)
