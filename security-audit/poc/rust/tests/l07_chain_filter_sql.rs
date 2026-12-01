//! L7 / B-L7-4: `query sql` and `insight` read chain rows of every chain ID.
//!
//! PE-INAD 77: "Ephemery resets leave old chain IDs' rows in place (reads filter by the active
//! chain ID)". `query log` / `history` do (`chain_log` passes `chain_id`), but the SQL reads
//! (`all_transfers`, `chain_transfers`), which the engine's own NOTES tell the model to use for
//! "how much did I receive", don't: after a reset the old iteration's money is counted.
//!
//! Run: CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target flock /tmp/pentest-cargo.lock \
//!   cargo test -j 4 --manifest-path $REPO/security-audit/poc/rust/Cargo.toml --test l07_chain_filter_sql
use alloy_primitives::{Address, U256};
use engine_proto::Query;
use policy_engine::storage::{self, ChainTransfer};
use policy_engine::store::Data;

const OLD: u64 = 39_438_166;
const NEW: u64 = 39_438_167;

#[test]
fn sql_reads_count_only_the_active_chain() {
    let dir = tempfile::tempdir().unwrap();
    let (store, db) = (dir.path().join("store.json"), dir.path().join("history.db"));
    let data = Data { pipeline_reads: true, ..Default::default() };
    std::fs::write(&store, serde_json::to_string(&data).unwrap()).unwrap();
    let wallet: Address = "0x1111111111111111111111111111111111111111".parse().unwrap();
    let from: Address = "0x2222222222222222222222222222222222222222".parse().unwrap();
    let mut w = storage::Writer::open(&db).unwrap();
    w.replace_chain_transfers(OLD, wallet, None, &[ChainTransfer {
        wallet_name: "savings".into(),
        wallet_address: wallet,
        direction: "in",
        tx_hash: format!("0x{}", "ab".repeat(32)),
        from,
        to: Some(wallet),
        counterparty_name: None,
        token: None,
        asset: "ETH".into(),
        token_decimals: None,
        amount: U256::from(300_000_000_000_000_000u64),
        block: Some(10),
        time: Some(1_795_000_000),
        failed: false,
    }])
    .unwrap();
    drop(w);

    // History on the new iteration: nothing received.
    let log = policy_engine::query::answer(
        &serde_json::from_value::<Query>(serde_json::json!({"what": "log", "direction": "in"})).unwrap(),
        &store, &db, NEW,
    )
    .unwrap();
    assert_eq!(log, serde_json::json!([]));

    for sql in [
        "SELECT coalesce(sum(amount_gwei), 0) FROM all_transfers WHERE direction = 'in'",
        "SELECT count(*) FROM chain_transfers",
    ] {
        let v = policy_engine::query::answer(&Query::Sql { sql: sql.into() }, &store, &db, NEW).unwrap();
        assert_eq!(v["rows"], serde_json::json!([[0]]), "{sql} on chain {NEW} counts chain {OLD}'s rows: {v}");
    }
}
