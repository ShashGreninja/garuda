//! f010202. Exact-output snapshots for the approval screen.
//! The screen is built from `ResolvedTx` + `Preflight` only, so these tests need no store,
//! no RPC and no Plan A code.

use std::str::FromStr;

use alloy_primitives::{Address, U256};
use policy_engine::approval;
use policy_engine::input::eth;
use policy_engine::types::{CapBreach, CapKind, Network, Preflight, ResolvedTx};

const PAYER: &str = "0x52908400098527886e0f7030069857d2e4169ee7";
const PAYEE: &str = "0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed";

fn addr(s: &str) -> Address {
    Address::from_str(s).unwrap()
}

fn network() -> Network {
    Network {
        name: "sepolia",
        chain_id: 11_155_111,
        rpc_url: "https://example.invalid".to_string(),
    }
}

fn preflight() -> Preflight {
    Preflight {
        balance_wei: eth("1.5").unwrap(),
        gas_units: 21_000,
        gas_price_wei: U256::from(2_000_000_000u64), // 2 gwei max fee
    }
}

/// 0.25 ETH from "savings" to the known payee "alice".
fn known_tx() -> ResolvedTx {
    ResolvedTx {
        payer_name: "savings".to_string(),
        payer_address: addr(PAYER),
        keystore_account: "savings".to_string(),
        payee_name: Some("alice".to_string()),
        payee_address: addr(PAYEE),
        payee_known: true,
        amount_wei: eth("0.25").unwrap(),
        tx_cap_wei: Some(eth("0.5").unwrap()),
        weekly_cap_wei: Some(eth("1").unwrap()),
        week_total_wei: eth("0.9").unwrap(),
        token: None,
        cap_breaches: Vec::new(),
        wallet_tx_cap_wei: None,
        wallet_weekly_cap_wei: None,
        wallet_week_total_wei: U256::ZERO,
    }
}

fn assert_full_addresses(screen: &str, tx: &ResolvedTx) {
    for address in [tx.payer_address, tx.payee_address] {
        let full = address.to_string();
        assert_eq!(full.len(), 42, "address must be the full 42 characters");
        assert!(
            screen.contains(&full),
            "screen is missing the full address {full}:\n{screen}"
        );
    }
}

#[test]
fn known_payee_within_caps() {
    let tx = known_tx();
    let tags = ["food".to_string()];
    let screen = approval::render(&tx, &preflight(), &network(), &tags);

    let expected = "\
You are about to send 0.25 ETH from \"savings\" to \"alice\" on Sepolia (testnet).

  From  savings
        0x52908400098527886E0F7030069857D2E4169EE7
  To    alice
        0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed
  Tag   food

  1.5 ETH  ─── 0.25 ETH ───▶  ≥ 1.249958 ETH
  before       payment        after gas

  Gas, at most   0.000042 ETH (21,000 units at up to 2 gwei)
  Total, at most 0.250042 ETH (payment + gas)

  ✓ Known payee
  ✓ 50% of per-transaction cap (0.25 of 0.5 ETH)
  ⚠ 90% of weekly cap (0.9 of 1 ETH)
  Sepolia testnet (chain 11155111): no real value";
    assert_eq!(screen, expected);
    assert_full_addresses(&screen, &tx);
}

#[test]
fn one_off_payee_has_no_cap() {
    let mut tx = known_tx();
    tx.payee_name = None;
    tx.payee_known = false;
    tx.tx_cap_wei = None;
    tx.weekly_cap_wei = None;
    tx.week_total_wei = tx.amount_wei;

    let screen = approval::render(&tx, &preflight(), &network(), &[]);

    let expected = "\
You are about to send 0.25 ETH from \"savings\" to a one-off payee on Sepolia (testnet).

  From  savings
        0x52908400098527886E0F7030069857D2E4169EE7
  To    one-off payee
        0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed

  1.5 ETH  ─── 0.25 ETH ───▶  ≥ 1.249958 ETH
  before       payment        after gas

  Gas, at most   0.000042 ETH (21,000 units at up to 2 gwei)
  Total, at most 0.250042 ETH (payment + gas)

  ! One-off payee: no cap applies
  Sepolia testnet (chain 11155111): no real value";
    assert_eq!(screen, expected);
    assert_full_addresses(&screen, &tx);
    assert!(screen.contains("no cap applies"));
}

