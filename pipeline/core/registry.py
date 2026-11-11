"""Discover utilities and readers from their manifest.json files.

Nothing in the graph or core names a utility. A folder under
`pipeline/utilities/` or `pipeline/readers/` with a valid manifest is a plugin;
the settings decide which utilities are enabled.
"""
from __future__ import annotations

import importlib
import json
from dataclasses import dataclass
from pathlib import Path

from . import schemas
from .errors import PipelineError
from .paths import READERS_DIR, UTILITIES_DIR


@dataclass
class Plugin:
    manifest: dict
    folder: Path
    handler: object

    @property
    def name(self) -> str:
        return self.manifest["name"]

    def read_text(self, rel: str) -> str:
        path = (self.folder / rel).resolve()
        if self.folder.resolve() not in path.parents:
            raise PipelineError("E_CONFIG", detail=f"{self.name}: path escapes plugin folder")
        return path.read_text(encoding="utf-8")

    def read_json(self, rel: str) -> dict:
        return json.loads(self.read_text(rel))


def _load_manifest(folder: Path) -> dict | None:
    path = folder / "manifest.json"
    if not path.is_file():
        return None
    manifest = json.loads(path.read_text(encoding="utf-8"))
    problems = schemas.errors(schemas.load("core/manifest.schema.json"), manifest)
    if problems:
        raise PipelineError("E_CONFIG", detail=f"{path.parent.name}/manifest.json: {'; '.join(problems)}")
    if manifest["name"] != folder.name:
        raise PipelineError("E_CONFIG", detail=f"manifest name {manifest['name']!r} != folder {folder.name!r}")
    return manifest


def _instantiate(manifest: dict, folder: Path, **kwargs) -> Plugin:
    module_name, _, attr = manifest["handler"].partition(":")
    cls = getattr(importlib.import_module(module_name), attr)
    plugin = Plugin(manifest=manifest, folder=folder, handler=None)
    plugin.handler = cls(plugin, **kwargs)
    return plugin


def discover(root: Path) -> dict[str, tuple[dict, Path]]:
    found = {}
    for folder in sorted(p for p in root.iterdir() if p.is_dir() and not p.name.startswith(("_", "."))):
        manifest = _load_manifest(folder)
        if manifest:
            found[manifest["name"]] = (manifest, folder)
    return found


class Registry:
    def __init__(self, utilities: dict[str, Plugin], readers: dict[str, Plugin]):
        self.utilities = utilities
        self.readers = readers

    @classmethod
    def load(cls, enabled: tuple[str, ...], **handler_kwargs) -> "Registry":
        available = discover(UTILITIES_DIR)
        unknown = [n for n in enabled if n not in available]
        if unknown:
            raise PipelineError("E_CONFIG", detail=f"unknown utilities in PIPELINE_UTILITIES: {unknown}")
        utilities = {n: _instantiate(*available[n], **handler_kwargs) for n in enabled}
        # Only instantiate (and import) readers that an enabled utility actually
        # declares needing -- a dropped-in reader folder can't register itself.
        needed = {r for u in utilities.values() for r in u.manifest.get("readers", [])}
        available_readers = discover(READERS_DIR)
        missing = needed - set(available_readers)
        if missing:
            raise PipelineError("E_CONFIG", detail=f"missing reader(s): {sorted(missing)}")
        readers = {n: _instantiate(*available_readers[n], **handler_kwargs) for n in needed}
        return cls(utilities, readers)

    def summaries(self) -> list[dict]:
        return [
            {"name": u.name, "summary": u.manifest["summary"], "examples": u.manifest.get("examples", [])}
            for u in self.utilities.values()
        ]
