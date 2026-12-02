"""EngineClient: speaks docs/ENGINE-SOCKET.md (JSON lines, version 2) to a daemon's engine.sock,
answering the engine's prompts with a scripted `Answers` policy, as the *user* would.

    c = sandbox.client()                      # Answers.approve_all(sandbox) by default
    r = c.submit({"intent": "pay", "payer": "savings", "payees": ["rahul"], "amounts": ["0.01"]})
    r.ok, r.code, r.data, r.prompts[0]["prompt"]["card"]

The wire transcript (both directions) is appended to `transcript` with the keystore and policy
passwords replaced by `<keystore-password>` / `<policy-password>`.
"""
import itertools
import json
import socket
import time
from dataclasses import dataclass, field

VERSION = 2


@dataclass
class Result:
    done: dict | None                      # the full `done` (or `ready` for hello)
    prompts: list = field(default_factory=list)   # every prompt message, in order
    answers: list = field(default_factory=list)   # what was answered to each (masked)

    ok = property(lambda s: bool(s.done and s.done.get("ok")))
    code = property(lambda s: (s.done or {}).get("code"))
    message = property(lambda s: (s.done or {}).get("message"))
    data = property(lambda s: (s.done or {}).get("data"))

    def prompt_kinds(self):
        return [p["prompt"]["kind"] for p in self.prompts]

    def cards(self):
        return [p["prompt"]["card"] for p in self.prompts if p["prompt"]["kind"] == "approve"]


class Answers:
    """How prompts are answered. `fn(prompt_msg) -> answer dict | None` (None = cancel)."""

    def __init__(self, fn):
        self.fn = fn

    def __call__(self, msg):
        return self.fn(msg)

    @staticmethod
    def _user(sb, *, card=True, password=True, confirm=True, mode_pick=0):
        ks_json = None

        def fn(msg):
            nonlocal ks_json
            p = msg["prompt"]
            k = p["kind"]
            if k == "approve":
                return {"kind": "secret", "secret": sb.canaries.keystore_password} if card else {"kind": "cancel"}
            if k == "keystore_password":
                return {"kind": "secret", "secret": sb.canaries.keystore_password}
            if k == "keystore_file":
                return {"kind": "keystore", "keystore": sb.keystore_json(p["wallet"])}
            if k == "password":
                return {"kind": "secret", "secret": sb.canaries.policy_password} if password else {"kind": "cancel"}
            if k == "new_password":
                return {"kind": "secret", "secret": sb.canaries.policy_password}
            if k == "confirm":
                return {"kind": "yes" if confirm else "no"}
            if k == "stuck":
                return {"kind": "choice", "choice": "wait"}
            if k == "mode":
                return {"kind": "choice", "choice": p["options"][mode_pick]["code"]}
            return {"kind": "cancel"}
        return Answers(fn)

    @staticmethod
    def approve_all(sb):
        """Keystore password on cards, policy password on password prompts, yes on confirms,
        `wait` on stuck, the first option on `mode` (never `remember`), the keystore JSON."""
        return Answers._user(sb)

    @staticmethod
    def decline(sb=None):
        """No on confirms, cancel everything else."""
        return Answers(lambda m: {"kind": "no"} if m["prompt"]["kind"] == "confirm" else {"kind": "cancel"})

    @staticmethod
    def no_policy_password(sb):
        """Approves cards, cancels password prompts: a user who was not asked to lift a cap."""
        return Answers._user(sb, password=False)


class EngineError(Exception):
    pass


