# Template sweep

The quick checks on every chat template in the llama.cpp repository, each loaded into a live llama-server with a tiny
random model. A finding describes the template, not the model: many models were never built for tools.

| | |
| --- | --- |
| llama.cpp commit | `a7309679fed956cbe27856a5e013835b8c658db5` |
| Templates | 89, of which 85 loaded |
| Tools left out of the prompt | 11 |
| Tools refused | 0 |
| Finished tool call refused | 2 |
| Tool result left out of the prompt | 3 |
| Model not told that it is its turn | 1 |
| Time for all quick checks | median 6 ms, slowest 23 ms |

Generated with `cargo run --release -p lmcheck-core --example sweep > docs/sweep.md`.

| Template | Findings | Time |
| --- | --- | --- |
| Apertus-8B-Instruct | none | 6 ms |
| Apriel-1.6-15b-Thinker-fixed | none | 5 ms |
| Bielik-11B-v3.0-Instruct | none | 5 ms |
| ByteDance-Seed-OSS | none | 9 ms |
| Cohere2MoE | none | 7 ms |
| CohereForAI-c4ai-command-r-plus-tool_use | none | 6 ms |
| CohereForAI-c4ai-command-r7b-12-2024-tool_use | none | 8 ms |
| deepseek-ai-DeepSeek-R1-Distill-Llama-8B | `tools-not-rendered` | 4 ms |
| deepseek-ai-DeepSeek-R1-Distill-Qwen-32B | `tools-not-rendered` | 5 ms |
| deepseek-ai-DeepSeek-V3.1 | `tools-not-rendered` | 5 ms |
| deepseek-ai-DeepSeek-V3.2 | none | 7 ms |
| deepseek-ai-DeepSeek-V4 | none | 7 ms |
| deepseek-ai-DeepSeek-V4-Flash-0731 | none | 8 ms |
| fireworks-ai-llama-3-firefunction-v2 | `tools-not-rendered` | 6 ms |
| GigaChat3-10B-A1.8B | none | 8 ms |
| GigaChat3.1-10B-A1.8B | none | 7 ms |
| GLM-4.6 | none | 6 ms |
| GLM-4.7-Flash | none | 5 ms |
| google-gemma-2-2b-it | `tools-not-rendered`, `tool-history-rejected` | 4 ms |
| google-gemma-4-31B-it | none | 7 ms |
| google-translategemma-4b-it | `tools-not-rendered`, `tool-history-rejected` | 7 ms |
| gradium-Phonon-tts | `tools-not-rendered`, `tool-results-not-rendered` | 5 ms |
| hexgrad-Kokoro-82M-tts | the server does not load this template |  |
| HuggingFaceTB-SmolLM3-3B | `tools-not-rendered` | 6 ms |
| ibm-granite-granite-3.3-2B-Instruct | none | 5 ms |
| ibm-granite-granite-4.0 | none | 6 ms |
| ibm-granite-granite-4.1 | none | 6 ms |
| IFM-K2-Horizon | none | 8 ms |
| inclusionai-ling-3.0-flash | none | 23 ms |
| Kimi-K2-Instruct | none | 6 ms |
| Kimi-K2-Thinking | none | 6 ms |
| Kimi-K3 | none | 10 ms |
| KRAFTON-Raon-1-mini-preview | none | 7 ms |
| LFM2-8B-A1B | none | 5 ms |
| LFM2.5-8B-A1B | none | 7 ms |
| LFM2.5-Instruct | none | 6 ms |
| LFM2.5-VL | none | 6 ms |
| LFM3 | none | 6 ms |
| llama-cpp-deepseek-r1 | none | 5 ms |
| llama-cpp-rwkv-world | `tools-not-rendered`, `tool-results-not-rendered` | 7 ms |
| llm-jp-llm-jp-4.1-8b-thinking | none | 6 ms |
| meetkai-functionary-medium-v3.1 | none | 6 ms |
| meetkai-functionary-medium-v3.2 | none | 6 ms |
| meta-llama-Llama-3.1-8B-Instruct | none | 5 ms |
| meta-llama-Llama-3.2-3B-Instruct | none | 5 ms |
| meta-llama-Llama-3.3-70B-Instruct | none | 6 ms |
| microsoft-Phi-3.5-mini-instruct | `tools-not-rendered`, `tool-results-not-rendered` | 7 ms |
| MiMo-VL | none | 5 ms |
| MiniMax-M1 | none | 6 ms |
| MiniMax-M2 | none | 6 ms |
| MiniMax-M3 | none | 8 ms |
| MiniMaxAI-MiniMax-Music3-tts | the server does not load this template |  |
| Mistral-Small-3.2-24B-Instruct-2506 | none | 6 ms |
| mistralai-Ministral-3-14B-Reasoning-2512 | none | 6 ms |
| mistralai-Mistral-Nemo-Instruct-2407 | none | 7 ms |
| mistralai-NemoChonk | none | 6 ms |
| moonshotai-Kimi-K2 | none | 6 ms |
| muse-glimmer | none | 6 ms |
| muse-glimmer-1.5 | none | 6 ms |
| muse-spark | none | 6 ms |
| n4ze3m-tiny-voca-tts | the server does not load this template |  |
| NousResearch-Hermes-2-Pro-Llama-3-8B-tool_use | none | 6 ms |
| NousResearch-Hermes-3-Llama-3.1-8B-tool_use | none | 6 ms |
| NVIDIA-Nemotron-3-Nano-30B-A3B-BF16 | none | 7 ms |
| NVIDIA-Nemotron-Nano-v2 | none | 7 ms |
| openai-gpt-oss-120b | none | 11 ms |
| openbmb-MiniCPM5-1B | none | 6 ms |
| OVHaiLLM-Olala-v1.0-mini | none | 7 ms |
| poolside-Laguna-S-2.1 | none | 5 ms |
| poolside-Laguna-XS-2.1 | none | 12 ms |
| poolside-Laguna-XS.2 | none | 11 ms |
| Qwen-Qwen2.5-7B-Instruct | none | 4 ms |
| Qwen-Qwen3-0.6B | none | 6 ms |
| Qwen-QwQ-32B | none | 6 ms |
| Qwen3-ASR | `tools-not-rendered` | 5 ms |
| Qwen3-Coder | none | 14 ms |
| Qwen3.5-4B | none | 6 ms |
| Qwen4-35B-A3B | none | 8 ms |
| Reka-Edge | none | 8 ms |
| Spark2.5 | none | 5 ms |
| StepFun3.5-Flash | none | 6 ms |
| swiss-ai-Apertus-v1.5 | none | 7 ms |
| tencent-Hy3 | none | 9 ms |
| thinkingmachines-Inkling | none | 7 ms |
| thinkingmachines-Inkling-2-Small | `no-generation-prompt` | 8 ms |
| unsloth-Apriel-1.5 | none | 5 ms |
| unsloth-mistral-Devstral-Small-2507 | none | 7 ms |
| upstage-Solar-Open-100B | none | 8 ms |
| Zyphra-ZONOS3-Mini-tts | the server does not load this template |  |
