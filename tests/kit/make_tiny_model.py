"""usage: make_tiny_model.py <llama.cpp checkout> <out.gguf> [chat template file, or "none"]
Random-weight 1-layer model with the real Qwen2 tokenizer. Output is nonsense; prompts, tokens and cache are real."""
import sys
from pathlib import Path
import numpy as np
root, out = Path(sys.argv[1]), sys.argv[2]
sys.path.insert(0, str(root / "gguf-py"))
import gguf

f = gguf.GGUFReader(str(root / "models/ggml-vocab-qwen2.gguf")).fields
raw = lambda k: [bytes(f[k].parts[i]) for i in f[k].data]
tokens = raw("tokenizer.ggml.tokens")
types = [int(f["tokenizer.ggml.token_type"].parts[i][0]) for i in f["tokenizer.ggml.token_type"].data]
merges = [m.decode() for m in raw("tokenizer.ggml.merges")]
D, FF, V = 32, 64, len(tokens)

w = gguf.GGUFWriter(out, "llama")
w.add_name("tiny"); w.add_context_length(131072); w.add_embedding_length(D); w.add_block_count(1)
w.add_feed_forward_length(FF); w.add_head_count(2); w.add_head_count_kv(2)
w.add_layer_norm_rms_eps(1e-5); w.add_rope_dimension_count(D // 2); w.add_vocab_size(V)
w.add_tokenizer_model("gpt2"); w.add_tokenizer_pre("qwen2")
w.add_token_list(tokens); w.add_token_types(types); w.add_token_merges(merges)
w.add_eos_token_id(tokens.index(b"<|im_end|>")); w.add_add_bos_token(False)
template = sys.argv[3] if len(sys.argv) > 3 else root / "models/templates/Qwen-Qwen2.5-7B-Instruct.jinja"
if template != "none":
    w.add_chat_template(Path(template).read_text(encoding="utf8"))

rng = np.random.default_rng(0)
rnd = lambda *s: (rng.standard_normal(s) * 0.05).astype(np.float32)
ones = np.ones(D, np.float32)
w.add_tensor("token_embd.weight", rnd(V, D)); w.add_tensor("output.weight", rnd(V, D)); w.add_tensor("output_norm.weight", ones)
for n in ("attn_norm", "ffn_norm"): w.add_tensor(f"blk.0.{n}.weight", ones)
for n in ("attn_q", "attn_k", "attn_v", "attn_output"): w.add_tensor(f"blk.0.{n}.weight", rnd(D, D))
w.add_tensor("blk.0.ffn_gate.weight", rnd(FF, D)); w.add_tensor("blk.0.ffn_up.weight", rnd(FF, D)); w.add_tensor("blk.0.ffn_down.weight", rnd(D, FF))
w.write_header_to_file(); w.write_kv_data_to_file(); w.write_tensors_to_file(); w.close()
