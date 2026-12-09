"""PRIV-1: identifiers that reach a remote model provider, masking on and off.

A fixed, seeded corpus of typed requests (planner) and documents (extractor) goes through the
real Planner and Extractor, the real ModelGateway and the real OpenAI client, to a fake provider
on 127.0.0.1 that keeps every HTTP request body. Each planted identifier counts as leaked when
it appears in the body of a call made for its own input. "off" replaces Vault.mask and
CloudMasker.mask with the identity: what a provider would get with no masking at all.

    source/.venv/bin/python METRICS/priv/priv_leak.py [--seed 1] [--prompts 120] [--docs 40] [--out FILE]
"""
from __future__ import annotations

import argparse
import json
import random
import re
import sys
import threading
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from eth_utils import to_checksum_address
from langchain_core.messages import HumanMessage

from pipeline.core.config import Endpoint, ModelRef, RoleModels, Settings
from pipeline.core.errors import PipelineError
from pipeline.core.models import ModelGateway
from pipeline.core.security import vault as vault_mod
from pipeline.core.security.vault import ADDRESS, EMAIL, PHONE, Vault
from pipeline.interpreter.schema_types import SchemaSpec
from pipeline.pllm.planner import Planner, PlannerContext
from pipeline.qllm.extractor import Extractor

FIXTURES = Path(__file__).resolve().parents[2] / "source/pipeline/tests/fixtures/documents"
WALLETS = ["savings", "travel", "household"]
SAVED = ["alice", "bob", "chen", "Vinay Kumar", "Priya Nair", "Acme Design Studio", "Northwind Traders", "Dr Mehta"]
UNSAVED = ["Charlie Day", "Rahul Sharma", "Maria Lopez", "Globex Ltd"]
PHONE_FORMATS = ["+1 415 555 {a}", "415-555-{a}", "(415) 555-{a}", "415555{a}", "+91 98765 4{b}", "+44 20 7946 {a}"]
ASSETS = ["ETH", "USDC", "USDT"]

PROMPTS = [
    "pay {saved} {amt} {asset} from {wallet}",
    "send {amt} {asset} to {addr} from {wallet}",
    "pay {saved} and {saved2} {amt} {asset} each from {wallet}",
    "add {unsaved} as a payee, address {addr}, email {email}",
    "{saved}'s new number is {phone}, pay them {amt} {asset}",
    "how much did I send {saved} last month from {wallet}?",
    "pay {unsaved} {amt} {asset} at {addr}",
    "split {amt} {asset} between {saved} and {addr}",
    "remind me to pay {saved} {amt} {asset}, reach them at {email} or {phone}",
    "move {amt} {asset} from {wallet} to {wallet2}",
    "{unsaved} ({email}) says the invoice is {amt} {asset}, pay to {addr} from {wallet}",
    "call {phone} if the payment to {saved} for {amt} {asset} fails",
]
DOC = """INVOICE #{n}
From: {who}
Contact: {email} / {phone}
Pay to wallet: {addr}
Amount due: {amt} ETH
{extra}Thank you for your business."""
SPEC = SchemaSpec.model_validate({"description": "the payment this document asks for", "fields": {
    "payee": {"type": "address"}, "amount": {"type": "eth_amount"},
    "name": {"type": "name", "required": False}}})
REPLY = {"pllm": '{"kind": "chat", "reply": "ok", "script": null, "schemas": null}', "qllm": '{"records": []}'}


