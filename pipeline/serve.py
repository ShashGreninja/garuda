"""The pipeline as the wallet's child process: JSON lines on stdin/stdout (docs/PIPELINE-STDIO.md).

    .venv/bin/python -I -m pipeline.serve

The wallet starts it, sends `hello`, then one `turn`, `agent`, `attach`, `detach`, `clear`, `safety`, `ping` or
`config` at a time (`agent`: a script an external agent wrote, with the user's words, D75). A turn's released requests go back as one `reply`; the wallet runs them on the
engine, so the pipeline never holds `engine.sock`, an engine prompt or a password. Engine
reads go out as `query` lines (engine/client.py `RelayEngine`); the user is asked through
`ui` lines (ui.py `RelayUI`).

stdout carries protocol lines only: at start fd 1 is pointed at stderr, so a stray print,
a library or a child process can't write into the protocol, and fd 0 at /dev/null, so a
child can't read it.
"""
from __future__ import annotations

import itertools
import json
import logging
import os
import re
import sys
from dataclasses import replace
from importlib.util import find_spec
from pathlib import Path

from .core import telemetry
from .core.config import Settings
from .core.errors import PipelineError
from .core.models import ModelGateway
from .core.progress import Event, Phase, Status
from .core.security import logging as safe_logging
from .devtools import install_flowtrace
from .engine.client import RelayEngine
from .orchestrator.agent import AGENT_NAME, MAX_SCRIPT, run_agent_script
from .orchestrator.graph import build, run_turn
from .orchestrator.session import Session, make_session
from .pllm.planner import Planner
from .readers.document.decide import LEVELS
from .readers.paste.terminal import Segment
from .ui import RelayUI


from .core.nodump import no_dump  # noqa: E402

no_dump()

log = logging.getLogger("pipeline.serve")
VERSION = 1
MAX_LINE = 1 << 20                    # engine_proto::MAX_LINE
ID = re.compile(r"[A-Za-z0-9_.:-]{1,64}")
WORD = re.compile(r"[a-z0-9_]{1,40}")
INTERNAL = "Something went wrong in the pipeline. Nothing was sent."
SAYS = {Phase.UNDERSTANDING: "Understanding your request…", Phase.RUNNING: "Running the plan…"}


def _is_id(v):
    return isinstance(v, str) and ID.fullmatch(v) is not None


def _segments(v):
    return isinstance(v, list) and 0 < len(v) <= 64 and all(
        isinstance(s, dict) and set(s) == {"kind", "text"} and s["kind"] in ("typed", "paste")
        and isinstance(s["text"], str) for s in v)


def _results(v):
    return isinstance(v, list) and len(v) <= 32 and all(
        isinstance(r, dict) and set(r) == {"intent", "code"}
        and all(isinstance(r[k], str) and WORD.fullmatch(r[k]) for k in r) for r in v)


CHECK = {
    "id": _is_id, "re": _is_id,
    "version": lambda v: type(v) is int,
    "mode": lambda v: v in ("dev", "setgid"),
    "config": lambda v: v is None or isinstance(v, dict),
    "ready": lambda v: v is None or isinstance(v, dict),
    "segments": _segments,
    "hint": lambda v: v is None or (isinstance(v, str) and len(v) <= 2000),
    "path": lambda v: isinstance(v, str) and 0 < len(v) <= 4096,
    "name": lambda v: isinstance(v, str) and len(v) <= 255,
    "level": lambda v: v in LEVELS,
    "role": lambda v: v in ("pllm", "qllm"),
    "which": lambda v: v in ("primary", "fallback"),
    "value": lambda v: True,          # checked by the question that waits for it
    "ok": lambda v: isinstance(v, bool),
    "code": lambda v: isinstance(v, str),
    "message": lambda v: isinstance(v, str),
    "data": lambda v: True,
    "results": _results,
    "script": lambda v: isinstance(v, str) and 0 < len(v) <= MAX_SCRIPT,
    "user_text": lambda v: isinstance(v, str) and 0 < len(v) <= 4000,
    "agent_name": lambda v: isinstance(v, str) and AGENT_NAME.fullmatch(v) is not None,
    # A W3C traceparent while the front end's telemetry is on (docs/OBSERVABILITY.md); a bad
    # one is refused like any bad field, so it never becomes a parent.
    "trace": lambda v: telemetry.parse_traceparent(v) is not None,
}
# type -> (required fields, optional fields), besides "type"
FIELDS = {
    "hello": ({"id", "version"}, {"mode", "config", "ready"}),
    "ready": ({"ready"}, set()),
    "config": ({"id", "config"}, set()),
    "turn": ({"id", "segments"}, {"hint", "trace"}),
    "agent": ({"id", "script", "user_text", "agent_name"}, {"trace"}),
    "attach": ({"id", "path"}, {"name"}),
    "detach": ({"id"}, set()),
    "clear": ({"id"}, set()),
    "safety": ({"id", "level"}, set()),
    "ping": ({"id", "role", "which"}, set()),
    "answer": ({"re", "value"}, set()),
    "done": ({"re", "ok"}, {"code", "message", "data"}),
    "note": ({"results"}, set()),
}


