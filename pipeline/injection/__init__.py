"""Prompt-injection detection for untrusted documents: OCR message in, scan message out."""
from .detect import ScanFailed, ScanResult, scan

__all__ = ["ScanFailed", "ScanResult", "scan"]
