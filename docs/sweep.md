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
| Time for all quick checks | median 6 ms, slowest 18 ms |

Generated with `cargo run --release -p lmcheck-core --example sweep`.

| Template | Findings |
| --- | --- |
| Apertus-8B-Instruct | none |
| Apriel-1.6-15b-Thinker-fixed | none |
| Bielik-11B-v3.0-Instruct | none |
| ByteDance-Seed-OSS | none |
| Cohere2MoE | none |
| CohereForAI-c4ai-command-r-plus-tool_use | none |
| CohereForAI-c4ai-command-r7b-12-2024-tool_use | none |
| deepseek-ai-DeepSeek-R1-Distill-Llama-8B | `tools-not-rendered` |
| deepseek-ai-DeepSeek-R1-Distill-Qwen-32B | `tools-not-rendered` |
| deepseek-ai-DeepSeek-V3.1 | `tools-not-rendered` |
| deepseek-ai-DeepSeek-V3.2 | none |
| deepseek-ai-DeepSeek-V4 | none |
| deepseek-ai-DeepSeek-V4-Flash-0731 | none |
| fireworks-ai-llama-3-firefunction-v2 | `tools-not-rendered` |
| GigaChat3-10B-A1.8B | none |
| GigaChat3.1-10B-A1.8B | none |
| GLM-4.6 | none |
| GLM-4.7-Flash | none |
| google-gemma-2-2b-it | `tools-not-rendered`, `tool-history-rejected` |
| google-gemma-4-31B-it | none |
| google-translategemma-4b-it | `tools-not-rendered`, `tool-history-rejected` |
| gradium-Phonon-tts | `tools-not-rendered`, `tool-results-not-rendered` |
| hexgrad-Kokoro-82M-tts | the server does not load this template |
| HuggingFaceTB-SmolLM3-3B | `tools-not-rendered` |
| ibm-granite-granite-3.3-2B-Instruct | none |
| ibm-granite-granite-4.0 | none |
| ibm-granite-granite-4.1 | none |
| IFM-K2-Horizon | none |
| inclusionai-ling-3.0-flash | none |
| Kimi-K2-Instruct | none |
| Kimi-K2-Thinking | none |
| Kimi-K3 | none |
| KRAFTON-Raon-1-mini-preview | none |
| LFM2-8B-A1B | none |
| LFM2.5-8B-A1B | none |
| LFM2.5-Instruct | none |
| LFM2.5-VL | none |
| LFM3 | none |
| llama-cpp-deepseek-r1 | none |
| llama-cpp-rwkv-world | `tools-not-rendered`, `tool-results-not-rendered` |
| llm-jp-llm-jp-4.1-8b-thinking | none |
| meetkai-functionary-medium-v3.1 | none |
| meetkai-functionary-medium-v3.2 | none |
| meta-llama-Llama-3.1-8B-Instruct | none |
| meta-llama-Llama-3.2-3B-Instruct | none |
| meta-llama-Llama-3.3-70B-Instruct | none |
| microsoft-Phi-3.5-mini-instruct | `tools-not-rendered`, `tool-results-not-rendered` |
| MiMo-VL | none |
| MiniMax-M1 | none |
| MiniMax-M2 | none |
| MiniMax-M3 | none |
| MiniMaxAI-MiniMax-Music3-tts | the server does not load this template |
| Mistral-Small-3.2-24B-Instruct-2506 | none |
| mistralai-Ministral-3-14B-Reasoning-2512 | none |
| mistralai-Mistral-Nemo-Instruct-2407 | none |
| mistralai-NemoChonk | none |
| moonshotai-Kimi-K2 | none |
| muse-glimmer | none |
| muse-glimmer-1.5 | none |
| muse-spark | none |
| n4ze3m-tiny-voca-tts | the server does not load this template |
| NousResearch-Hermes-2-Pro-Llama-3-8B-tool_use | none |
| NousResearch-Hermes-3-Llama-3.1-8B-tool_use | none |
| NVIDIA-Nemotron-3-Nano-30B-A3B-BF16 | none |
| NVIDIA-Nemotron-Nano-v2 | none |
| openai-gpt-oss-120b | none |
| openbmb-MiniCPM5-1B | none |
| OVHaiLLM-Olala-v1.0-mini | none |
| poolside-Laguna-S-2.1 | none |
| poolside-Laguna-XS-2.1 | none |
| poolside-Laguna-XS.2 | none |
| Qwen-Qwen2.5-7B-Instruct | none |
| Qwen-Qwen3-0.6B | none |
| Qwen-QwQ-32B | none |
| Qwen3-ASR | `tools-not-rendered` |
| Qwen3-Coder | none |
| Qwen3.5-4B | none |
| Qwen4-35B-A3B | none |
| Reka-Edge | none |
| Spark2.5 | none |
| StepFun3.5-Flash | none |
| swiss-ai-Apertus-v1.5 | none |
| tencent-Hy3 | none |
| thinkingmachines-Inkling | none |
| thinkingmachines-Inkling-2-Small | `no-generation-prompt` |
| unsloth-Apriel-1.5 | none |
| unsloth-mistral-Devstral-Small-2507 | none |
| upstage-Solar-Open-100B | none |
| Zyphra-ZONOS3-Mini-tts | the server does not load this template |
