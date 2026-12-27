#!/usr/bin/env bash
# Downloads the small real models of models.txt into .kit/models/, 1.4 GB in all. Their licence is Apache 2.0.
# Needs curl and sha256sum.
set -euo pipefail
cd "$(dirname "$0")/../.."

mkdir -p .kit/models
while read -r name url checksum; do
  file=".kit/models/$name.gguf"
  if [ ! -e "$file" ]; then
    curl -fsSL --retry 3 -o "$file.part" "$url"
    echo "$checksum  $file.part" | sha256sum --check --quiet
    mv "$file.part" "$file"
  fi
done < tests/kit/models.txt
echo "models ready"
