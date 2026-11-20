"""Locked-down HTTPS fetcher for untrusted web pages.

Copied from branch f0101_web_extract_and_detect_cpy_paste (ingest/web.py). Changed here:
  - redirects may stay within the URL's registrable domain (acme.org <-> www.acme.org),
    not only the exact host, because sites commonly redirect the bare domain to www;
    the registrable domain comes from the Public Suffix List bundled with tldextract
    (no network lookup), so user1.github.io and user2.github.io stay apart;
  - IP-address hosts are refused outright (a user names a site, not an address);
  - a policy for the page's own stylesheets and images (the browser check loads those
    through this fetcher, never directly).

Rules: HTTPS only, GET only, port 443 only, no credentials in the URL, at most
`max_redirects` hops (each re-checked), a body size cap (streamed, so a missing or lying
Content-Length doesn't help), a wall-clock deadline, no compression, proxy variables
ignored, and every resolved address must be public (loopback, private, link-local such
as cloud metadata 169.254.169.254, CGNAT, multicast and reserved ranges are refused,
including IPv4-mapped IPv6).

"""
from __future__ import annotations

import ipaddress
import socket
import time
from dataclasses import dataclass, field
from functools import lru_cache
from urllib.parse import urljoin, urlsplit

import httpx

USER_AGENT = "Mozilla/5.0 (compatible; EthereumFoundation-wallet-reader/0.1)"


class FetchError(Exception):
    """The fetch failed (network, HTTP status, timeout). The message holds no page text."""


class FetchBlocked(FetchError):
    """The fetch was refused by policy."""


@dataclass(frozen=True)
class FetchPolicy:
    max_bytes: int = 2_000_000
    timeout_s: float = 10.0          # total wall-clock budget for the whole fetch
    max_redirects: int = 3
    allowed_content_types: tuple[str, ...] = ("text/html", "application/xhtml+xml")


PAGE_POLICY = FetchPolicy()
STYLE_POLICY = FetchPolicy(max_bytes=1_000_000, timeout_s=8.0, max_redirects=2, allowed_content_types=("text/css",))
IMAGE_POLICY = FetchPolicy(max_bytes=5_000_000, timeout_s=10.0, max_redirects=2,
                           allowed_content_types=("image/png", "image/jpeg", "image/webp", "image/gif",
                                                  "image/bmp", "image/tiff"))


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
    def text(self) -> str:
        try:
            return self.body.decode(self.charset or "utf-8", errors="replace")
        except LookupError:  # unknown charset name
            return self.body.decode("utf-8", errors="replace")


@lru_cache(maxsize=1)
def _psl():
    import tldextract
    return tldextract.TLDExtract(suffix_list_urls=(), cache_dir=None,   # bundled list, never the network
                                   include_psl_private_domains=True)       # github.io: one site per user


def registrable_domain(host: str) -> str:
    """acme.org for www.acme.org; the host itself when it has no public suffix."""
    ext = _psl()(host)
    return ext.top_domain_under_public_suffix or host


def _is_ip(host: str) -> bool:
    try:
        ipaddress.ip_address(host.strip("[]").split("%", 1)[0])
        return True
    except ValueError:
        return False


def check_url(url: str, pinned_domain: str | None = None) -> str:
    """Validate the URL's shape and return its lower-cased host."""
    parts = urlsplit(url)
    if parts.scheme.lower() != "https":
        raise FetchBlocked(f"only https:// addresses are read (got {parts.scheme or 'no scheme'})")
    if parts.username is not None or parts.password is not None:
        raise FetchBlocked("a user name or password in the address isn't allowed")
    host = (parts.hostname or "").rstrip(".").lower()
    if not host:
        raise FetchBlocked("the address has no host")
    if _is_ip(host):
        raise FetchBlocked("IP addresses aren't read, only site names")
    try:
        port = parts.port
    except ValueError:
        raise FetchBlocked("invalid port") from None
    if port not in (None, 443):
        raise FetchBlocked(f"port {port} isn't allowed")
    if pinned_domain is not None and registrable_domain(host) != pinned_domain:
        raise FetchBlocked(f"it redirected to another site ({host})")
    return host


