"""Prompt-injection detection for untrusted document text (OCR lines in, a score out)."""
from .detect import InjectionScan, LineVerdict, has_prompt_injection, scan_document
from .score import Exposure, InjectionPolicy

__all__ = ["Exposure", "InjectionPolicy", "InjectionScan", "LineVerdict",
           "has_prompt_injection", "scan_document"]
