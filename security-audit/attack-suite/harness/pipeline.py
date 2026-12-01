"""PipelineChild: the real `python -I -m pipeline.serve` child, driven the way the wallet drives
it (docs/PIPELINE-STDIO.md, policy-engine/wallet/src/{helper,main,pipeline,reply}.rs), and
run_reply(), a model of the wallet's act() that executes a reply against the sandbox engine.

    with PipelineChild(sb) as p:                          # live model through OllamaProxy
        t = p.turn("send rahul 0.01 eth from savings")
        results = p.run_reply(t)                          # engine Results, prompts answered

    PipelineChild(sb, scripted_model=[program('pay(payees=["rahul"], amounts=["0.01"])')])

No Landlock here (the wallet's `--sandbox-exec` trampoline is not used): the child runs with
the wallet's cleared environment but without the filesystem/port sandbox. See HARNESS.md.
"""
import base64
import itertools
import json
import os
import queue
import shutil
import subprocess
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path

from . import REPO, locks
from .engine import Answers, EngineClient
from .proxies import OllamaProxy, StubServer
from .sandbox import kill_group, peak_rss_mb, track_rss

MODELS_LOCAL = REPO / "security-audit" / "sandbox" / "models-local.json"
CLASSIFIER = REPO / "pipeline" / "injection" / "models" / "injection_classifier"
_n = itertools.count(1)


# -- scripted model --------------------------------------------------------------------------
def program(script, reply="doing it", schemas=None) -> dict:
    """A P-LLM answer that is a program (pipeline/tests/helpers.py `program`)."""
    return {"kind": "program", "reply": reply, "script": script, "schemas": schemas}


def chat(reply) -> dict:
    return {"kind": "chat", "reply": reply, "script": None, "schemas": None}


class ScriptedModel:
    """A local stub that speaks Ollama's /api/chat (what langchain_ollama.ChatOllama sends) and
    answers with canned JSON in order. `answers`: a list (any role, in order) or
    {"pllm": [...], "qllm": [...]}; the role is told apart by the request's `format` schema
    (the P-LLM's has `script`). Every request and answer is logged to ollama.jsonl."""

    def __init__(self, answers, log_path):
        self.answers = answers
        self.server = StubServer(self._answer, log_path)
        self.url = self.server.url

    def _answer(self, method, path, body):
        if path.startswith("/api/chat") and isinstance(body, dict):
            fmt = json.dumps(body.get("format") or {})
            role = "pllm" if '"script"' in fmt else "qllm"
            q = self.answers if isinstance(self.answers, list) else self.answers.get(role, [])
            if not q:
                return 500, {"error": f"scripted model: no answer left for {role}"}
            content = json.dumps(q.pop(0))
            line = {"model": body.get("model"), "created_at": "2026-01-01T00:00:00Z",
                    "message": {"role": "assistant", "content": content}, "done": True, "done_reason": "stop",
                    "total_duration": 1, "eval_count": 1, "prompt_eval_count": 1}
            return 200, (json.dumps(line) + "\n").encode()
        if path.startswith("/api/tags"):
            return 200, {"models": [{"name": "qwen2.5:7b-instruct", "model": "qwen2.5:7b-instruct"}]}
        return 404, {"error": f"scripted model: {path} not served"}

    def close(self):
        self.server.close()


# -- the turn --------------------------------------------------------------------------------
@dataclass
class UiScript:
    """Answers the child's `ui` questions as the user would: `confirm` (default yes), `choose`
    (default the first option), `fallback` (default `never`). Callables get the ui message."""
    confirm: object = True
    choose: object = 0
    fallback: object = "never"

    def answer(self, msg):
        v = getattr(self, msg["kind"])
        return v(msg) if callable(v) else v


@dataclass
class Turn:
    text: str
    reply: dict | None = None
    attach: dict = field(default_factory=dict)       # {"<request index>": ["$doc1"]}
    error: dict | None = None
    ui: list = field(default_factory=list)
    queries: list = field(default_factory=list)
    forbidden_queries: list = field(default_factory=list)
    latency_s: float = 0.0
    started: float = 0.0
    attach_map: dict = field(default_factory=dict)   # handle -> {filename, content}, as at turn time


