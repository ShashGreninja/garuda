import sys, os, tempfile, traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import reader

# Provide stdin
raw = (ROOT / 'examples' / 'invoice.pdf').read_bytes()
import io
sys.stdin = io.TextIOWrapper(io.BytesIO(raw))
# Wait, reader.py reads sys.stdin.buffer.read()!
class MockBuffer:
    def __init__(self, data):
        self._data = data
    def read(self, n):
        return self._data[:n]

class MockStdin:
    def __init__(self, data):
        self.buffer = MockBuffer(data)

sys.stdin = MockStdin(raw)
sys.argv = ['reader.py', 'pdf']

try:
    reader.run()
    print("SUCCESS!")
except Exception as e:
    traceback.print_exc()
