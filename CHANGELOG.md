# Changelog

## Unreleased

- Ten checks for llama-server: tool support, tool history, generation prompt, context size, prompt stability and prompt reuse.
- Ollama support, with three more checks: CPU offload, model reloads and conversations that are cut short.
- Command line with text and JSON output, documented exit codes and a versioned JSON schema.
- npm package with a `check()` function, TypeScript types and one package per platform for the program.
- Plugin for OpenCode that warns when the selected local model is set up wrong.
- Test kit that runs a real llama-server with a tiny random model, and a sweep of every llama.cpp chat template.