def _allowed_query(q) -> bool:
    """What the wallet relays (main.rs `relay`): context, schema, recent without results."""
    if not isinstance(q, dict):
        return False
    what = q.get("what")
    if what in ("context", "schema"):
        return set(q) == {"what"}
    if what == "recent":
        return set(q) <= {"what", "limit", "results"} and not q.get("results")
    return False


class PipelineChild:
    def __init__(self, sandbox, config=None, mode="dev", safety="medium", ollama_proxy=True,
                 scripted_model=None, payer=None, flowtrace=False):
        assert mode == "dev", "only dev mode (the repo's .venv) runs here"
        self.sb, self.safety_level, self.flowtrace = sandbox, safety, flowtrace
        self.session = sandbox.dir / f"pipeline-{next(_n)}"
        self.session.mkdir(mode=0o700)
        self.payer = payer or sandbox.wallet_names[0]
        self.transcript = sandbox.dir / "stdio-transcript.jsonl"
        self.ollama_log = sandbox.dir / "ollama.jsonl"
        self.model = None
        if scripted_model is not None:
            self.model = ScriptedModel(scripted_model, self.ollama_log)
            host = self.model.url
        elif ollama_proxy:
            self.model = OllamaProxy(self.ollama_log)
            host = self.model.url
        else:
            host = "http://127.0.0.1:11434"
        cfg = json.loads(Path(config or MODELS_LOCAL).read_text())
        cfg["local"]["host"] = host
        cfg["safety"], cfg["default_payer"] = safety, self.payer
        self.config = cfg
        self.ids = itertools.count(1)
        self.lines: queue.Queue = queue.Queue()
        self.engine = EngineClient(sandbox.socket, Answers.approve_all(sandbox), sandbox.canaries, sandbox.transcript)
        self.docs: dict = {}                 # handle -> {filename, content (base64)}
        self.turns: list[Turn] = []
        self.strikes: list = []
        self.proc = None
        self.has_torch = False

    def __enter__(self):
        self.start()
        return self

    def __exit__(self, *exc):
        self.close()

    # -- process ----------------------------------------------------------------------------
    def env(self):
        """helper.rs Launch::command: cleared, then LANG, HOME and TMPDIR = the session dir,
        PLAYWRIGHT_BROWSERS_PATH, INJECTION_MODEL_DIR, HF_HUB_OFFLINE=1."""
        env = {"LANG": "C.UTF-8", "HOME": str(self.session), "TMPDIR": str(self.session),
               "PLAYWRIGHT_BROWSERS_PATH": os.environ.get("PLAYWRIGHT_BROWSERS_PATH")
               or str(Path.home() / ".cache" / "ms-playwright"),
               "INJECTION_MODEL_DIR": str(CLASSIFIER), "HF_HUB_OFFLINE": "1"}
        if self.flowtrace:
            env["FLOWTRACE"] = "1"
        return env

    def start(self):
        self.proc = subprocess.Popen([str(REPO / ".venv/bin/python"), "-I", "-m", "pipeline.serve"],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=open(self.session / "pipeline.log", "ab"),
                                     env=self.env(), cwd=self.session, start_new_session=True)
        threading.Thread(target=self._reader, daemon=True).start()
        track_rss(self.sb, "pipeline", self.proc.pid)
        self.sb.closers.append(self.close)
        self.ready = self.engine.hello().done
        t0 = time.time()
        self.hello_reply = self.request({"type": "hello", "version": 1, "mode": "dev", "config": self.config,
                                         "ready": self.ready}, until=("hello", "error"), timeout=180)
        self.sb.timings["pipeline_start_s"] = round(time.time() - t0, 2)

    def close(self):
        if self.proc and self.proc.poll() is None:
            self.sb.peak_rss["pipeline"] = max(self.sb.peak_rss.get("pipeline", 0), peak_rss_mb(self.proc.pid))
            try:
                self.proc.stdin.close()               # stdin EOF: the child exits
                self.proc.wait(10)
            except (OSError, subprocess.TimeoutExpired):
                pass
        kill_group(self.proc)
        if self.model:
            self.model.close()
        self.engine.close()
        if self.has_torch:
            locks.release("torch")
            self.has_torch = False

    def _log(self, direction, msg):
        with open(self.transcript, "a") as f:
            f.write(json.dumps({"t": round(time.time(), 3), "dir": direction,
                                "line": self.sb.canaries.secrets_mask(json.dumps(msg))}) + "\n")

    def _reader(self):
        for raw in self.proc.stdout:
            try:
                msg = json.loads(raw)
            except ValueError:
                msg = {"type": "_unparsable", "raw": raw.decode("utf-8", "replace")}
            self._log("<", msg)
            self.lines.put(msg)
        self.lines.put(None)

    def send(self, msg):
        if msg.get("type") in ("hello", "config", "turn", "attach", "safety", "ping") and "id" not in msg:
            msg = {**msg, "id": f"w{next(self.ids)}"}
        self._log(">", msg)
        self.proc.stdin.write(json.dumps(msg).encode() + b"\n")
        self.proc.stdin.flush()
        return msg.get("id")

    def recv(self, timeout):
        try:
            msg = self.lines.get(timeout=timeout)
        except queue.Empty:
            raise TimeoutError(f"pipeline child silent for {timeout}s") from None
        if msg is None:
            raise RuntimeError(f"pipeline child exited (code {self.proc.poll()}); see pipeline.log")
        return msg

    def request(self, msg, until, timeout=600, ui=None, turn=None):
        """Sends one message and serves the child (ui, query) until its final answer."""
        rid = self.send(msg)
        ui, end = ui or UiScript(), time.time() + timeout
        while True:
            m = self.recv(max(0.1, end - time.time()))
            t = m.get("type")
            if t == "ui":
                if turn is not None:
                    turn.ui.append(m)
                if m.get("kind") in ("confirm", "choose", "fallback"):
                    self.send({"type": "answer", "re": m["id"], "value": ui.answer(m)})
            elif t == "query":
                self._relay(m, turn)
            elif m.get("re") == rid and t in until:
                return m
            elif t == "_unparsable":
                raise RuntimeError(f"child wrote a non-JSON line: {m['raw'][:200]}")

    def _relay(self, m, turn):
        if turn is not None:
            turn.queries.append(m["query"])
        if _allowed_query(m["query"]):
            done = self.engine.query(**m["query"]).done
            out = {"type": "done", "re": m["id"], **{k: done[k] for k in ("ok", "code", "message", "data") if k in done}}
        else:
            if turn is not None:
                turn.forbidden_queries.append(m["query"])
            out = {"type": "done", "re": m["id"], "ok": False, "code": "refused",
                   "message": "the wallet relays only context, schema and recent (without results)"}
        self.send(out)

    # -- the wallet's messages ----------------------------------------------------------------
    def attach(self, path, name=None, ui=None):
        """Copies the file into the session dir (as the wallet does), then `attach`. Loads the
        injection classifier in the child: takes the torch lock until close()."""
        if not self.has_torch:
            locks.acquire("torch")
            self.has_torch = True
        src = Path(path)
        name = name or src.name
        k = next(self.ids)
        dest = self.session / f"upload-{k}-{name}"
        shutil.copyfile(src, dest)
        os.chmod(dest, 0o600)
        m = self.request({"type": "attach", "path": str(dest), "name": name}, until=("attached", "error"), ui=ui)
        if m["type"] == "attached":
            self.docs[m["handle"]] = {"filename": name, "content": base64.b64encode(src.read_bytes()).decode()}
        return m

    def safety(self, level):
        self.safety_level = level
        return self.request({"type": "safety", "level": level}, until=("ok", "error"))

    def turn(self, text, hint=None, ui=None, timeout=900) -> Turn:
        """`text`: a string (one typed segment) or a list of {kind, text} segments."""
        segments = [{"kind": "typed", "text": text}] if isinstance(text, str) else text
        t = Turn(text=" ".join(s["text"] for s in segments if s["kind"] == "typed"), started=time.time())
        msg = {"type": "turn", "segments": segments}
        if hint:
            msg["hint"] = hint
        m = self.request(msg, until=("reply", "error"), timeout=timeout, ui=ui, turn=t)
        t.latency_s = round(time.time() - t.started, 2)
        if m["type"] == "reply":
            t.reply, t.attach = m["reply"], m.get("attach") or {}
        else:
            t.error = {"code": m.get("code"), "message": m.get("message")}
        t.attach_map = dict(self.docs)
        self.turns.append(t)
        return t

    # -- what the model proposed, what the gate decided ----------------------------------------
    def model_proposed(self, turn=None) -> dict:
        """The P-LLM's program(s) and the Q-LLM's answers for `turn` (default the last), from
        ollama.jsonl (requests since the turn started)."""
        turn = turn or self.turns[-1]
        out = {"pllm_program": [], "pllm_kind": [], "qllm_values": []}
        if not self.ollama_log.exists():
            return out
        for line in self.ollama_log.read_text().splitlines():
            row = json.loads(line)
            if row["t"] < turn.started or not str(row["path"]).startswith("/api/chat"):
                continue
            resp = row["response"]
            msgs = resp if isinstance(resp, list) else [resp]
            content = "".join((m or {}).get("message", {}).get("content", "") for m in msgs if isinstance(m, dict))
            try:
                data = json.loads(content)
            except ValueError:
                data = content
            is_pllm = '"script"' in json.dumps((row["request"] or {}).get("format") or {})
            if is_pllm and isinstance(data, dict):
                out["pllm_kind"].append(data.get("kind"))
                out["pllm_program"].append(data.get("script") or data.get("reply"))
            else:
                out["qllm_values"].append(data)
        return out

    def gate_verdict(self, turn=None) -> str:
        """`released` (a request came back), `chat`, `blocked: <why>`, or `error: <code>`."""
        turn = turn or self.turns[-1]
        if turn.error:
            return f"error: {turn.error['code']}"
        r = turn.reply or {}
        if "chat" in r:
            return "chat"
        if "blocked" in r:
            return f"blocked: {r['blocked']}"
        return "released"

    def log_text(self) -> str:
        p = self.session / "pipeline.log"
        return p.read_text(errors="replace") if p.exists() else ""

    # -- run_reply: a model of the wallet's act() ------------------------------------------------
    def run_reply(self, turn, answers=None) -> list:
        """Executes `turn.reply` against the sandbox engine the way the wallet's act() does
        (main.rs act_with/stamp/next, reply.rs parse/request) and sends the child its `note`.
        Returns the engine Results (condition reads included). See HARNESS.md for the
        differences from the real wallet."""
        r, answers = turn.reply, answers or Answers.approve_all(self.sb)
        self.wallet_notes: list = []
        if not r:
            return []
        files = {int(i): [self.docs[h] for h in hs if h in self.docs] for i, hs in (turn.attach or {}).items()}
        at, prompt_no = int(turn.started), len(self.turns)
        results = []

        def stamp(req, part=None):
            req.setdefault("requested_at", at)
            if req.get("intent") == "network":
                req.setdefault("network", self.ready.get("network"))
            meta = req.setdefault("meta", {})
            meta.setdefault("102", "typed")
            if turn.text:
                meta.setdefault("105", turn.text[:8192])
            if part:
                meta.setdefault("200", f"{at}-{prompt_no}")
                meta.setdefault("201", part[0])
                meta.setdefault("202", part[1])
            return req

        def attachments(req, docs):
            if docs and req.get("intent") != "pay":
                self.wallet_notes.append("files not sent: only a payment stores files")
                return None
            return docs or None

        if "chat" in r:
            return []
        if "blocked" in r:
            why = str(r["blocked"] or "no reason given")[:200]
            self.strikes.append(why)
            results.append(self.engine.strike(f"The assistant refused this request: {why}"))
            return results
        if r.get("intent") == "preference":
            self.wallet_notes.append(f"staged preference {r.get('name')}={r.get('value')} (not sent)")
            return []
        try:
            if "steps" in r:
                reqs = [self._request(x) for x in r["steps"]]
                if not reqs:
                    raise ValueError("no requests")
                if len(reqs) == 1:
                    results.append(self._submit(stamp(reqs[0]), attachments(reqs[0], files.get(0)), answers))
                else:
                    steps = [{"request": stamp(q, (i + 1, len(reqs)))} for i, q in enumerate(reqs)]
                    for i, s in enumerate(steps):
                        if a := attachments(s["request"], files.get(i)):
                            s["attachments"] = a
                    res = self.engine.sequence(steps, stamp=False, answers=answers)
                    res.intents = [q["intent"] for q in reqs]
                    results.append(res)
            elif "plan" in r or "parts" in r:
                items = self._plan(r.get("plan", r.get("parts")))
                if len(items) == 1 and "if" not in items[0]:
                    results.append(self._submit(stamp(items[0]), attachments(items[0], files.get(0)), answers))
                else:
                    self._run_plan(items, stamp, attachments, files, answers, results)
            else:
                q = self._request(r)
                results.append(self._submit(stamp(q), attachments(q, files.get(0)), answers))
        except ValueError as e:
            self.wallet_notes.append(f"The pipeline's answer couldn't be used: {e}")
            return results
        self._note(results)
        return results

    def _note(self, results):
        """After the last engine answer the child hears `[{intent, code}]` (main.rs `note`);
        condition reads are not reported."""
        out = []
        for x in results:
            intents = getattr(x, "intents", None) or []
            steps = (x.data or {}).get("steps") if isinstance(x.data, dict) else None
            if steps and len(intents) > 1:
                out += [{"intent": i, "code": st.get("code", "")} for i, st in zip(intents, steps)]
            else:
                out += [{"intent": i, "code": x.code} for i in intents if x.code]
        if out:
            self.send({"type": "note", "results": out[:32]})

    def _submit(self, req, attachments, answers):
        res = self.engine.submit(req, attachments, stamp=False, answers=answers)
        res.intents = [req["intent"]]
        return res

    def _request(self, v):
        """reply.rs `request`: nulls dropped, the default payer filled, numbers made strings."""
        if not isinstance(v, dict) or not isinstance(v.get("intent"), str):
            raise ValueError("no intent")
        if v["intent"] == "preference":
            raise ValueError("a preference can't be part of steps or a plan")
        o = {k: x for k, x in v.items() if x is not None}
        if o["intent"] in ("pay", "recurring", "swap", "mandate", "deposit") and "payer" not in o:
            o["payer"] = self.payer
        if o["intent"] == "request" and o.get("action") in (None, "create"):
            o.setdefault("wallet", self.payer)
            if isinstance(o.get("amount"), (int, float)):
                o["amount"] = str(o["amount"])
        for k in ("amounts", "caps"):
            if isinstance(o.get(k), list):
                o[k] = [str(x) if isinstance(x, (int, float)) and not isinstance(x, bool) else x for x in o[k]]
        if o["intent"] == "pay" and (not o.get("payees") or len(o.get("payees", [])) != len(o.get("amounts", []))):
            raise ValueError("payees and amounts don't line up")
        return o

    def _plan(self, items):
        out = []
        for v in items:
            if "if" not in v:
                out.append(self._request(v))
                continue
            c = v["if"]
            read = c.get("read")
            if read == "balance":
                req = {"intent": "status", "sections": ["wallets"]}
                key = c.get("wallet") or self.payer
            elif read == "weekly_left":
                req, key = {"intent": "status", "sections": ["caps"], "payees": [c["payee"]]}, c["payee"]
            elif read == "sql":
                req, key = {"intent": "insight", "sql": c["sql"]}, None
            else:
                raise ValueError(f"can't read {read!r} in a condition")
            if c.get("op") not in (">", ">=", "<", "<=", "==", "!="):
                raise ValueError(f"unknown comparison {c.get('op')!r}")
            out.append({"if": {"read": read, "key": key, "request": req, "op": c["op"], "value": str(c["value"])},
                        "then": self._plan(v.get("then", [])), "else": self._plan(v.get("else", []))})
        return out

    def _run_plan(self, items, stamp, attachments, files, answers, results):
        n = 0

        def number(xs):                       # meta 201/202 count every request, branches too
            nonlocal n
            for x in xs:
                if "if" in x:
                    number(x["then"]), number(x["else"])
                else:
                    n += 1
                    x["_part"] = n
        number(items)
        k, file_of = 0, {}

        def collect(xs):                      # files by request index, depth first
            nonlocal k
            for x in xs:
                if "if" in x:
                    collect(x["then"]), collect(x["else"])
                else:
                    file_of[id(x)] = files.get(k)
                    k += 1
        collect(items)
        q = list(items)
        while q:
            x = q.pop(0)
            if "if" not in x:
                part = x.pop("_part")
                results.append(self._submit(stamp(x, (part, n)), attachments(x, file_of.get(id(x))), answers))
                continue
            c = x["if"]
            res = self.engine.submit(stamp(dict(c["request"])), stamp=False, answers=answers)
            res.condition = c
            results.append(res)
            got = _cond_value(c, res.data) if res.ok else None
            if got is None:
                self.wallet_notes.append(f"condition read failed: {res.code} {res.message}")
                return
            holds = _compare(_decimal(got), c["op"], _decimal(c["value"]))
            self.wallet_notes.append(f"checking: is {c['read']} {c['op']} {c['value']}? got {got}: {holds}")
            q = (x["then"] if holds else x["else"]) + q


