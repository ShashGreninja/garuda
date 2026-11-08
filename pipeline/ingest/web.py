"""SSRF-hardened fetch for a URL the *user typed* (never a URL found in content).

* https only, port 443 only, GET only, no credentials in the URL, IDNA-normalised host.
* DNS is resolved here; every resolved IP must be public (no private, loopback,
  link-local, CGNAT, multicast, reserved, IPv4-mapped-private IPv6). The socket then
  connects to that exact validated IP with SNI/Host set to the name, closing the
  DNS-rebinding window between check and connect.
* Redirects: at most 3, each re-validated, and only to the same host.
* Size cap on the raw body (no compression requested), connect/read timeout,
  proxies ignored, no cookies, generic User-Agent.
* Records the final URL, content type, byte size and sha256 for the audit log.
"""
from __future__ import annotations

import hashlib
import http.client
import ipaddress
import socket
import ssl
from dataclasses import dataclass
from urllib.parse import urljoin, urlsplit

from ..errors import Rejected


@dataclass
class Fetched:
    url: str
    content_type: str
    body: bytes
    sha256: str
    redirects: list[str]
    ip: str


def _public_ips(host: str) -> list[str]:
    try:
        infos = socket.getaddrinfo(host, 443, type=socket.SOCK_STREAM)
    except socket.gaierror as exc:
        raise Rejected(f"Could not resolve {host}.", code="web_dns") from exc
    ips = []
    for info in infos:
        ip = ipaddress.ip_address(info[4][0])
        if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped:
            ip = ip.ipv4_mapped
        if (ip.is_private or ip.is_loopback or ip.is_link_local or ip.is_multicast or ip.is_reserved
                or ip.is_unspecified or (isinstance(ip, ipaddress.IPv4Address) and ip in ipaddress.ip_network("100.64.0.0/10"))):
            raise Rejected(f"{host} resolves to a non-public address ({ip}); refused (SSRF protection).", code="web_ssrf")
        ips.append(str(ip))
    if not ips:
        raise Rejected(f"{host} has no usable address.", code="web_dns")
    return ips


class _PinnedHTTPS(http.client.HTTPSConnection):
    def __init__(self, host: str, ip: str, timeout: float):
        super().__init__(host, 443, timeout=timeout, context=ssl.create_default_context())
        self._ip = ip

    def connect(self):  # connect to the validated IP, verify the certificate for the host name
        sock = socket.create_connection((self._ip, 443), self.timeout)
        self.sock = self._context.wrap_socket(sock, server_hostname=self.host)


def _check_url(url: str) -> tuple[str, str]:
    parts = urlsplit(url.strip())
    if parts.scheme != "https":
        raise Rejected("Only https:// URLs are fetched.", code="web_scheme")
    if parts.username or parts.password or "@" in parts.netloc:
        raise Rejected("URLs with credentials or '@' in the host part are refused.", code="web_userinfo")
    if parts.port not in (None, 443):
        raise Rejected("Only the default HTTPS port (443) is allowed.", code="web_port")
    host = (parts.hostname or "").rstrip(".")
    if not host:
        raise Rejected("URL has no host.", code="web_host")
    try:
        host = host.encode("idna").decode("ascii").lower()
    except UnicodeError as exc:
        raise Rejected("Host name is not valid IDNA.", code="web_host") from exc
    try:
        ipaddress.ip_address(host)
        raise Rejected("Literal IP URLs are refused; use a host name.", code="web_ip_literal")
    except ValueError:
        pass
    path = parts.path or "/"
    if parts.query:
        path += "?" + parts.query
    return host, path


def fetch(url: str, *, max_bytes: int, timeout: float) -> Fetched:
    host, path = _check_url(url)
    origin_host = host
    redirects: list[str] = []
    for _ in range(4):
        ip = _public_ips(host)[0]
        conn = _PinnedHTTPS(host, ip, timeout)
        try:
            conn.request("GET", path, headers={"Host": host, "User-Agent": "eth-access-layer/1.0",
                                               "Accept": "text/html,text/plain,text/csv,application/pdf",
                                               "Accept-Encoding": "identity"})
            resp = conn.getresponse()
            if resp.status in (301, 302, 303, 307, 308):
                loc = resp.getheader("Location") or ""
                nxt = urljoin(f"https://{host}{path}", loc)
                host2, path2 = _check_url(nxt)
                if host2 != origin_host:
                    raise Rejected(f"Redirect to another host ({host2}) refused.", code="web_redirect")
                redirects.append(nxt)
                host, path = host2, path2
                continue
            if resp.status != 200:
                raise Rejected(f"Server answered HTTP {resp.status}.", code="web_status")
            body = resp.read(max_bytes + 1)
            if len(body) > max_bytes:
                raise Rejected(f"Page larger than {max_bytes} bytes; refused.", code="web_size")
            ctype = (resp.getheader("Content-Type") or "").split(";")[0].strip().lower()
            return Fetched(f"https://{host}{path}", ctype, body, hashlib.sha256(body).hexdigest(), redirects, ip)
        except (OSError, http.client.HTTPException) as exc:
            raise Rejected(f"Could not fetch the page ({type(exc).__name__}).", code="web_io") from exc
        finally:
            conn.close()
    raise Rejected("Too many redirects.", code="web_redirect")
