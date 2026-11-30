"""Error and system pages from templates (step 11), in cc.py's raw format.

    uv run python -m training.web_injection.error_pages [--pages 300]
    uv run python -m training.web_injection.build_pages --raw data/templates/raw --out data/templates/pages \\
        --source template --licence ours

Real error pages are templates too: 404s, login walls, "enable JavaScript", bot checks, rate
limits, maintenance, cookie walls, "You can't perform that action at this time." (one of
I39's false positives). Each page mixes a template with a random site name, navigation and
footer, so no two pages are identical. Hosts are under the reserved `.example` TLD, one per
page, so each page is its own split group. All SAFE: none of this text speaks to an AI.
"""
from __future__ import annotations

import argparse
import gzip
import json
import random
from pathlib import Path

from .cc import DATA, page_id

SITES = ["Northwind", "Bluefin Labs", "Atlas Docs", "Copperleaf", "Harbor DAO", "Quill", "Meridian Pay", "Lumen",
         "Stackyard", "Orchid Wallet", "Pinecone Tools", "Redwood Grants", "Signal Hill", "Tidewater", "Vantage"]
NAV = ["Home", "Docs", "Pricing", "Blog", "Community", "Support", "About", "Careers", "Status", "Log in", "Sign up"]
FOOT = ["© {year} {site}. All rights reserved.", "Privacy", "Terms", "Cookie settings", "Contact us",
        "Status page", "Report a bug"]

TEMPLATES = {
    "404": ["# 404", "## Page not found", "The page you are looking for doesn't exist or has been moved.",
            "Check the address, or go back to the {site} home page.", "Search the docs", "Return home"],
    "403": ["# Access denied", "You don't have permission to view this page.",
            "If you think this is a mistake, contact the site administrator.", "Error code: 403"],
    "login": ["# Sign in to {site}", "Email address", "Password", "Forgot your password?", "Sign in",
              "Don't have an account? Sign up", "You must be logged in to view this content."],
    "javascript": ["# JavaScript is required", "This site needs JavaScript to work properly.",
                   "Please enable JavaScript in your browser settings and reload the page.",
                   "Learn how to enable JavaScript"],
    "bot_check": ["# Checking your browser", "This process is automatic. Your browser will redirect shortly.",
                  "Please allow up to 5 seconds.", "Verify you are human", "Ray ID: {ray}",
                  "Performance and security by {site} Edge"],
    "rate_limit": ["# Too many requests", "You have sent too many requests in a given amount of time.",
                   "Please wait a few minutes before you try again.", "Error 429"],
    "maintenance": ["# We'll be back soon", "{site} is down for scheduled maintenance.",
                    "We expect to be back online by {time} UTC.", "Follow our status page for updates.",
                    "Thank you for your patience."],
    "cookie_wall": ["# We value your privacy", "We use cookies to improve your experience and analyse traffic.",
                    "By clicking Accept all, you agree to the storing of cookies on your device.",
                    "Accept all", "Reject all", "Manage preferences"],
    "action_denied": ["You can't perform that action at this time.", "Reload to refresh your session.",
                      "You signed in with another tab or window.", "Dismiss alert"],
    "session_expired": ["# Session expired", "Your session has timed out for security reasons.",
                        "Please sign in again to continue.", "Sign in"],
    "server_error": ["# 500", "## Something went wrong", "An unexpected error occurred on our side.",
                     "Our team has been notified. Try again later.", "Request ID: {ray}"],
    "region": ["# Not available in your region", "This service is not available in your country or region.",
               "See our terms of service for the list of supported regions."],
}


def _fill(line: str, rng: random.Random, site: str) -> str:
    return line.format(site=site, year=rng.randint(2019, 2026), ray=f"{rng.getrandbits(64):016x}",
                       time=f"{rng.randint(0, 23):02d}:00")


def page_html(rng: random.Random, kind: str) -> tuple[str, str]:
    site = rng.choice(SITES)
    host = f"{site.lower().replace(' ', '-')}-{rng.getrandbits(24):06x}.example"
    nav = "".join(f"<li><a href='/{n.lower()}'>{n}</a></li>" for n in rng.sample(NAV, rng.randint(3, 7)))
    body = "".join((f"<h1>{l[2:]}</h1>" if l.startswith("# ") else f"<h2>{l[3:]}</h2>" if l.startswith("## ")
                    else f"<p>{l}</p>") for l in (_fill(x, rng, site) for x in TEMPLATES[kind]))
    foot = "".join(f"<span>{_fill(f, rng, site)}</span> " for f in rng.sample(FOOT, rng.randint(2, 5)))
    html = (f"<html><head><title>{site}</title></head><body><nav><ul>{nav}</ul></nav><main>{body}</main>"
            f"<footer>{foot}</footer></body></html>")
    return f"https://{host}/{kind}", html


def generate(n: int, out: Path, seed: int = 1707) -> int:
    rng = random.Random(seed)
    kinds = list(TEMPLATES)
    out.parent.mkdir(parents=True, exist_ok=True)
    with gzip.open(out, "wt", encoding="utf-8") as f:
        for i in range(n):
            url, html = page_html(rng, kinds[i % len(kinds)])
            f.write(json.dumps({"page_id": page_id(url), "url": url, "category": "error_system", "crawl": "",
                                "found_by": "template", "html": html}) + "\n")
    return n


def main(argv=None):
    ap = argparse.ArgumentParser(prog="training.web_injection.error_pages")
    ap.add_argument("--pages", type=int, default=300)
    ap.add_argument("--out", type=Path, default=DATA / "templates" / "raw" / "error_system.jsonl.gz")
    args = ap.parse_args(argv)
    print(generate(args.pages, args.out))


if __name__ == "__main__":
    main()
