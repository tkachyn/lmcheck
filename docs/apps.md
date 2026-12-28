# Recording an app

`lmcheck record` stands between an app and its model server. The app has to talk to lmcheck instead of the server.

## Let lmcheck start the app

```sh
lmcheck record 11434 -- opencode
```

lmcheck looks where the app gets the address of the server from, and replaces it for this run. No file is changed, and an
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
OPENAI_BASE_URL=http://127.0.0.1:11434/v1 lmcheck record 11434 -- python agent.py
```

Codex has to use the provider with this address. If it is not the usual one, choose it for this run with
`-c model_provider=NAME`. lmcheck does not read the file of a `--profile`, so there the provider has to be named like
this too. A provider with a key in its `base_url` cannot be used this way.

When the app ends, lmcheck lists the answers and asks which one was wrong. The exit code is that of the app, so this can
also run in a script.

## Set the address yourself

For an app with its own settings window, or one that runs in the background, such as an editor:

```sh
lmcheck record 11434
```

Set the address that it shows, usually `http://127.0.0.1:9940/v1`, in the app, and press Ctrl-C in the terminal when the
model has done something wrong. Set the old address again afterwards.

## Without a recording

`lmcheck why request.json --server 9931` explains one chat request that you have as a file, in the form in which an app
sends it to `/v1/chat/completions`.

## What can be recorded

- Requests to `/v1/chat/completions`, to `/v1/responses` and to `/api/chat` of Ollama. Others are passed on, but not
  recorded.
- A request to `/v1/responses`, which Codex uses, is written down as the same request to `/v1/chat/completions`. Both
  servers turn it into one themselves. It is not recorded if a part of the conversation is only on the server
  (`previous_response_id`), or if it contains something without a chat form, such as a file. Tools of the server, such as
  a web search, are left out. Ollama does give some of them to the model, so there the recorded request can have fewer
  tools.
- Servers with an `http` address. For a server with a key, set `LMCHECK_API_KEY` for `lmcheck why`, because the key of the
  app is not kept.
