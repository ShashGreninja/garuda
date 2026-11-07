import sys, os, subprocess, json, tempfile, traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

# Let's see what happens inside reader.py line by line
raw = (ROOT / 'examples' / 'invoice.pdf').read_bytes()

# Let's run a test where we run the reader code directly to see the exact exception
sys.path.insert(0, str(ROOT))
sys.argv = ['reader.py', 'pdf']
import reader

# Let's inspect run() without seccomp first to see normal behavior
print("Testing run without restrict_worker()...")
import pymupdf as pdf
import numpy as np
import cv2
cv2.setNumThreads(1)
from rapidocr_onnxruntime import RapidOCR

with pdf.open(stream=raw, filetype='pdf') as doc:
    print(f"Doc pages: {len(doc)}")
    page = doc[0]
    native = page.get_text(sort=True)
    print(f"Native text: {ascii(native)}")
    scale = min(2.5, 2200 / max(page.rect.width, page.rect.height))
    pix = page.get_pixmap(matrix=pdf.Matrix(scale, scale), colorspace=pdf.csRGB, alpha=False)
    print(f"Pixmap size: {pix.width}x{pix.height}")
    engine = RapidOCR(intra_op_num_threads=1, inter_op_num_threads=1)
    img = np.frombuffer(pix.samples, np.uint8).reshape(pix.height, pix.width, 3)[:, :, ::-1].copy()
    result, _ = engine(img)
    print("OCR lines detected:", len(result or []))
    for r in (result or []):
        print("  OCR line:", r[1], f"(confidence: {r[2]:.2f})")
