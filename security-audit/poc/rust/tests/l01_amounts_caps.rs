//! L1 / L2 property tests: ETH amount parsing and formatting, the wallet's rounded display
//! (D114, D119) and exact card total (D117), and the gwei rounding Cedar uses for caps.
//! Run: CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target flock /tmp/pentest-cargo.lock \
//!      cargo test -j 4 --manifest-path security-audit/poc/rust/Cargo.toml --test l01_amounts_caps
use alloy_primitives::{Address, U256};
use policy_engine::caps::breaches;
use policy_engine::input::{eth, fmt_eth};
use policy_engine::policy::allows;
use policy_engine::types::ResolvedTx;
use proptest::prelude::*;

/// The wallet's real formatting code (policy-engine/wallet/src/fmt.rs), compiled here. Its
/// `add_eth` calls `crate::pipeline::decimal`, copied verbatim below from wallet/src/pipeline.rs.
#[path = "../../../../policy-engine/wallet/src/fmt.rs"]
#[allow(dead_code)]
mod fmt;
mod pipeline {
    pub fn decimal(s: &str) -> Option<i128> {
        let s = s.trim();
        let (neg, s) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
        let (int, frac) = s.split_once('.').unwrap_or((s, ""));
        if frac.len() > 18
            || int.is_empty() && frac.is_empty()
            || !int.chars().chain(frac.chars()).all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let v: i128 = format!("{int}{frac:0<18}").parse().ok()?;
        Some(if neg { -v } else { v })
    }
}

const E18: u128 = 1_000_000_000_000_000_000;

