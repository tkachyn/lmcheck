#!/usr/bin/env bash
# Installs the archives in the folder $1 the way install.sh gets them from a release. Needs Python 3 for a local server.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
release="$(cd "$1" && pwd)"
folder="$(mktemp -d)"
cp "$release"/lmcheck-* "$folder"
cd "$folder"
if command -v sha256sum >/dev/null; then sha256sum lmcheck-* > SHA256SUMS; else shasum -a 256 lmcheck-* > SHA256SUMS; fi

python3 -u -m http.server --bind 127.0.0.1 0 > server.log 2>&1 &
server=$!
trap 'kill "$server"; rm -rf "$folder"' EXIT
until port="$(sed -n 's/.* port \([0-9]*\) .*/\1/p' server.log)" && [ -n "$port" ]; do
  kill -0 "$server"
  sleep 0.1
done
export LMCHECK_DOWNLOAD_URL="http://127.0.0.1:$port" LMCHECK_INSTALL_DIR="$folder/with space/bin"

sh "$root/install.sh"
# The second time it replaces the program.
sh "$root/install.sh" | grep "^Installed lmcheck "
"$LMCHECK_INSTALL_DIR/lmcheck" --version

rm -r "$LMCHECK_INSTALL_DIR"
for archive in lmcheck-*.tar.gz; do echo damaged >> "$archive"; done
if sh "$root/install.sh" 2> error.txt; then
  echo "a damaged archive was installed" >&2
  exit 1
fi
grep "the checksum of lmcheck-.* is wrong; nothing was installed" error.txt
test ! -e "$LMCHECK_INSTALL_DIR/lmcheck"
echo "installer works"
