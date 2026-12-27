"""Downloads the chat templates that a list names, one per line: repository, revision, file, checksum of the template."""
import hashlib
import json
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


def download(url):
    """Waits and tries again if the site limits the number of requests."""
    for attempt in range(5):
        try:
            with urllib.request.urlopen(url, timeout=30) as reply:
                return reply.read()
        except urllib.error.HTTPError as error:
            if error.code != 429 or attempt == 4:
                raise
        except urllib.error.URLError:
            if attempt == 4:
                raise
        time.sleep(5 * 2**attempt)


def template(file, text):
    """Older repositories keep their templates in a JSON file, some of them several under different names."""
    if not file.endswith(".json"):
        return text
    found = json.loads(text)["chat_template"]
    if isinstance(found, list):
        named = {entry["name"]: entry["template"] for entry in found}
        found = named.get("tool_use") or named["default"]
    return found


def fetch(line, folder):
    repository, revision, file, checksum = line.split()
    target = folder / f"{repository.replace('/', '__')}.jinja"
    if target.exists() and hashlib.sha256(target.read_bytes()).hexdigest() == checksum:
        return
    url = f"https://huggingface.co/{repository}/resolve/{revision}/{file}"
    text = template(file, download(url).decode("utf-8")).encode("utf-8")
    if hashlib.sha256(text).hexdigest() != checksum:
        raise SystemExit(f"{repository}: the template is not the one that was tested")
    target.write_bytes(text)


names, folder = Path(sys.argv[1]), Path(sys.argv[2])
folder.mkdir(parents=True, exist_ok=True)
lines = names.read_text(encoding="utf-8").splitlines()
with ThreadPoolExecutor(4) as pool:
    list(pool.map(lambda line: fetch(line, folder), lines))
print(f"{len(lines)} templates ready")
