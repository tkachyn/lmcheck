#!/usr/bin/env bash
# Downloads a pinned Ollama for Linux x64, without its GPU libraries, and creates the test models for it in .kit/ollama/.
# Needs curl, tar, zstd, sha256sum and a kit made by setup.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."

read -r version checksum < tests/kit/ollama-version.txt
source tests/kit/python.sh
mkdir -p .kit/ollama

if [ ! -x .kit/ollama/dist/bin/ollama ]; then
  archive=.kit/ollama/ollama.tar.zst
  curl -fsSL -o "$archive" "https://ollama.com/download/ollama-linux-amd64.tar.zst?version=$version"
  echo "$checksum  $archive" | sha256sum --check --quiet
  mkdir -p .kit/ollama/unpacked
  tar --zstd -xf "$archive" -C .kit/ollama/unpacked --exclude='*cuda*' --exclude='*rocm*' --exclude='*vulkan*' --exclude='*mlx*'
  rm "$archive"
  mv .kit/ollama/unpacked .kit/ollama/dist
fi

for template in healthy clock; do
  "$python" tests/kit/make_tiny_model.py .kit/llama.cpp ".kit/ollama/$template.gguf" \
    --template "tests/kit/templates/$template.jinja"
done
"$python" tests/kit/make_tiny_model.py .kit/llama.cpp .kit/ollama/bare.gguf --no-template
echo "Ollama kit ready"
