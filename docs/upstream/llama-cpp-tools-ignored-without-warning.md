# llama-server: no warning when the chat template ignores `tools`

**What happens**

If a request has `tools` and the chat template does not use them, llama-server answers with 200, and the prompt does not
contain the tools. In most cases nothing is written to the log either, so an app and its user cannot tell why the model
never calls a tool.

`common/chat.cpp` has a warning for this, but only for templates that support tool calls and not tools:

```cpp
if (caps.supports_tool_calls && !caps.supports_tools) {
    LOG_WRN("Template supports tool calls but does not natively describe tools. ...");
```

Templates that support neither are not covered. Of the templates in `models/templates` that load in llama-server, 11 leave
the tools out. The warning appears for 3 of them and is missing for the other 8:

- deepseek-ai-DeepSeek-R1-Distill-Llama-8B
- google-gemma-2-2b-it
- google-translategemma-4b-it
- gradium-Phonon-tts
- HuggingFaceTB-SmolLM3-3B
- llama-cpp-rwkv-world
- microsoft-Phi-3.5-mini-instruct
- Qwen3-ASR

**Steps**

```sh
llama-server -m model.gguf --port 8080 --jinja \
  --chat-template-file models/templates/google-gemma-2-2b-it.jinja

curl http://127.0.0.1:8080/apply-template -d '{
  "messages": [{"role": "user", "content": "hi"}],
  "tools": [{"type": "function", "function": {"name": "get_weather", "description": "d",
             "parameters": {"type": "object", "properties": {}}}}]
}'
```

The prompt in the reply is `<start_of_turn>user\nhi<end_of_turn>\n<start_of_turn>model\n`, after the start token.
`get_weather` is missing. The same request to `/v1/chat/completions` gives 200 and no line in the log.

**Expected**

A warning whenever tools are sent and `caps.supports_tools` is false. It would also help apps if the reply said so, for
example with a field next to `timings`. `/props` already has `chat_template_caps.supports_tools`, which is false here.

**Version:** b13729 (`a7309679f`), Linux x64, CPU.
