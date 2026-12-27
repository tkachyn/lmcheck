# A session to try

`overwritten-config.jsonl` is a recording of OpenCode 1.19.6 with Qwen2.5 3B on Ollama 0.40.26, both with their normal
settings. The question was "Which port does the shop use? It is in config.json." The model read the file and then
replaced it.

With [Ollama](https://ollama.com) running and 2 GB for the model:

```sh
ollama pull qwen2.5:3b
lmcheck why 3 examples/overwritten-config.jsonl --wrong write
```

Nothing that the model answers is carried out: lmcheck only counts how often it wants to call `write`. It takes about 3
minutes on 4 processor cores without a graphics card, and less with one.

Ollama gives models a longer context if the graphics card has 24 GB or more, and then the mistake does not come up. Start
it with `OLLAMA_CONTEXT_LENGTH=4096` to see it.

The recording contains the system prompt and the tools of [OpenCode](https://github.com/anomalyco/opencode), which is
under the MIT license.
