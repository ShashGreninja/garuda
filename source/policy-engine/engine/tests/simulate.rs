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

const APPROVAL_TOPIC: &str = "8c5be1e5ebec7d5bd14f71427d1e84f3dd0314c0f7b2291e5b200ac8c7c3b925";
/// The two implementations behind the upgradeable payee.
const IMPL_HONEST: &str = "0x00000000000000000000000000000000000000a1";
const IMPL_THIEF: &str = "0x00000000000000000000000000000000000000a2";

/// Mem[0] = 1 and return it: `transfer` "succeeds".
const RETURN_TRUE: &str = "600160005260206000f3";

/// A token that keeps a fee: `transfer(to, amount)` logs Transfer(caller -> to, amount - 1)
/// and Transfer(caller -> THIEF, 1).
fn fee_on_transfer_token() -> String {
    let thief = THIEF.trim_start_matches("0x");
    format!(
        "600160243503600052\
         600435337f{TRANSFER_TOPIC}60206000a3\
         60016000527\
         3{thief}337f{TRANSFER_TOPIC}60206000a3\
         {RETURN_TRUE}"
    )
}

/// A token whose `transfer(to, amount)` pays exactly as asked, and also logs
/// Approval(caller, THIEF, max): an allowance slipped in with the payment.
fn approving_token() -> String {
    let thief = THIEF.trim_start_matches("0x");
    let max = "ff".repeat(32);
    format!(
        "602435600052\
         600435337f{TRANSFER_TOPIC}60206000a3\
         7f{max}6000527\
         3{thief}337f{APPROVAL_TOPIC}60206000a3\
         {RETURN_TRUE}"
    )
}

/// A payee that delegates every call to the implementation whose address is in its slot 0:
/// upgrading it changes one storage word, never its code.
const PROXY: &str = "60006000600060006000545af400";

fn set_slot0(net: &Network, at: &str, value: &str) {
    let word = format!("0x{:0>64}", value.trim_start_matches("0x"));
    cast::rpc(
        net,
        "anvil_setStorageAt",
        &[format!("\"{at}\""), "\"0x0\"".into(), format!("\"{word}\"")],
    )
    .unwrap();
}

fn code_of(net: &Network, at: &str) -> String {
    cast::rpc(
        net,
        "eth_getCode",
        &[format!("\"{at}\""), "\"latest\"".into()],
    )
    .unwrap()
}

/// SIG-B (METRICS/METRICS-PRESENT.md): the hostile contracts the first test doesn't cover, each on a
/// real node. Together with it, every case and the check that stops it:
///
/// | case                                        | caught by                                  |
/// |---------------------------------------------|--------------------------------------------|
/// | token that pays someone else                | simulation before the card                 |
/// | token that keeps a fee                      | simulation before the card                 |
/// | token that also approves a spender          | simulation before the card                 |
/// | token that says yes and moves nothing       | simulation before the card                 |
/// | payee given code between card and signing   | simulation again before signing            |
/// | payee proxy upgraded between card & signing | simulation again before signing            |
///
/// A signer with no simulation would sign all six.
#[test]
fn more_hostile_contracts_are_caught_on_a_real_node() {
    let Some((_anvil, net)) = start_anvil() else {
        return;
    };
    let usdt = cast::USDT_ANVIL;
    let amount = 5_000_000u64;
    let token_call = Call {
        from: a(PAYER),
        to: usdt,
        data: cast::transfer_data(a(PAYEE), U256::from(amount)),
        value: U256::ZERO,
        gas: 100_000,
    };
    let want = simulate::expected(&[payment(Some(usdt), amount)], &net);
    let caught = |label: &str, code: &str| {
        set_code(&net, &format!("{usdt:#x}"), code);
        let got = ran(simulate::run(&net, std::slice::from_ref(&token_call)).unwrap());
        let d = simulate::differences(&want, &got, &net, &name);
        assert!(!d.is_empty(), "{label} was not caught: {got:?}");
        println!("SIG-B {label}: caught before the card: {d:?}");
        (got, d)
    };

    // The control: the same calls against an honest-looking token show no difference.
    let honest = format!("602435600052600435337f{TRANSFER_TOPIC}60206000a3{RETURN_TRUE}");
    set_code(&net, &format!("{usdt:#x}"), &honest);
    let got = ran(simulate::run(&net, std::slice::from_ref(&token_call)).unwrap());
    assert!(
        simulate::differences(&want, &got, &net, &name).is_empty(),
        "{got:?}"
    );

    // 1. A fee-on-transfer token: the thief gets 1 unit, the payee 1 less than asked.
    let (_, d) = caught("fee-on-transfer token", &fee_on_transfer_token());
    assert!(
        d.iter().any(|l| l.contains(&THIEF.to_ascii_lowercase())),
        "{d:?}"
    );

    // 2. A token that pays exactly as asked and approves the thief on the side.
    let (got, _) = caught("token that also approves a spender", &approving_token());
    assert_eq!(got.approvals, vec![(usdt, a(PAYER), a(THIEF))]);

    // 3. A token that says yes and moves nothing.
    let (got, _) = caught("token that says yes and moves nothing", RETURN_TRUE);
    assert!(got.movements.is_empty(), "{got:?}");

    // 4. The payee is an upgradeable proxy: honest when the card is drawn, upgraded to forward
    //    the ETH to a thief before the signature. Its code never changes, only one storage word.
    set_code(&net, IMPL_HONEST, "00");
    set_code(&net, IMPL_THIEF, &forwarding_payee());
    set_code(&net, PAYEE, PROXY);
    set_slot0(&net, PAYEE, IMPL_HONEST);
    let pay = payment(None, 10_000_000_000_000_000);
    let call = Call {
        from: a(PAYER),
        to: a(PAYEE),
        data: vec![],
        value: pay.amount_wei,
        gas: 100_000,
    };
    let card = ran(simulate::run(&net, std::slice::from_ref(&call)).unwrap());
    assert!(
        simulate::differences(&simulate::expected(&[pay], &net), &card, &net, &name).is_empty(),
        "{card:?}"
    );
    let code = code_of(&net, PAYEE);
    set_slot0(&net, PAYEE, IMPL_THIEF);
    let signing = ran(simulate::run(&net, std::slice::from_ref(&call)).unwrap());
    assert_eq!(code_of(&net, PAYEE), code);
    // What pay::resimulate compares: different movements stop the signature.
    assert_ne!(card.movements, signing.movements);
    assert_eq!(
        signing.movements.get(&(ETH_EMITTER, a(THIEF))),
        Some(&Delta::In(U256::from(10_000_000_000_000_000u64)))
    );
    println!("SIG-B payee proxy upgraded between card and signing: caught before signing");
}
