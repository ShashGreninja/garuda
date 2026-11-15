"""Where the classifier model lives: pipeline/injection/models/injection_classifier/ (git-ignored),
or $INJECTION_MODEL_DIR. The only place this is defined; classifier.py and download.py both use it."""
import os
from pathlib import Path

MODEL_DIR = Path(os.environ.get(
    "INJECTION_MODEL_DIR", Path(__file__).resolve().parent / "models" / "injection_classifier"))
