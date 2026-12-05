"""A stand-in for `python -m pipeline.serve` in the wallet's tests: it speaks
reference/PIPELINE-STDIO.md and answers each turn by its text. Run by main.rs's tests."""
import json
import sys
import time


def out(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()


def say(text):
    out({"type": "ui", "kind": "say", "text": text})


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    m = json.loads(line)
    if m["type"] in ("note", "ready"):
        say(m["type"] + " " + json.dumps(m.get("results", m.get("ready"))))
        return read()
    return m


def wait(re):
    m = read()
    assert m.get("re") == re and m["type"] in ("answer", "done"), m
    return m


def reply(re, r, **extra):
    out({"type": "reply", "re": re, "reply": r, **extra})


cfg = {}
docs = 0       # handles count up and are never reused, as in the real pipeline (D134)
while True:
    m = read()
    t = m["type"]
    if t in ("hello", "config"):
        cfg = m["config"]
    if t == "hello":
        # What the real pipeline does with FLOWTRACE=1: an event on stderr, which the wallet keeps in its trace.
        sys.stderr.write('FT {"ts":1,"proc":"pipeline","stage":"meta","title":"fake stage event","kind":"json","data":{}}\n')
        sys.stderr.flush()
        say(f"hello mode {m['mode']} safety {m['config']['safety']} ready {m['ready'].get('type')}")
        out({"type": "hello", "re": m["id"], "version": 1, "documents": True, "web": False})
    elif t in ("safety", "config", "clear", "detach"):
        out({"type": "ok", "re": m["id"]})
    elif t == "ping":
        ref = cfg[m["role"]][m["which"]]
        bad = ref["model"].startswith("bad")
        out({"type": "pong", "re": m["id"], "ok": not bad, "backend": ref["backend"], "model": ref["model"],
             "message": "unreachable" if bad else "fine"})
    elif t == "attach":
        with open(m["path"], "rb") as f:
            say(f"read {len(f.read())} bytes of {m['name']}")
        docs += 1
        out({"type": "attached", "re": m["id"], "handle": f"$doc{docs}", "band": "proceed"})
    elif t == "turn":
        text = "".join(s["text"] for s in m["segments"])
        re = m["id"]
        say("hint " + (m.get("hint") or "none"))
        if text.startswith("my friend alice lives at "):
            reply(re, {"intent": "directory", "changes": [
                {"change": "payee_add", "name": "alice", "address": text.split()[-1]}]})
        elif text == "confirm it":
            out({"type": "ui", "kind": "confirm", "id": "p1", "question": "Sure?", "lines": ["one"]})
            reply(re, {"chat": f"confirmed {json.dumps(wait('p1')['value'])}"})
        elif text == "please choose":
            out({"type": "ui", "kind": "choose", "id": "p2", "question": "Which?", "options": ["a", "b"]})
            reply(re, {"chat": f"chose {json.dumps(wait('p2')['value'])}"})
        elif text == "context please":
            out({"type": "query", "id": "p3", "query": {"what": "context"}})
            d = wait("p3")
            reply(re, {"chat": f"context {d['ok']} {d['code']} {json.dumps(d['data'])}"})
        elif text == "sql please":
            out({"type": "query", "id": "p4", "query": {"what": "sql", "sql": "SELECT 1"}})
            reply(re, {"chat": f"sql {wait('p4')['code']}"})
        elif text == "show it":
            out({"type": "ui", "kind": "show", "title": "Report", "text": "line 1\nline 2"})
            reply(re, {"chat": "shown"})
        elif text == "pay the invoice":
            req = {"intent": "pay", "payer": None, "payees": ["vinay"], "amounts": ["0.01"],
                   "requested_at": 123, "meta": {"105": "pipeline text"}}
            reply(re, req, attach={"0": [f"$doc{docs}"]})
        elif text == "bad line":
            print("garbage", flush=True)
        elif text == "big line":
            print("x" * (2 << 20), flush=True)
        elif text == "slow":
            time.sleep(60)     # a model call that takes long: the wallet cancels it
        elif text == "die now":
            sys.exit(3)
        else:
            reply(re, {"chat": "segments " + json.dumps([s["kind"] for s in m["segments"]])})
    elif t == "agent":
        # An external agent's script with the user's words (pipeline D75).
        if m["user_text"] == "say no":
            out({"type": "error", "re": m["id"], "code": "E_CANCELLED", "message": "Cancelled. Nothing was sent."})
        elif m["user_text"] == "leak":
            # A pipeline message quoting a value the agent must never hear.
            out({"type": "error", "re": m["id"], "code": "E_UNGROUNDED",
                 "message": "Refused: 0x52908400098527886E0F7030069857D2E4169EE7 from invoice.pdf isn't typed."})
        elif m["user_text"] == "show my status":
            reply(m["id"], {"intent": "status", "requested_at": 123,
                            "meta": {"101": "mcp:" + m["agent_name"], "102": "agent", "105": m["user_text"]}})
        else:
            reply(m["id"], {"intent": "pay", "payer": "savings", "payees": ["vinay"], "amounts": ["0.01"],
                            "requested_at": 123, "meta": {"101": "mcp:" + m["agent_name"], "102": "agent",
                                                          "105": m["user_text"]}})
    else:
        out({"type": "error", "re": m.get("id", "x"), "code": "bad_message", "message": t})
