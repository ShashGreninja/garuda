"""Text extraction for attached documents: `extract.read_document(path) -> DocMessage`.

`extract.py` is copied from branch f010102_ocr_injection and adapted (see its docstring).
This package stays import-light so modules that don't read files never load Pillow or pypdfium2.
"""
