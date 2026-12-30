# Changelog

## Unreleased

- `culp record` writes down the answers of a model while an app is used. With `-- opencode` or another command at the
  end, it starts the app and leads it through culp, without a change to the settings of the app.
- `culp record` also understands `/v1/responses`, and starts Codex: `culp record 11434 -- codex --oss`. With Ollama,
  that includes the tools of MCP servers. A request that it cannot write down exactly is not recorded, and it says why.
- `culp why` finds the cause of a wrong answer in a recorded session: it repeats the request, compares it with what the
  model received, leaves out parts until the mistake goes away, and tries a fix. On a terminal it shows every answer of
  the search. The result is also available as JSON with a schema.
- `culp why` compares what the app sent with what the model reads word for word, and what the model wrote with what the
  app got, so that it also finds changes that nobody has listed. It says so if something is missing from the request.
- `culp why` looks for the cause of a mistake in a long conversation in a short copy of it first.
- `culp why --continue` goes on with a search that ran out of time or was stopped, with the answers that it already has.
- `culp try` tests an idea of a person or a coding agent about the cause: a change to the request, with controls that show
  whether the change only gives the answer away. `culp show` lists the parts that can be changed.
- `culp why --wrong` also finds a word that is joined to another one, as in "plumberassistant".
- `culp report` prints the last result as Markdown for a bug report, without the conversation.
- `culp why` also reads files that PowerShell has saved as UTF-16 or with a byte order mark.
- `culp record --save` replaces only recordings, never another file, and stops recording when the disk is full.
- `culp why --list` shows every answer of a long session, and marks side requests of the app, such as for a title.
- `culp why` finds the line of a chat template that makes a model call a tool for every question, and corrects it. If that
  does not help, it still notices a model that gives the right answer only while the app offers no tools.
- `culp why` writes a corrected template for llama-server, or a Modelfile for Ollama, and prints the command that uses it.
- `culp report` says whether a cause was seen or is a conclusion.
- `culp report` says so if the last search ended without a result.
- Commands to copy are quoted for the shell of the system.
- A check for models that a setting has damaged, so that they cannot repeat a list that they have just read.
- Installers for Linux, macOS and Windows that compare checksums.
- Ten checks for llama-server: tool support, tool history, generation prompt, context size, prompt stability and prompt reuse.
- Ollama support, with two more checks: CPU offload and model reloads.
- Four checks that account for every part of a request: lost system prompts, messages and tool details, and several system
  messages. They give advice for the app only after it worked on the server.
- Command line with text and JSON output, documented exit codes and a versioned JSON schema.
- Two checks that let the model answer: tool calls that arrive as text, and marks of the chat template in answers.
- Text output with the verdict first, one fix for faults that share it, what to add for the checks that were skipped, and a
  line that shows where a request stops between the app and the model. It fits the window and uses colour on a terminal.
- The address needs no option, and a port is enough for a server on the same computer: `culp 9931`. An address with an
  invalid port is a bad argument, with exit code 3.
- A missing or unknown Ollama model is answered with the names of the models that the server has.
- The context that each conversation gets is part of every report.
- npm package with a `check()` function, TypeScript types and one package per platform for the program.
- Plugin for OpenCode that warns when the selected local model is set up wrong.
- Test kit that runs a real llama-server with a tiny random model, and a sweep of every llama.cpp chat template.
- A test that compares the checks for lost parts with an independent count, on 150 templates that were not used to write
  the checks.
