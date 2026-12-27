# llama-server: `/props` does not show whether the context is divided between slots

**What happens**

These two servers give the same answers to `/props`, `/slots` and `/v1/models`, apart from times and random markers:

```sh
llama-server -m model.gguf -c 8192           # 4 slots that share 8192 tokens (kv_unified)
llama-server -m model.gguf -c 32768 -np 4    # 32768 tokens, divided into 4 slots of 8192
```

Both report `total_slots` 4 and `n_ctx` 8192. Yet they need different fixes when 8192 tokens are not enough. The first
needs a larger `-c`. The second already has the memory and needs `-np 1` or `--kv-unified`. An app that wants to help its
user cannot know which.

**Expected**

`/props` has the total context and `kv_unified`. The server already writes both to its log when it starts:
`n_slots = 4, n_ctx_slot = 131072, kv_unified = 'true'`.

**Version:** b13729 (`a7309679f`), Linux x64, CPU.
