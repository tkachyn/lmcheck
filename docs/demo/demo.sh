#!/usr/bin/env bash
# Plays the demo in a terminal: a server that hides tools from the model, the fix, and the check again.
# The model has random weights, the template is the one that llama.cpp ships for SmolLM3.
# Needs `cargo build --release` and `tests/kit/setup.sh` to have run.
set -euo pipefail
cd "$(dirname "$0")/../.."

root="$PWD"
folder="$(mktemp -d)"
server=
trap '[ -z "$server" ] || kill "$server"; rm -rf "$folder"' EXIT

cp .kit/tiny.gguf "$folder/model.gguf"
cp .kit/llama.cpp/models/templates/HuggingFaceTB-SmolLM3-3B.jinja "$folder/wrong.jinja"
curl --fail --silent --show-error --location --output "$folder/original.jinja" \
  https://huggingface.co/HuggingFaceTB/SmolLM3-3B/raw/main/chat_template.jinja
cd "$folder"
PATH="$root/.kit/build/bin:$root/target/release:$PATH"

show() {
  printf '\e[1;32m$\e[0m '
  for ((i = 0; i < ${#1}; i++)); do
    printf '%s' "${1:i:1}"
    sleep 0.02
  done
  sleep 0.4
  printf '\n'
}

start_server() {
  show "llama-server --port 8080 -m model.gguf --jinja --chat-template-file $1 &"
  llama-server --port 8080 -m model.gguf --jinja --chat-template-file "$1" >server.log 2>&1 &
  server=$!
  until curl --fail --silent --output /dev/null http://127.0.0.1:8080/health; do
    kill -0 "$server" || { cat server.log; exit 1; }
    sleep 0.1
  done
}

check() {
  show "lmcheck --url http://127.0.0.1:8080"
  lmcheck --url http://127.0.0.1:8080 --format text || [ $? -eq 1 ]
}

start_server wrong.jinja
check
sleep 5
printf '\n'
show "kill %1"
kill "$server"
wait "$server" 2>/dev/null || true
start_server original.jinja
check
sleep 5
