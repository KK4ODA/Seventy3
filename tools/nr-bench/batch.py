"""Runs a list of configurations through score.py, one after another."""
import sys, json, subprocess, os
HERE = os.path.dirname(os.path.abspath(__file__))
PY = sys.executable
for line in open(sys.argv[1]):
    line = line.strip()
    if not line or line.startswith('#'):
        continue
    label, spec = line.split(' ', 1)
    subprocess.run([PY, '-I', os.path.join(HERE, 'score.py'), label, spec], check=False)
