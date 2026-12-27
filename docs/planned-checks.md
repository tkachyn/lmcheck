# Planned checks

Designs for the next checks. None of them is built yet, because each needs a real model or real hardware to show that it
has no false alarms. The tiny model of the test kit writes nonsense, so it cannot show how a model behaves.

## `tool-call-as-text` (deep)

**Fault.** The model answers with a tool call, but the server returns it as ordinary text. The app shows raw JSON and
runs nothing.

**How to detect.** Offer one tool and ask a question that only this tool can answer, with temperature 0. Fault if the
reply has no `tool_calls`, and its text contains the name of the tool together with an opening mark of a known format
(`<tool_call>`, `[TOOL_CALLS]`, `<|python_tag|>`, `<function=`) or a JSON object with that name.

**Level.** `proven` if the mark is there, `likely` for bare JSON. If the model answers in prose, the check passes: that
is a weak model, not a broken setup.

**Risk.** A model that explains the call in prose. Requiring the mark or an object that can be parsed avoids this.

**Needs.** Five small models with different formats, each with a correct and a wrong template. Depends on
`tools-not-rendered`.

## `never-stops` (deep)

**Fault.** The model does not end its turn. It writes the end marker as text, or continues with the user's next message.

**How to detect.** Ask for one word, with a limit of 200 tokens. Fault if the reply ends because of the limit and
contains an end marker or the opening of a user message, both taken from the rendered prompt.

**Level.** `proven` if a marker is in the text. A long reply without one is not reported, because some models talk a
lot, and reasoning models use the limit for thinking.

**Needs.** A model file with a wrong end token, and three reasoning models that must pass.

## `tokenizer-mismatch` (quick)

**Fault.** The markers in the template are not single tokens in the model, so the model reads them as plain letters. This
happens when a template of another model is used, or when a model file was converted wrongly.

**How to detect.** Take the texts around the messages from two rendered prompts, find the markers in angle or square
brackets, and send each to `/tokenize` with `parse_special`. Fault if a marker that opens or closes a turn becomes
several tokens. Ollama has no such request, so the check is skipped there.

**Level.** `likely`. Some models were trained with markers in plain text, for example `[INST]` in Llama 2 and
`### Instruction:` in Alpaca.

**Needs.** The sweep with matching tokenizers instead of the one tokenizer of the kit, to find the models that use plain
text on purpose.

## `gpu-memory-spill` (quick, Windows)

**Fault.** The model does not fit in graphics memory, and Windows moves part of it to ordinary memory. Everything still
works, but many times slower, and the server reports that all layers are on the GPU.

**How to detect.** Read the Windows performance counters `GPU Process Memory`, `Dedicated Usage` and `Shared Usage`, for
the process that listens on the server's port. Fault if the shared part is a large share of the total while the
dedicated memory of the card is nearly full.

**Level.** `likely` until the limit is measured. A small shared part is normal, because it holds buffers for transfers.

**Limits.** Works only for a server on the same computer. It would be the first check that looks at the computer and not
only at the server, so it belongs behind an `Engine` method that returns nothing when the server is elsewhere.

**Needs.** A Windows computer with an 8 GB card, one model that fits and one that does not.

## `gpu-throttled` (deep)

**Fault.** The card runs slower than it could because it is too hot or reaches its power limit.

**How to detect.** While the model writes about 200 tokens, read the reasons for lower clocks from
`nvidia-smi --query-gpu=clocks_event_reasons.active,temperature.gpu,power.draw,power.limit --format=csv`. Fault if a heat
reason is active in most of the samples.

**Level.** `proven` for heat. The power limit is only `different`: most cards reach it under full load, and that is how
they are meant to run.

**Limits.** NVIDIA only at first, and only on the same computer.

**Needs.** A card that can be made to slow down safely, for example with a lowered power limit.

## Order

1. `tool-call-as-text` and `never-stops`: common, visible to users, and testable with small models on any computer.
2. `gpu-memory-spill`: the most expensive fault on Windows, and nothing reports it today.
3. `tokenizer-mismatch`: rare, and needs the most work against false alarms.
4. `gpu-throttled`: easy to build, but it usually has a cause outside the model setup.
