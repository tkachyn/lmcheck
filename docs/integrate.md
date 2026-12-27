# Using lmcheck in an app or a script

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

`lmcheck why SESSION --format json` gives the result of a search in the same way, described by [another JSON
schema](../schema/why.v1.json). Its exit code is 0 if the search was completed, whatever it found, and 2 if not.
