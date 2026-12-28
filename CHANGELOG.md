# Changelog

## Unreleased

- `lmcheck record` writes down the answers of a model while an app is used. With `-- opencode` or another command at the
  end, it starts the app and leads it through lmcheck, without a change to the settings of the app.
- `lmcheck record` also understands `/v1/responses`, and starts Codex: `lmcheck record 11434 -- codex --oss`. With Ollama,
  that includes the tools of MCP servers. A request that it cannot write down exactly is not recorded, and it says why.
- `lmcheck why` finds the cause of a wrong answer in a recorded session: it repeats the request, compares it with what the
  model received, leaves out parts until the mistake goes away, and tries a fix. On a terminal it shows every answer of
  the search. The result is also available as JSON with a schema.
- `lmcheck report` prints the last result as Markdown for a bug report, without the conversation.
- `lmcheck why` also reads files that PowerShell has saved as UTF-16 or with a byte order mark.
- `lmcheck record --save` replaces only recordings, never another file, and stops recording when the disk is full.
- `lmcheck why --list` shows every answer of a long session, and marks side requests of the app, such as for a title.
- `lmcheck why` finds the line of a chat template that makes a model call a tool for every question, and corrects it. If that
  does not help, it still notices a model that gives the right answer only while the app offers no tools.
- `lmcheck why` writes a corrected template for llama-server, or a Modelfile for Ollama, and prints the command that uses it.
- `lmcheck report` says whether a cause was seen or is a conclusion.
- `lmcheck report` says so if the last search ended without a result.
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
- The address needs no option, and a port is enough for a server on the same computer: `lmcheck 9931`. An address with an
  invalid port is a bad argument, with exit code 3.
- A missing or unknown Ollama model is answered with the names of the models that the server has.
- The context that each conversation gets is part of every report.
- npm package with a `check()` function, TypeScript types and one package per platform for the program.
- Plugin for OpenCode that warns when the selected local model is set up wrong.
- Test kit that runs a real llama-server with a tiny random model, and a sweep of every llama.cpp chat template.
- A test that compares the checks for lost parts with an independent count, on 150 templates that were not used to write
  the checks.
