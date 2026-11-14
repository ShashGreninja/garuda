"""Where the model lives: doc_tools/models/injection_classifier/, or $INJECTION_MODEL_DIR.
The only place this is defined; classifier.py and download.py both use it."""
import os
from pathlib import Path

MODEL_DIR = Path(os.environ.get(
    "INJECTION_MODEL_DIR",
    Path(__file__).resolve().parent.parent / "models" / "injection_classifier"))
