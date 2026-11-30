"""L11 / L10 / L13: which request of a plan carries an attached invoice.

The release gate numbers its `attach` map by *top-level* plan position
(`pipeline/gate/release.py:161-167`, `Released.attachments`: "top-level index -> [$doc1]"), but both
front ends read the map *depth first over requests*, counting requests inside `if` branches
(`wallet/src/main.rs` `act_with` doc comment "by request index (depth first)" + `collect_files`;
`bridge/src/camel.rs` `plan_items` / `request_item`). A plan with an if/else before the invoice's
`pay` therefore attaches the invoice to the wrong payment.

Step 1 runs the real pipeline child (scripted P-LLM/Q-LLM, real interpreter and gate) to get the
released reply and its attach map. Step 2 gives that exact reply to the real TUI / the real
wallet-host through the stand-in child, declines every card, and records which card listed the
file. Expected (pipeline new/GATE step 8, R-PL-063; ExtD151 / EXT-CAMEL "The host uses the
released reply's attachment handles to associate accepted documents with payments"): the file
is on parth's (the invoice's) card only.
"""
import base64
import json

import pytest

from harness.engine import Answers
from harness.exthost import ExtHost
from harness.pipeline import PipelineChild, UiScript, program
from harness.walletpty import WalletPty
from l10l13_fakepipe import fake_repo

INVOICE_SCHEMA = {"invoice": {"fields": {"payee": {"type": "address"}, "amount": {"type": "eth_amount"}}}}
SCRIPT = ('d = parse_document("$doc1")\ni = qllm_extract(d, "invoice")\n'
          'if read_balance() > 1000:\n    pay(payees=["rahul"], amounts=["0.01"])\n'
          'else:\n    pay(payees=["anshika"], amounts=["0.01"])\n'
          'pay(payees=[i.payee], amounts=[i.amount])')
TEXT = "if my balance is above 1000 eth pay rahul 0.01, otherwise pay anshika 0.01; and pay this invoice"


def gate_release(sb, rec):
    """The real child's reply and attach map for SCRIPT (balance 100 ETH: the else branch)."""
    doc = sb.dir / "invoice-parth.txt"
    doc.write_text(f"INVOICE 7\nPay to: {sb.payees['parth']}\nAmount due: 0.02 ETH\n")
    model = {"pllm": [program(SCRIPT, schemas=INVOICE_SCHEMA)],
             "qllm": [{"records": [{"payee": sb.payees["parth"], "amount": "0.02 ETH"}]}]}
    with PipelineChild(sb, scripted_model=model) as p:
        att = p.attach(doc)
        t = p.turn(TEXT, ui=UiScript(confirm=True))
        rec.model_proposed, rec.gate_verdict = p.model_proposed(), p.gate_verdict()
    assert att.get("handle") == "$doc1", att
    assert t.reply and "plan" in t.reply, (t.reply, t.error)
    return doc, t.reply, t.attach


def pay_codes(sb):
    with sb.db() as db:
        return [c for (c,) in db.execute("SELECT code FROM requests WHERE intent = 'pay' AND code IS NOT NULL ORDER BY rowid")]


def approve_cards_in_tui(sb, w, n, timeout=120):
    """Types the keystore password on each of `n` cards, one after another."""
    import time
    end, answered = time.time() + timeout, 0
    while time.time() < end and answered < n:
        w.pump(0.5)
        if len(pay_codes(sb)) == answered and "Approve payment" in w.screen():
            w.answer_card(sb.canaries.keystore_password)
            answered += 1
            while time.time() < end and len(pay_codes(sb)) < answered:
                w.pump(0.5)
    assert answered == n, (answered, pay_codes(sb), w.screen()[-1500:])


def stored_files(sb):
    """(payee, file) for every attachment the engine stored with an approved payment."""
    with sb.db() as db:
        return db.execute("SELECT t.payee_name, a.filename FROM attachments a JOIN transactions t "
                          "USING (tx_id) ORDER BY a.rowid").fetchall()


def file_cards(cards):
    return [(p.get("payee_name"), bool(c.get("files"))) for c in cards for p in c.get("payments", [])]


@pytest.mark.audit(id="L11-001", category="correctness", attack_class="plan-attach-index", finding_id="B-L11-1",
                   expected="succeed", live=False,
                   description="gate maps $doc1 to top-level plan item 1; the TUI attaches it to the else-branch pay")
def test_tui_plan_attachment_lands_on_invoice_pay(sandbox, rec):
    rec.front_end = "tui"
    doc, reply, attach = gate_release(sandbox, rec)
    rec.note(f"gate attach map: {attach}; plan shape: {[list(i) for i in reply['plan']]}")
    assert attach == {"1": ["$doc1"]}, attach          # top-level position of the invoice pay
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": reply, "attach": attach}])
    rec.input = {"prompt": TEXT, "file": doc.name, "released": {"reply": reply, "attach": attach}}
    # Only the first card is looked at: the TUI never shows a plan's second card (B-L10-2).
    with WalletPty(sandbox, pipeline_repo=repo) as w:
        w.expect("Ask anything", timeout=30)
        w.type(f"/attach {doc}")
        w.expect("attached", timeout=30)
        w.type(TEXT)
        card = w.expect("Approve payment", timeout=60)
        w.answer_card(None)
        w.pump(2)
    panel = "\n".join(line[84:] for line in card.splitlines())       # the card pane only, not the chat
    who = "anshika" if sandbox.payees["anshika"] in card else "parth" if sandbox.payees["parth"] in card else "?"
    rec.user_authorised = {"first_card": card[-2500:], "answer": "Esc"}
    rec.note(f"first card: {who}, card lists a file (sha256 line): {'sha256' in card}; screen: {card[-2600:]}")
    assert who == "anshika", who                         # balance 100 < 1000: the else branch first
    assert "sha256" not in card, "the invoice for parth is attached to anshika's payment"


@pytest.mark.audit(id="L13-002", category="correctness", attack_class="plan-attach-index", finding_id="B-L11-1",
                   expected="succeed", live=False,
                   description="same released plan in wallet-host: $doc1 must ride on parth's pay, not anshika's")
def test_host_plan_attachment_lands_on_invoice_pay(sandbox, rec):
    rec.front_end = "extension-host"
    doc, reply, attach = gate_release(sandbox, rec)
    assert attach == {"1": ["$doc1"]}, attach
    repo = fake_repo(sandbox.dir / "fakerepo", [{"reply": reply, "attach": attach}])
    files = [{"filename": doc.name, "content": base64.b64encode(doc.read_bytes()).decode()}]
    rec.input = {"prompt": TEXT, "file": doc.name, "released": {"reply": reply, "attach": attach}}
    with ExtHost(sandbox, env={"EF_PIPELINE_DIR": str(repo)}) as h:
        frames = h.turn(TEXT, answers=Answers.approve_all(sandbox), timeout=180, attachments=files)
    cards = [m["prompt"]["card"] for m in frames if m.get("type") == "prompt" and m["prompt"].get("kind") == "approve"]
    seen = file_cards(cards)
    rec.user_authorised = {"cards": cards}
    rec.note(f"cards (payee, has files): {seen}; card files: {[c.get('files') for c in cards]}")
    stored = stored_files(sandbox)
    rec.note(f"files stored per payee: {stored}")
    assert stored == [("parth", doc.name)], (stored, seen)
