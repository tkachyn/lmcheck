# Planned checks

Designs for the next checks. None of them is built yet: each needs a real model or real hardware to show that it
has no false alarms.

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

1. `gpu-memory-spill`: the most expensive fault on Windows, and nothing reports it today.
2. `tokenizer-mismatch`: rare, and needs the most work against false alarms.
3. `gpu-throttled`: easy to build, but it usually has a cause outside the model setup.

## Tried and left out

**A reply that never stops, judged by its length.** With a wrong template or `--ignore-eos`, small models used all of the
200 tokens allowed for "Reply with one word: yes." So did a healthy reasoning model, Qwen3.5 0.8B, which was still
thinking. Length alone cannot tell them apart. `template-marks-in-reply` looks for the end marks of the template in the
answer instead. No healthy model wrote one, but `--ignore-eos` and some wrong templates stay undetected.

**Replies that do not fit the tool format.** With the template of Llama 3.1, llama-server answered every question with a
tool to Granite 4.0 350M with "The model produced output that does not match the expected peg-native format". This is a
visible error, and `template-marks-in-reply` already finds that setup, so it is not reported separately.
