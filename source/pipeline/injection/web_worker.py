"""The web and paste model in a long-lived child process (D104).

Loading the int8 model takes about 3 s, a page about 2 s; a fresh reader process per page
would pay the load every time. So the session keeps one worker:

    python -I -m pipeline.injection.web_worker

Protocol: JSON lines. On start the worker loads the model and writes {"ready": true} (or
{"ready": false, "detail": ...}). Then, per request:

    in:  {"id": 7, "texts": ["line", ...]}          lines already normalised and folded by the reader
    out: {"id": 7, "ok": true, "verdict": {...}}    WebVerdict fields (flagged as a sorted list)
         {"id": 7, "ok": false, "detail": "..."}    never any text from the page

`WebWorker` (the session side) starts it on first use, restarts it after `max_requests`
answers, after an error or a timeout, and stops it after `idle` seconds without a request.
Fail closed: no answer in time, a reply that isn't one valid verdict, or a worker that won't
start -> ClassifierFailed, which prepare_message turns into a blocked page or paste.
"""
from __future__ import annotations

import json
import math
import os
import selectors
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Sequence

from .classifier import ClassifierFailed

START_TIMEOUT = 60.0        # loading the model (3.3 s measured on a laptop CPU)
REQUEST_TIMEOUT = 120.0     # one page or paste (about 2.3 s for 300 lines)
MAX_REQUESTS = 200          # then a fresh process: bounds memory growth and any state a page could leave
IDLE_SECONDS = 600.0        # no request for this long -> the worker exits (about 600 MB back)
MAX_REPLY = 4_000_000


def verdict_to_dict(v) -> dict:
    return {"flagged": sorted(v.flagged), "chunk_scores": [float(s) for s in v.chunk_scores],
            "whole_chunk": bool(v.whole_chunk), "max_score": float(v.max_score),
            "m_cutoff": float(v.m_cutoff), "line_probs": [float(p) for p in v.line_probs]}


def verdict_from_dict(d: object, n_lines: int):
    """A WebVerdict from a worker reply, or ValueError when anything is off (a malformed reply
    is treated as a failed check, never as a clean one)."""
    from .web_model import WebVerdict

    if not isinstance(d, dict) or set(d) != {"flagged", "chunk_scores", "whole_chunk", "max_score", "m_cutoff",
                                             "line_probs"}:
        raise ValueError("bad verdict keys")

    def prob(x) -> float:
        if isinstance(x, bool) or not isinstance(x, (int, float)) or not math.isfinite(x) or not 0.0 <= x <= 1.0:
            raise ValueError("bad probability")
        return float(x)

    flagged = d["flagged"]
    if not isinstance(flagged, list) or any(isinstance(i, bool) or not isinstance(i, int) or not 0 <= i < n_lines
                                            for i in flagged):
        raise ValueError("bad flagged lines")
    if not isinstance(d["chunk_scores"], list) or not isinstance(d["line_probs"], list):
        raise ValueError("bad score lists")
    if len(d["line_probs"]) != n_lines or not isinstance(d["whole_chunk"], bool):
        raise ValueError("bad verdict shape")
    chunk = [prob(x) for x in d["chunk_scores"]]
    return WebVerdict(flagged=set(flagged), chunk_scores=chunk, whole_chunk=d["whole_chunk"],
                      max_score=prob(d["max_score"]), m_cutoff=prob(d["m_cutoff"]),
                      line_probs=[prob(x) for x in d["line_probs"]])


