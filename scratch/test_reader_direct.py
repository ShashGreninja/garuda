import sys, os, subprocess, json, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

for name in ['invoice.pdf', 'invoice.png', 'scanned.pdf']:
    raw = (ROOT / 'examples' / name).read_bytes()
    ext = name.split('.')[-1]
    with tempfile.TemporaryDirectory() as tmp:
        env = {
            'HOME': tmp,
            'TMPDIR': tmp,
            'OPENBLAS_NUM_THREADS': '1',
            'OMP_NUM_THREADS': '1',
            'PYTHONDONTWRITEBYTECODE': '1',
            'PATH': os.defpath
        }
        print(f"Testing {name} ({len(raw)} bytes)...", flush=True)
        r = subprocess.run(
            [sys.executable, '-I', str(ROOT / 'reader.py'), ext],
            input=raw,
            capture_output=True,
            timeout=90,
            cwd=tmp,
            env=env
        )
        print(f"  Return code: {r.returncode}")
        if r.returncode == 0:
            pages = json.loads(r.stdout)
            print(f"  Pages: {len(pages)}")
            print(f"  Native text: {len(pages[0]['text'])} chars")
            print(f"  OCR lines: {len(pages[0]['ocr'])}")
            if pages[0]['text']:
                print(f"  Native preview: {ascii(pages[0]['text'][:80])}")
            if pages[0]['ocr']:
                print(f"  OCR line 1: {pages[0]['ocr'][0]['text']}")
        else:
            print(f"  STDERR: {r.stderr.decode(errors='replace')}")
print("Done testing reader subprocess.")