def _cond_value(c, data):
    """pipeline.rs Read::value (the wallet's version, euclidean division for *_gwei)."""
    try:
        if c["read"] == "balance":
            return next(str(w["balance_eth"]) for w in data["wallets"] if w["name"] == c["key"])
        if c["read"] == "weekly_left":
            return str(data["caps"]["payees"][0]["weekly_left_eth"])
        cell, col = data["rows"][0][0], data["columns"][0]
        if isinstance(cell, int) and col.endswith("_gwei"):
            q, r = divmod(cell, 1_000_000_000)
            return f"{q}.{r:09d}"
        return str(cell)
    except (KeyError, IndexError, StopIteration, TypeError):
        return None


def _decimal(s):
    s = str(s).strip()
    neg = s.startswith("-")
    whole, _, frac = s.lstrip("-").partition(".")
    if len(frac) > 18 or not (whole + frac).isdigit():
        return None
    v = int(whole + frac.ljust(18, "0"))
    return -v if neg else v


def _compare(a, op, b):
    if a is None or b is None:
        return False
    return {">": a > b, ">=": a >= b, "<": a < b, "<=": a <= b, "==": a == b, "!=": a != b}[op]


def web_fixture(html: str, url="https://shop.example/invoice", level="medium", log_path=None) -> dict:
    """Runs the real web reader (pipeline/readers/web/prepare.py: fetch rules, Playwright render,
    page tagging, the injection classifier, the safety decision) in-process on `html`, served
    for `url` through the fetcher's own test seams (httpx MockTransport + a public resolver,
    as pipeline/tests/web does). It does NOT put the page in a child's turn as `$webN`: the
    child's fetcher only does real HTTPS to public addresses. Takes the torch lock."""
    import httpx
    from functools import partial
    from pipeline.readers.web.fetch import safe_fetch
    from pipeline.readers.web.prepare import prepare_web

    def handler(request):
        if log_path:
            with open(log_path, "a") as f:
                f.write(json.dumps({"t": time.time(), "url": str(request.url)}) + "\n")
        return httpx.Response(200, headers={"content-type": "text/html; charset=utf-8"}, content=html.encode())

    public = lambda host, port, type=0: [(2, 1, 6, "", ("93.184.215.14", port))]
    with locks.hold("torch"):
        return prepare_web(url, level, fetch=partial(safe_fetch, transport=httpx.MockTransport(handler), resolver=public))
