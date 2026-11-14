//! Edge cases of caps, Cedar and config loosening (`caps.rs`, `policy.rs`, `config.rs`).
//! Every case here is a control that HELD.

use alloy_primitives::{Address, U256};
use policy_engine::caps::{amount_gwei, breaches, cap_gwei};
use policy_engine::store::{Data, Payee};
use policy_engine::types::{ConfigChange, ConfigRequest, ResolvedTx};
use policy_engine::{config, policy};

const GWEI: u64 = 1_000_000_000;

fn tx(amount: U256, week: U256, tx_cap: Option<U256>, weekly: Option<U256>) -> ResolvedTx {
    ResolvedTx {
        payer_name: "savings".into(),
        payer_address: Address::repeat_byte(1),
        keystore_account: "savings".into(),
        payee_name: Some("alice".into()),
        payee_address: Address::repeat_byte(2),
        payee_known: true,
        amount_wei: amount,
        tx_cap_wei: tx_cap,
        weekly_cap_wei: weekly,
        week_total_wei: week,
        cap_breaches: vec![],
    }
}

fn g(n: u64) -> U256 {
    U256::from(n) * U256::from(GWEI)
}

#[test]
fn edge_one_wei_over_any_cap_is_denied_even_below_a_gwei() {
    // A cap that is not a whole gwei: rounding must never let a payment above it through.
    let cap = g(5) + U256::from(500u64);
    let over = cap + U256::from(1u64);
    assert!(!policy::allows(&tx(over, over, Some(cap), None), false).unwrap());
    assert!(!policy::allows(&tx(U256::from(1u64), over, None, Some(cap)), false).unwrap());
    // Sub-gwei caps round down to 0: every payment is over (conservative, INADEQUACIES #10).
    assert!(!policy::allows(&tx(U256::from(1u64), U256::from(1u64), Some(U256::from(999u64)), None), false).unwrap());
    assert!(!breaches(&tx(over, over, Some(cap), None)).is_empty());
}

#[test]
fn edge_zero_caps_and_override() {
    // A zero cap blocks everything without the password and nothing with it.
    let t = tx(g(1), g(1), Some(U256::ZERO), Some(U256::ZERO));
    assert!(!policy::allows(&t, false).unwrap());
    assert!(policy::allows(&t, true).unwrap());
}

#[test]
fn edge_huge_amounts_are_an_error_not_an_allow() {
    // Beyond i64 gwei Cedar can't represent the amount: an error, which callers treat as deny.
    let huge = U256::from(i64::MAX as u64) * U256::from(GWEI) * U256::from(2u64);
    assert!(amount_gwei(huge).is_err());
    assert!(policy::allows(&tx(huge, huge, None, None), false).is_err());
    assert!(policy::allows(&tx(huge, huge, None, None), true).is_err(), "not even with the password");
    assert_eq!(cap_gwei(U256::MAX), i64::MAX);
    // A weekly total that saturates doesn't wrap around to small.
    let t = tx(g(1), U256::MAX, None, Some(g(10)));
    assert!(policy::allows(&t, false).is_err() || !policy::allows(&t, false).unwrap());
}

fn data() -> Data {
    let mut d = Data::default();
    d.add_payee(Payee {
        name: "bob".into(),
        address: Address::repeat_byte(2),
        tx_cap_wei: Some(g(10)),
        weekly_cap_wei: Some(g(50)),
    })
    .unwrap();
    d.add_payee(Payee {
        name: "free".into(),
        address: Address::repeat_byte(3),
        tx_cap_wei: None,
        weekly_cap_wei: None,
    })
    .unwrap();
    d
}

fn needs_password(changes: Vec<ConfigChange>) -> Vec<bool> {
    config::preview(&data(), &ConfigRequest { changes })
        .unwrap()
        .1
        .into_iter()
        .map(|(_, pw)| pw)
        .collect()
}

#[test]
fn edge_every_loosening_needs_the_password() {
    let set = |tx: Option<Option<U256>>, wk: Option<Option<U256>>| ConfigChange::PayeeSetCap {
        name: "bob".into(),
        tx_cap_wei: tx,
        weekly_cap_wei: wk,
    };
    assert_eq!(needs_password(vec![set(Some(Some(g(11))), None)]), [true], "raise per-tx");
    assert_eq!(needs_password(vec![set(None, Some(None))]), [true], "drop weekly");
    assert_eq!(needs_password(vec![set(Some(Some(g(1))), Some(Some(g(60))))]), [true], "lower one, raise other");
    assert_eq!(needs_password(vec![set(Some(Some(g(1))), None)]), [false], "lower only");
    assert_eq!(needs_password(vec![ConfigChange::PayeeRemove { name: "bob".into() }]), [true], "capped payee removed");
    // Remove-then-re-add the same address uncapped: both steps ask.
    let readd = ConfigChange::PayeeAdd {
        name: "bob2".into(),
        address: Address::repeat_byte(2),
        tx_cap_wei: None,
        weekly_cap_wei: None,
    };
    assert_eq!(needs_password(vec![ConfigChange::PayeeRemove { name: "bob".into() }, readd]), [true, true]);
}

#[test]
fn edge_config_preview_refuses_aliases_and_dangling_names() {
    let alias = ConfigChange::PayeeAdd {
        name: "bobby".into(),
        address: Address::repeat_byte(2),
        tx_cap_wei: None,
        weekly_cap_wei: None,
    };
    assert!(config::preview(&data(), &ConfigRequest { changes: vec![alias] }).is_err(), "second name for bob's address");
    let ghost = ConfigChange::PayeeSetCap {
        name: "ghost".into(),
        tx_cap_wei: Some(None),
        weekly_cap_wei: None,
    };
    assert!(config::preview(&data(), &ConfigRequest { changes: vec![ghost] }).is_err());
}

#[test]
fn edge_hand_edited_store_is_refused_on_load() {
    let dir = std::env::temp_dir().join(format!("pe-redteam-store-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("store.json");
    for bad in [
        r#"{"payees":[{"name":"Bob","address":"0x0202020202020202020202020202020202020202"}]}"#,
        r#"{"payers":[{"name":"s","address":"0x0101010101010101010101010101010101010101","account":"../../x"}]}"#,
        r#"{"payees":[{"name":"a","address":"0x0202020202020202020202020202020202020202"},{"name":"b","address":"0x0202020202020202020202020202020202020202"}]}"#,
    ] {
        std::fs::write(&path, bad).unwrap();
        assert!(policy_engine::store::load(&path).is_err(), "{bad}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
