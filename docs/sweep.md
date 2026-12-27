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
| System prompt left out | 1 |
| Messages left out | 18 |
| Details of tools left out | 6 |
| Second system message refused or left out | 22 |
| Model not told that it is its turn | 1 |
| Time for all quick checks | median 16 ms, slowest 44 ms |

Generated with `cargo run --release -p lmcheck-core --example sweep`.

| Template | Findings |
| --- | --- |
| Apertus-8B-Instruct | `tool-details-not-rendered`, `second-system-message` |
| Apriel-1.6-15b-Thinker-fixed | none |
| Bielik-11B-v3.0-Instruct | `second-system-message` |
| ByteDance-Seed-OSS | `tool-details-not-rendered` |
| Cohere2MoE | `messages-not-rendered` |
| CohereForAI-c4ai-command-r-plus-tool_use | `tool-details-not-rendered` |
| CohereForAI-c4ai-command-r7b-12-2024-tool_use | `messages-not-rendered` |
| deepseek-ai-DeepSeek-R1-Distill-Llama-8B | `tools-not-rendered`, `second-system-message` |
| deepseek-ai-DeepSeek-R1-Distill-Qwen-32B | `tools-not-rendered`, `second-system-message` |
| deepseek-ai-DeepSeek-V3.1 | `tools-not-rendered` |
| deepseek-ai-DeepSeek-V3.2 | none |
| deepseek-ai-DeepSeek-V4 | none |
| deepseek-ai-DeepSeek-V4-Flash-0731 | none |
| fireworks-ai-llama-3-firefunction-v2 | `tools-not-rendered` |
| GigaChat3-10B-A1.8B | none |
| GigaChat3.1-10B-A1.8B | none |
| GLM-4.6 | none |
| GLM-4.7-Flash | none |
| google-gemma-2-2b-it | `tools-not-rendered`, `tool-history-rejected`, `second-system-message` |
| google-gemma-4-31B-it | none |
| google-translategemma-4b-it | `tools-not-rendered`, `tool-history-rejected`, `second-system-message` |
| gradium-Phonon-tts | `tools-not-rendered`, `tool-results-not-rendered`, `second-system-message` |
| hexgrad-Kokoro-82M-tts | the server does not load this template |
| HuggingFaceTB-SmolLM3-3B | `tools-not-rendered`, `second-system-message` |
| ibm-granite-granite-3.3-2B-Instruct | `messages-not-rendered` |
| ibm-granite-granite-4.0 | none |
| ibm-granite-granite-4.1 | none |
| IFM-K2-Horizon | none |
| inclusionai-ling-3.0-flash | none |
| Kimi-K2-Instruct | none |
| Kimi-K2-Thinking | none |
| Kimi-K3 | none |
| KRAFTON-Raon-1-mini-preview | none |
| LFM2-8B-A1B | `messages-not-rendered` |
| LFM2.5-8B-A1B | none |
| LFM2.5-Instruct | `messages-not-rendered` |
| LFM2.5-VL | none |
| LFM3 | none |
| llama-cpp-deepseek-r1 | `messages-not-rendered`, `second-system-message` |
| llama-cpp-rwkv-world | `tools-not-rendered`, `tool-results-not-rendered`, `second-system-message` |
| llm-jp-llm-jp-4.1-8b-thinking | `messages-not-rendered`, `tool-details-not-rendered`, `second-system-message` |
| meetkai-functionary-medium-v3.1 | none |
| meetkai-functionary-medium-v3.2 | none |
| meta-llama-Llama-3.1-8B-Instruct | `messages-not-rendered` |
| meta-llama-Llama-3.2-3B-Instruct | `messages-not-rendered` |
| meta-llama-Llama-3.3-70B-Instruct | `messages-not-rendered` |
| microsoft-Phi-3.5-mini-instruct | `tools-not-rendered`, `tool-results-not-rendered` |
| MiMo-VL | none |
| MiniMax-M1 | `messages-not-rendered`, `second-system-message` |
| MiniMax-M2 | `second-system-message` |
| MiniMax-M3 | `second-system-message` |
| MiniMaxAI-MiniMax-Music3-tts | the server does not load this template |
| Mistral-Small-3.2-24B-Instruct-2506 | `messages-not-rendered`, `second-system-message` |
| mistralai-Ministral-3-14B-Reasoning-2512 | `second-system-message` |
| mistralai-Mistral-Nemo-Instruct-2407 | `system-prompt-not-rendered`, `messages-not-rendered` |
| mistralai-NemoChonk | none |
| moonshotai-Kimi-K2 | none |
| muse-glimmer | `messages-not-rendered` |
| muse-glimmer-1.5 | none |
| muse-spark | none |
| n4ze3m-tiny-voca-tts | the server does not load this template |
| NousResearch-Hermes-2-Pro-Llama-3-8B-tool_use | `messages-not-rendered` |
| NousResearch-Hermes-3-Llama-3.1-8B-tool_use | `messages-not-rendered` |
| NVIDIA-Nemotron-3-Nano-30B-A3B-BF16 | none |
| NVIDIA-Nemotron-Nano-v2 | `second-system-message` |
| openai-gpt-oss-120b | `messages-not-rendered`, `tool-details-not-rendered`, `second-system-message` |
| openbmb-MiniCPM5-1B | none |
| OVHaiLLM-Olala-v1.0-mini | `second-system-message` |
| poolside-Laguna-S-2.1 | none |
| poolside-Laguna-XS-2.1 | none |
| poolside-Laguna-XS.2 | none |
| Qwen-Qwen2.5-7B-Instruct | none |
| Qwen-Qwen3-0.6B | none |
| Qwen-QwQ-32B | none |
| Qwen3-ASR | `tools-not-rendered` |
| Qwen3-Coder | none |
| Qwen3.5-4B | `second-system-message` |
| Qwen4-35B-A3B | none |
| Reka-Edge | `second-system-message` |
| Spark2.5 | none |
| StepFun3.5-Flash | none |
| swiss-ai-Apertus-v1.5 | `tool-details-not-rendered`, `second-system-message` |
| tencent-Hy3 | none |
| thinkingmachines-Inkling | none |
| thinkingmachines-Inkling-2-Small | `no-generation-prompt` |
| unsloth-Apriel-1.5 | none |
| unsloth-mistral-Devstral-Small-2507 | none |
| upstage-Solar-Open-100B | `messages-not-rendered` |
| Zyphra-ZONOS3-Mini-tts | the server does not load this template |
