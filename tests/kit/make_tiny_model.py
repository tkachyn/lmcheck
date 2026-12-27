"""Creates a one-layer model with random weights and the real Qwen2 tokenizer. It ends every reply at once; prompts,
tokens and cache are real."""
import argparse
import sys
from pathlib import Path

import numpy as np

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("checkout", type=Path, help="folder with llama.cpp")
parser.add_argument("output", help="the model file to write")
parser.add_argument("--template", type=Path, help="chat template file; default: the one of Qwen2.5")
parser.add_argument("--no-template", action="store_true")
parser.add_argument("--recurrent", action="store_true", help="a state space model, which cannot go back to any token")
options = parser.parse_args()

sys.path.insert(0, str(options.checkout / "gguf-py"))
import gguf  # noqa: E402

WIDTH = 32
rng = np.random.default_rng(0)
ones = np.ones(WIDTH, np.float32)


def random(*shape):
    return (rng.standard_normal(shape) * 0.05).astype(np.float32)


def embeddings(vocabulary, first):
    """Random rows. The first number is the same in each, except where a larger one makes a token win."""
    rows = random(vocabulary, WIDTH)
    rows[:, 0] = first
    return rows


def ending(rows):
    """Makes the end of the reply the most likely next token, whatever the prompt is."""
    rows[END, 0] = 20
    return rows


def add_transformer(w, vocabulary):
    inner = 64
    w.add_feed_forward_length(inner)
    w.add_head_count(2)
    w.add_head_count_kv(2)
    w.add_rope_dimension_count(WIDTH // 2)
    w.add_tensor("token_embd.weight", embeddings(vocabulary, first=5))
    w.add_tensor("output.weight", ending(embeddings(vocabulary, first=0)))
    w.add_tensor("output_norm.weight", ones)
    for name in ("attn_norm", "ffn_norm"):
        w.add_tensor(f"blk.0.{name}.weight", ones)
    for name in ("attn_q", "attn_k", "attn_v", "attn_output"):
        w.add_tensor(f"blk.0.{name}.weight", random(WIDTH, WIDTH))
    w.add_tensor("blk.0.ffn_gate.weight", random(inner, WIDTH))
    w.add_tensor("blk.0.ffn_up.weight", random(inner, WIDTH))
    w.add_tensor("blk.0.ffn_down.weight", random(WIDTH, inner))


def add_state_space(w, vocabulary):
    inner, state, kernel, rank = 64, 16, 4, 2
    w.add_feed_forward_length(0)
    w.add_head_count(0)
    w.add_ssm_conv_kernel(kernel)
    w.add_ssm_inner_size(inner)
    w.add_ssm_state_size(state)
    w.add_ssm_time_step_rank(rank)
    w.add_tensor("token_embd.weight", ending(embeddings(vocabulary, first=5)))
    w.add_tensor("output_norm.weight", ones)
    w.add_tensor("blk.0.attn_norm.weight", ones)
    w.add_tensor("blk.0.ssm_in.weight", random(2 * inner, WIDTH))
    w.add_tensor("blk.0.ssm_conv1d.weight", random(inner, kernel))
    w.add_tensor("blk.0.ssm_conv1d.bias", random(inner))
    w.add_tensor("blk.0.ssm_x.weight", random(rank + 2 * state, inner))
    w.add_tensor("blk.0.ssm_dt.weight", random(inner, rank))
    w.add_tensor("blk.0.ssm_dt.bias", random(inner))
    w.add_tensor("blk.0.ssm_a", -np.ones((inner, state), np.float32))
    w.add_tensor("blk.0.ssm_d", random(inner))
    w.add_tensor("blk.0.ssm_out.weight", random(WIDTH, inner))


fields = gguf.GGUFReader(str(options.checkout / "models/ggml-vocab-qwen2.gguf")).fields


def values(key):
    return [fields[key].parts[index] for index in fields[key].data]


tokens = [bytes(value) for value in values("tokenizer.ggml.tokens")]
END = tokens.index(b"<|im_end|>")
w = gguf.GGUFWriter(options.output, "mamba" if options.recurrent else "llama")
w.add_name("tiny")
w.add_context_length(131072)
w.add_embedding_length(WIDTH)
w.add_block_count(1)
w.add_layer_norm_rms_eps(1e-5)
w.add_vocab_size(len(tokens))
w.add_tokenizer_model("gpt2")
w.add_tokenizer_pre("qwen2")
w.add_token_list(tokens)
w.add_token_types([int(value[0]) for value in values("tokenizer.ggml.token_type")])
w.add_token_merges([bytes(value).decode() for value in values("tokenizer.ggml.merges")])
w.add_eos_token_id(END)
w.add_add_bos_token(False)
if not options.no_template:
    default = options.checkout / "models/templates/Qwen-Qwen2.5-7B-Instruct.jinja"
    w.add_chat_template((options.template or default).read_text(encoding="utf8"))
(add_state_space if options.recurrent else add_transformer)(w, len(tokens))
w.write_header_to_file()
w.write_kv_data_to_file()
w.write_tensors_to_file()
w.close()
