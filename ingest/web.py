"""Locked-down web fetcher for untrusted pages.

Rules:
* HTTPS only, GET only, default port (443) only, no credentials in the URL.
* Domain pinned: every redirect must stay on the exact host the user typed.
* At most ``max_redirects`` hops, each re-checked.
* Body size cap (streamed, so a missing/lying Content-Length doesn't help) and a
  wall-clock deadline for the whole fetch.
* SSRF protection: the host must resolve only to public IPs. Loopback,
  private, link-local (cloud metadata 169.254.169.254), CGNAT, multicast and
  reserved ranges are refused, including IPv4-mapped IPv6 forms.
* Proxy environment variables are ignored (``trust_env=False``), since a proxy
  would make the IP check meaningless.

Known limitation: the IP check and httpx's own connection each resolve DNS, so
a DNS-rebinding attacker controlling the domain could answer differently the
second time. Closing that fully needs connecting to the checked IP directly
(custom transport with SNI/Host set). The user-typed domain is trusted input,
which keeps this risk low.
"""
from __future__ import annotations

import ipaddress
import socket
import time
from dataclasses import dataclass, field
from urllib.parse import urljoin, urlsplit

import httpx

USER_AGENT = "EthereumFoundation-ingest/0.1"


class FetchError(Exception):
    """The fetch failed (network, HTTP status, timeout)."""


class FetchBlocked(FetchError):
    """The fetch was refused by policy."""


@dataclass(frozen=True)
class FetchPolicy:
    max_bytes: int = 2_000_000
    timeout_s: float = 10.0  # total wall-clock budget for the whole fetch
    max_redirects: int = 3
    allowed_content_types: tuple[str, ...] = ("text/html", "application/xhtml+xml")


IMAGE_POLICY = FetchPolicy(
    max_bytes=5_000_000,
    timeout_s=10.0,
    max_redirects=2,
    allowed_content_types=("image/png", "image/jpeg", "image/webp", "image/gif", "image/bmp", "image/tiff"),
)


@dataclass
class FetchedPage:
    requested_url: str
    final_url: str
    status: int
    content_type: str
    body: bytes
    charset: str | None = None
    redirects: list[str] = field(default_factory=list)

    @property
    def html(self) -> str:
        try:
            return self.body.decode(self.charset or "utf-8", errors="replace")
        except LookupError:  # unknown charset name
            return self.body.decode("utf-8", errors="replace")


def check_url(url: str, pinned_host: str | None = None) -> str:
    """Validate the URL's shape and return its lower-cased host."""
    parts = urlsplit(url)
    if parts.scheme.lower() != "https":
        raise FetchBlocked(f"only https:// URLs are allowed (got {parts.scheme or 'no scheme'!r})")
    if parts.username is not None or parts.password is not None:
        raise FetchBlocked("credentials in the URL are not allowed")
    host = (parts.hostname or "").rstrip(".")
    if not host:
        raise FetchBlocked("URL has no host")
    try:
        port = parts.port
    except ValueError:
        raise FetchBlocked("invalid port") from None
    if port not in (None, 443):
        raise FetchBlocked(f"non-default port {port} is not allowed")
    if pinned_host is not None and host != pinned_host:
        raise FetchBlocked(f"redirect left the pinned domain: {host!r} != {pinned_host!r}")
    return host


def check_ip(ip: str) -> None:
    addr = ipaddress.ip_address(ip.split("%", 1)[0])  # drop IPv6 zone id
    if isinstance(addr, ipaddress.IPv6Address) and addr.ipv4_mapped:
        addr = addr.ipv4_mapped
    if not addr.is_global or addr.is_multicast:
        raise FetchBlocked(f"refusing non-public address {addr}")


def resolve_public(host: str, resolver=socket.getaddrinfo) -> list[str]:
    """Resolve ``host``; every address must be public."""
    try:
        check_ip(host)  # IP literal
        return [host]
    except ValueError:
        pass  # not an IP literal, so resolve it
    try:
        infos = resolver(host, 443, type=socket.SOCK_STREAM)
    except socket.gaierror as exc:
        raise FetchError(f"DNS lookup failed for {host!r}: {exc}") from None
    ips = sorted({info[4][0] for info in infos})
    if not ips:
        raise FetchError(f"DNS returned no addresses for {host!r}")
    for ip in ips:
        check_ip(ip)
    return ips


def safe_fetch(
    url: str,
    policy: FetchPolicy = FetchPolicy(),
    *,
    pinned_host: str | None = None,
    transport: httpx.BaseTransport | None = None,
    resolver=socket.getaddrinfo,
) -> FetchedPage:
    """GET ``url`` under ``policy``. Redirects must stay on ``pinned_host``
    (default: the host of ``url`` itself)."""
    deadline = time.monotonic() + policy.timeout_s
    pinned = check_url(url, pinned_host)
    current = url
    redirects: list[str] = []

    client = httpx.Client(
        transport=transport,
        follow_redirects=False,  # we follow by hand so each hop is re-checked
        timeout=httpx.Timeout(policy.timeout_s),
        trust_env=False,
        headers={
            "User-Agent": USER_AGENT,
            "Accept": ",".join(policy.allowed_content_types),
            "Accept-Encoding": "identity",  # no compression -> no decompression bombs
        },
    )
    try:
        with client:
            for _hop in range(policy.max_redirects + 1):
                host = check_url(current, pinned)
                resolve_public(host, resolver)
                with client.stream("GET", current) as resp:
                    if resp.is_redirect:
                        location = resp.headers.get("location")
                        if not location:
                            raise FetchError(f"HTTP {resp.status_code} redirect without Location")
                        current = urljoin(current, location)
                        redirects.append(current)
                        continue
                    if resp.status_code != 200:
                        raise FetchError(f"HTTP {resp.status_code} from {current}")
                    ctype = resp.headers.get("content-type", "").split(";")[0].strip().lower()
                    if ctype not in policy.allowed_content_types:
                        raise FetchBlocked(f"content type {ctype or 'missing'!r} is not allowed")
                    declared = resp.headers.get("content-length", "")
                    if declared.isdigit() and int(declared) > policy.max_bytes:
                        raise FetchBlocked(f"page is {declared} bytes, cap is {policy.max_bytes}")

                    body = bytearray()
                    for chunk in resp.iter_bytes():
                        body += chunk
                        if len(body) > policy.max_bytes:
                            raise FetchBlocked(f"page exceeded the {policy.max_bytes}-byte cap")
                        if time.monotonic() > deadline:
                            raise FetchError(f"fetch exceeded {policy.timeout_s}s")

                    return FetchedPage(url, current, resp.status_code, ctype, bytes(body),
                                       resp.charset_encoding, redirects)
            raise FetchBlocked(f"more than {policy.max_redirects} redirects")
    except httpx.TimeoutException:
        raise FetchError(f"fetch exceeded {policy.timeout_s}s") from None
    except httpx.HTTPError as exc:
        raise FetchError(f"network error: {exc.__class__.__name__}: {exc}") from None