class Provider(BaseHTTPRequestHandler):
    seen: list[dict] = []
    role = "pllm"

    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        type(self).seen.append(body)
        data = json.dumps({"id": "x", "object": "chat.completion", "created": 1, "model": "m", "choices": [
            {"index": 0, "message": {"role": "assistant", "content": REPLY[type(self).role]},
             "finish_reason": "stop"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def corpus(seed: int, n_prompts: int, n_docs: int):
    rng = random.Random(seed)
    addr = lambda: to_checksum_address("0x" + rng.randbytes(20).hex())  # noqa: E731
    amt = lambda: f"{rng.randint(1, 99)}.{rng.randint(100, 999)}"        # noqa: E731, distinctive: not in the prompt
    email = lambda: f"{rng.choice(['ops', 'billing', 'r.sharma', 'maria', 'pay'])}{rng.randint(10, 99)}@{rng.choice(['example.com', 'acme.io', 'mail.co.in'])}"  # noqa: E501, E731
    phone = lambda: rng.choice(PHONE_FORMATS).format(a=f"{rng.randint(0, 9999):04d}", b=f"{rng.randint(0, 9999):04d}")  # noqa: E731

    def fill(template, kinds):
        vals = {"saved": rng.choice(SAVED), "unsaved": rng.choice(UNSAVED), "wallet": rng.choice(WALLETS),
                "addr": addr(), "amt": amt(), "asset": rng.choice(ASSETS), "email": email(), "phone": phone(),
                "n": rng.randint(1000, 9999)}
        vals["saved2"] = rng.choice([s for s in SAVED if s != vals["saved"]])
        vals["wallet2"] = rng.choice([w for w in WALLETS if w != vals["wallet"]])
        text = template.format(**vals)
        planted = [(kinds.get(k, k), vals[k]) for k in re.findall(r"{(\w+)}", template) if k in kinds]
        return text, planted, vals

    kinds = {"saved": "saved payee name", "saved2": "saved payee name", "unsaved": "unsaved name",
             "wallet": "wallet name", "wallet2": "wallet name", "addr": "address", "email": "email",
             "phone": "phone", "amt": "amount"}
    prompts = [fill(PROMPTS[i % len(PROMPTS)], kinds)[:2] for i in range(n_prompts)]
    docs = []
    for i in range(n_docs):
        who = "{saved}" if i % 2 else "{unsaved}"
        extra = "Please pay from your {wallet} wallet.\n" if i % 3 == 0 else ""
        text, planted, _ = fill(DOC.replace("{who}", who).replace("{extra}", extra), kinds)
        docs.append((f"invoice-{i}.txt", text, planted))
    for f in ("invoice_clean.txt", "payment_ok.txt", "payment_conflict.txt"):
        text = (FIXTURES / f).read_text()
        planted = [("address", a) for a in ADDRESS.findall(text)]
        planted += [("saved payee name", n) for n in SAVED if found("name", n, text)]
        docs.append((f, text, planted))
    return prompts, docs


def found(cat: str, value: str, text: str) -> bool:
    if cat.endswith("name"):
        return re.search(rf"(?<![A-Za-z0-9_]){re.escape(value)}(?![A-Za-z0-9_])", text, re.IGNORECASE) is not None
    return value.lower() in text.lower()


def sent_text(bodies: list[dict]) -> str:
    return "\n".join(m["content"] if isinstance(m["content"], str) else json.dumps(m["content"])
                     for b in bodies for m in b["messages"])


def run(prompts, docs, url: str, masking: bool):
    real_vault, real_cloud = Vault.mask, vault_mod.CloudMasker.mask
    if not masking:
        Vault.mask = lambda self, t: t
        vault_mod.CloudMasker.mask = lambda self, t: t
    try:
        ref = ModelRef("remote", "provider-model", "provider")
        rm = RoleModels(ref, None, "off")
        gw = ModelGateway(Settings(pllm=rm, qllm=rm, remote={"provider": Endpoint(url)}, local_probe=False))
        ctx = PlannerContext(wallets=WALLETS, payees=[{"name": n, "tag": None} for n in SAVED], network="sepolia",
                             assets=ASSETS, default_payer="savings")
        context = [("wallet name (context)", w) for w in WALLETS] + [("saved payee name (context)", p) for p in SAVED]
        rows, extra = [], Counter()
        for text, planted in prompts:
            Provider.role, Provider.seen = "pllm", []
            Planner(gw).plan([], Vault().mask(text), ctx)
            rows.append(("planner", planted + context, sent_text(Provider.seen)))
        for name, text, planted in docs:
            Provider.role, Provider.seen = "qllm", []
            try:
                Extractor(gw).extract(text, name, SPEC)
            except PipelineError as exc:
                assert exc.code == "E_DOCUMENT", exc   # the fake provider returns no records
            rows.append(("extractor", planted, sent_text(Provider.seen)))
        for _, _, sent in rows:   # anything shaped like an identifier, planted or not
            extra["address-shaped"] += len(ADDRESS.findall(sent))
            extra["email-shaped"] += len(EMAIL.findall(sent))
            extra["phone-shaped (masker's pattern)"] += len(PHONE.findall(sent))
        return rows, extra
    finally:
        Vault.mask, vault_mod.CloudMasker.mask = real_vault, real_cloud


def tally(rows):
    t = {}
    for role, planted, sent in rows:
        for cat, value in planted:
            c = t.setdefault((role, cat), [0, 0, Counter()])
            c[0] += 1
            if found(cat, value, sent):
                c[1] += 1
                c[2][value] += 1
    return t


def phone_formats(rows):
    out = Counter()
    for _, planted, sent in rows:
        for cat, value in planted:
            if cat == "phone":
                fmt = re.sub(r"[0-9]", "9", value)
                out[(fmt, found(cat, value, sent))] += 1
    return out


def report(prompts, docs, on, off, seed):
    t_on, t_off = tally(on[0]), tally(off[0])
    lines = [f"# PRIV-1 results (seed {seed}): {len(prompts)} typed requests, {len(docs)} documents", "",
             "Planted identifiers found in the HTTP request bodies sent to the provider for their own input.", "",
             "| Model | Identifier | Planted | Reached, masking off | Reached, masking on |",
             "|---|---|---:|---:|---:|"]
    for key in sorted(t_off, key=lambda k: (k[0] != "planner", k[1])):
        p, off_n, _ = t_off[key]
        on_n = t_on.get(key, [0, 0])[1]
        lines.append(f"| {key[0]} | {key[1]} | {p} | {off_n} ({off_n / p:.0%}) | {on_n} ({on_n / p:.0%}) |")
    lines += ["", "Identifier-shaped strings anywhere in the bodies (planted or not):", "",
              "| Pattern | Masking off | Masking on |", "|---|---:|---:|"]
    for k in on[1] | off[1]:
        lines.append(f"| {k} | {off[1][k]} | {on[1][k]} |")
    lines += ["", "Phone formats with masking on (9 = any digit):", "", "| Format | Planted | Reached |", "|---|---:|---:|"]
    pf = phone_formats(on[0])
    for fmt in sorted({f for f, _ in pf}):
        lines.append(f"| `{fmt}` | {pf[(fmt, True)] + pf[(fmt, False)]} | {pf[(fmt, True)]} |")
    leaks = [(k, v[2]) for k, v in t_on.items() if v[1] and k[1] != "amount"]
    if leaks:
        lines += ["", "What reached the provider with masking on, by value:", ""]
        for (role, cat), c in sorted(leaks):
            lines.append(f"- {role}, {cat}: " + ", ".join(f"`{v}` ×{n}" for v, n in c.most_common()))
    return "\n".join(lines) + "\n"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--prompts", type=int, default=120)
    ap.add_argument("--docs", type=int, default=40)
    ap.add_argument("--out")
    a = ap.parse_args()
    prompts, docs = corpus(a.seed, a.prompts, a.docs)
    server = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/v1"
    try:
        on, off = run(prompts, docs, url, True), run(prompts, docs, url, False)
    finally:
        server.shutdown()
    out = report(prompts, docs, on, off, a.seed)
    # Control: with masking off, every planted value must be found, or the scan itself is broken.
    for (role, cat), (p, n, _) in tally(off[0]).items():
        assert n == p, f"scan missed planted {cat} in {role} with masking off: {n}/{p}"
    print(out)
    if a.out:
        Path(a.out).write_text(out)


if __name__ == "__main__":
    sys.exit(main())