class Closed(BaseException):
    """stdin closed, or a line over 1 MiB: the child exits. A BaseException, so no
    `except Exception` on the way out (the graph, a reader) can swallow it."""


class BadMessage(Exception):
    def __init__(self, detail: str, re_: str = ""):
        super().__init__(detail)
        self.detail, self.re = detail, re_


def parse(line: bytes) -> dict:
    try:
        msg = json.loads(line)
    except ValueError:
        raise BadMessage("a line that isn't JSON") from None
    if not isinstance(msg, dict):
        raise BadMessage("a line that isn't an object")
    rid = msg.get("id") if _is_id(msg.get("id")) else ""
    kind = msg.get("type")
    if kind not in FIELDS:
        raise BadMessage(f"unknown type {str(kind)[:20]!r}", rid)
    required, optional = FIELDS[kind]
    fields = set(msg) - {"type"}
    if extra := fields - required - optional:
        raise BadMessage(f"unknown field {sorted(extra)[0][:20]!r} in {kind}", rid)
    if missing := required - fields:
        raise BadMessage(f"{kind} needs {sorted(missing)[0]!r}", rid)
    for k in fields:
        if not CHECK[k](msg[k]):
            raise BadMessage(f"bad {k!r} in {kind}", rid)
    return msg


def settings_from(cfg: dict | None) -> Settings:
    """The wallet's model settings (section 5). `Settings.from_config` comes with MVP03;
    until then the environment's settings with the wallet's default wallet and safety level."""
    from_config = getattr(Settings, "from_config", None)
    try:
        if cfg is not None and from_config is not None:
            return from_config(cfg)
        settings = Settings.from_env()
        if cfg:
            payer = cfg.get("default_payer")
            settings = replace(settings, default_payer=payer.strip().lower() if isinstance(payer, str) else None,
                               injection_level=cfg.get("safety") or settings.injection_level)
        return settings
    except (ValueError, TypeError, KeyError, AttributeError):
        raise PipelineError("E_CONFIG", detail="the model settings aren't valid") from None


def new_gateway(settings: Settings, ui: RelayUI) -> ModelGateway:
    try:
        return ModelGateway(settings, ask_fallback=ui.fallback)
    except TypeError:                 # a gateway without fallback questions (before MVP03)
        return ModelGateway(settings)


def new_session(settings: Settings, ui: RelayUI, engine: RelayEngine, gateway) -> Session:
    return make_session(settings, ui, engine=engine, gateway=gateway)


def reply_of(released) -> tuple[dict, dict[str, list[str]]]:
    """The gate's `Released` as the wallet's `reply` (PIPELINE-STDIO section 4) and its `attach` map."""
    reqs = list(released.requests)
    if released.mode == "single":
        reply = reqs[0]
    elif released.mode == "sequence":
        reply = {"steps": reqs}
    else:                             # "parts" (independent requests) or "plan" (with if items)
        reply = {"plan": reqs}
    attach = {str(i): [h for h in hs if isinstance(h, str)] for i, hs in (released.attachments or {}).items()}
    return reply, {i: hs for i, hs in attach.items() if hs}


def documents_installed() -> bool:
    try:
        from .injection.model_dir import MODEL_DIR
        from .injection.web_model import MODEL_FILE
        return (find_spec("onnxruntime") is not None and find_spec("tokenizers") is not None
                and all((MODEL_DIR / n).is_file() for n in (MODEL_FILE, "tokenizer.json", "calibration.json")))
    except (OSError, ImportError, ValueError):
        return False


def web_installed() -> bool:
    try:
        return find_spec("playwright") is not None
    except (ImportError, ValueError):
        return False


