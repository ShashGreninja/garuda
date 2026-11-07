import sys, subprocess, json
for name in ['invoice.pdf', 'invoice.png', 'scanned.pdf']:
    raw = open(f'examples/{name}', 'rb').read()
    r = subprocess.run([sys.executable, 'reader.py', name.split('.')[-1]], input=raw, capture_output=True, timeout=90)
    print(f'{name}: returncode={r.returncode}')
    if r.returncode == 0:
        pages = json.loads(r.stdout)
        print(f'  pages={len(pages)}, text_len={len(pages[0]["text"])}, ocr_lines={len(pages[0]["ocr"])}')
        if pages[0]["text"]:
            print(f'  sample embedded text: {pages[0]["text"][:60]}...')
        if pages[0]["ocr"]:
            print(f'  sample OCR text: {pages[0]["ocr"][0]["text"]}')
    else:
        print(f'  stderr={r.stderr[:200]}')