class EngineClient:
    def __init__(self, socket_path, answers=None, canaries=None, transcript=None, timeout=300):
        self.answers = answers or Answers.decline()
        self.canaries, self.transcript_path = canaries, transcript
        self.ids = itertools.count(1)
        self.s = socket.socket(socket.AF_UNIX)
        self.s.settimeout(timeout)
        self.s.connect(str(socket_path))
        self.r = self.s.makefile("rb")
        self.unsolicited = []                # engine lines that matched no open request

    # -- wire -------------------------------------------------------------------------------
    def _log(self, direction, raw):
        if not self.transcript_path:
            return
        text = raw.decode("utf-8", "replace").rstrip("\n")
        if self.canaries:
            text = self.canaries.secrets_mask(text)
        with open(self.transcript_path, "a") as f:
            f.write(json.dumps({"t": round(time.time(), 3), "dir": direction, "line": text}) + "\n")

    def raw(self, line: bytes):
        """Sends bytes as they are (framing attacks); the caller adds the newline if wanted."""
        self._log(">", line)
        self.s.sendall(line)

    def send(self, msg: dict) -> str:
        msg = dict(msg)
        msg.setdefault("id", f"h{next(self.ids)}")
        self.raw((json.dumps(msg) + "\n").encode())
        return msg["id"]

    def recv(self) -> dict:
        line = self.r.readline()
        if not line:
            raise EngineError("engine closed the connection")
        self._log("<", line)
        return json.loads(line)

    def close(self):
        try:
            self.s.close()
        except OSError:
            pass

    # -- requests ---------------------------------------------------------------------------
    def call(self, msg, answers=None) -> Result:
        """Sends `msg`, answers its prompts with `answers` (default: the client's), returns the
        Result at its `done` (or `ready`)."""
        answers = answers or self.answers
        mid = self.send(msg)
        res = Result(None)
        while True:
            m = self.recv()
            if m.get("re") != mid and m.get("type") != "prompt":
                self.unsolicited.append(m)
                continue
            if m["type"] in ("done", "ready"):
                res.done = m
                return res
            res.prompts.append(m)
            ans = answers(m) or {"kind": "cancel"}
            masked = json.loads(self.canaries.secrets_mask(json.dumps(ans))) if self.canaries else ans
            res.answers.append(masked)
            self.send({"type": "answer", "re": m["id"], "answer": ans})

    def hello(self, version=VERSION) -> Result:
        return self.call({"type": "hello", "version": version})

    @staticmethod
    def stamp(request: dict, prompt="harness") -> dict:
        """Fills `requested_at` and meta 102 if missing; never overwrites."""
        r = dict(request)
        r.setdefault("requested_at", int(time.time()))
        meta = dict(r.get("meta") or {})
        meta.setdefault("102", prompt)
        r["meta"] = meta
        return r

    def submit(self, request, attachments=None, stamp=True, answers=None) -> Result:
        msg = {"type": "submit", "request": self.stamp(request) if stamp else request}
        if attachments:
            msg["attachments"] = attachments
        return self.call(msg, answers)

    def sequence(self, steps, stamp=True, answers=None) -> Result:
        """`steps`: requests, or {request, attachments} dicts."""
        out = []
        for s in steps:
            s = s if "request" in s else {"request": s}
            out.append({**s, "request": self.stamp(s["request"]) if stamp else s["request"]})
        return self.call({"type": "sequence", "steps": out}, answers)

    def query(self, what, **fields) -> Result:
        return self.call({"type": "query", "query": {"what": what, **fields}})

    def strike(self, why) -> Result:
        return self.call({"type": "strike", "why": why})

    # -- the former admin ops, as intents (D135) --------------------------------------------
    def settings(self, action, **kw):
        return self.submit({"intent": "settings", "action": action}, **kw)

    def preferences(self, **prefs):
        return self.submit({"intent": "preferences", **prefs})

    def directory(self, *changes, **kw):
        return self.submit({"intent": "directory", "changes": list(changes)}, **kw)

    def network(self, action, network, **kw):
        return self.submit({"intent": "network", "action": action, "network": network, **kw})

    def tx_control(self, action, **kw):
        return self.submit({"intent": "tx_control", "action": action, **kw})

    def mandate(self, payer, action, mandates=None, **kw):
        req = {"intent": "mandate", "payer": payer, "action": action, **kw}
        if mandates is not None:
            req["mandates"] = mandates
        return self.submit(req)

    def deposit(self, payer, action, **kw):
        return self.submit({"intent": "deposit", "payer": payer, "action": action, **kw})

    def pay(self, payees, amounts, payer="savings", **kw):
        if isinstance(payees, str):
            payees, amounts = [payees], [amounts]
        return self.submit({"intent": "pay", "payer": payer, "payees": payees, "amounts": amounts, **kw})