class Server:
    """One wallet run: the read loop, the writer, and the session it serves.
    `new_gateway(settings, ui)` and `new_session(settings, ui, engine, gateway)` are
    injectable so tests can run the loop in-process with a scripted model."""

    def __init__(self, inp, out, new_gateway=new_gateway, new_session=new_session):
        self.inp, self.out = inp, out
        self.new_gateway, self.new_session = new_gateway, new_session
        self.ids = itertools.count(1)
        self.ui = RelayUI(self)
        self.engine = RelayEngine(self)
        self.session: Session | None = None
        self.graph = None
        self.last_error: str | None = None   # the code of the last `error` sent, for telemetry

    # ---- framing -----------------------------------------------------------------------------
    def send(self, msg: dict) -> None:
        line = json.dumps(msg, ensure_ascii=False, separators=(",", ":")).encode() + b"\n"
        if len(line) > MAX_LINE + 1:
            raise PipelineError("E_PAYLOAD_INVALID", detail="the answer is over the 1 MiB line limit")
        try:
            self.out.write(line)
            self.out.flush()
        except OSError:
            raise Closed("stdout closed") from None

    def read(self) -> dict:
        line = self.inp.readline(MAX_LINE + 1)
        if not line:
            raise Closed("stdin closed")
        if len(line) > MAX_LINE and not (len(line) == MAX_LINE + 1 and line.endswith(b"\n")):
            raise Closed("a line over 1 MiB")
        return parse(line)

    def error(self, re_: str, code: str, message: str) -> None:
        self.last_error = code
        self.send({"type": "error", "re": re_, "code": code, "message": message})

    def ask(self, msg: dict):
        """Send a `ui` question or a `query` with a fresh id; read only its answer (`answer`
        or `done`) back. A `ready` is taken on the way; anything else is refused."""
        pid = f"p{next(self.ids)}"
        self.send({"type": msg["type"], "id": pid, **{k: v for k, v in msg.items() if k != "type"}})
        want = "done" if msg["type"] == "query" else "answer"
        while True:
            try:
                got = self.read()
            except BadMessage as exc:
                self.error(exc.re, "bad_message", exc.detail)
                continue
            if got["type"] == "ready":
                self.engine.ready = got["ready"]
            elif got["type"] == want and got["re"] == pid:
                return got if want == "done" else got["value"]
            else:
                self.error(got.get("id", ""), "bad_message", f"waiting for the {want} to {pid}")

    # ---- the loop ----------------------------------------------------------------------------
    def run(self) -> int:
        while True:
            try:
                msg = self.read()
                self.handle(msg)
            except BadMessage as exc:
                self.error(exc.re, "bad_message", exc.detail)
            except Closed as exc:
                log.info("closing: %s", exc)
                return 0

    def handle(self, msg: dict) -> None:
        kind = msg["type"]
        if kind == "ready":
            self.engine.ready = msg["ready"]
            return
        if kind == "note":
            if self.session is not None and msg["results"]:
                done = "; ".join(f"{r['intent']}: {r['code']}" for r in msg["results"])
                self.session.notes.append(f"[engine answered: {done}]")
                released = self.session.released
                if released and released.mode in ("single", "parts"):
                    requests = released.requests
                    results = msg["results"]
                    if len(results) <= len(requests) and all(
                        req.get("intent") == result["intent"]
                        for req, result in zip(requests, results)
                    ):
                        outcomes = []
                        for req, result in zip(requests, results):
                            if req.get("intent") != "rate":
                                continue
                            code = result["code"]
                            outcome = {"ok": "succeeded", "unsupported": "unsupported", "refused": "refused",
                                       "bad_request": "rejected"}.get(code, "did not report success")
                            outcomes.append(f"{req['base']} to {req['quote']}: {outcome}")
                        if outcomes:
                            self.session.notes.append("[rate request outcomes: " + "; ".join(outcomes) + "]")
            return
        if kind in ("answer", "done"):
            raise BadMessage(f"no question is waiting for this {kind}")
        rid = msg["id"]
        if kind != "hello" and self.session is None:
            raise BadMessage("send hello first", rid)
        # One span per message, a child of the front end's turn when it sent `trace`.
        self.last_error = None
        with telemetry.span("pipeline.message", msg.get("trace"), **{"msg.type": kind}) as sp:
            try:
                getattr(self, "on_" + kind)(rid, msg)
            except BadMessage:
                sp.code("bad_message")
                telemetry.count("ef_pipeline_messages_total", type=kind, code="bad_message")
                raise
            except PipelineError as exc:
                self.error(rid, exc.code, exc.message)
            except Exception:  # noqa: BLE001 - a bug must not kill the wallet's helper or leak a traceback
                log.exception("%s failed", kind)
                self.error(rid, "E_INTERNAL", INTERNAL)
            code = self.last_error or "ok"
            sp.code(code)
        telemetry.count("ef_pipeline_messages_total", type=kind, code=code)

    def progress(self, event: Event) -> None:
        if event.status is Status.START and event.phase in SAYS:
            self.ui.say(SAYS[event.phase])

    def _gateway(self, settings: Settings):
        gateway = self.new_gateway(settings, self.ui)
        gateway.progress = self.progress
        return gateway

    # ---- messages ----------------------------------------------------------------------------
    def on_hello(self, rid: str, msg: dict) -> None:
        if self.session is not None:
            raise BadMessage("hello was already sent", rid)
        if msg["version"] != VERSION:
            raise BadMessage(f"protocol version {VERSION} only", rid)
        if msg.get("mode") == "dev":                       # flowtrace is a dev-mode tool only (FLOWTRACE=1)
            install_flowtrace()
        settings = settings_from(msg.get("config"))
        self.engine.ready = msg.get("ready")
        session = self.new_session(settings, self.ui, self.engine, self._gateway(settings))
        session.config = msg.get("config")
        self.session, self.graph = session, build(session)
        self.send({"type": "hello", "re": rid, "version": VERSION,
                   "documents": documents_installed(), "web": web_installed()})

    def on_config(self, rid: str, msg: dict) -> None:
        cfg = msg["config"]
        settings = settings_from(cfg)
        s = self.session
        s.settings, s.gateway, s.config = settings, self._gateway(settings), cfg
        s.planner = Planner(s.gateway)
        if cfg and cfg.get("safety"):
            s.set_level(cfg["safety"])
        self.send({"type": "ok", "re": rid})

    def on_turn(self, rid: str, msg: dict) -> None:
        segments = [Segment(s["kind"], s["text"], "frontend" if s["kind"] == "paste" else "")
                    for s in msg["segments"]]
        state = run_turn(self.graph, self.session, segments, hint=msg.get("hint") or "")
        if state is None:
            raise BadMessage("the message has no text", rid)
        if state.get("error"):
            return self.error(rid, state["error"]["code"], state["error"]["message"])
        if state.get("kind") == "chat":
            return self.send({"type": "reply", "re": rid,
                              "reply": {"chat": self.session.vault.unmask(state.get("reply", ""))}})
        reply, attach = reply_of(state["released"])
        self.send({"type": "reply", "re": rid, "reply": reply, **({"attach": attach} if attach else {})})

    def on_agent(self, rid: str, msg: dict) -> None:
        """An external agent's script with the user's own words (pipeline D75): no P-LLM; the
        interpreter and the gate as for a turn, answered with a `reply` like a turn."""
        released = run_agent_script(self.session, msg["script"], msg["user_text"], msg["agent_name"])
        reply, attach = reply_of(released)
        self.send({"type": "reply", "re": rid, "reply": reply, **({"attach": attach} if attach else {})})

    def on_attach(self, rid: str, msg: dict) -> None:
        path = Path(msg["path"])
        tmp = os.environ.get("TMPDIR")
        if tmp and not path.resolve().is_relative_to(Path(tmp).resolve()):
            raise BadMessage("an attached file must be inside the session directory", rid)
        handle = self.session.attach(path, msg.get("name") or None)
        band = self.session.documents[handle].get("band") or "proceed"
        self.send({"type": "attached", "re": rid, "handle": handle, "band": band})

    def on_detach(self, rid: str, msg: dict) -> None:
        self.session.remove_documents()
        self.send({"type": "ok", "re": rid})

    def on_clear(self, rid: str, msg: dict) -> None:
        self.session.clear_conversation()
        self.graph = build(self.session)
        self.send({"type": "ok", "re": rid})

    def on_safety(self, rid: str, msg: dict) -> None:
        self.session.set_level(msg["level"])
        self.send({"type": "ok", "re": rid})

    def on_ping(self, rid: str, msg: dict) -> None:
        gateway = self.session.gateway
        out = {"ok": False, "backend": "", "model": "", "message": "this pipeline can't test a model yet"}
        if hasattr(gateway, "ping"):
            try:
                got = gateway.ping(msg["role"], msg["which"]) or {}
                out = {k: (bool(got.get(k)) if k == "ok" else str(got.get(k) or "")) for k in out}
            except PipelineError as exc:
                out["message"] = exc.message
            except Exception:  # noqa: BLE001 - a failed test call is an answer, not a crash
                log.exception("ping failed")
                out["message"] = "the test call failed"
        self.send({"type": "pong", "re": rid, **out})


def _isolate_children() -> None:
    """Every child (interpreter, readers, Playwright) inherits this: no user site-packages,
    no cwd on sys.path, no .pyc writes, caches under TMPDIR (the only writable place)."""
    sys.dont_write_bytecode = True
    os.environ.update(PYTHONNOUSERSITE="1", PYTHONSAFEPATH="1", PYTHONDONTWRITEBYTECODE="1")
    tmp = os.environ.get("TMPDIR")
    if tmp:
        os.environ.setdefault("XDG_CACHE_HOME", os.path.join(tmp, "cache"))
        os.environ.setdefault("XDG_CONFIG_HOME", os.path.join(tmp, "config"))


def main() -> int:
    out = os.fdopen(os.dup(1), "wb")
    inp = os.fdopen(os.dup(0), "rb")
    os.dup2(2, 1)
    null = os.open(os.devnull, os.O_RDONLY)
    os.dup2(null, 0)
    os.close(null)
    sys.stdout = sys.stderr
    safe_logging.setup()
    _isolate_children()
    return Server(inp, out).run()


if __name__ == "__main__":
    raise SystemExit(main())
