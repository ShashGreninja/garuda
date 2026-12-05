"""Text extraction for attached documents: `extract.read_document(path) -> DocMessage`.

`extract.py` handles OCR (see its docstring).
This package stays import-light so modules that don't read files never load Pillow or pypdfium2.
"""
