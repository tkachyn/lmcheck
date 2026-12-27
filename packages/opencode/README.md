# lmcheck for OpenCode

Warns in OpenCode when the local model server you use is set up wrong, for example when the model never sees your
tools. Works with llama-server (llama.cpp) and Ollama, and uses [lmcheck](https://github.com/tkachyn/lmcheck) for the
checks.

## Install

Add the plugin to `cli.json` in the folder of your OpenCode configuration, for example `~/.config/opencode/cli.json`:

```json
{
  "plugins": ["@lmcheck/opencode"]
}
```

It needs OpenCode 2. The older plugin system of OpenCode 1 is not supported.

## What it does

- It checks the server when you select a model from a local address, and once more after the model's first reply. The
  check runs in the background and takes a few milliseconds. It never generates text or loads a model.
- If something is wrong, you see one warning with the most important fault and its fix. The same warning is not
  repeated until the model, the fault or the version of the server changes.
- It also warns when the server offers less context than `limit.context` of the model in OpenCode, or less than 8192
  tokens if that is not set. OpenCode sends about 6000 tokens with the first message alone.
- It shows nothing if all is well, if the server cannot be reached or is of another kind, or if OpenCode itself runs on
  another computer.

A local address is `localhost`, a name that ends in `.local`, or an IP address of this computer or a private network.
Nothing is sent anywhere else. If the provider has an `apiKey`, it is sent to that same server.

To see all findings, run `npx lmcheck --url <address of the server>`.

## Options

`binaryPath` runs another lmcheck program instead of the one that comes with the plugin:

```json
{
  "plugins": [{ "package": "@lmcheck/opencode", "options": { "binaryPath": "/usr/local/bin/lmcheck" } }]
}
```
