//! BUG-03: any `pe-clients` process can grow the history database without bound.
//!
//! `daemon::submit` records every submit in `requests` / `request_meta` (D91) before it checks
//! anything but the JSON shape: stale requests, `unsupported` intents and reads refused because
//! pipeline reads are off are all stored, each with up to 32 KiB of `meta`. Read intents
//! (`status`, `history`, `insight`, `rate`) don't take the busy lock, so this runs at full speed
//! even while the user is at a prompt. There is no rate limit, retention or quota, so the disk
//! the history (and the payment ledger) lives on fills up and every later write fails.
//!
//! Asserts the secure behaviour (FAILS while the bug is present): requests the engine refuses
//! outright must not each leave ~32 KiB on disk.

use engine_redteam::*;
use serde_json::{Map, Value, json};

const N: usize = 300;

#[test]
fn bug_03_refused_requests_fill_the_history_database() {
    let home = TempHome::new("bug03");
    // No chain is needed: nothing here reaches the RPC.
    let socket = start_daemon(&home, "http://127.0.0.1:9");
    let mut c = Client::connect(&socket);
    c.hello();
    let before = db_bytes(&home);

    // 4 x 8 KiB meta values = the 32 KiB allowed per request.
    let big = "A".repeat(8 * 1024);
    let mut meta = Map::new();
    for id in ["100", "101", "102", "104"] {
        meta.insert(id.into(), Value::String(big.clone()));
    }
    let mut codes = std::collections::BTreeMap::<String, usize>::new();
    for i in 0..N {
        // Alternate a stale `rate` (declared, never runs) and an `insight` while reads are off.
        let req = if i % 2 == 0 {
            json!({"intent": "rate", "requested_at": 1, "base": "ETH", "quote": "USDC", "meta": meta})
        } else {
            json!({"intent": "insight", "sql": "SELECT 1", "meta": meta})
        };
        *codes.entry(code(c.submit(req))).or_default() += 1;
    }
    let grown = db_bytes(&home).saturating_sub(before);
    eprintln!("{N} refused requests ({codes:?}) grew history.db(+wal) by {grown} bytes");
    assert!(
        codes.keys().all(|k| k != "ok"),
        "every request was refused: {codes:?}"
    );
    assert!(
        grown < 1 << 20,
        "BUG-03: {N} requests that never ran stored {grown} bytes (~{} KiB each); \
         nothing bounds it",
        grown / N as u64 / 1024
    );
}
