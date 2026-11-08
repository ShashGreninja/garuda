"""Local review UI (http://127.0.0.1:8765). Same Pipeline as the CLI; adds nothing to its authority.

Run:  python -m pipeline.web.app   (LLM_BACKEND=mock for an offline demo)

* Binds to 127.0.0.1 only; Host header must be localhost. CSRF token per session; strict CSP.
* Drafts live in memory for 10 minutes, keyed by an unguessable id; approval must quote the
  draft digest, so a stale or swapped draft cannot be approved.
* It writes policy-engine files into ./out/web/; it never signs or broadcasts.
* The "pasted content" box is untrusted, exactly like an attachment (typed vs pasted split,
  idea from branch f0101_web_extract_and_detect_cpy_paste).
"""
from __future__ import annotations

import io
import json
import secrets
import time
from pathlib import Path

from flask import Flask, abort, render_template, request, send_file, session

from ..config import Settings
from ..core import output, review
from ..core.audit import Audit, hash_id
from ..core.directory import Directory
from ..core.present import render
from ..core.values import Trust, wei_to_eth_str
from ..errors import PipelineStop
from ..ingest import load_bytes, load_url
from ..llm.backends import make_backend
from ..orchestrator import Pipeline

cfg = Settings()
app = Flask(__name__)
app.secret_key = secrets.token_bytes(32)
app.config.update(MAX_CONTENT_LENGTH=cfg.max_file_bytes + 200_000, SESSION_COOKIE_SAMESITE="Strict",
                  SESSION_COOKIE_HTTPONLY=True)
DRAFTS: dict[str, tuple[float, object]] = {}
OUT_DIR = Path("out/web")


def _pipeline() -> Pipeline:
    directory = Directory.load(app.config.get("DIRECTORY"))
    return Pipeline(cfg, directory, make_backend(cfg.backend, cfg.pllm_model, cfg),
                    make_backend(cfg.backend, cfg.qllm_model, cfg), Audit(cfg.state_dir))


@app.before_request
def guard():
    if request.host.split(":")[0] not in ("127.0.0.1", "localhost"):
        abort(400)
    session.setdefault("csrf", secrets.token_hex(24))
    if request.method == "POST" and not secrets.compare_digest(session["csrf"], request.form.get("csrf", "")):
        abort(403)
    now = time.monotonic()
    for k in [k for k, (exp, _) in DRAFTS.items() if exp < now]:
        DRAFTS.pop(k, None)


@app.after_request
def headers(resp):
    resp.headers.update({"Cache-Control": "no-store", "X-Frame-Options": "DENY", "X-Content-Type-Options": "nosniff",
                         "Referrer-Policy": "no-referrer",
                         "Content-Security-Policy": "default-src 'self'; style-src 'unsafe-inline'; "
                                                    "frame-ancestors 'none'; form-action 'self'"})
    return resp


def _view(draft) -> dict:
    trust = {Trust.USER_TYPED: "typed by you", Trust.TRUSTED_DIRECTORY: "saved contact",
             Trust.USER_CONFIRMED: "confirmed", Trust.UNTRUSTED_DOCUMENT: "UNTRUSTED - from document"}
    return {"payer": draft.payer, "payer_address": draft.payer_address, "total": wei_to_eth_str(draft.total_wei),
            "digest": draft.digest, "code_len": 8, "requires_review": draft.requires_review,
            "needs_total": review.needs_total(draft),
            "transfers": [{"i": i, "amount": t.amount_eth, "address": t.payee_address, "name": t.payee_name,
                           "payee_trust": trust[t.payee.trust], "payee_label": t.payee.label,
                           "amount_trust": trust[t.amount.trust], "amount_label": t.amount.label,
                           "untrusted": t.payee.trust is Trust.UNTRUSTED_DOCUMENT,
                           "evidence": (t.payee.evidence or t.amount.evidence),
                           "amount_evidence": t.amount.evidence if t.amount.evidence and t.payee.evidence
                           and t.amount.evidence.line != t.payee.evidence.line else None,
                           "flags": t.flags} for i, t in enumerate(draft.transfers)],
            "flags": draft.flags, "excluded": draft.excluded, "text": render(draft)}


