#!/usr/bin/env bash
# Builds llama-server at a pinned commit and creates the tiny test models in .kit/. Needs git, cmake, a C++ compiler and
# Python 3. PYTHON names another Python, and JOBS the number of compilers to run at once (4). Takes about 500 MB.
set -euo pipefail
cd "$(dirname "$0")/../.."

commit="$(cat tests/kit/llama-cpp-commit.txt)"

if [ ! -d .kit/llama.cpp/.git ]; then
  git clone --filter=blob:none --no-checkout https://github.com/ggml-org/llama.cpp .kit/llama.cpp
fi
git -C .kit/llama.cpp checkout --quiet "$commit"

# Without GGML_NATIVE=OFF, the program may not run on another computer that gets it from a cache.
cmake -S .kit/llama.cpp -B .kit/build -DCMAKE_BUILD_TYPE=Release -DGGML_NATIVE=OFF -DBUILD_SHARED_LIBS=OFF \
  -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_CURL=OFF -DLLAMA_OPENSSL=OFF
cmake --build .kit/build --config Release --target llama-server -j "${JOBS:-4}"

source tests/kit/python.sh
"$python" tests/kit/make_tiny_model.py .kit/llama.cpp .kit/tiny.gguf
"$python" tests/kit/make_tiny_model.py .kit/llama.cpp .kit/recurrent.gguf --recurrent
echo "kit ready"
