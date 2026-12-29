# Recording an app

`culp record` stands between an app and its model server. The app has to talk to culp instead of the server.

## Let culp start the app

```sh
culp record 11434 -- opencode
```

culp looks where the app gets the address of the server from, and replaces it for this run. No file is changed, and an
address that leads somewhere else stays as it is. The number is the port of the server: 11434 for Ollama, 9931 or 8080 for
llama-server. An address such as `http://192.168.1.20:8080` works too.

| App | Where the address is replaced |
| --- | --- |
| OpenCode | In every provider of its settings with this address as `options.baseURL` |
| Codex | In every provider of its settings with this address as `base_url`. For its own providers `ollama` and `lmstudio`, such as with `codex --oss`, in `CODEX_OSS_BASE_URL` |
| `ollama run` and other clients of Ollama | `OLLAMA_HOST`, if the server is Ollama on its usual port |
| Any app that takes the address as an argument or from a variable | In that argument or variable |

For the last kind, give the address of the server as you always do:

```sh
OPENAI_BASE_URL=http://127.0.0.1:11434/v1 culp record 11434 -- python agent.py
```

Codex has to use the provider with this address. If it is not the usual one, choose it for this run with
`-c model_provider=NAME`. culp does not read the file of a `--profile`, so there the provider has to be named like
this too. A provider with a key in its `base_url` cannot be used this way.

When the app ends, culp lists the answers and asks which one was wrong. The exit code is that of the app, so this can
also run in a script.

## Set the address yourself

For an app with its own settings window, or one that runs in the background, such as an editor:

```sh
culp record 11434
```

Set the address that it shows, usually `http://127.0.0.1:9940/v1`, in the app, and press Ctrl-C in the terminal when the
model has done something wrong. Set the old address again afterwards.

## Without a recording

`culp why request.json --server 9931` explains one chat request that you have as a file, in the form in which an app
sends it to `/v1/chat/completions`.

## What can be recorded

- Requests to `/v1/chat/completions`, to `/v1/responses` and to `/api/chat` of Ollama. Others are passed on, but not
  recorded.
- A request to `/v1/responses`, which Codex uses, is written down as the chat request that the server makes of it: one
  to `/api/chat` for Ollama, and one to `/v1/chat/completions` for llama-server. So the model gets the same prompt when
  `culp why` repeats it.
- With Ollama, that includes the tools of MCP servers, which the model knows by the name of their server, such as
  `mail.read`. Ollama supports them from version 0.34 on, and a request with them to an older version is not recorded.
  llama-server does not give MCP tools to the model, so they are not in the recorded request either.
- A request to `/v1/responses` is not recorded if the model would not get the same, and culp says why. That is so if
  a part of the conversation is only on the server (`previous_response_id`, except for Ollama, which ignores it), if
  the request contains something without a chat form, such as a file, if Ollama has searched the web for the answer, or
  if the server is neither Ollama nor llama-server and the request has MCP tools.
- To find out which server it is, culp asks it for `/api/version`, and Ollama also for `/api/show`.
- Servers with an `http` address. For a server with a key, set `CULP_API_KEY` for `culp why`, because the key of the
  app is not kept.

## A result for a bug report

`culp report` prints the last result of `culp why`. The names of tools and settings are in it, but no words of the
conversation. For the greeting in the [examples](../examples/README.md#a-greeting-that-becomes-a-file):

> **The model called write, but the call arrived as ordinary text**
>
> | | |
> | --- | --- |
> | Cause | Your system prompt, 4 of 10 tools and 4 parts of the tool definitions never reached the model. The conversation is too long for the context of 4,096 tokens. The server kept only the last 2,050 of about 6,500 tokens, and did not tell your app. |
> | How it is known | Seen in what the server gave to the model. What was tried is below |
> | Advice | Raise the context length in the settings of the Ollama app, or quit Ollama and start it with this environment variable. If the app sends num_ctx, raise it there, because it has priority. This uses more memory. Worked in the count below. `OLLAMA_CONTEXT_LENGTH=16384` |
> | Looked at | answer 2 of 2 |
> | Model | qwen2.5-coder:7b (Q4_K_M) |
> | Server | ollama 0.40.26 |
> | Context | 4,096 tokens |
> | Settings of the app | max_tokens 32000 |
> | culp | 0.1.0 on linux x86_64 |
>
> | Request | Wrong answers |
> | --- | --- |
> | As your app sent it | 2 of 2 |
> | The same, with other harmless words at the end each time | 5 of 5 |
> | With a context of 16384 instead of 4096 tokens | 0 of 5 |
> | As your app sent it, once more | 1 of 1 |
