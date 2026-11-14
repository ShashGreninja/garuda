//! BUG-01: `align_days` lets a deposit-paid recurring payment move several weeks of money to a
//! capped payee in one executor run, past the weekly cap, without the policy password.
//!
//! The setup check (`daemon/recurring.rs::create`) charges the weekly cap with
//! `worst_week(every, count)` cycles (7 for a daily mandate) and ignores `align_days`, while
//! `RecurringPayer.runDue` pays every cycle due up to `today + alignDays` (up to 32 daily cycles)
//! the moment the daemon's executor runs. Nobody approves a run.
//!
//! This test asserts the secure behaviour, so it FAILS while the bug is present:
//! either the setup asks for the policy password, or the payee never receives more than
//! the weekly cap within one week.

use alloy_primitives::U256;
use engine_proto::{Answer, FromEngine, Prompt};
use engine_redteam::*;
use policy_engine::batch::mandate;
use serde_json::json;

const CAROL: &str = "0x90F79bf6EB2c4f870365E785982E1f101E93b906"; // anvil account 3, an EOA

#[test]
fn bug_01_align_days_pays_past_the_weekly_cap_without_the_policy_password() {
    let home = TempHome::new("bug01");
    // SAFETY: the only test in this binary.
    unsafe { std::env::set_var("HOME", &home.0) };
    let anvil = start_anvil();
    let url = anvil.1.clone();
    let (_payer, keystore) = funded_keystore(&home, &url);
    set_policy_password(&home);
    let socket = start_daemon(&home, &url);
    let mut c = Client::connect(&socket);
    add_payer(&mut c, keystore);

    // A payee the user capped at 0.001 ETH per payment and 0.01 ETH per rolling week.
    config(
        &mut c,
        json!([{"change": "payee_add", "name": "carol", "address": CAROL,
                "tx_cap": "0.001", "weekly_cap": "0.01"}]),
    );
    let weekly_cap = U256::from(10_000_000_000_000_000u64); // 0.01 ETH

    // The pipeline (untrusted) asks for a daily 0.001 ETH payment, paid from a deposit by the
    // executor, with align_days at its maximum of 31.
    let chain_day = cast(&["block", "latest", "--field", "timestamp", "--rpc-url", &url])
        .parse::<i64>()
        .unwrap()
        / 86_400;
    let start = mandate::fmt_day(chain_day);
    let mut m = c.submit(json!({"intent": "recurring", "payer": "savings", "payees": ["carol"],
        "amounts": ["0.001"], "starts": [start], "every": ["day"], "counts": [40],
        "caps": ["0.001"], "method": "batch_payer", "deposit_cycles": 40, "align_days": 31}));

    let mut password_asked = false;
    let mut card_week_total = String::new();
    while let FromEngine::Prompt { .. } = m {
        m = match prompt(&m).clone() {
            Prompt::Password { .. } => {
                password_asked = true;
                c.answer(&m, secret(POLICY_PASSWORD))
            }
            Prompt::Approve { card, .. } => {
                if let Some(p) = card.payments.first() {
                    card_week_total = p.week_total_eth.clone();
                }
                c.answer(&m, secret(KEYSTORE_PASSWORD))
            }
            Prompt::Confirm { .. } => c.answer(&m, Answer::Yes),
            other => panic!("unexpected prompt {other:?}"),
        };
    }
    let (ok, code, data) = done(m);
    assert!(ok, "recurring setup: {code} {data}");

    // The next settling pass runs the executor. Nobody is asked.
    let before = balance(&url, CAROL);
    reconcile(&mut c);
    let received = balance(&url, CAROL) - before;

    eprintln!(
        "policy password asked at setup: {password_asked}; card showed week_total {card_week_total} ETH; \
         carol received {} wei in the first run (weekly cap {} wei)",
        received, weekly_cap
    );
    assert!(
        password_asked || received <= weekly_cap,
        "BUG-01: carol received {received} wei (> weekly cap {weekly_cap} wei) in one executor run, \
         and the setup never asked for the policy password (card claimed {card_week_total} ETH this week)"
    );
}
