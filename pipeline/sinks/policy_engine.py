"""The only module that starts the policy engine.

The engine does name resolution, caps, the Cedar policy, the approval screen
and signing with a Foundry keystore. The pipeline writes one JSON payload to a
private temp file, runs `policy-engine run <file> --network <net>` with the
terminal attached (the engine prompts for unknown addresses, the policy
password and the final y/n; cast prompts for the keystore password), and reads
the exit code.

`policy-engine/` itself is never changed from the pipeline side.
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import tempfile
from dataclasses import dataclass, field
from pathlib import PureWindowsPath

from ..core import schemas
from ..core.config import NETWORKS, Settings
from ..core.errors import PipelineError
from ..core.progress import Phase, PhaseEmitter

_PAYER_LINE = re.compile(r"^(?P<name>.+?)\s+(?P<addr>0x[0-9a-fA-F]{40})\s+keystore:")
_PAYEE_LINE = re.compile(r"^(?P<name>.+?)\s+(?P<addr>0x[0-9a-fA-F]{40})(?:\s|$)")


@dataclass
class Directory:
    """The user's wallets, plus payee names kept for cloud masking only.

    Wallet names go into prompts (KNOWN WALLETS). Payee names never do: whether a
    payee is saved is asked of the engine per name (`PolicyEngineSink.payee_saved`).
    `mask_payees` exists only so CloudMasker can hide names before text reaches a
    cloud model; nothing may use it to decide whether a payee is saved.
    """
    wallets: dict[str, str] = field(default_factory=dict)   # name -> address (kept in code only)
    mask_payees: list[str] = field(default_factory=list)     # names only; for CloudMasker, never prompts
    available: bool = False

    @property
    def wallet_names(self) -> list[str]:
        return sorted(self.wallets)

    @property
    def own_addresses(self) -> set[str]:
        return {a.lower() for a in self.wallets.values()}


@dataclass
class EngineResult:
    exit_code: int

    @property
    def sent(self) -> bool:
        return self.exit_code == 0


def to_wsl_path(path: str) -> str:
    p = PureWindowsPath(path)
    if not p.drive or not p.drive.endswith(":"):
        return path.replace("\\", "/")
    drive = p.drive[0].lower()
    rest = "/".join(p.parts[1:])
    return f"/mnt/{drive}/{rest}"


def parse_payers(text: str) -> dict[str, str]:
    out = {}
    for line in text.splitlines():
        m = _PAYER_LINE.match(line.strip())
        if m:
            out[m.group("name").strip().lower()] = m.group("addr")
    return out


def parse_payees(text: str) -> list[str]:
    names = []
    for line in text.splitlines():
        line = line.strip()
        if not line or line.lower().startswith("name "):
            continue
        m = _PAYEE_LINE.match(line)
        if m:
            names.append(m.group("name").strip().lower())   # the address group is discarded here
    return sorted(set(names))


class PolicyEngineSink(PhaseEmitter):
    name = "policy_engine"

    def __init__(self, settings: Settings, runner=subprocess.run):
        self.settings = settings
        self.runner = runner

    @property
    def _uses_wsl(self) -> bool:
        return os.path.basename(self.settings.engine_cmd[0]).lower() in ("wsl", "wsl.exe")

    def _base(self) -> list[str]:
        cmd = list(self.settings.engine_cmd)
        if self.settings.engine_store:
            cmd += ["--store", self.settings.engine_store]
        return cmd

    def _list(self, what: str) -> str | None:
        try:
            done = self.runner(
                self._base() + [what, "list"],
                stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60, shell=False,
            )
        except (FileNotFoundError, PermissionError, subprocess.TimeoutExpired, OSError):
            return None
        return done.stdout if done.returncode == 0 else None

    def directory(self) -> Directory:
        payers_out, payees_out = self._list("payer"), self._list("payee")
        if payers_out is None or payees_out is None:
            return Directory(available=False)
        return Directory(wallets=parse_payers(payers_out), mask_payees=parse_payees(payees_out), available=True)

    def payee_saved(self, name: str) -> bool | None:
        """Ask the engine whether `name` is a saved payee: True, False, or None if it can't be reached.

        The engine has no single-name query yet (pipeline ISSUES), so this runs
        `payee list`, answers for the one name, and discards the rest of the output.
        """
        out = self._list("payee")
        if out is None:
            return None
        return name.strip().lower() in parse_payees(out)

    def run(self, payload: dict, network: str) -> EngineResult:
        if network not in NETWORKS:
            raise PipelineError("E_CONFIG", detail=f"network {network!r} is not allowed")
        problems = schemas.errors(schemas.load("engine/request.schema.json"), payload)
        if not problems and len(payload["payees"]) != len(payload["amounts"]):
            problems = ["payees and amounts must have the same length"]   # PIPELINE-OUTPUT.md 2.4
        if problems:
            raise PipelineError("E_PAYLOAD_INVALID", detail="; ".join(problems))
        tmp = tempfile.mkdtemp(prefix="pipeline-")
        try:
            os.chmod(tmp, 0o700)
            path = os.path.join(tmp, "request.json")
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump(payload, f)
            arg = to_wsl_path(path) if self._uses_wsl else path
            cmd = self._base() + ["run", arg, "--network", network]
            try:
                # The engine takes the terminal from here: renderers stop drawing and pause their clocks.
                with self.phase(Phase.ENGINE):
                    done = self.runner(cmd, shell=False)
            except (FileNotFoundError, PermissionError, OSError) as exc:
                raise PipelineError("E_ENGINE_MISSING", cmd=" ".join(self.settings.engine_cmd)) from exc
            return EngineResult(exit_code=done.returncode)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)