def check_ip(ip: str) -> None:
    addr = ipaddress.ip_address(ip.split("%", 1)[0])  # drop IPv6 zone id
    if isinstance(addr, ipaddress.IPv6Address) and addr.ipv4_mapped:
        addr = addr.ipv4_mapped
    if not addr.is_global or addr.is_multicast:
        raise FetchBlocked(f"it points to a non-public address ({addr})")


def resolve_public(host: str, resolver=socket.getaddrinfo) -> list[str]:
    """Resolve `host`; every address must be public."""
    try:
        infos = resolver(host, 443, type=socket.SOCK_STREAM)
    except socket.gaierror:
        raise FetchError(f"{host} could not be found (DNS lookup failed)") from None
    ips = sorted({info[4][0] for info in infos})
    if not ips:
        raise FetchError(f"{host} could not be found (no addresses)")
    for ip in ips:
        check_ip(ip)
    return ips


def safe_fetch(url: str, policy: FetchPolicy = PAGE_POLICY, *, pinned_domain: str | None = None,
               transport: httpx.BaseTransport | None = None, resolver=socket.getaddrinfo) -> FetchedPage:
    """GET `url` under `policy`. Redirects must stay within `pinned_domain` (default: the
    registrable domain of `url` itself)."""
    deadline = time.monotonic() + policy.timeout_s
    first = check_url(url)
    pinned = pinned_domain or registrable_domain(first)
    check_url(url, pinned)
    current = url
    redirects: list[str] = []
    client = httpx.Client(
        transport=transport,
        follow_redirects=False,      # followed by hand so each hop is re-checked
        timeout=httpx.Timeout(policy.timeout_s),
        limits=httpx.Limits(max_keepalive_connections=0),
        trust_env=False,
        headers={"User-Agent": USER_AGENT, "Accept": ",".join(policy.allowed_content_types),
                 "Accept-Encoding": "identity"},   # no compression -> no decompression bombs
    )
    try:
        with client:
            for _hop in range(policy.max_redirects + 1):
                host = check_url(current, pinned)
                addresses = resolve_public(host, resolver)
                target = httpx.URL(current).copy_with(host=addresses[0])
                with client.stream("GET", target, headers={"Host": host},
                                   extensions={"sni_hostname": host}) as resp:
                    if resp.is_redirect:
                        location = resp.headers.get("location")
                        if not location:
                            raise FetchError(f"HTTP {resp.status_code} redirect without a target")
                        current = urljoin(current, location)
                        redirects.append(current)
                        continue
                    if resp.status_code != 200:
                        raise FetchError(f"the site answered HTTP {resp.status_code}")
                    encoding = resp.headers.get("content-encoding", "identity").strip().lower()
                    if encoding != "identity":
                        raise FetchBlocked("compressed responses aren't allowed")
                    ctype = resp.headers.get("content-type", "").split(";")[0].strip().lower()
                    if ctype not in policy.allowed_content_types:
                        raise FetchBlocked(f"it isn't a web page (content type {ctype or 'missing'})")
                    declared = resp.headers.get("content-length", "")
                    if declared.isdigit() and int(declared) > policy.max_bytes:
                        raise FetchBlocked(f"it is larger than {policy.max_bytes // 1_000_000} MB")
                    body = bytearray()
                    for chunk in resp.iter_bytes():
                        body += chunk
                        if len(body) > policy.max_bytes:
                            raise FetchBlocked(f"it is larger than {policy.max_bytes // 1_000_000} MB")
                        if time.monotonic() > deadline:
                            raise FetchError(f"it took longer than {policy.timeout_s:g} s")
                    return FetchedPage(url, current, resp.status_code, ctype, bytes(body),
                                       resp.charset_encoding, redirects)
            raise FetchBlocked(f"more than {policy.max_redirects} redirects")
    except httpx.TimeoutException:
        raise FetchError(f"it took longer than {policy.timeout_s:g} s") from None
    except httpx.HTTPError as exc:
        raise FetchError(f"network error ({exc.__class__.__name__})") from None


__all__ = ["FetchBlocked", "FetchError", "FetchPolicy", "FetchedPage", "IMAGE_POLICY", "PAGE_POLICY",
           "STYLE_POLICY", "check_ip", "check_url", "registrable_domain", "resolve_public", "safe_fetch"]
