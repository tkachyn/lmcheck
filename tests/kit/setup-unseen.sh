#!/usr/bin/env bash
# Downloads the chat templates of unseen-templates.txt into .kit/unseen/. They keep their own licences, so they are not
# part of this repository. Needs Python 3.
set -euo pipefail
cd "$(dirname "$0")/../.."

"${PYTHON:-python3}" tests/kit/fetch_templates.py tests/kit/unseen-templates.txt .kit/unseen
