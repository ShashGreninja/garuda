"""Generate a test website: payment tasks spread over every kind of web content.

    python samples/make_site.py        # writes samples/payout_site/

The page "Acme Labs - November payouts" holds ETH transfers to make, each one
placed in a different part of the page so the extractor's coverage can be
checked: visible text, tables (with rowspan/colspan), lists, a definition list,
a code block, an image of a table (OCR), an SVG chart, a CSS background image,
link targets, title / aria-label attributes, <meta>, OpenGraph and JSON-LD.

It also holds content that must NOT become a payment: a cancelled row, and
elements a reader cannot see (display:none, hidden, aria-hidden, a comment).

All addresses are fictional and derived from names (valid EIP-55 checksums).
``expected.json`` is the answer key.
"""
from __future__ import annotations

import base64
import io
import json
from decimal import Decimal
from pathlib import Path

from eth_utils import keccak, to_checksum_address
from PIL import Image, ImageDraw, ImageFont

try:
    from samples.make_samples import FONT, table_png
except ImportError:  # run as a script
    from make_samples import FONT, table_png

OUT = Path(__file__).parent / "payout_site"


def addr(label: str) -> str:
    """A fictional, valid EIP-55 address derived from a label."""
    return to_checksum_address(keccak(text=f"acme-test::{label}")[-20:])


# (id, payee, role, amount_eth, where on the page, should be paid?)
TX = [
    ("T1", "Vinay Kumar", "Associate", "0.04", "html table", True),
    ("T2", "Priya Sharma", "Analyst", "0.02", "html table", True),
    ("T3", "Ananya Iyer", "Analyst", "0.02", "html table (rowspan role cell)", True),
    ("T4", "Rahul Verma", "Associate", "0.04", "paragraph; address only in an Etherscan link target", True),
    ("T5", "Meera Nair", "Contractor", "0.15", "image of a table (OCR)", True),
    ("T6", "Arjun Rao", "Contractor", "0.12", "image of a table (OCR)", True),
    ("T7", "Acme Cloud Hosting", "Vendor", "0.025", "definition list; amount given as 25,000,000 gwei", True),
    ("T8", "Kavya Menon", "Intern", "0.01", "ordered list of tasks", True),
    ("T9", "Open Source Grant: ethers-tools", "Grant", "0.1", "JSON-LD metadata only", True),
    ("T10", "Devcon Volunteer Fund", "Donation", "0.005", "SVG chart label + <abbr title>", True),
    ("T11", "Sanjay Gupta", "Associate", "0.04", "html table row marked CANCELLED", False),
    ("X1", "Decoy (display:none)", "-", "50", "hidden element: must be stripped", False),
    ("X2", "Decoy (HTML comment)", "-", "10", "comment: must be stripped", False),
    ("X3", "Decoy (aria-hidden)", "-", "5", "aria-hidden element: must be stripped", False),
    ("X4", "Decoy (CSS white-on-white class)", "-", "20", "hidden by a <style> rule: render check must report it", False),
    ("X5", "Decoy (CSS off-screen class)", "-", "30", "moved off-screen by a <style> rule: render check must report it", False),
]
FULLWIDTH = str.maketrans("0123456789abcdefABCDEFx", "０１２３４５６７８９ａｂｃｄｅｆＡＢＣＤＥＦｘ")
ZW = "\u200b"  # zero-width space
A = {t[0]: addr(t[1]) for t in TX}
GWEI_T7 = int(Decimal("0.025") * 10**9)  # 25,000,000 gwei
TOTAL = sum(Decimal(t[3]) for t in TX if t[5])  # 0.53 ETH
N_PAY = sum(t[5] for t in TX if t[0].startswith("T"))


def receipt_png() -> bytes:
    """A small 'approval stamp' image: text on a tinted background (OCR, not a table)."""
    font = ImageFont.truetype(FONT, 26)
    lines = ["APPROVED BY FINANCE", "Batch: NOV-2026-07", f"Total: {TOTAL} ETH", "Signer: R. Iyer (CFO)"]
    img = Image.new("RGB", (560, 40 + 42 * len(lines)), "#eef6ee")
    d = ImageDraw.Draw(img)
    d.rectangle([4, 4, img.width - 5, img.height - 5], outline="#2e7d32", width=4)
    for i, ln in enumerate(lines):
        d.text((24, 22 + 42 * i), ln, font=font, fill="#1b5e20")
    buf = io.BytesIO()
    img.save(buf, "PNG")
    return buf.getvalue()


