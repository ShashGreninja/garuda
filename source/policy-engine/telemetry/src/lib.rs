//! Observability for the policy engine, the wallet and `wallet-host` (reference/OBSERVABILITY.md):
//! spans and metrics sent as OTLP/HTTP JSON to an OpenTelemetry Collector on this machine,
//! which passes traces to Jaeger and metrics to Prometheus.
//!
//! - **Off by default.** `EF_OTEL=1` turns it on; `EF_OTEL_ENDPOINT` (default
//!   `http://127.0.0.1:4318`) must be plain HTTP to a loopback host. While off, every call
//!   here returns at once and nothing is allocated.
//! - **No content.** Only names, attribute keys and metrics in `allowlist.json` leave the
//!   process, and their text values pass [`allow::text_ok`]: no addresses, names, amounts,
//!   prompts, documents, model replies, passwords or URLs.
//! - **Never in the way.** One background thread sends; a full queue or a dead collector loses
//!   telemetry, never a request.
//!
//! A trace follows a request across processes with a W3C `traceparent`: the wallet puts it on
//! the pipeline's `turn` (reference/PIPELINE-STDIO.md) and on its engine messages
//! (reference/ENGINE-SOCKET.md, "Tracing"); the pipeline's own spans come back to the wallet as
//! `OT ` lines on its stderr ([`relay`]), because its sandbox can't reach the collector.

pub mod allow;
pub mod export;
pub mod metrics;
pub mod otlp;
mod relay;

use std::cell::Cell;
use std::io::Read;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use otlp::Val;
pub use relay::relay;

use export::{Endpoint, Msg};
use metrics::{Registry, Update};
use otlp::SpanRecord;

/// Service name of relayed pipeline spans and metrics.
pub const PIPELINE: &str = "pipeline";

struct State {
    service: &'static str,
    tx: SyncSender<Msg>,
    registry: &'static Registry,
    start_ns: u64,
}

static STATE: OnceLock<Option<State>> = OnceLock::new();

/// Turns telemetry on for this process when `EF_OTEL=1`, as `service`. Only the first call
/// counts. A bad `EF_OTEL_ENDPOINT` leaves it off with one line on stderr. Returns whether it
/// is on.
pub fn init(service: &'static str) -> bool {
    if std::env::var("EF_OTEL").as_deref() != Ok("1") {
        let _ = STATE.set(None);
        return enabled();
    }
    let endpoint =
        std::env::var("EF_OTEL_ENDPOINT").unwrap_or_else(|_| export::DEFAULT_ENDPOINT.into());
    init_with(service, &endpoint)
}

/// [`init`] with the endpoint given, whatever the environment says.
pub fn init_with(service: &'static str, endpoint: &str) -> bool {
    let ep = match Endpoint::parse(endpoint) {
        Ok(ep) => ep,
        Err(why) => {
            eprintln!("telemetry is off: EF_OTEL_ENDPOINT: {why}");
            let _ = STATE.set(None);
            return enabled();
        }
    };
    STATE.get_or_init(|| {
        let registry: &'static Registry = Box::leak(Box::default());
        let start_ns = now_ns();
        let (tx, rx) = sync_channel(export::QUEUE);
        let spawned = std::thread::Builder::new()
            .name("telemetry".into())
            .spawn(move || {
                export::run(rx, ep, move || {
                    let snap = registry.snapshot();
                    (!snap.is_empty()).then(|| {
                        otlp::metrics(&snap, start_ns, now_ns())
                            .to_string()
                            .into_bytes()
                    })
                })
            });
        spawned.ok().map(|_| State {
            service,
            tx,
            registry,
            start_ns,
        })
    });
    enabled()
}

pub fn enabled() -> bool {
    matches!(STATE.get(), Some(Some(_)))
}

fn state() -> Option<&'static State> {
    STATE.get().and_then(Option::as_ref)
}

/// Sends everything queued and the metrics now, waiting at most `wait`. For a process about to
/// exit, and for tests.
pub fn flush(wait: Duration) {
    if let Some(s) = state() {
        let (tx, rx) = sync_channel(1);
        if s.tx.send(Msg::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(wait);
        }
    }
}

pub fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

// ---- ids -------------------------------------------------------------------------------------