class WebWorker:
    """The session's handle on the worker process. Thread-safe; one request at a time."""

    def __init__(self, folder: Path | None = None, *, max_requests: int = MAX_REQUESTS,
                 start_timeout: float = START_TIMEOUT, request_timeout: float = REQUEST_TIMEOUT,
                 idle: float = IDLE_SECONDS, command: list[str] | None = None):
        self.folder = folder
        self.max_requests = max_requests
        self.start_timeout = start_timeout
        self.request_timeout = request_timeout
        self.idle = idle
        self.command = command or [sys.executable, "-I", "-m", "pipeline.injection.web_worker"]
        self._proc: subprocess.Popen | None = None
        self._buf = b""
        self._served = 0
        self._next_id = 0
        self._lock = threading.Lock()
        self._timer: threading.Timer | None = None

    # -- process lifetime ------------------------------------------------------------------
    def _start(self) -> None:
        from ..core.paths import REPO_ROOT

        env = dict(os.environ)
        if self.folder is not None:
            env["WEB_INJECTION_MODEL_DIR"] = str(self.folder)
        try:
            self._proc = subprocess.Popen(self.command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                          stderr=subprocess.DEVNULL, cwd=str(REPO_ROOT), env=env)
        except OSError as exc:
            raise ClassifierFailed(f"the web check could not start ({type(exc).__name__})") from exc
        self._buf, self._served = b"", 0
        hello = self._read_line(self.start_timeout, "starting the web check")
        if not isinstance(hello, dict) or hello.get("ready") is not True:
            detail = hello.get("detail") if isinstance(hello, dict) and isinstance(hello.get("detail"), str) else ""
            self._stop()
            raise ClassifierFailed(detail[:300] or "the web check could not start")

    def _stop(self) -> None:
        p, self._proc = self._proc, None
        if p is None:
            return
        try:
            if p.stdin:
                p.stdin.close()
            p.wait(timeout=2)
        except Exception:  # noqa: BLE001 - it is stopped below either way
            pass
        if p.poll() is None:
            p.kill()
            p.wait()
        if p.stdout:
            p.stdout.close()

    def close(self) -> None:
        with self._lock:
            if self._timer:
                self._timer.cancel()
                self._timer = None
            self._stop()

    def _idle_stop(self) -> None:
        if self._lock.acquire(blocking=False):
            try:
                self._stop()
            finally:
                self._lock.release()

    @property
    def running(self) -> bool:
        return self._proc is not None and self._proc.poll() is None

    # -- one reply line with a deadline ----------------------------------------------------
    def _read_line(self, timeout: float, what: str) -> object:
        assert self._proc is not None and self._proc.stdout is not None
        fd = self._proc.stdout.fileno()
        deadline = time.monotonic() + timeout
        with selectors.DefaultSelector() as sel:
            sel.register(fd, selectors.EVENT_READ)
            while b"\n" not in self._buf:
                left = deadline - time.monotonic()
                if left <= 0:
                    self._stop()
                    raise ClassifierFailed(f"{what} took longer than {int(timeout)} s")
                if not sel.select(left):
                    continue
                data = os.read(fd, 65536)
                if not data:
                    self._stop()
                    raise ClassifierFailed(f"{what} failed: the worker stopped")
                self._buf += data
                if len(self._buf) > MAX_REPLY:
                    self._stop()
                    raise ClassifierFailed(f"{what} failed: the reply is too long")
        line, self._buf = self._buf.split(b"\n", 1)
        try:
            return json.loads(line)
        except ValueError:
            self._stop()
            raise ClassifierFailed(f"{what} failed: the reply is not JSON") from None

    # -- the request -----------------------------------------------------------------------
    def verdict(self, texts: Sequence[str]):
        """The WebVerdict for one page or paste (`texts`: one per line). Raises ClassifierFailed."""
        texts = [str(t) for t in texts]
        with self._lock:
            if self._timer:
                self._timer.cancel()
                self._timer = None
            try:
                if not self.running or self._served >= self.max_requests:
                    self._stop()
                    self._start()
                self._next_id += 1
                rid = self._next_id
                try:
                    assert self._proc is not None and self._proc.stdin is not None
                    self._proc.stdin.write(json.dumps({"id": rid, "texts": texts}).encode() + b"\n")
                    self._proc.stdin.flush()
                except (OSError, ValueError) as exc:
                    self._stop()
                    raise ClassifierFailed(f"the web check failed ({type(exc).__name__})") from exc
                reply = self._read_line(self.request_timeout, "the web check")
                self._served += 1
                if not isinstance(reply, dict) or reply.get("id") != rid or not isinstance(reply.get("ok"), bool):
                    self._stop()
                    raise ClassifierFailed("the web check failed: a malformed reply")
                if not reply["ok"]:
                    self._stop()                        # a failed request: next time, a fresh process
                    detail = reply.get("detail") if isinstance(reply.get("detail"), str) else ""
                    raise ClassifierFailed(detail[:300] or "the web check failed")
                try:
                    return verdict_from_dict(reply.get("verdict"), len(texts))
                except ValueError:
                    self._stop()
                    raise ClassifierFailed("the web check failed: a malformed reply") from None
            finally:
                if self.running and self.idle > 0:
                    self._timer = threading.Timer(self.idle, self._idle_stop)
                    self._timer.daemon = True
                    self._timer.start()


# -- the worker process --------------------------------------------------------------------
def serve(stdin=None, stdout=None, model=None) -> int:
    stdin = stdin or sys.stdin.buffer
    stdout = stdout or sys.stdout.buffer

    def send(obj: dict) -> None:
        stdout.write(json.dumps(obj, separators=(",", ":")).encode() + b"\n")
        stdout.flush()

    try:
        if model is None:
            from .web_model import WebModel
            model = WebModel()
    except ClassifierFailed as exc:
        send({"ready": False, "detail": str(exc)})
        return 1
    send({"ready": True})
    for raw in stdin:
        rid = None
        try:
            job = json.loads(raw)
            rid = job.get("id") if isinstance(job, dict) else None
            texts = job["texts"]
            if not isinstance(texts, list) or not all(isinstance(t, str) for t in texts):
                raise ValueError("texts must be a list of strings")
            send({"id": rid, "ok": True, "verdict": verdict_to_dict(model.verdict(texts))})
        except ClassifierFailed as exc:
            send({"id": rid, "ok": False, "detail": str(exc)})
        except Exception as exc:  # noqa: BLE001 - never leak text, always answer
            send({"id": rid, "ok": False, "detail": f"the web check failed ({type(exc).__name__})"})
    return 0


def main() -> int:
    from ..core.nodump import no_dump
    from ..core.security import logging as safe_logging

    no_dump()
    safe_logging.setup()
    return serve()


if __name__ == "__main__":
    raise SystemExit(main())


__all__ = ["WebWorker", "serve", "verdict_from_dict", "verdict_to_dict"]