#[test]
fn cap_override_is_loud() {
    let mut tx = known_tx();
    tx.tx_cap_wei = Some(eth("0.2").unwrap());
    tx.cap_breaches = vec![CapBreach {
        kind: CapKind::PerTx,
        cap_wei: eth("0.2").unwrap(),
        attempted_wei: eth("0.25").unwrap(),
    }];

    let screen = approval::render(&tx, &preflight(), &network(), &[]);

    let expected = "\
You are about to send 0.25 ETH from \"savings\" to \"alice\" on Sepolia (testnet).

  From  savings
        0x52908400098527886E0F7030069857D2E4169EE7
  To    alice
        0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed

  1.5 ETH  ─── 0.25 ETH ───▶  ≥ 1.249958 ETH
  before       payment        after gas

  Gas, at most   0.000042 ETH (21,000 units at up to 2 gwei)
  Total, at most 0.250042 ETH (payment + gas)

  ✓ Known payee
  !!! cap overridden with policy password !!!
      per-transaction cap 0.2 ETH, attempted 0.25 ETH
  ✗ 125% of per-transaction cap (0.25 of 0.2 ETH)
  ⚠ 90% of weekly cap (0.9 of 1 ETH)
  Sepolia testnet (chain 11155111): no real value";
    assert_eq!(screen, expected);
    assert_full_addresses(&screen, &tx);
}

#[test]
fn anvil_says_it_is_not_real_money() {
    let tx = known_tx();
    let net = Network {
        name: "anvil",
        chain_id: 31_337,
        rpc_url: "http://127.0.0.1:8545".to_string(),
    };
    let screen = approval::render(&tx, &preflight(), &net, &[]);
    assert!(screen.contains("anvil (local test chain)"));
    assert!(screen.contains("anvil local chain (chain 31337): no real value"));
}

#[test]
fn batch_shows_each_payee_with_its_own_amount() {
    let alice = known_tx();
    let mut one_off = known_tx();
    one_off.payee_name = None;
    one_off.payee_known = false;
    one_off.payee_address = addr("0x0000000000000000000000000000000000000002");
    one_off.amount_wei = eth("0.5").unwrap();
    one_off.tx_cap_wei = None;
    one_off.weekly_cap_wei = None;
    let txs = [alice, one_off];

    let screen = approval::render_all(&txs, &[preflight(), preflight()], &network());

    let expected = "\
You are about to send 0.75 ETH in total from \"savings\" to 2 payees on Sepolia (testnet).

  From  savings
        0x52908400098527886E0F7030069857D2E4169EE7

  1. 0.25 ETH to alice
     0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed
     ✓ Known payee
     ✓ 50% of per-transaction cap (0.25 of 0.5 ETH)
     ⚠ 90% of weekly cap (0.9 of 1 ETH)

  2. 0.5 ETH to one-off payee
     0x0000000000000000000000000000000000000002
     ! One-off payee: no cap applies

  1.5 ETH  ─── 0.75 ETH ───▶  ≥ 0.749916 ETH
  before       payments       after gas

  Gas, at most   0.000084 ETH (2 transactions, 42,000 units)
  Total, at most 0.750084 ETH (payments + gas)
  Sepolia testnet (chain 11155111): no real value";
    assert_eq!(screen, expected);
    for tx in &txs {
        assert_full_addresses(&screen, tx);
    }
}

#[test]
fn batch_of_one_is_the_single_screen() {
    let tx = known_tx();
    assert_eq!(
        approval::render_all(std::slice::from_ref(&tx), &[preflight()], &network()),
        approval::render(&tx, &preflight(), &network(), &[])
    );
}
