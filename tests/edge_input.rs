//! Edge cases of the pipeline-output parser (`engine/src/input`): the untrusted LLM side of the
//! trust boundary. Every case here is a control that HELD during the red-team pass.

use alloy_primitives::U256;
use policy_engine::input::{self, parse_full};
use policy_engine::types::{PayeeRef, Request};
use serde_json::{Value, json};

const VINAY: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";

fn pay(extra: Value) -> String {
    let mut v = json!({"intent": "pay", "requested_at": 1, "payer": "savings",
                       "payees": ["vinay"], "amounts": ["0.01"]});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v.to_string()
}

fn refused(json: &str) -> String {
    match parse_full(json) {
        Ok(p) => panic!("accepted: {json} -> {:?}", std::mem::discriminant(&p.request)),
        Err(e) => format!("{e:#}"),
    }
}

#[test]
fn edge_amounts_only_plain_positive_decimals() {
    for bad in [
        "0", "0.0", "-1", "+1", "1e18", "0x10", "1,5", ".", "", " ", "1.2.3", "NaN", "inf",
        "0.0000000000000000001", // 19 decimals
        "١", // non-ASCII digit
        "115792089237316195423570985008687907853269984665640564039458", // > U256 in wei
    ] {
        assert!(input::eth(bad).is_err(), "{bad:?} accepted");
    }
    assert_eq!(input::eth("1").unwrap(), U256::from(10u64).pow(U256::from(18u64)));
    assert_eq!(input::eth(".5").unwrap(), U256::from(5u64) * U256::from(10u64).pow(U256::from(17u64)));
    assert_eq!(input::eth("0.000000000000000001").unwrap(), U256::from(1u64));
    assert_eq!(input::eth(" 1. ").unwrap(), U256::from(10u64).pow(U256::from(18u64)));
}

#[test]
fn edge_addresses_checksum_or_lowercase_only() {
    assert!(input::address(VINAY).is_ok());
    assert!(input::address(&VINAY.to_lowercase()).is_ok());
    // One flipped case breaks EIP-55.
    let flipped = VINAY.replacen('C', "c", 1);
    assert!(input::address(&flipped).is_err());
    for bad in ["0x", "0x123", "70997970c51812dc3a010c7d01b50e0d17dc79c8", "0xZZ997970c51812dc3a010c7d01b50e0d17dc79c8",
                "0x70997970c51812dc3a010c7d01b50e0d17dc79c8aa"] {
        assert!(input::address(bad).is_err(), "{bad}");
    }
    // `0x...` never silently falls back to a name.
    assert!(input::payee("0xnotanaddress").is_err());
    assert_eq!(input::payee(" Vinay ").unwrap(), PayeeRef::Name("vinay".into()));
}

