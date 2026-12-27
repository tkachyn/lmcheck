#!/usr/bin/env bash
# Builds llama-server at a pinned commit and creates the tiny test model in .kit/. Needs git, cmake, a C++ compiler and Python.
set -euo pipefail
cd "$(dirname "$0")/../.."

commit="$(cat tests/kit/llama-cpp-commit.txt)"
python="${PYTHON:-python3}"

if [ ! -d .kit/llama.cpp/.git ]; then
  git clone --filter=blob:none --no-checkout https://github.com/ggml-org/llama.cpp .kit/llama.cpp
fi
git -C .kit/llama.cpp checkout --quiet "$commit"

cmake -S .kit/llama.cpp -B .kit/build -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
  -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_CURL=OFF -DLLAMA_OPENSSL=OFF
cmake --build .kit/build --config Release --target llama-server -j "${JOBS:-4}"

"$python" -c "import numpy, tqdm, yaml" 2>/dev/null || "$python" -m pip install --quiet numpy tqdm pyyaml
"$python" tests/kit/make_tiny_model.py .kit/llama.cpp .kit/tiny.gguf
echo "kit ready"