@app.get("/")
def home():
    directory = Directory.load(app.config.get("DIRECTORY"))
    return render_template("index.html", payers=sorted(directory.payers), contacts=sorted(directory.payees),
                           backend=cfg.backend, csrf=session["csrf"])


@app.post("/prepare")
def prepare():
    pipe = _pipeline()
    docs = []
    try:
        f = request.files.get("file")
        if f and f.filename:
            docs.append(load_bytes(f.read(cfg.max_file_bytes + 1), f.filename, cfg, handle="$doc1"))
        url = request.form.get("url", "").strip()
        if url:
            d, egress = load_url(url, cfg, handle=f"$doc{len(docs) + 1}")
            pipe.audit.log("egress", kind="web_fetch", **egress)
            docs.append(d)
        pasted = request.form.get("pasted", "")
        if pasted.strip():
            docs.append(load_bytes(pasted.encode(), "pasted-text", cfg, handle=f"$doc{len(docs) + 1}", kind_hint="paste"))
    except PipelineStop as exc:
        return render_template("result.html", status="rejected", message=str(exc), csrf=session["csrf"]), 400
    res = pipe.prepare(request.form.get("prompt", ""), docs, request.form.get("payer") or None)
    if res.status != "draft":
        return render_template("result.html", status=res.status, message=res.message, csrf=session["csrf"],
                               trace=res.trace), 200
    key = secrets.token_urlsafe(18)
    DRAFTS[key] = (time.monotonic() + 600, res.draft)
    return render_template("review.html", d=_view(res.draft), key=key, csrf=session["csrf"], trace=res.trace,
                           trace_json=json.dumps(res.trace, indent=2, default=str)[:6000])


@app.post("/approve")
def approve():
    key = request.form.get("key", "")
    item = DRAFTS.get(key)
    if not item:
        return render_template("result.html", status="rejected", message="Draft expired or unknown. Prepare it again.",
                               csrf=session["csrf"]), 400
    draft = item[1]
    if request.form.get("digest") != draft.digest:
        return render_template("result.html", status="rejected", message="Stale draft.", csrf=session["csrf"]), 400
    if draft.requires_review:
        suffixes = {c.index: request.form.get(f"suffix{c.index}", "") for c in review.challenges(draft)}
        problems = review.verify(draft, suffixes, request.form.get("code", ""), request.form.get("total", ""))
        if problems:
            return render_template("review.html", d=_view(draft), key=key, csrf=session["csrf"], problems=problems,
                                   trace={}, trace_json=""), 400
        draft.approved_digest = draft.digest
        draft.bind_all()
    DRAFTS.pop(key, None)
    fmt = request.form.get("format", "engine")
    if fmt not in output.FORMATS:
        abort(400)
    target = OUT_DIR / f"{time.strftime('%Y%m%d-%H%M%S')}-{draft.digest[:8]}"
    paths = output.write(draft, target.with_suffix(".json") if len(draft.transfers) == 1 else target, fmt)
    Audit(cfg.state_dir).log("output", files=[str(p) for p in paths], format=fmt, digest=hash_id(draft.approved_digest or draft.digest), via="web")
    if len(paths) == 1:
        return send_file(io.BytesIO(paths[0].read_bytes()), mimetype="application/json", as_attachment=True,
                         download_name="policy_input.json")
    return render_template("result.html", status="written", csrf=session["csrf"],
                           message="Batch written:\n" + "\n".join(str(p) for p in paths))


def main() -> None:
    import argparse
    p = argparse.ArgumentParser()
    p.add_argument("--directory")
    p.add_argument("--port", type=int, default=8765)
    a = p.parse_args()
    app.config["DIRECTORY"] = a.directory
    app.run(host="127.0.0.1", port=a.port, debug=False, threaded=False)


if __name__ == "__main__":
    main()
