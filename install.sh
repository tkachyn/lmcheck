#!/bin/sh
# Installs lmcheck on Linux and macOS: downloads the program of the last release from GitHub, compares its checksum and
# puts it into ~/.local/bin. Nothing else is changed.
#
# LMCHECK_INSTALL_DIR  another folder for the program
# LMCHECK_VERSION      a certain version, such as 0.1.0
set -eu

fail() {
  echo "error: $1" >&2
  exit 1
}

main() {
  case "$(uname -s)" in
    Linux) system=linux ;;
    Darwin) system=darwin ;;
    *) fail "there is no program for $(uname -s); on Windows, use install.ps1" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) processor=x64 ;;
    arm64 | aarch64) processor=arm64 ;;
    *) fail "there is no program for the processor $(uname -m)" ;;
  esac
  # A terminal that runs under Rosetta says x86_64 on every Mac.
  if [ "$system" = darwin ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ]; then
    processor=arm64
  fi

  releases="https://github.com/tkachyn/lmcheck/releases"
  if [ -n "${LMCHECK_VERSION:-}" ]; then
    source="$releases/download/v${LMCHECK_VERSION#v}"
  else
    source="$releases/latest/download"
  fi
  # For the test of this script.
  source="${LMCHECK_DOWNLOAD_URL:-$source}"
  target="${LMCHECK_INSTALL_DIR:-$HOME/.local/bin}"
  archive="lmcheck-$system-$processor.tar.gz"

  folder="$(mktemp -d)"
  trap 'rm -rf "$folder"' EXIT
  download "$source/$archive" "$folder/$archive"
  download "$source/SHA256SUMS" "$folder/SHA256SUMS"
  expected="$(awk -v name="$archive" '$2 == name { print $1 }' "$folder/SHA256SUMS")"
  [ -n "$expected" ] || fail "the release has no checksum for $archive"
  [ "$(checksum "$folder/$archive")" = "$expected" ] || fail "the checksum of $archive is wrong; nothing was installed"

  tar -xzf "$folder/$archive" -C "$folder"
  mkdir -p "$target"
  # A program that is running cannot be overwritten, but it can be replaced.
  mv "$folder/lmcheck" "$target/lmcheck.new"
  chmod 755 "$target/lmcheck.new"
  mv "$target/lmcheck.new" "$target/lmcheck"

  echo "Installed $("$target/lmcheck" --version) in $target"
  case ":$PATH:" in
    *":$target:"*) ;;
    *) echo "This folder is not in your PATH. Add it, or run $target/lmcheck" ;;
  esac
}

download() {
  if command -v curl >/dev/null; then
    curl -fsSL --retry 3 -o "$2" "$1" || fail "could not download $1"
  elif command -v wget >/dev/null; then
    wget -qO "$2" "$1" || fail "could not download $1"
  else
    fail "curl or wget is needed"
  fi
}

checksum() {
  if command -v sha256sum >/dev/null; then
    sha256sum "$1" | cut -d ' ' -f 1
  else
    shasum -a 256 "$1" | cut -d ' ' -f 1
  fi
}

# In a function, so that nothing runs if only a part of the script arrives.
main
