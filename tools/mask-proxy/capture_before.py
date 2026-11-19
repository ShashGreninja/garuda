"""mitmproxy addon: remember each chat request exactly as the app sent it.

Load it BEFORE mask_secrets.py. It keeps the untouched body in memory only;
dump_prompts.py (loaded after mask_secrets.py) then saves and prints the
before and after versions side by side.
"""

from mitmproxy import http

MATCH = ("generateContent", "streamGenerateContent")


def request(flow: http.HTTPFlow) -> None:
    if any(m in flow.request.path for m in MATCH):
        flow.metadata["original_body"] = flow.request.get_content() or b""
