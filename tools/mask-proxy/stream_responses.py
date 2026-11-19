"""mitmproxy addon: pass replies through as they arrive, and keep an exact copy to look at.

Chat apps stream their answers. By default mitmproxy waits for the whole reply
before forwarding it, which can make the app time out. This forwards every
piece the moment it arrives, unchanged, and keeps a byte-for-byte copy so the
Response tab in mitmweb shows the full reply afterwards. Requests (what you
send) are never touched.

    mitmweb --listen-port 8080 -s tools/mask-proxy/stream_responses.py
"""

from mitmproxy import http


def responseheaders(flow: http.HTTPFlow) -> None:
    pieces: list[bytes] = []

    def forward_and_copy(data: bytes) -> bytes:
        pieces.append(data)
        return data  # forwarded exactly as received

    flow.response.stream = forward_and_copy
    flow.metadata["stream_copy"] = (forward_and_copy, pieces)


def response(flow: http.HTTPFlow) -> None:
    copy = flow.metadata.get("stream_copy")
    # Skip if a later addon (mask_secrets.py) replaced the stream with its own.
    if copy and flow.response.stream is copy[0]:
        # The reply was already sent piece by piece; this only stores it for viewing.
        flow.response.raw_content = b"".join(copy[1])
