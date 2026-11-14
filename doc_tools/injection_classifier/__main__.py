"""python -m doc_tools.injection_classifier FILE [FILE ...]

FILE is either a .json document in the line format, or any document extract.py
reads (it is extracted first). Prints the classified result as JSON.
"""
import json
import sys
from pathlib import Path

from .classifier import classify


def main():
    results = []
    for f in sys.argv[1:]:
        p = Path(f)
        if p.suffix.lower() == ".json":
            doc = json.loads(p.read_text(encoding="utf-8"))
        else:
            from ..extractor import extract
            doc = extract(p)
        results.append(classify(doc))
    if not results:
        sys.exit("usage: python -m doc_tools.injection_classifier FILE [FILE ...]")
    print(json.dumps(results[0] if len(results) == 1 else results, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