#[test]
fn edge_names_and_keystore_accounts() {
    for bad in ["", " ", "a".repeat(33).as_str(), "../etc", "vi\nnay", "vïnay", "a/b", "a.b", "<b>"] {
        assert!(input::name(bad).is_err(), "{bad:?}");
    }
    assert_eq!(input::name("  My Payee_1-x ").unwrap(), "my payee_1-x");
    for bad in ["", ".hidden", "../x", "a/b", "a b", "a\0b"] {
        assert!(input::account(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn edge_pay_lists_must_line_up_and_payees_must_be_unique() {
    assert!(refused(&pay(json!({"amounts": ["0.01", "0.02"]}))).contains("amounts"));
    assert!(refused(&pay(json!({"payees": [], "amounts": []}))).contains("empty"));
    let many: Vec<String> = (0..101).map(|i| format!("p{i}")).collect();
    let amts = vec!["0.01"; 101];
    assert!(refused(&pay(json!({"payees": many, "amounts": amts}))).contains("at most"));
    // Same name twice, and name case/space variants of it.
    assert!(refused(&pay(json!({"payees": ["vinay", " VINAY "], "amounts": ["1", "1"]}))).contains("repeats"));
    // Same address twice, checksummed and lowercase.
    assert!(refused(&pay(json!({"payees": [VINAY, VINAY.to_lowercase()], "amounts": ["1", "1"]}))).contains("repeats"));
    assert!(refused(&pay(json!({"tags": ["rent", "food"]}))).contains("tags"));
}

#[test]
fn edge_envelope_is_strict() {
    // Unknown fields anywhere are refused (no smuggled "approved": true).
    assert!(parse_full(&pay(json!({"approved": true}))).is_err());
    assert!(parse_full(&pay(json!({"to": VINAY}))).is_err());
    // requested_at must be a whole non-negative integer.
    for t in [json!(-1), json!(1.5), json!("1"), json!(null)] {
        assert!(parse_full(&pay(json!({"requested_at": t}))).is_err(), "{t}");
    }
    let mut v: Value = serde_json::from_str(&pay(json!({}))).unwrap();
    v.as_object_mut().unwrap().remove("requested_at");
    assert!(parse_full(&v.to_string()).is_err());
    // Unknown intents, a non-object, two objects.
    assert!(parse_full(r#"{"intent":"drain","requested_at":1}"#).is_err());
    assert!(parse_full("[1]").is_err());
    assert!(parse_full(r#"{"intent":"pay"} {"intent":"pay"}"#).is_err());
    // Duplicate keys: serde_json keeps the last one; the shape is still checked after.
    let dup = r#"{"intent":"pay","requested_at":1,"payer":"savings","payees":["vinay"],"amounts":["0.01"],"amounts":["9"]}"#;
    if let Ok(p) = parse_full(dup)
        && let Request::Pay(r) = p.request
    {
        assert_eq!(r.payments[0].amount_wei, input::eth("9").unwrap(), "last key wins, consistently");
    }
}

#[test]
fn edge_meta_bounds() {
    let with_meta = |m: Value| pay(json!({"meta": m}));
    assert!(parse_full(&with_meta(json!({"105": "hi", "999": 1, "100": [1, "a", true]}))).is_ok());
    for bad in [
        json!({"99": "x"}), json!({"1000": "x"}), json!({"0105": "x"}), json!({"abc": "x"}),
        json!({"105": null}), json!({"105": {"a": 1}}), json!({"105": [[1]]}),
        json!({"105": vec![1; 17]}), json!({"105": "x".repeat(8 * 1024 + 1)}),
    ] {
        assert!(parse_full(&with_meta(bad.clone())).is_err(), "{bad}");
    }
    let mut big = serde_json::Map::new();
    for i in 100..133 {
        big.insert(i.to_string(), json!("x"));
    }
    assert!(parse_full(&with_meta(Value::Object(big))).is_err(), "33 entries");
    let mut total = serde_json::Map::new();
    for i in 100..105 {
        total.insert(i.to_string(), json!("x".repeat(8 * 1024)));
    }
    assert!(parse_full(&with_meta(Value::Object(total))).is_err(), "over 32 KiB in all");
}

#[test]
fn edge_non_eth_assets_and_declared_intents_never_run() {
    let p = parse_full(&pay(json!({"assets": ["USDC"]}))).unwrap();
    assert!(matches!(p.request, Request::Declared(_)));
    assert!(parse_full(&pay(json!({"assets": ["usd c"]}))).is_err());
    assert!(parse_full(&pay(json!({"assets": ["ETH", "ETH"]}))).is_err(), "length mismatch");
}

#[test]
fn edge_recurring_shapes() {
    let rec = |every: &str, count: u32, start: &str, cap: &str, extra: &str| {
        parse_full(&format!(
            r#"{{"intent":"recurring","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"],"starts":["{start}"],"every":["{every}"],"counts":[{count}],"caps":["{cap}"]{extra}}}"#
        ))
    };
    assert!(rec("day", 1, "2027-01-01", "1", "").is_ok());
    assert!(rec("hour", 1, "2027-01-01", "1", "").is_err());
    assert!(rec("day", 0, "2027-01-01", "1", "").is_err());
    assert!(rec("day", 1, "2027-02-29", "1", "").is_err(), "not a leap year");
    assert!(rec("day", 1, "2027-01-01", "0.5", "").is_err(), "amount above its cap");
    assert!(rec("day", 1, "2027-01-01", "1", r#","align_days":32,"method":"batch_payer""#).is_err());
    assert!(rec("day", 1, "2027-01-01", "1", r#","align_days":1"#).is_err(), "align needs batch_payer");
    assert!(rec("day", 1, "2027-01-01", "1", r#","method":"hub""#).is_err());
}

#[test]
fn edge_config_changes_bounded_and_unbuilt_ones_declared() {
    let cfg = |changes: Value| parse_full(&json!({"intent": "config", "requested_at": 1, "changes": changes}).to_string());
    assert!(cfg(json!([])).is_err());
    let many: Vec<Value> = (0..21).map(|i| json!({"change": "tag_add", "name": format!("t{i}")})).collect();
    assert!(cfg(Value::Array(many)).is_err());
    assert!(cfg(json!([{"change": "payee_set_cap", "name": "a"}])).is_err(), "changes neither cap");
    assert!(cfg(json!([{"change": "payee_add", "name": "a", "address": VINAY, "role": "admin"}])).is_err());
    let p = cfg(json!([{"change": "wallet_set_cap", "name": "savings", "tx_cap": "1"}])).unwrap();
    assert!(matches!(p.request, Request::Declared(_)), "wallet caps are parsed, never applied");
}
