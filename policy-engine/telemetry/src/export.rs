//! The exporter: one background thread per process, a bounded queue in front of it, and a
//! plain HTTP/1.1 POST to a collector on this machine. Nothing here can block or fail the
//! caller: a full queue drops the span, a collector that is down loses the batch.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use crate::otlp::{self, SpanRecord};

/// Spans waiting to be sent; more are dropped.
pub const QUEUE: usize = 4096;
const BATCH: usize = 256;
const TRACES_EVERY: Duration = Duration::from_secs(2);
const METRICS_EVERY: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_millis(500);
const IO: Duration = Duration::from_secs(2);

/// Where the collector listens: `http://` and a loopback host only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub addr: SocketAddr,
}

pub const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:4318";

impl Endpoint {
    /// `http://127.0.0.1[:port]`, `http://localhost[:port]` or `http://[::1][:port]`, with no
    /// user info and nothing after the authority but an optional `/`. Telemetry never leaves
    /// the machine, so it can't go around Tor (D185) or reach anyone else.
    pub fn parse(url: &str) -> Result<Endpoint, String> {
        let rest = url
            .strip_prefix("http://")
            .ok_or("the endpoint must start with http://")?;
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.is_empty() || authority.contains(['/', '?', '#', '@']) {
            return Err("the endpoint must be http://<loopback host>[:port]".into());
        }
        let (host, port) = match authority.strip_prefix('[') {
            Some(inner) => {
                let (h, tail) = inner.split_once(']').ok_or("bad IPv6 host")?;
                (h, tail.strip_prefix(':'))
            }
            None => match authority.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (authority, None),
            },
        };
        let port: u16 = match port {
            None => 4318,
            Some(p) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                p.parse().map_err(|_| "bad port")?
            }
            Some(_) => return Err("bad port".into()),
        };
        let ip = match host.to_ascii_lowercase().as_str() {
            "127.0.0.1" | "localhost" => "127.0.0.1",
            "::1" => "::1",
            _ => {
                return Err(
                    "the collector must be on this machine (127.0.0.1, localhost or [::1])".into(),
                );
            }
        };
        let addr = if ip == "::1" {
            SocketAddr::new(std::net::Ipv6Addr::LOCALHOST.into(), port)
        } else {
            SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), port)
        };
        Ok(Endpoint {
            host: authority.to_string(),
            addr,
        })
    }
}

/// POSTs `body` as JSON to `path`; returns the HTTP status.
pub fn post(ep: &Endpoint, path: &str, body: &[u8]) -> std::io::Result<u16> {
    let mut s = TcpStream::connect_timeout(&ep.addr, CONNECT)?;
    s.set_write_timeout(Some(IO))?;
    s.set_read_timeout(Some(IO))?;
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        ep.host,
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body)?;
    let mut buf = [0u8; 64];
    let mut got = Vec::new();
    while !got.windows(2).any(|w| w == b"\r\n") && got.len() < 512 {
        let n = s.read(&mut buf)?;
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
    }
    let line = String::from_utf8_lossy(&got);
    line.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| std::io::Error::other("no HTTP status"))
}

pub enum Msg {
    Span(Box<SpanRecord>),
    /// Send everything now; answer when done.
    Flush(SyncSender<()>),
}

/// The exporter thread's loop. `metrics` makes the current metrics body.
pub fn run(rx: Receiver<Msg>, ep: Endpoint, metrics: impl Fn() -> Option<Vec<u8>>) {
    let mut batch: Vec<SpanRecord> = Vec::new();
    let (mut traces_at, mut metrics_at) = (Instant::now(), Instant::now());
    let send_traces = |batch: &mut Vec<SpanRecord>| {
        if !batch.is_empty() {
            let body = otlp::traces(batch).to_string();
            let _ = post(&ep, "/v1/traces", body.as_bytes());
            batch.clear();
        }
    };
    let send_metrics = || {
        if let Some(body) = metrics() {
            let _ = post(&ep, "/v1/metrics", &body);
        }
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Msg::Span(s)) => batch.push(*s),
            Ok(Msg::Flush(done)) => {
                send_traces(&mut batch);
                send_metrics();
                (traces_at, metrics_at) = (Instant::now(), Instant::now());
                let _ = done.send(());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                send_traces(&mut batch);
                send_metrics();
                return;
            }
        }
        if batch.len() >= BATCH || (!batch.is_empty() && traces_at.elapsed() >= TRACES_EVERY) {
            send_traces(&mut batch);
            traces_at = Instant::now();
        }
        if metrics_at.elapsed() >= METRICS_EVERY {
            send_metrics();
            metrics_at = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn only_plain_http_to_this_machine_is_an_endpoint() {
        for good in [
            "http://127.0.0.1:4318",
            "http://localhost:4318/",
            "http://[::1]:4318",
            "http://127.0.0.1",
        ] {
            assert!(Endpoint::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "https://127.0.0.1:4318",
            "http://collector.example:4318",
            "http://127.0.0.1:4318@evil.example",
            "http://127.0.0.1.evil.example:4318",
            "http://127.0.0.1:4318/v1/traces",
            "http://127.0.0.1:x",
            "http://10.0.0.5:4318",
            "127.0.0.1:4318",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_post_reaches_the_listener_with_its_path_and_body() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let ep = Endpoint::parse(&format!(
            "http://127.0.0.1:{}",
            l.local_addr().unwrap().port()
        ))
        .unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 1024];
            while !String::from_utf8_lossy(&got).contains("{\"a\":1}") {
                let n = s.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
            }
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
            String::from_utf8(got).unwrap()
        });
        assert_eq!(post(&ep, "/v1/traces", b"{\"a\":1}").unwrap(), 200);
        let req = server.join().unwrap();
        assert!(req.starts_with("POST /v1/traces HTTP/1.1\r\n"));
        assert!(req.contains("Content-Type: application/json"));
    }

    #[test]
    fn a_collector_that_is_down_fails_fast() {
        // Bind then drop: the port is (almost certainly) closed.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let ep = Endpoint::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let t = Instant::now();
        assert!(post(&ep, "/v1/traces", b"{}").is_err());
        assert!(t.elapsed() < Duration::from_secs(3));
    }
}
