"""Document tools: safe text extraction and prompt-injection tagging. See README.md.

    from doc_tools import extract, classify
    doc = extract("invoice.pdf")      # file path -> line-tagged document + delta
    out = classify(doc)               # line-tagged document -> injection tags + delta_dash
"""
from .extractor import extract
from .injection_classifier import ClassifierFailed, classify

__all__ = ["extract", "classify", "ClassifierFailed"]
