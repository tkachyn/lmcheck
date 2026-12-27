# Sets python to one with the packages that make_tiny_model.py needs. They go into .kit/ if they are not installed.
python="${PYTHON:-python3}"
if ! "$python" -c "import numpy, tqdm, yaml" 2>/dev/null; then
  if [ ! -d .kit/python ]; then
    "$python" -m venv .kit/python
  fi
  python=.kit/python/bin/python
  if [ ! -e "$python" ]; then
    python=.kit/python/Scripts/python.exe
  fi
  "$python" -m pip install --quiet numpy tqdm pyyaml
fi
