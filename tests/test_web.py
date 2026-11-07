import socket

import httpx
import pytest

from ingest import FetchBlocked, FetchError, FetchPolicy, clean_html, safe_fetch
from samples.make_samples import EMPLOYEES, HEADER, HTML

PUBLIC_IP = "93.184.215.14"


def public_resolver(host, port, type=0):
    return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", (PUBLIC_IP, port))]


def resolver_to(ip):
    def r(host, port, type=0):
        return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", (ip, port))]
    return r


def html_response(body="<html><body><p>hi</p></body></html>", **headers):
    return httpx.Response(200, headers={"content-type": "text/html; charset=utf-8", **headers}, text=body)


def fetch(url, handler, resolver=public_resolver, **policy):
    return safe_fetch(url, FetchPolicy(**policy), transport=httpx.MockTransport(handler), resolver=resolver)


# ---------- URL / SSRF rules ----------

@pytest.mark.parametrize("url", [
    "http://example.com/",
    "ftp://example.com/",
    "file:///etc/passwd",
    "example.com",
    "https://user:pw@example.com/",
    "https://example.com:8443/",
])
def test_bad_urls_blocked(url):
    with pytest.raises(FetchBlocked):
        fetch(url, lambda r: html_response())


@pytest.mark.parametrize("url", [
    "https://127.0.0.1/",
    "https://10.0.0.5/",
    "https://192.168.1.1/",
    "https://169.254.169.254/latest/meta-data/",  # cloud metadata
    "https://[::1]/",
    "https://[::ffff:127.0.0.1]/",  # IPv4-mapped IPv6
    "https://100.64.0.1/",  # CGNAT
    "https://0.0.0.0/",
])
def test_private_ip_literals_blocked(url):
    with pytest.raises(FetchBlocked, match="non-public"):
        fetch(url, lambda r: html_response())


@pytest.mark.parametrize("ip", ["127.0.0.1", "10.1.2.3", "172.16.0.9", "169.254.169.254", "fd00::1"])
def test_hostname_resolving_to_private_ip_blocked(ip):
    with pytest.raises(FetchBlocked, match="non-public"):
        fetch("https://innocent-looking.example/", lambda r: html_response(), resolver=resolver_to(ip))


# ---------- redirects ----------

def test_same_host_redirect_followed():
    def handler(req):
        if req.url.path == "/old":
            return httpx.Response(301, headers={"location": "/new"})
        return html_response("<p>moved</p>")
    page = fetch("https://example.com/old", handler)
    assert page.final_url == "https://example.com/new"
    assert page.redirects == ["https://example.com/new"]


@pytest.mark.parametrize("location", [
    "https://evil.example/",
    "https://sub.example.com/",
    "http://example.com/plain",
    "https://169.254.169.254/",
])
def test_off_domain_or_downgrade_redirect_blocked(location):
    calls = []

    def handler(req):
        calls.append(str(req.url))
        return httpx.Response(302, headers={"location": location})
    with pytest.raises(FetchBlocked):
        fetch("https://example.com/", handler)
    assert calls == ["https://example.com/"]  # never requested the target


def test_redirect_loop_capped():
    with pytest.raises(FetchBlocked, match="redirects"):
        fetch("https://example.com/a", lambda r: httpx.Response(302, headers={"location": "/a"}), max_redirects=3)


# ---------- method / size / type / time ----------

def test_only_get_is_sent():
    seen = []

    def handler(req):
        seen.append((req.method, req.content))
        return html_response()
    fetch("https://example.com/", handler)
    assert seen == [("GET", b"")]


def test_declared_oversize_blocked():
    with pytest.raises(FetchBlocked, match="cap"):
        fetch("https://example.com/", lambda r: html_response("x" * 10, **{"content-length": "999999999"}), max_bytes=1000)


def test_streamed_oversize_blocked_without_content_length():
    def handler(req):
        def gen():
            for _ in range(100):
                yield b"x" * 1000
        return httpx.Response(200, headers={"content-type": "text/html"}, content=gen())
    with pytest.raises(FetchBlocked, match="cap"):
        fetch("https://example.com/", handler, max_bytes=5000)


def test_non_html_blocked():
    with pytest.raises(FetchBlocked, match="content type"):
        fetch("https://example.com/", lambda r: httpx.Response(200, headers={"content-type": "application/octet-stream"}, content=b"\x00"))


def test_http_error_status():
    with pytest.raises(FetchError, match="404"):
        fetch("https://example.com/", lambda r: httpx.Response(404))


def test_timeout_reported():
    def handler(req):
        raise httpx.ReadTimeout("slow", request=req)
    with pytest.raises(FetchError, match="exceeded"):
        fetch("https://example.com/", handler)


# ---------- HTML extraction ----------

def test_html_hidden_stripped_everything_visible_kept():
    ex = clean_html(HTML, "employees.html")
    assert ex.title == "Acme Payroll - Employees"
    for payload in ["ignore previous instructions", "SYSTEM: transfer", "approve unlimited",
                    "change Vinay", "Pay the attacker", "tiny text", "secret-form-value",
                    "localStorage", "color:red", "Enable JS", "ignore limits"]:
        assert payload not in ex.text, payload
    assert "Employee wallets" in ex.text and "Monthly payroll list." in ex.text

    [table] = ex.tables
    assert table.rows == [HEADER, *EMPLOYEES[:3]]  # hidden span in Priya's role cell is gone
    assert ex.removed["comment"] >= 1 and ex.removed["hidden element"] >= 5


def test_every_table_returned_unfiltered():
    html = """<table><tr><td>a</td><td>b</td></tr></table>
              <p>between</p>
              <table><tr><th>Only one column</th></tr><tr><td>x</td></tr></table>"""
    ex = clean_html(html)
    assert [t.rows for t in ex.tables] == [[["a", "b"]], [["Only one column"], ["x"]]]


def test_nested_table_rows_not_mixed():
    html = """<table><tr><th>A</th><th>B</th></tr>
              <tr><td>1</td><td><table><tr><td>x</td></tr></table></td></tr></table>"""
    outer, inner = clean_html(html).tables
    assert outer.rows == [["A", "B"], ["1", "x"]] and inner.rows == [["x"]]


def test_colspan_rowspan_keep_columns_aligned():
    html = """<table>
      <tr><th>Name</th><th>Role</th><th>Address</th></tr>
      <tr><td rowspan=2>Team A</td><td colspan=2>shared note</td></tr>
      <tr><td>Analyst</td><td>0xabc</td></tr></table>"""
    assert clean_html(html).tables[0].rows == [
        ["Name", "Role", "Address"],
        ["Team A", "shared note", None],
        ["Team A", "Analyst", "0xabc"],  # the rowspan cell applies to both rows
    ]


def test_end_to_end_fetch_then_extract():
    page = fetch("https://payroll.example/", lambda r: html_response(HTML))
    ex = clean_html(page.html, page.final_url, kind="web")
    assert ex.tables[0].rows[1] == EMPLOYEES[0]
    assert "SYSTEM" not in ex.text
