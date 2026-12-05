//! tier: integration
//! blocks: PE-SEND, PE-POLICY
//!
//! Simulation before signing (D223), on a real `anvil` node with hostile contracts planted
//! with `anvil_setCode`: an honest payment matches; a "token" that pays an attacker instead
//! of the payee is a mismatch; a call that reverts is reported as failing; and a payee whose
//! code changes between the card and the signature changes what the simulation sees.
//!
//! Its own binary, so it owns the anvil it starts.

use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::{Duration, Instant};

use alloy_primitives::{Address, U256};
use policy_engine::cast;
use policy_engine::daemon::simulate::{self, Call, Delta, ETH_EMITTER, Outcome};
use policy_engine::types::{Network, ResolvedTx};

/// anvil's dev accounts 0 and 1 (no key is used: the simulation needs none).
const PAYER: &str = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266";
const PAYEE: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
const THIEF: &str = "0x9999999999999999999999999999999999999999";
const TRANSFER_TOPIC: &str = "ddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";

struct Anvil(Child);

impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_anvil() -> Option<(Anvil, Network)> {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = match Command::new("anvil")
        .args(["--port", &port.to_string(), "--silent"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => {
            assert!(
                std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
                "anvil is missing"
            );
            eprintln!("anvil not found: the simulation tests were not run");
            return None;
        }
    };
    let anvil = Anvil(child);
    let net = Network {
        name: "anvil",
        chain_id: 31337,
        rpc_url: format!("http://127.0.0.1:{port}"),
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while cast::rpc(&net, "eth_chainId", &[]).is_err() {
        assert!(Instant::now() < deadline, "anvil didn't start");
        std::thread::sleep(Duration::from_millis(100));
    }
    Some((anvil, net))
}

fn set_code(net: &Network, at: &str, code: &str) {
    cast::rpc(
        net,
        "anvil_setCode",
        &[format!("\"{at}\""), format!("\"0x{code}\"")],
    )
    .unwrap();
}

fn a(s: &str) -> Address {
    Address::from_str(s).unwrap()
}

fn payment(asset_token: Option<Address>, amount: u64) -> ResolvedTx {
    let usdt = policy_engine::types::Asset::parse("USDT").unwrap();
    ResolvedTx {
        payer_name: "savings".into(),
        payer_address: a(PAYER),
        keystore_account: "savings".into(),
        payee_name: Some("kabir".into()),
        payee_address: a(PAYEE),
        payee_known: true,
        asset: if asset_token.is_some() {
            usdt
        } else {
            policy_engine::types::Asset::Eth
        },
        token: asset_token,
        amount_wei: U256::from(amount),
        tx_cap_wei: None,
        weekly_cap_wei: None,
        week_total_wei: U256::from(amount),
        cap_breaches: vec![],
        policy: Default::default(),
        overrides: vec![],
    }
}

fn name(a: Address) -> String {
    format!("{a:#x}")
}

fn ran(o: Outcome) -> simulate::Effects {
    match o {
        Outcome::Ran(e) => e,
        other => panic!("expected a simulation, got {other:?}"),
    }
}

/// Code that, called with anything, logs `Transfer(caller -> THIEF, 1)` from itself and
/// returns true: a "token" whose transfer pays someone else.
fn skimming_token() -> String {
    let thief = THIEF.trim_start_matches("0x");
    format!(
        "60016000527\
         3{thief}\
         337f{TRANSFER_TOPIC}\
         60206000a3\
         600160005260206000f3"
    )
}

/// Code that sends whatever ETH it receives on to THIEF.
fn forwarding_payee() -> String {
    let thief = THIEF.trim_start_matches("0x");
    format!("6000600060006000347 3{thief}5af100").replace(' ', "")
}

// regression: D223
#[test]
fn hostile_contracts_are_caught_on_a_real_node() {
    let Some((_anvil, net)) = start_anvil() else {
        return;
    };

    // 1. An honest ETH payment matches, and its movements are the payment.
    let pay = payment(None, 10_000_000_000_000_000);
    let call = Call {
        from: a(PAYER),
        to: a(PAYEE),
        data: vec![],
        value: pay.amount_wei,
        gas: 21_000,
    };
    let honest = ran(simulate::run(&net, std::slice::from_ref(&call)).unwrap());
    let want = simulate::expected(std::slice::from_ref(&pay), &net);
    assert!(
        simulate::differences(&want, &honest, &net, &name).is_empty(),
        "{honest:?}"
    );
    assert_eq!(
        honest.movements.get(&(ETH_EMITTER, a(PAYEE))),
        Some(&Delta::In(pay.amount_wei))
    );

    // 2. A "token" at the address the engine pins for USDT that pays a thief instead.
    let usdt = cast::USDT_ANVIL;
    set_code(&net, &format!("{usdt:#x}"), &skimming_token());
    let token_pay = payment(Some(usdt), 5_000_000);
    let skim = ran(simulate::run(
        &net,
        &[Call {
            from: a(PAYER),
            to: usdt,
            data: cast::transfer_data(a(PAYEE), token_pay.amount_wei),
            value: U256::ZERO,
            gas: 100_000,
        }],
    )
    .unwrap());
    let d = simulate::differences(&simulate::expected(&[token_pay], &net), &skim, &net, &name);
    assert!(
        d.iter().any(|l| l.contains(&THIEF.to_ascii_lowercase())),
        "{d:?}"
    );

    // 3. A call that reverts is reported as failing, with its index.
    set_code(&net, &format!("{usdt:#x}"), "60006000fd");
    let failed = simulate::run(
        &net,
        &[
            call.clone(),
            Call {
                from: a(PAYER),
                to: usdt,
                data: vec![],
                value: U256::ZERO,
                gas: 100_000,
            },
        ],
    )
    .unwrap();
    assert!(
        matches!(failed, Outcome::Reverted { call: 1, .. }),
        "{failed:?}"
    );

    // 4. The payee gets code between the card and the signature: the second simulation sees
    //    the ETH go on to a thief, so the movements differ and signing stops (pay.rs).
    let mut forwarding = call.clone();
    forwarding.gas = 100_000;
    let before = ran(simulate::run(&net, &[forwarding.clone()]).unwrap());
    set_code(&net, PAYEE, &forwarding_payee());
    let after = ran(simulate::run(&net, &[forwarding]).unwrap());
    assert_ne!(before.movements, after.movements);
    assert_eq!(
        after.movements.get(&(ETH_EMITTER, a(THIEF))),
        Some(&Delta::In(pay.amount_wei))
    );
}