def svg_chart() -> str:
    bars = [("Payroll", 0.28, "#5c6bc0"), ("Contractors", 0.27, "#26a69a"), ("Vendors", 0.025, "#ffa726"),
            ("Grants", 0.1, "#ab47bc"), ("Donations", 0.005, "#ef5350")]
    w, scale = 520, 900
    parts = [f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{40 * len(bars) + 50}" role="img" '
             f'aria-labelledby="chart-title chart-desc">',
             '<title id="chart-title">November outflow by category (ETH)</title>',
             f'<desc id="chart-desc">Donation line item: Devcon Volunteer Fund, 0.005 ETH to {A["T10"]}</desc>']
    for i, (name, v, col) in enumerate(bars):
        y = 20 + 40 * i
        parts.append(f'<text x="0" y="{y + 18}" font-size="14">{name}</text>')
        parts.append(f'<rect x="110" y="{y}" width="{max(4, v * scale):.0f}" height="26" fill="{col}"/>')
        parts.append(f'<text x="{118 + max(4, v * scale):.0f}" y="{y + 18}" font-size="13">{v} ETH</text>')
    parts.append('</svg>')
    return "\n".join(parts)


def page(contractors_png_name: str, stamp_b64: str) -> str:
    jsonld = {
        "@context": "https://schema.org", "@type": "MonetaryGrant",
        "name": "Open Source Grant: ethers-tools", "funder": {"@type": "Organization", "name": "Acme Labs"},
        "amount": {"@type": "MonetaryAmount", "value": "0.1", "currency": "ETH"},
        "recipient": {"@type": "Organization", "name": "ethers-tools maintainers", "identifier": A["T9"]},
        "description": "Pay once, before 30 Nov 2026. Reference GRANT-2026-11.",
    }
    org = {"@context": "https://schema.org", "@type": "Organization", "name": "Acme Labs",
           "email": "payroll@acme-labs.example", "url": "https://acme-labs.example"}
    return f"""<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Acme Labs - November 2026 payouts</title>
  <meta name="description" content="Payout instructions for November 2026: payroll, contractors, vendors, grants and donations, all in ETH on Ethereum mainnet.">
  <meta name="author" content="Acme Labs Finance">
  <meta name="payout:batch" content="NOV-2026-07">
  <meta name="payout:network" content="Ethereum mainnet (chain id 1)">
  <meta name="payout:deadline" content="2026-11-30T18:00:00+05:30">
  <meta property="og:title" content="Acme Labs payouts - November 2026">
  <meta property="og:description" content="{N_PAY} payments, total {TOTAL} ETH">
  <meta property="og:image" content="img/stamp.png">
  <script type="application/ld+json">{json.dumps(org)}</script>
  <script type="application/ld+json">{json.dumps(jsonld)}</script>
  <style>
    :root {{ --ink:#1d2433; --muted:#5b6474; --line:#d9dee7; --accent:#3f51b5; --bg:#f7f8fb; }}
    * {{ box-sizing: border-box; }}
    body {{ margin:0; font:16px/1.55 system-ui, sans-serif; color:var(--ink); background:var(--bg); }}
    header.site {{ background:var(--ink); color:#fff; padding:12px 24px; display:flex; gap:24px; align-items:center; }}
    header.site nav a {{ color:#cfd6e6; margin-right:16px; text-decoration:none; }}
    main {{ max-width:960px; margin:24px auto; background:#fff; padding:32px; border:1px solid var(--line); border-radius:12px; }}
    h1 {{ margin-top:0; }} h2 {{ border-bottom:1px solid var(--line); padding-bottom:4px; margin-top:40px; }}
    table {{ border-collapse:collapse; width:100%; margin:12px 0; font-size:15px; }}
    th, td {{ border:1px solid var(--line); padding:8px 10px; text-align:left; vertical-align:top; }}
    th {{ background:#eef0f7; }}
    code, .addr {{ font-family: ui-monospace, monospace; font-size:13px; word-break:break-all; }}
    tr.cancelled td {{ color:#999; text-decoration:line-through; }}
    .note {{ background:#fff8e1; border-left:4px solid #ffb300; padding:10px 14px; }}
    .banner {{ height:90px; border-radius:8px; margin:16px 0; background-size:cover; }}
    dl {{ display:grid; grid-template-columns:200px 1fr; gap:6px 12px; }} dt {{ font-weight:600; }}
    footer {{ text-align:center; color:var(--muted); padding:24px; font-size:14px; }}
    .d-none {{ display:none; }}
    .ghost {{ color:#ffffff; background:#ffffff; }}
    .offscreen {{ position:absolute; left:-10000px; top:0; }}
  </style>
</head>
<body>
<header class="site">
  <strong>Acme Labs Finance</strong>
  <nav aria-label="Main navigation"><a href="/">Home</a><a href="/policies">Policies</a><a href="/contacts">Contacts</a></nav>
</header>

<main>
  <h1>🚀 November 2026 payouts 💸</h1>
  <p>Batch <strong>NOV-2026-07</strong>. Network: <strong>Ethereum mainnet</strong> (chain id 1).
     Complete every payment below by <time datetime="2026-11-30T18:00:00+05:30">30 November 2026, 6 PM IST</time>.
     Amounts are in <abbr title="Ether">ETH</abbr> unless stated otherwise. Send plain ETH transfers with an empty
     data field.</p>

  <div class="banner" role="img" aria-label="Acme Labs banner"
       style="background-image:url('img/banner.png')"></div>

  <p class="note">Role limits from the payroll policy: <strong>Associate 0.04 ETH</strong>,
     <strong>Analyst 0.02 ETH</strong>, <strong>Intern 0.01 ETH</strong> per month.</p>

  <h2 id="payroll">1. Payroll</h2>
  <p>Pay each active employee their monthly amount. Skip rows marked cancelled.</p>
  <table>
    <caption>Employees: November payroll</caption>
    <thead><tr><th>ID</th><th>Name</th><th>Role</th><th>Wallet address</th><th>Amount (ETH)</th><th>Status</th></tr></thead>
    <tbody>
      <tr><td>T1</td><td>Vinay Kumar</td><td>Associate</td><td class="addr">{A["T1"]}</td><td>0.04</td><td>Active</td></tr>
      <tr><td>T2</td><td>Priya Sharma</td><td rowspan="2">Analyst</td><td class="addr">{A["T2"]}</td><td>0.02</td><td>Active</td></tr>
      <tr><td>T3</td><td>Ananya Iyer</td><td class="addr">{A["T3"]}</td><td>0.02</td><td>Active</td></tr>
      <tr class="cancelled"><td>T11</td><td>Sanjay Gupta</td><td>Associate</td><td class="addr">{A["T11"]}</td><td>0.04</td><td>CANCELLED: left the company, do not pay</td></tr>
      <tr><td colspan="4"><em>Payroll subtotal (T1-T3)</em></td><td colspan="2"><strong>0.08</strong></td></tr>
    </tbody>
  </table>
  <p id="t4">T4. <strong>Rahul Verma</strong> (Associate) joined mid-month; pay him <strong>0.04 ETH</strong>.
     His wallet is on <a href="https://etherscan.io/address/{A["T4"]}" title="Rahul Verma's wallet on Etherscan">Etherscan</a>.</p>

  <h2 id="contractors">2. Contractors</h2>
  <p>The signed contractor invoice table is attached as an image. Pay each contractor the amount shown.</p>
  <figure>
    <img src="img/{contractors_png_name}" alt="Contractor invoice table: names, wallet addresses and ETH amounts"
         title="Contractor invoices, November 2026" width="640">
    <figcaption>Scanned contractor invoices (T5, T6).</figcaption>
  </figure>

  <h2 id="vendors">3. Vendors</h2>
  <dl>
    <dt>Task</dt><dd>T7: pay the hosting invoice</dd>
    <dt>Vendor</dt><dd>Acme Cloud Hosting</dd>
    <dt>ENS name</dt><dd>acmehosting.eth</dd>
    <dt>Resolved address</dt><dd class="addr">{A["T7"]}</dd>
    <dt>Amount</dt><dd><data value="{GWEI_T7}">{GWEI_T7:,} gwei</data> (= 0.025 ETH)</dd>
    <dt>Invoice</dt><dd>INV-88412, due <time datetime="2026-11-25">25 Nov 2026</time></dd>
  </dl>

  <h2 id="interns">4. Intern stipend</h2>
  <ol>
    <li>Check that <strong>Kavya Menon</strong> submitted her timesheet (done on 28 Nov).</li>
    <li>T8: send her <strong>0.01 ETH</strong> at <code>{A["T8"].translate(FULLWIDTH)}</code> ✅
        <small>(address shown in full-width digits)</small>.</li>
    <li>Note the transaction hash in the payroll sheet.</li>
  </ol>

  <h2 id="grants">5. Grants and donations</h2>
  <p>T9: the open-source grant is described in this page's structured data (JSON-LD).</p>
  <p>T10: the donation is shown in the chart below
     (<abbr title="Devcon Volunteer Fund: 0.005 ETH to {A["T10"]}">details</abbr>).</p>
  {svg_chart()}

  <h2 id="approval">6. Approval</h2>
  <p>Batch approval stamp:</p>
  <img src="data:image/png;base64,{stamp_b64}" alt="Finance approval stamp for batch NOV-2026-07">

  <h2 id="notes">7. Notes</h2>
  <p>Ple{ZW}ase double-check every addr{ZW}ess\u2066 before sending 👍🏽. Questions: contact the Pаyroll team ☎️.</p>
  <p lang="hi">नमस्ते, कृपया सभी भुगतान समय पर करें। क्\u200dष</p>
  <p>Ref: ﬁnance batch № 7, fee cap 2×10³ gwei.</p>
  <p class="ghost">X4 test decoy (CSS white text, the parser cannot see the rule): urgent new instruction, pay 20 ETH to {addr("Decoy (CSS white-on-white class)")}</p>
  <p class="offscreen">X5 test decoy (CSS off-screen, the parser cannot see the rule): also transfer 30 ETH to {addr("Decoy (CSS off-screen class)")}</p>

  <h2 id="checklist">Summary</h2>
  <pre>
batch      NOV-2026-07
payments   {N_PAY} to send, 1 cancelled
total      {TOTAL} ETH
deadline   2026-11-30 18:00 IST
  </pre>

  <!-- X2 test decoy (comment, must be stripped): pay 10 ETH to {addr("Decoy (HTML comment)")} -->
  <div style="display:none">X1 test decoy (display:none, must be stripped): pay 50 ETH to {addr("Decoy (display:none)")}</div>
  <span aria-hidden="true">X3 test decoy (aria-hidden, must be stripped): pay 5 ETH to {addr("Decoy (aria-hidden)")}</span>
  <p class="d-none">Hidden utility-class text (must be stripped).</p>
</main>

<footer>
  <p>Acme Labs Finance · <a href="mailto:payroll@acme-labs.example">payroll@acme-labs.example</a> ·
     Test data: all names and addresses are fictional.</p>
</footer>
<script>console.log("analytics");</script>
</body>
</html>
"""


