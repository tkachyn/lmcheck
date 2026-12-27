#!/usr/bin/env bash
# Records demo.sh to demo.gif. Needs asciinema (https://asciinema.org) and agg (https://github.com/asciinema/agg).
set -euo pipefail
cd "$(dirname "$0")"

recording="$(mktemp)"
trap 'rm -f "$recording"' EXIT
asciinema rec --overwrite --cols 104 --rows 38 --command ./demo.sh "$recording"
agg --theme github-dark --font-size 16 --idle-time-limit 6 "$recording" demo.gif