fn next_u64() -> u64 {
    static SEED: OnceLock<u64> = OnceLock::new();
    static N: AtomicU64 = AtomicU64::new(0);
    let seed = *SEED.get_or_init(|| {
        let mut b = [0u8; 8];
        match std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)) {
            Ok(()) => u64::from_le_bytes(b),
            Err(_) => now_ns() ^ (u64::from(std::process::id()) << 32),
        }
    });
    // splitmix64 over a counter: unique per process, unpredictable enough for trace ids
    // (they are not secrets).
    let mut z = seed.wrapping_add(
        N.fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15),
    );
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn span_id() -> [u8; 8] {
    loop {
        let id = next_u64();
        if id != 0 {
            return id.to_be_bytes();
        }
    }
}

fn trace_id() -> [u8; 16] {
    let mut t = [0u8; 16];
    t[..8].copy_from_slice(&span_id());
    t[8..].copy_from_slice(&next_u64().to_be_bytes());
    t
}

// ---- context ---------------------------------------------------------------------------------

/// Where a span sits: its trace and its own id. What a `traceparent` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpanCtx {
    pub trace: [u8; 16],
    pub span: [u8; 8],
}

impl SpanCtx {
    /// `00-<trace>-<span>-01`.
    pub fn traceparent(&self) -> String {
        format!("00-{}-{}-01", otlp::hex(&self.trace), otlp::hex(&self.span))
    }

    /// A W3C `traceparent` of version `00`; anything else (or all-zero ids) is `None`.
    pub fn parse(tp: &str) -> Option<SpanCtx> {
        let mut parts = tp.split('-');
        let (v, t, s, f) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || v != "00" || f.len() != 2 || !lower_hex(f) {
            return None;
        }
        Some(SpanCtx {
            trace: unhex::<16>(t)?,
            span: unhex::<8>(s)?,
        })
    }
}

fn lower_hex(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// Exactly `2 * N` lower-case hex digits, not all zero.
pub(crate) fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != 2 * N || !lower_hex(s) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    (out != [0u8; N]).then_some(out)
}

thread_local! {
    static CURRENT: Cell<Option<SpanCtx>> = const { Cell::new(None) };
}

/// The span this thread is inside ([`Span::enter`]), if any.
pub fn current() -> Option<SpanCtx> {
    CURRENT.with(Cell::get)
}

/// The current span's `traceparent`, for a message to another process.
pub fn traceparent() -> Option<String> {
    current().map(|c| c.traceparent())
}

/// Restores the thread's previous span when dropped.
pub struct Entered {
    prev: Option<SpanCtx>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.prev));
    }
}

// ---- spans -----------------------------------------------------------------------------------

struct Live {
    name: &'static str,
    ctx: SpanCtx,
    parent: Option<[u8; 8]>,
    start_ns: u64,
    attrs: Vec<(String, Val)>,
    error: bool,
}

/// A span, sent when dropped (or [`Span::end`]). While telemetry is off it is empty and every
/// method does nothing.
pub struct Span(Option<Box<Live>>);

impl Span {
    /// A child of the thread's current span, or a new trace.
    pub fn start(name: &'static str) -> Span {
        Span::child_of(current(), name)
    }

    /// A child of `parent`, or a new trace when it is `None`.
    pub fn child_of(parent: Option<SpanCtx>, name: &'static str) -> Span {
        if !enabled() || !allow::allow().spans.contains(name) {
            return Span(None);
        }
        let (trace, parent) = match parent {
            Some(p) => (p.trace, Some(p.span)),
            None => (trace_id(), None),
        };
        Span(Some(Box::new(Live {
            name,
            ctx: SpanCtx {
                trace,
                span: span_id(),
            },
            parent,
            start_ns: now_ns(),
            attrs: Vec::new(),
            error: false,
        })))
    }

    /// A child of the span another process named in `traceparent`; with none (or a bad one),
    /// of the thread's current span; else a new trace.
    pub fn remote(traceparent: Option<&str>, name: &'static str) -> Span {
        Span::child_of(traceparent.and_then(SpanCtx::parse).or_else(current), name)
    }

    /// A new trace, whatever the thread is inside.
    pub fn root(name: &'static str) -> Span {
        Span::child_of(None, name)
    }

    /// A span that records nothing, for a call site that sometimes has none.
    pub fn none() -> Span {
        Span(None)
    }

    pub fn ctx(&self) -> Option<SpanCtx> {
        self.0.as_ref().map(|l| l.ctx)
    }

    pub fn traceparent(&self) -> Option<String> {
        self.ctx().map(|c| c.traceparent())
    }

