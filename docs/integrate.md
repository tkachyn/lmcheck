# Using culp in an app or a script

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

`passed` and `skipped` are shortened here. The format is described by a [JSON schema](../schema/report.v1.json).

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

For JavaScript and TypeScript there is a [wrapper](../packages/npm), and for OpenCode a [plugin](../packages/opencode) that
warns when the selected local model is set up wrong. Both will be available with the first release.

## Why an answer was wrong

An app that has the request of a wrong answer can have the reason looked for. It writes the request to a file, exactly as
it sent it to `/v1/chat/completions`, and starts:

```sh
culp why request.json --server http://127.0.0.1:8080 --expected 02139 --minutes 5 --format json
```

`--expected` or `--wrong` tells right answers from wrong ones. Leave both out if the mistake can be seen in the answer
itself, such as a call of a tool that does not exist. For the [request in the examples](../examples/zip-code.json), the
result contains this:

```json
{
  "mistake": { "id": "lacks-words", "summary": "did not write the words that were expected" },
  "cause": {
    "kind": "tools",
    "level": "likely",
    "summary": "Your app says that zip_code of find_shop is an integer, and that keeps the model from the right value."
  },
  "trials": [
    { "change": "As your app sent it", "answers": 2, "mistakes": 2 },
    { "change": "The same, with other harmless words at the end each time", "answers": 5, "mistakes": 5 },
    { "change": "With zip_code of find_shop as a string", "answers": 5, "mistakes": 0 },
    { "change": "As your app sent it, once more", "answers": 1, "mistakes": 1 }
  ],
  "fix": {
    "kind": "request",
    "summary": "Make it a string in the definition of the tool that the app sends. Codes that can begin with 0 are no numbers.",
    "tried": true
  }
}
```

- The model has to answer many times, so this takes minutes and keeps the server busy. Start it only if a person asks.
- `cause` is `null` if no cause was found. If there is a `fix` with `tried` nevertheless, that change helped, but it is not
  known why.
- `cause.level` is `proven` if the cause itself was seen, such as a text that never reached the model. It is `likely`
  if it explains the mistake but there can be other reasons, also if a change there ended the mistake.
- `cause.summary` can name tools, parameters and settings, but never quotes the conversation.
- The exit code is 0 if the search was completed, whatever it found, and 2 if not. `error` then says why, and the other
  fields hold what was known by then. If the time was over, `culp why --continue --format json` goes on with the answers
  that there are. It takes `--minutes` too, for the additional time.

The format has [its own JSON schema](../schema/why.v1.json).

An app should show the numbers beside the cause, not the cause as a fact: [how often it was
right](how-it-works.md#how-often-it-finds-the-cause) in the last test, for each `cause.level`.

- `--expected` with the name of a tool means that the model should have called it, `--wrong` that it should not have.
- `fix.tried` is `true` if the fix was tried and the answers were good with it.
- To stop a search, end the process. culp changes nothing on the server.
- `culp why` takes the address as `--server`, because the request comes first. The checks take it as `--url` or alone.

## Testing an idea about the cause

If `culp why` cannot tell, a person or a coding agent that reads the conversation may have an idea. `culp try` tests it
and says whether it holds. Both commands below read the last recorded session. `--session` names another recording, or a
file with one request as above, whose answer is number 1.

```sh
culp show 3                      # the parts of the request that led to answer 3: m1, m2, t1 and so on
culp show 3 t4                   # all of the fourth tool
culp try 3 edit.json --expected 02139 --format json
```

With this in `edit.json`, or on standard input with `-` in its place:

```json
{ "in": "t4", "set": "/function/parameters/properties/zip_code/type", "to": "string" }
```

An edit replaces, adds, removes or moves text, or changes a setting. `culp try --help` lists the forms, and how to make
several at once.

The result, for the [ZIP code in the examples](../examples/README.md#a-zip-code-that-becomes-0):

```json
{
  "schema": 1,
  "tool_version": "0.1.0",
  "answer": 1,
  "verdict": "likely",
  "say": "The mistake is gone with this change and comes back without it. No control had the same effect.",
  "next": "Tell the person what was changed, and that it is likely and not certain.",
  "ideas_tested": 1,
  "failed_control": null,
  "trials": [
    { "change": "As your app sent it", "answers": 2, "mistakes": 2 },
    { "change": "The same, with other harmless words at the end each time", "answers": 5, "mistakes": 5 },
    { "change": "With the change", "answers": 5, "mistakes": 0 },
    { "change": "As your app sent it, once more", "answers": 1, "mistakes": 1 }
  ],
  "example_answer": "find_shop {\"zip_code\": \"02139\", \"open_now\": true}",
  "duration_ms": 34436,
  "error": null
}
```

- `say` is for the person, `next` for the agent.
- `verdict` is `likely` if the change ended the mistake and the controls did not. `helps` means that it ended the mistake
  but a control failed, so the change may only give the answer away. `no` and `unsure` are no support for the idea.
- An agent often has a time limit for its commands. After `--seconds`, the verdict is `running` and the exit code 2. The
  same command goes on from there and does not repeat what was counted.
- `example_answer` and everything that `culp show` prints come from the conversation, so they are private.

The format has [its own JSON schema](../schema/try.v1.json) too.

## What stays the same

The three JSON formats with a schema, the exit codes and the options on this page. Within a version of a format, fields
and values are only added. The text for people can change at any time, so do not read it with a program. The Rust crate
`culp-core` is there for the program and can change with every version.
