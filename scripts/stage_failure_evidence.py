"""Stage the failure analysis and its evidence beside a submission's source tree."""

from __future__ import annotations

import argparse
import os
import re
from pathlib import Path
from urllib.parse import urlsplit


REPORTS = (Path("docs/failure_analysis.md"), Path("tests/results.md"))
LINK = re.compile(r"\]\(([^\s)]+)\)")


def stage(submission: Path) -> None:
    checkout = Path(__file__).resolve().parents[1]
    source = submission / "source"
    if not (source / "pyproject.toml").is_file():
        raise ValueError(f"Copy the source checkout into {source} before staging the reports.")

    staged: dict[Path, str] = {}
    for report in REPORTS:
        original = checkout / report
        destination = submission / report

        def rewrite(match: re.Match[str]) -> str:
            link = match[1]
            if urlsplit(link).scheme or link.startswith("#"):
                return match[0]
            path, marker, fragment = link.partition("#")
            relative = (original.parent / path).resolve().relative_to(checkout)
            target = submission / relative if relative in REPORTS else source / relative
            if relative not in REPORTS and not target.is_file():
                raise ValueError(f"{report} links to a missing submission file: {target}")
            return f"]({os.path.relpath(target, destination.parent)}{marker}{fragment})"

        staged[destination] = LINK.sub(rewrite, original.read_text(encoding="utf-8"))

    for path, content in staged.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        print(path)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("submission", type=Path, help="submission root containing source/")
    try:
        stage(parser.parse_args().submission.resolve())
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")
