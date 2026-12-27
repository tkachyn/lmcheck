# lmcheck

Says what is broken or slow in a local AI model setup, why, and how to fix it. Works with llama-server (llama.cpp) and
Ollama.

This package runs the lmcheck program and returns its report. The program itself comes with an optional dependency for
your platform, and no install script runs.

The package is not published yet. Until then, build the program and pass its path as `binaryPath`; the
[project](https://github.com/tkachyn/lmcheck) says how.

```js
import { check } from "lmcheck";

const report = await check({ url: "http://127.0.0.1:8080" });
for (const { title, detail, fix } of report.findings) {
  console.log(title, detail, fix.summary, fix.command);
}
```

## Options

| Option | Meaning |
| --- | --- |
| `url` | Address of the server. Required |
| `engine` | `auto` (default), `llama-server` or `ollama` |
| `model` | Model to check. Ollama needs it |
| `deep` | Also run checks that generate text |
| `minContext` | Tokens that every conversation of your app needs. Without it, a context that is too small is not reported |
| `tools` | The tool definitions that your app sends |
| `apiKey` | Key for the server |
| `timeoutMs` | Limit for each request that does not use the model, 5000 by default |
| `totalTimeoutMs` | Limit for the whole call, 35000 by default |
| `signal` | An `AbortSignal` that ends the check |
| `binaryPath` | Another lmcheck program to run |

## Results and errors

- A server that cannot be reached or recognised is a result: `report.error` then has a `code` and a `message`.
- The promise is rejected with an `LmcheckError` if the program could not run. Its `code` is `not-installed`,
  `bad-options`, `timeout` or `failed`.
- `report.context` says how many tokens each conversation gets, or is `null` if the server does not tell.
- If `signal` ends the call, the promise is rejected with the reason of the signal.

The types describe every field of the report. Findings have a `level`: `proven` and `likely` are faults, `different` can
be deliberate. Ignore values you do not know, because new checks are added over time.

## Platforms

Windows x64, macOS arm64 and x64, Linux arm64 and x64. Needs Node.js 20 or later.
