#!/usr/bin/env python3
# cli.py
import argparse, hashlib, ipaddress, json, logging, os, re, socket, sys, unicodedata
from importlib.util import find_spec
from urllib.parse import urlsplit, urlunsplit

from mnemonic import Mnemonic

MAX_PROMPT_CHARS = 4000
BIP39 = frozenset(Mnemonic("english").wordlist)

# ---------- secret scrubber ----------
_WORD = re.compile(r"[A-Za-z]+")
_GAP = re.compile(r"^[\s,;.:\-\d]*$")
_HEX64 = re.compile(r"(?<![0-9A-Fa-f])(?:0x)?[0-9A-Fa-f]{64}(?![0-9A-Fa-f])")
_XPRV = re.compile(r"\b[xt]prv[1-9A-HJ-NP-Za-km-z]{100,}\b")
_EXTRA = [
    (re.compile(r"\bsk-[A-Za-z0-9_\-]{20,}"), "[REDACTED_APIKEY]"),
    (re.compile(r"\bAIza[0-9A-Za-z_\-]{35}\b"), "[REDACTED_APIKEY]"),
    (re.compile(r"\bghp_[A-Za-z0-9]{36}\b"), "[REDACTED_APIKEY]"),
    (re.compile(r"\bAKIA[0-9A-Z]{16}\b"), "[REDACTED_APIKEY]"),
    (re.compile(r"\beyJ[\w\-]{10,}\.[\w\-]{10,}\.[\w\-]{10,}"), "[REDACTED_JWT]"),
    (re.compile(r"(?i)\b(private[_ ]?key|secret|api[_ ]?key|password|passwd)\s*[:=]\s*\S+"),
     "[REDACTED_LABELED]"),
]


def _redact_mnemonics(text):
    spans, run = [], []

    def flush():
        if len(run) >= 12:
            spans.append((run[0].start(), run[-1].end()))
        run.clear()

    for m in _WORD.finditer(text):
        in_list = m.group().lower() in BIP39
        if in_list and (not run or _GAP.match(text[run[-1].end():m.start()])):
            run.append(m)
        else:
            flush()
            if in_list:
                run.append(m)
    flush()
    for a, b in reversed(spans):
        text = text[:a] + "[REDACTED_SEED]" + text[b:]
    return text, len(spans)


def scrub(text):
    text = unicodedata.normalize("NFKC", text)
    text, n1 = _redact_mnemonics(text)
    text, n2 = _XPRV.subn("[REDACTED_XKEY]", text)
    text, n3 = _HEX64.subn("[REDACTED_KEY]", text)
    n4 = 0
    for pat, repl in _EXTRA:
        text, k = pat.subn(repl, text)
        n4 += k
    return text, {"seed_phrase": n1, "ext_key": n2, "hex64": n3, "other": n4}
    

class ScrubFilter(logging.Filter):
    def filter(self, record):
        record.msg = scrub(record.getMessage())[0]
        record.args = None
        return True


logging.basicConfig(level=logging.INFO)
for _h in logging.getLogger().handlers:
    _h.addFilter(ScrubFilter())

# ---------- trusted channel: typed prompt ----------
def get_prompt(arg):
    raw = arg if arg is not None else input("Prompt: ")
    if not raw.strip():
        raise ValueError("prompt is empty")
    if len(raw) > MAX_PROMPT_CHARS:
        raise ValueError(f"prompt too long (max {MAX_PROMPT_CHARS} chars)")
    clean, counts = scrub(raw)
    return clean.strip(), counts


# ---------- untrusted channel: files ----------
_MAGIC = [
    (b"%PDF-", "pdf", "application/pdf"),
    (b"\x89PNG\r\n\x1a\n", "image", "image/png"),
    (b"\xff\xd8\xff", "image", "image/jpeg"),
]


def _sniff(head):
    for sig, kind, mime in _MAGIC:
        if head.startswith(sig):
            return kind, mime
    if head[:4] == b"RIFF" and head[8:12] == b"WEBP":
        return "image", "image/webp"
    return None


def intake_file(path, max_bytes):
    p = os.path.realpath(os.path.expanduser(path.strip().strip("\"'")))
    if not os.path.isfile(p):
        raise ValueError(f"not a file: {path}")
    size = os.path.getsize(p)
    if size == 0 or size > max_bytes:
        raise ValueError(f"file size out of range (1 B to {max_bytes // 1048576} MB): {path}")
    with open(p, "rb") as f:
        t = _sniff(f.read(16))
    if not t:
        raise ValueError(f"unsupported file content (pdf/png/jpg/webp only): {path}")
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return {
        "trust": "untrusted", "kind": t[0], "mime": t[1],
        "ref": p, "name": os.path.basename(p), "size": size, "sha256": h.hexdigest(),
    }


# ---------- untrusted channel: URLs (validated here, fetched by stage 0) ----------
def intake_url(url):
    url = url.strip()
    if any(scrub(url)[1].values()):
        raise ValueError("URL contains something that looks like a secret")
    u = urlsplit(url)
    if u.scheme != "https":
        raise ValueError("only https:// URLs are accepted")
    if not u.hostname or u.username or u.password:
        raise ValueError("missing host, or credentials inside the URL")
    if u.port not in (None, 443):
        raise ValueError("only port 443 is allowed")
    try:
        infos = socket.getaddrinfo(u.hostname, 443, proto=socket.IPPROTO_TCP)
    except socket.gaierror:
        raise ValueError(f"cannot resolve {u.hostname}")
    for *_, sa in infos:
        if not ipaddress.ip_address(sa[0].split("%")[0]).is_global:
            raise ValueError(f"{u.hostname} resolves to a non-public address")
    return {
        "trust": "untrusted", "kind": "url", "host": u.hostname,
        "ref": urlunsplit((u.scheme, u.netloc, u.path, u.query, "")),
    }


# ---------- handoff ----------
def handoff(intake):
    if find_spec("pipeline"):
        from pipeline import run
        run(intake)
    else:
        print(json.dumps(intake, indent=2, ensure_ascii=False))


def main():
    ap = argparse.ArgumentParser(description="Access-layer intake CLI")
    ap.add_argument("prompt", nargs="?", help="typed request (omit to be asked)")
    ap.add_argument("-f", "--file", action="append", default=[], help="pdf/png/jpg/webp, repeatable")
    ap.add_argument("-u", "--url", action="append", default=[], help="https URL, repeatable")
    ap.add_argument("--max-mb", type=float, default=20)
    a = ap.parse_args()

    try:
        prompt, counts = get_prompt(a.prompt)
        srcs = [("file", x) for x in a.file] + [("url", x) for x in a.url]
        if a.prompt is None:
            while True:
                s = input("Attach file path or https URL (blank to finish): ").strip().strip("\"'")
                if not s:
                    break
                srcs.append(("url" if re.match(r"https?://", s, re.I) else "file", s))
        limit = int(a.max_mb * 1048576)
        untrusted = [intake_url(v) if k == "url" else intake_file(v, limit) for k, v in srcs]
    except (ValueError, OSError, EOFError) as e:
        sys.exit(f"error: {e}")

    if any(counts.values()):
        print("warning: secret-like content in your prompt was redacted. "
              "Never type keys or seed phrases here.", file=sys.stderr)

    handoff({"trusted": {"prompt": prompt, "redactions": counts}, "untrusted": untrusted})


if __name__ == "__main__":
    main()