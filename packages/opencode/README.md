# lmcheck for OpenCode

Warns in OpenCode when the local model server you use is set up wrong, for example when the model never sees your
tools. Works with llama-server (llama.cpp) and Ollama, and uses [lmcheck](https://github.com/tkachyn/lmcheck) for the
checks.

## Install

The plugin is not published yet; this is how it will be installed.

Add the plugin to `cli.json` in the folder of your OpenCode configuration, for example `~/.config/opencode/cli.json`:

```json
{
  "plugins": ["@lmcheck/opencode"]
}
```

It needs OpenCode 2. The older plugin system of OpenCode 1 is not supported.

## What it does

- It checks llama-server when you select a model from a local address, and any server after the model's first reply. The
  check runs in the background, takes a few milliseconds and does not generate text.
- If something is wrong, you see one warning with the most important fault and its fix. The same warning is not
  repeated until the model, the fault or the version of the server changes.
- It also warns when the server offers less context than `limit.context` of the model in OpenCode, or less than 8192
  tokens if that is not set. OpenCode sends about 6000 tokens with the first message alone.
- It shows nothing if all is well, if the server cannot be reached or is of another kind, or if OpenCode itself runs on
  another computer.

A local address is `localhost`, a name that ends in `.local`, or an IP address of this computer or a private network.
Nothing is sent anywhere else. If the provider has an `apiKey`, it is sent to that same server.

To see all findings, run this with the address of the server and the name of the model:

```sh
npx lmcheck --url http://127.0.0.1:8080 --model <name> --min-context 8192
```

## Options

`binaryPath` runs another lmcheck program instead of the one that comes with the plugin:

```json
{
  "plugins": [{ "package": "@lmcheck/opencode", "options": { "binaryPath": "/usr/local/bin/lmcheck" } }]
}
```
