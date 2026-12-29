# Examples to try

Nothing that the model answers is carried out. culp only looks at what it wants to call.

## A greeting that becomes a file

`greeting.jsonl` is a recording of OpenCode 1.19.6 with qwen2.5-coder 7B on Ollama 0.40.26, both with their normal
settings. The message was "hi".

With [Ollama](https://ollama.com) running and 6 GB for the model:

```sh
ollama pull qwen2.5-coder:7b
culp why examples/greeting.jsonl
```

It takes about 10 minutes on 4 processor cores without a graphics card, and less with one.

## A config file that is overwritten

`overwritten-config.jsonl` is a recording of OpenCode 1.19.6 with Qwen2.5 3B on Ollama 0.40.26, both with their normal
settings. The question was "Which port does the shop use? It is in config.json." The model read the file and then
replaced it.

The reason is the same, but here it costs a file. With 2 GB for the model:

```sh
ollama pull qwen2.5:3b
culp why 3 examples/overwritten-config.jsonl --wrong write
```

It takes about 5 minutes on 4 processor cores without a graphics card, and less with one.

Ollama gives models a longer context if the graphics card has 24 GB or more, and then neither mistake comes up. Start
it with `OLLAMA_CONTEXT_LENGTH=4096` to see it.

Both recordings contain the system prompt and the tools of [OpenCode](https://github.com/anomalyco/opencode), which is
under the MIT license.

## A question that becomes a web search

`capital.json` is one chat request, made for this page: "What is the capital of France?" with two tools, one for the
weather and one for web search. Llama 3.1 8B calls a tool for it, as
[others have reported](https://github.com/ollama/ollama/issues/6127).

With Ollama running and 6 GB for the model:

```sh
ollama pull llama3.1:8b
culp why examples/capital.json --server 11434 --expected Paris
```

It takes about 9 minutes on 4 processor cores without a graphics card, and less with one. culp then prints the command
that creates a corrected model next to the original one. With the same two tools, both models were then asked these
questions, five times each with different random numbers:

| Question | Right | Original | Corrected |
| --- | --- | --- | --- |
| What is the capital of France? | in words | 1 of 5 | 5 of 5 |
| Write a haiku about rain. | in words | 3 of 5 | 5 of 5 |
| Thanks, that is all! | in words | 3 of 5 | 5 of 5 |
| What is the weather in Paris right now? | a call | 5 of 5 | 5 of 5 |
| Search the web for the newest Rust release. | a call | 5 of 5 | 5 of 5 |

These are five questions and no benchmark. `ollama rm llama3.1:8b-fixed` removes it.

## A ZIP code that becomes 0

`zip-code.json` is one chat request, made for this page: the assistant of a book shop with four tools. One of them declares
`zip_code` as an integer.

With `llama-server` from [llama.cpp](https://github.com/ggml-org/llama.cpp) and 2 GB for the model:

```sh
llama-server -hf Qwen/Qwen2.5-3B-Instruct-GGUF:Q4_K_M --jinja -c 8192 --port 9931
culp why examples/zip-code.json --server 9931 --expected 02139
```

To test an idea of your own, write it as a change to the request:

```sh
culp show 1 --session examples/zip-code.json          # the parts of the request
echo '{"in": "t4", "set": "/function/parameters/properties/zip_code/type", "to": "string"}' > edit.json
culp try 1 edit.json --session examples/zip-code.json --server 9931 --expected 02139
```
