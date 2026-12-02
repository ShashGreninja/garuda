"""Where the classifier models live (git-ignored). The only place this is defined.

MODEL_DIR       the document model (D116, int8 ONNX + tokenizer + calibration.json):
                pipeline/injection/models/injection_classifier/, or $INJECTION_MODEL_DIR;
                used by doc_model.py and download.py
WEB_MODEL_DIR   the web and paste model (D95, int8 ONNX + tokenizer + calibration.json):
                pipeline/injection/models/web_classifier/, or $WEB_INJECTION_MODEL_DIR;
                used by web_model.py and web_download.py
"""
import os
from pathlib import Path

_HERE = Path(__file__).resolve().parent
MODEL_DIR = Path(os.environ.get("INJECTION_MODEL_DIR", _HERE / "models" / "injection_classifier"))
WEB_MODEL_DIR = Path(os.environ.get("WEB_INJECTION_MODEL_DIR", _HERE / "models" / "web_classifier"))
