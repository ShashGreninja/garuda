//! L8 / B-L8-1: `activity`'s "fits an open payment request" marking re-uses a transfer the
//! user already closed a request with.
//!
//! PO 3.9: `matches_request` is "the id of an open payment request this incoming ETH transfer
//! fits: same receiving wallet, sender and amount; each request matches at most one transfer";
//! D145: "fits incoming ETH transfers to open payment requests (same receiving wallet, sender
//! and amount, oldest first, one each)". One transfer pays one request.
//!
//! Steps: two identical requests to rahul for 0.1 ETH (#1, #2); rahul pays once (one transfer);
//! `activity` says it fits #1 (right); the user marks #1 paid; `activity` now says the same
//! transfer fits #2, though nothing new arrived.
//!
//! Run: CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target flock /tmp/pentest-cargo.lock \
//!   cargo test -j 4 --manifest-path $REPO/security-audit/poc/rust/Cargo.toml --test l08_request_matching
use std::path::PathBuf;

use alloy_primitives::U256;
use anyhow::Result;
use policy_engine::daemon::activity::{Ask, answer};
use policy_engine::daemon::indexer::Source;
use policy_engine::storage;
use policy_engine::store::{Data, Payee, Payer};
use policy_engine::types::Network;
use serde_json::{Value, json};

const SAVINGS: &str = "0x1111111111111111111111111111111111111111";
const RAHUL: &str = "0x2222222222222222222222222222222222222222";
const ID: u64 = 39_438_166;

struct Fake(Vec<Value>);
impl Source for Fake {
    fn call(&self, method: &str, _params: Value) -> Result<Value> {
        Ok(match method {
            "idx_syncStatus" => json!({"chain_id": ID, "indexed_block": 100, "blocks_behind": 0, "finalized_block": 90}),
            "idx_addressActivity" => json!({"items": self.0, "next_cursor": null}),
            m => anyhow::bail!("unexpected {m}"),
        })
    }
}

fn data() -> Data {
    let mut d = Data::default();
    d.payers.push(Payer { name: "savings".into(), address: SAVINGS.parse().unwrap(), account: "savings".into() });
    d.payees.push(Payee {
        name: "rahul".into(),
        address: RAHUL.parse().unwrap(),
        tx_cap_wei: None,
        weekly_cap_wei: None,
        ens: None,
        retiring: None,
    });
    d
}

fn ask() -> Ask {
    Ask { wallets: vec![], direction: "all".into(), counterparty: None, unsynced: false, since: None, limit: 0 }
}

#[test]
fn a_transfer_that_closed_a_request_does_not_fit_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let db: PathBuf = dir.path().join("history.db");
    let mut w = storage::Writer::open(&db).unwrap();
    let run = storage::run_id();
    w.add_request(&storage::NewRequest { run_id: &run, requested_at: 1, intent: "request", sha256: "x", approver: None })
        .unwrap();
    for _ in 0..2 {
        w.add_payment_request(&storage::NewPaymentRequest {
            run_id: &run,
            chain_id: ID,
            wallet_name: "savings",
            to_address: SAVINGS.parse().unwrap(),
            counterparty_name: Some("rahul"),
            counterparty_address: RAHUL.parse().unwrap(),
            amount_wei: U256::from(100_000_000_000_000_000u64),
            uri: "ethereum:x",
        })
        .unwrap();
    }
    drop(w);
    let hash = format!("0x{}", "ab".repeat(32));
    // One payment from rahul, after both requests (block time in the future of `created_at`).
    let ix = Fake(vec![json!({"hash": hash, "from": RAHUL, "to": SAVINGS, "value": "100000000000000000",
                               "block": 50, "timestamp": 4_000_000_000u64})]);
    let net = Network { name: "ephemery", chain_id: ID, rpc_url: String::new() };

    let v = answer(&ix, &net, &data(), &db, &ask()).unwrap();
    assert_eq!(v["requests_matched"], json!([{"id": 1, "tx_hash": hash}]), "first read: fits #1");

    // The user closes #1 with that payment (`request mark_paid 1`).
    assert!(storage::Writer::open(&db).unwrap().settle_payment_request(ID, 1, "paid").unwrap());

    let v = answer(&ix, &net, &data(), &db, &ask()).unwrap();
    let row = &v["rows"][0];
    assert_eq!(
        (v["requests_matched"].clone(), row["matches_request"].clone()),
        (json!([]), Value::Null),
        "the transfer that paid #1 is offered as paying #2: {}",
        row["summary"]
    );
}