    /// Makes this the thread's current span until the guard drops, so spans started meanwhile
    /// on this thread are its children.
    pub fn enter(&self) -> Entered {
        let prev = CURRENT.with(|c| c.replace(self.ctx().or_else(|| c.get())));
        Entered { prev }
    }

    /// Sets an attribute. A key not in the allow-list is ignored; text that fails the value
    /// rule becomes `redacted`.
    pub fn set(&mut self, key: &str, v: impl Into<Val>) -> &mut Span {
        if let Some(l) = &mut self.0
            && allow::allow().attributes.contains(key)
        {
            let v = match v.into() {
                Val::Str(s) => Val::Str(allow::clean(&s)),
                other => other,
            };
            l.attrs.retain(|(k, _)| k != key);
            l.attrs.push((key.to_string(), v));
        }
        self
    }

    /// The result code (`ok` or an error code); anything but `ok` marks the span failed.
    pub fn code(&mut self, code: &str) -> &mut Span {
        self.set("result.code", code);
        if let Some(l) = &mut self.0 {
            l.error = code != "ok";
        }
        self
    }

    pub fn fail(&mut self) -> &mut Span {
        if let Some(l) = &mut self.0 {
            l.error = true;
        }
        self
    }

    pub fn end(self) {}
}

impl Drop for Span {
    fn drop(&mut self) {
        let (Some(l), Some(s)) = (self.0.take(), state()) else {
            return;
        };
        let rec = SpanRecord {
            service: s.service,
            name: l.name.to_string(),
            trace: l.ctx.trace,
            span: l.ctx.span,
            parent: l.parent,
            start_ns: l.start_ns,
            end_ns: now_ns().max(l.start_ns),
            attrs: l.attrs,
            error: l.error,
        };
        enqueue(rec);
    }
}

fn enqueue(rec: SpanRecord) {
    if let Some(s) = state()
        && let Err(TrySendError::Full(_)) = s.tx.try_send(Msg::Span(Box::new(rec)))
    {
        // Dropped: telemetry never waits.
    }
}

// ---- metrics ---------------------------------------------------------------------------------

/// Adds 1 to the counter `name`.
pub fn count(name: &str, labels: &[(&str, &str)]) {
    add(name, labels, 1);
}

pub fn add(name: &str, labels: &[(&str, &str)], n: u64) {
    if let Some(s) = state() {
        s.registry.record(s.service, name, labels, Update::Add(n));
    }
}

/// Records `secs` in the histogram `name`.
pub fn observe(name: &str, labels: &[(&str, &str)], secs: f64) {
    if let Some(s) = state() {
        s.registry
            .record(s.service, name, labels, Update::Observe(secs));
    }
}

pub fn gauge(name: &str, labels: &[(&str, &str)], v: i64) {
    if let Some(s) = state() {
        s.registry.record(s.service, name, labels, Update::Set(v));
    }
}

/// How long ago the process started counting, for tests.
pub fn started_ns() -> Option<u64> {
    state().map(|s| s.start_ns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_traceparent_round_trips_and_bad_ones_are_none() {
        let c = SpanCtx {
            trace: [0x4b; 16],
            span: [0x00, 1, 2, 3, 4, 5, 6, 7],
        };
        let tp = c.traceparent();
        assert_eq!(tp, format!("00-{}-0001020304050607-01", "4b".repeat(16)));
        assert_eq!(SpanCtx::parse(&tp), Some(c));
        for bad in [
            "",
            "00-abc-def-01",
            &format!("01-{}-{}-01", "4b".repeat(16), "01".repeat(8)),
            &format!("00-{}-{}-01", "0".repeat(32), "01".repeat(8)),
            &format!("00-{}-{}-01", "4B".repeat(16), "01".repeat(8)),
            &format!("00-{}-{}-01-x", "4b".repeat(16), "01".repeat(8)),
        ] {
            assert_eq!(SpanCtx::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn ids_are_not_zero_and_not_repeated() {
        let ids: std::collections::HashSet<[u8; 8]> = (0..10_000).map(|_| span_id()).collect();
        assert_eq!(ids.len(), 10_000);
        assert_ne!(trace_id(), [0; 16]);
    }

    #[test]
    fn while_off_spans_are_empty_and_entering_one_changes_nothing() {
        // This test process never calls init, so telemetry is off.
        let mut s = Span::start("engine.message");
        s.set("intent", "pay").code("ok");
        assert!(s.ctx().is_none());
        let _g = s.enter();
        assert!(current().is_none());
        count("ef_engine_requests_total", &[("intent", "pay")]);
        assert!(!enabled());
    }
}