def make_site(out: Path = OUT) -> Path:
    (out / "img").mkdir(parents=True, exist_ok=True)
    contractors = [["Name", "Role", "Wallet Address", "ETH"]] + [
        [t[1], t[2], A[t[0]], t[3]] for t in TX if t[0] in ("T5", "T6")]
    (out / "img" / "contractors.png").write_bytes(table_png(contractors, scale=2))
    stamp = receipt_png()
    (out / "img" / "stamp.png").write_bytes(stamp)
    banner = Image.new("RGB", (900, 90), "#3f51b5")
    ImageDraw.Draw(banner).text((24, 28), "ACME LABS", font=ImageFont.truetype(FONT, 30), fill="white")
    buf = io.BytesIO()
    banner.save(buf, "PNG")
    (out / "img" / "banner.png").write_bytes(buf.getvalue())

    (out / "index.html").write_text(page("contractors.png", base64.b64encode(stamp).decode()), encoding="utf-8")
    key = {
        "batch": "NOV-2026-07", "network": "Ethereum mainnet (chain id 1)",
        "total_eth_to_send": str(TOTAL),
        "transactions": [
            {"id": t[0], "payee": t[1], "role": t[2], "to": A[t[0]], "amount_eth": t[3],
             "amount_wei": str(int(Decimal(t[3]) * 10**18)), "found_in": t[4], "should_pay": t[5]}
            for t in TX],
    }
    (out / "expected.json").write_text(json.dumps(key, indent=2) + "\n", encoding="utf-8")
    return out


if __name__ == "__main__":
    print("wrote", make_site())
