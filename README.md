# culp

Finds out why a local AI model gave a wrong answer. It sends the request again and again with parts of it left out, and
narrows down what makes the difference.

Works with Ollama, llama-server (llama.cpp) and similar servers, and with the apps that use them, such as OpenCode. It
needs no graphics card, talks only to the model server that you name, and leaves your settings as they are.

Say "hi" to [OpenCode](https://opencode.ai) with qwen2.5-coder 7B on Ollama, and the answer can be this:

```json
{"name": "write", "arguments": {"content": "Hello, how can I assist you today?", "filePath": "/path/to/assistant/greeting.txt"}}
```

Someone [reported a similar answer](https://github.com/anomalyco/opencode/issues/6223) from the 14B model, and the
report was closed before anybody found the reason. To look for it:

```sh
culp record 11434 -- opencode    # 11434 is the port of the model server
culp why                         # looks for the reason of a wrong answer
```

<img src="docs/greeting.svg" alt="The output of culp why. The model called write, but the call arrived as ordinary text. As the app sent the request, that happened 2 of 2 times, and 5 of 5 times with other harmless words at the end. With a context of 16384 instead of 4096 tokens, 0 of 5 times. Sent unchanged once more, it goes wrong again. The reason: the system prompt and 4 of 10 tools never reached the model, because the server kept only the last 2,050 of about 6,500 tokens and did not tell the app. The fix: start Ollama with OLLAMA_CONTEXT_LENGTH=16384, which worked in the count.">

The model never saw its instructions. Ollama had cut them off, which only a line in its log says. With the setting that
culp suggests, the same model says hello, in OpenCode too. The search took about 10 minutes on 4 processor cores,
without a graphics card. It repeats the request, but never runs the tools that the model asks for.

## Install

There is no release yet, so for now it needs [Rust](https://rustup.rs) 1.88 or later:

```sh
cargo install --locked --git https://github.com/tkachyn/lmcheck culp
```

It is one program without dependencies, for Linux, macOS and Windows.

## If the reason is not a known one, it searches

Ask Llama 3.1 8B for the capital of France in an app that also offers it two tools, one for the weather and one for web
search. It calls one of them, although the system prompt says "Use a tool only if you need it to answer". People have
[reported this since 2024](https://github.com/ollama/ollama/issues/6127). Such an answer does not look broken, so you
tell culp what should have been in it. Nothing was lost on the way, so it tries one change after another:

<img src="docs/capital.svg" alt="The output of culp why. Everything that the app sent reached the model. As the app sent the request, the answer is wrong 2 of 2 times, and 5 of 5 times with other harmless words at the end. Without the system prompt, without the descriptions of the tools and without either tool it stays wrong. Without any tools it is good, and so it is with one more sentence in the chat template. Asked to call get_weather, the model still does. The likely reason: the chat template tells the model to call a tool, and not that it may also answer in words. The fix is a command that creates a model with the corrected template. It worked 5 of 5 times, and the unchanged request went wrong again after that.">

The likely reason is a line that is neither in the app nor in its settings: the chat template of the model adds it to
every question. Taking away that line alone does not help, and without all its lines about tools the model calls none at
all. So culp adds a sentence that allows an answer in words, checks that the model still calls a tool when asked to,
and writes the corrected model file.

To test that file, we asked both models [five questions](examples/README.md#a-question-that-becomes-a-web-search), five
times each. The corrected one answered in words or called a tool, whichever was right, 25 of 25 times, the original 17
of 25 times. The sentence is part of culp and is tried with every template. culp has no list of models or of bad lines.

## Use

`culp record 11434 -- opencode` starts the app with the address of culp instead of the server, for this run only
and without a change to its files. That works with OpenCode, Codex, `ollama run` and every app that takes the address as
an argument or from a variable. For all others, `culp record 11434` shows an address to set in the app. It understands
`/v1/chat/completions`, `/v1/responses`, which Codex uses, and `/api/chat` of Ollama. [More about apps](docs/apps.md)

`culp why` asks what was wrong if it cannot see it. You can also say it at once:

```sh
culp why 3 --expected read       # answer 3 should have used the tool read
culp why 3 --wrong write         # answer 3 should not have used the tool write
```

`culp why --list` shows every answer of a long session with its number. A search that ran out of time or was stopped goes
on with `culp why --continue`.

`culp report` prints the last result as Markdown for a bug report: the cause, how it is known, the model, the server,
the settings and the counts, but nothing of the conversation. [An example](docs/apps.md#a-result-for-a-bug-report)

## How often is it right?

Not often enough yet. It was tested on 121 recorded sessions that it had never seen: 80 with a fault rebuilt from what
users had reported, 14 in which the model was too weak for its task, and 27 without a mistake. What culp says first
shows how much the result is worth:

| culp says | How often | Right | Partly right | Wrong |
| --- | --- | --- | --- | --- |
| Likely: it explains the mistake, but there can be other reasons | 30 | 16 | 12 | 2 |
| Why: seen, such as a text that never reached the model | 18 | 8 | 3 | 7, of them 3 where nothing was wrong |
| No cause, or out of time | 73 | 38, there was no fault to find | 2 | 33, a fault was missed |

So it found 24 of the 80 faults, and 17 more in part. "Partly right" means the right place without the exact reason. Of
the kinds of faults that an earlier test had, it found 21 of 46, of new kinds only 3 of 34. In sessions with over
10,000 tokens it found 5 of 31, because without a graphics card most ran out of time. [The method, all results, and
what it cannot do](docs/how-it-works.md)

## What it finds

| Where | Examples |
| --- | --- |
| On the way to the model | A chat template that leaves out your tools or the system prompt, or adds a line that misleads the model. A conversation that no longer fits. A gateway in between that changes requests |
| In what your app sends | One line of a long system prompt, one tool of many, a wrong type in the definition of a tool, two descriptions that were mixed up, a setting |
| In the server | A tool call that arrives as ordinary text. An old answer from a cache. An option that ruins some models, such as `--cache-type-k q4_0` |
| In the model | The mistake happens only now and then, or a larger model on the same Ollama server does not make it |

If the advice can be tried without a change to the app or the server, it is tried first, and the result says so. For a
chat template at fault, it writes a corrected one.

## How it works

1. It repeats the request, to see how often the answer is wrong. One wrong answer can be bad luck.
2. It compares what the app sent with what the model read, and what the model wrote with what the app got. Servers and
   gateways often leave something out or change it, and do not tell the app.
3. It leaves out half of the request, then smaller and smaller pieces, until a small part is left that makes the
   difference ([delta debugging](https://en.wikipedia.org/wiki/Delta_debugging)).
4. It counts the best change once more. 5 of 5 wrong answers against 0 of 5 is enough for a verdict, 5 of 5 against 3
   of 10 is not.
5. It tries to prove itself wrong: a harmless change must not help, and the original request must still fail at the end.

"Good" means that the mistake is gone, not that the answer is the best one. It cannot judge whether a program that the
model wrote is correct. To compare models, use a benchmark.

## Test your own idea, or that of a coding agent

A coding agent that reads the conversation soon has a theory of what went wrong. Often it sounds right and is not.
`culp try` tests it on your model: write the theory as a change to the request, and culp counts whether the mistake
goes away.

In [one of the examples](examples/README.md#a-zip-code-that-becomes-0), a model gets the ZIP code 02139 wrong. Theory
1: the system prompt should say "Take numbers exactly as the customer writes them". With that line added:

```
No        The mistake stays with this change.

Wrong  2 of 2  As your app sent it
       5 of 5  The same, with other harmless words at the end each time
       3 of 3  With the change
```

Theory 2: the app declares the ZIP code as an integer, and an integer cannot begin with 0. With the type changed to
string:

```
Likely    The mistake is gone with this change and comes back without it. No
          control had the same effect.

Wrong  2 of 2  As your app sent it
       5 of 5  The same, with other harmless words at the end each time
       0 of 5  With the change
       1 of 1  As your app sent it, once more
```

A change can also end the mistake because it gives the answer away. Then a control ends it too, and culp says so. We
tried 45 theories of an AI: 13 of the 20 right ones were called likely, and 1 of the 25 wrong ones, which led to a
repair. [How to use it](docs/integrate.md#testing-an-idea-about-the-cause)

## Before something goes wrong

```sh
culp 9931                              # llama-server
culp 11434 --model qwen3:4b --deep     # Ollama
```

Without a recorded session, culp looks for [19 known faults](docs/checks.md) of a server, such as a template that
loses your tools.

## In your own app

An app can start culp itself, for example when a person reports a wrong answer. It passes on the request that it sent,
and gets the cause, the numbers and the fix as JSON, in a [format that stays the same](docs/integrate.md):

```sh
culp why request.json --server 11434 --expected Paris --format json
```

## Your data

culp talks only to the server that you name, has no telemetry and never changes a setting. While it searches, no
tool is run: it only looks at what the model wants to call. The last recorded session is kept in one file on your
computer, without keys. On Linux and macOS, only your account can read it. [Where it
is](docs/how-it-works.md#what-is-stored)

---

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Changelog](CHANGELOG.md) · [MIT license](LICENSE)
