"""Text extraction for attached documents.

`extract.py` is copied verbatim from branch f0101_ocr; `adapter.py` turns its
output into the OCR message (pipeline/core/doc_contract.py). Import
`pipeline.ocr.adapter` directly: this package stays import-light so modules
that don't read files never load Pillow or pypdfium2.
"""
