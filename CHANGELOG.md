# Changelog

## Unreleased

- Ten checks for llama-server: tool support, tool history, generation prompt, context size, prompt stability and prompt reuse.
- Ollama support, with two more checks: CPU offload and model reloads.
- Command line with text and JSON output, documented exit codes and a versioned JSON schema.
- Two checks that let the model answer: tool calls that arrive as text, and marks of the chat template in answers.
- The context that each conversation gets is part of every report.
- npm package with a `check()` function, TypeScript types and one package per platform for the program.
- Plugin for OpenCode that warns when the selected local model is set up wrong.
- Test kit that runs a real llama-server with a tiny random model, and a sweep of every llama.cpp chat template.
