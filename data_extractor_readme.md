<<<<<<< HEAD
# Document Extractor

A local command-line tool for extracting content from PDFs, DOCX, XLSX/XLSM,
text files, CSV/TSV files, and common raster images.

## Setup

Activate the Conda environment, then install the Python packages:

    conda activate ethirium
    python -m pip install -r requirements.txt

The extractor also requires the Tesseract OCR executable and LibreOffice
(soffice) on your system. They are system applications and are not installed
by requirements.txt. Tesseract needs the language data used with --ocr-lang
(the default is eng).

## Run

    python extractor.py invoice.pdf report.docx sheet.xlsx scan.png

The script prints results to the terminal. Use --json for structured JSON,
-o OUTPUT_DIR to write text files, and --ocr-lang eng+hin to select OCR
languages.

## Supported formats

- PDF
- DOCX
- XLSX and XLSM
- TXT, Markdown, and LOG
- CSV and TSV
- PNG, JPG/JPEG, TIF/TIFF, BMP, and WebP

## How extraction works

PDF pages are rendered and OCRed. DOCX and XLSX/XLSM files are rendered to PDF
with LibreOffice, then OCRed. If OCR or rendering fails, the script may fall
back to native text extraction for PDFs, DOCX, and spreadsheets; fallback output
is marked native-fallback. That fallback can include text that is visually
hidden in the source document.

TXT/Markdown/LOG and CSV/TSV are read as text rather than OCRed. Image files
are OCRed directly. OCR quality depends on image clarity and the selected
language. Spreadsheet numbers may be misread.

The test suite has two documented expected failures: invisible Unicode tag
characters in TXT and CSV are not currently stripped.
=======
# EthereumFoundation
>>>>>>> origin/f0101_ocr