fn tx(amount: U256, week: U256, tx_cap: Option<U256>, weekly_cap: Option<U256>) -> ResolvedTx {
    ResolvedTx {
        payer_name: "savings".into(),
        payer_address: Address::repeat_byte(1),
        keystore_account: "savings".into(),
        payee_name: Some("alice".into()),
        payee_address: Address::repeat_byte(2),
        payee_known: true,
        amount_wei: amount,
        tx_cap_wei: tx_cap,
        weekly_cap_wei: weekly_cap,
        week_total_wei: week,
        cap_breaches: vec![],
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2000, failure_persistence: None, .. ProptestConfig::default() })]

    /// R-PE-206: any positive wei value formats and parses back exactly (no float, no rounding).
    #[test]
    fn eth_roundtrip(w in 1u128..u128::MAX) {
        let s = fmt_eth(U256::from(w));
        prop_assert_eq!(eth(&s).unwrap(), U256::from(w));
    }

    /// R-PE-206: a decimal string of digits with at most 18 decimals parses to exactly its value.
    #[test]
    fn eth_parses_exact(whole in "[0-9]{1,20}", frac in "[0-9]{0,18}") {
        let s = if frac.is_empty() { whole.clone() } else { format!("{whole}.{frac}") };
        let want = U256::from_str_radix(&whole, 10).unwrap() * U256::from(E18)
            + U256::from_str_radix(&format!("{frac:0<18}"), 10).unwrap();
        match eth(&s) {
            Ok(v) => prop_assert_eq!(v, want),
            Err(_) => prop_assert!(want.is_zero(), "{} refused", s),
        }
    }

    /// R-PE-206: 19+ decimals, exponents, signs, commas, underscores and non-ASCII digits are refused.
    #[test]
    fn eth_refuses_junk(whole in "[0-9]{1,3}", frac in "[0-9]{19,24}", tail in "(e-3|E2|,000|_000|١)") {
        let more_decimals = format!("{}.{}", whole, frac);
        let sci = format!("{}{}", whole, tail);
        let negative = format!("-{}", whole);
        let plus = format!("+{}", whole);
        prop_assert!(eth(&more_decimals).is_err());
        prop_assert!(eth(&sci).is_err());
        prop_assert!(eth(&negative).is_err());
        prop_assert!(eth(&plus).is_err());
    }

    /// R-PE-320: the wallet's display rounds half-up to 6 decimals; non-zero that rounds to 0
    /// is `<0.000001`. Reference computed in integer wei.
    #[test]
    fn wallet_display_rounds_half_up(w in 0u128..(1u128 << 100)) {
        let exact = fmt_eth(U256::from(w));
        let unit = 1_000_000_000_000u128;            // 1e-6 ETH in wei
        let q = (w + unit / 2) / unit;
        let want = if q == 0 && w > 0 {
            "<0.000001".to_string()
        } else {
            let f = format!("{:06}", q % 1_000_000);
            let f = f.trim_end_matches('0');
            if f.is_empty() { format!("{}", q / 1_000_000) } else { format!("{}.{}", q / 1_000_000, f) }
        };
        prop_assert_eq!(fmt::eth(&exact), want);
    }

    /// R-PE-321: the card's Total is added exactly (18-decimal integers), never rounded.
    #[test]
    fn wallet_total_exact(a in 1u128..(1u128 << 90), b in 1u128..(1u128 << 90)) {
        let sum = fmt::add_eth(&fmt_eth(U256::from(a)), &fmt_eth(U256::from(b))).unwrap();
        prop_assert_eq!(sum, fmt_eth(U256::from(a + b)));
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, failure_persistence: None, .. ProptestConfig::default() })]

    /// R-PE-280 safety: any amount over its tx cap (by even one wei) is denied without the
    /// password, and reported as a breach so the password can override it.
    #[test]
    fn over_cap_never_allowed(cap in 1u128..(1u128 << 70), over in 1u128..(1u128 << 40)) {
        let (c, a) = (U256::from(cap), U256::from(cap) + U256::from(over));
        let t = tx(a, a, Some(c), None);
        prop_assert!(!allows(&t, false).unwrap());
        prop_assert!(!breaches(&t).is_empty());
        prop_assert!(allows(&t, true).unwrap());
    }

    /// B-L2-1 (R-PE-280, INADEQUACIES 10): an amount within its cap must either be allowed or
    /// at least be reported as a breach (so the policy password can let it through). The
    /// daemon answers `policy_denied` with no override when Cedar denies and `breaches` is empty.
    #[test]
    fn within_cap_is_allowed_or_overridable(gwei in 1u64..1_000_000_000, sub in 1u64..1_000_000_000, under in 0u64..1_000_000_000) {
        // a cap that isn't a whole gwei, and an amount at or below it
        let cap = U256::from(gwei) * U256::from(1_000_000_000u64) + U256::from(sub);
        let amount = cap - U256::from(under.min(sub - 1).min(sub));
        let t = tx(amount, amount, Some(cap), None);
        let denied = !allows(&t, false).unwrap();
        prop_assert!(!(denied && breaches(&t).is_empty()),
            "amount {} <= cap {}: Cedar denies, no breach reported -> policy_denied, no way through", amount, cap);
    }
}

/// Plain boundary cases, for the record.
#[test]
fn boundaries() {
    let g = |n: u64| U256::from(n) * U256::from(1_000_000_000u64);
    assert!(allows(&tx(g(5), g(5), Some(g(5)), Some(g(5))), false).unwrap(), "at both caps");
    let one = U256::from(1u64);
    assert!(!allows(&tx(g(5) + one, g(5) + one, Some(g(5)), None), false).unwrap(), "1 wei over tx cap");
    assert!(!allows(&tx(g(1), g(9) + one, None, Some(g(9))), false).unwrap(), "1 wei over weekly");
    assert!(allows(&tx(g(5) - one, g(5) - one, Some(g(5)), None), false).unwrap(), "1 wei under");
    assert_eq!(eth(" 0.0010 ").unwrap(), U256::from(1_000_000_000_000_000u64));
    assert_eq!(eth("5.").unwrap(), U256::from(5u128 * E18));
    assert!(eth("0.000000000000000000").is_err());
}
