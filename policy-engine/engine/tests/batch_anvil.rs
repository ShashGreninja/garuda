//! f020202. Batching end to end on local anvil chains, under mainnet's current rules
//! (`--hardfork osaka`) and Sepolia's (`--hardfork amsterdam`, Glamsterdam with EIP-8037).
//!
//! One test, so the process-wide `HOME` and `ETH_PASSWORD` can't race another test. Keys are
//! generated at runtime in a throwaway HOME, never printed or committed (as in `anvil.rs`).

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alloy_primitives::{Address, U256, keccak256};
use policy_engine::batch::chain::{Chain, Keys, Tx};
use policy_engine::batch::mandate::{Every, Mandate};
use policy_engine::batch::plan::{self, Mode, PayeeFacts, Payment, PlanInput, SetupState};
use policy_engine::batch::profile::TX_GAS_CAP;
use policy_engine::batch::{abi, calibrate};
use policy_engine::types::{Network, PayeeRef};

const PASSWORD: &str = "policy-engine-batch-test";

struct Anvil(Child);

impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct TempHome(PathBuf);

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn start(args: &[&str]) -> (Anvil, Network) {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = Command::new("anvil")
        .args([
            "--port",
            &port.to_string(),
            "--silent",
            "--enable-tx-gas-limit",
        ])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("starting anvil. Is Foundry installed and on PATH?");
    let url = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !Command::new("cast")
        .args(["chain-id", "--rpc-url", &url])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        assert!(Instant::now() < deadline, "anvil did not start");
        sleep(Duration::from_millis(100));
    }
    (
        Anvil(child),
        Network {
            name: "anvil",
            chain_id: 31_337,
            rpc_url: url,
        },
    )
}

fn new_account(chain: &Chain, wei: U256) -> (String, Address) {
    let name = format!("pe-batch-{}-{}", std::process::id(), nanos());
    let out = Command::new("cast")
        .args(["wallet", "new", &name, "--unsafe-password", PASSWORD])
        .output()
        .unwrap();
    let addr = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .find_map(|w| Address::from_str(w).ok())
        .expect("cast wallet new printed an address");
    chain
        .read(&[
            "rpc",
            "anvil_setBalance",
            &addr.to_string(),
            &format!("0x{wei:x}"),
        ])
        .unwrap();
    (name, addr)
}

fn fee(chain: &Chain) -> U256 {
    chain.gas_price().unwrap() * U256::from(2u64)
}

/// The embedded bytecode must be exactly what forge builds from the reviewed source.
fn bytecode_matches_forge() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../contracts");
    for (name, embedded, field) in [
        ("BatchPayer", abi::BATCH_PAYER_INIT, "bytecode"),
        ("BatchPayer", abi::BATCH_PAYER_RUNTIME, "deployedBytecode"),
        ("BatchExecutor", abi::BATCH_EXECUTOR_INIT, "bytecode"),
        (
            "BatchExecutor",
            abi::BATCH_EXECUTOR_RUNTIME,
            "deployedBytecode",
        ),
        ("RecurringPayment", abi::RECURRING_INIT, "bytecode"),
        ("MandateExecutor", abi::MANDATE_EXECUTOR_INIT, "bytecode"),
        (
            "MandateExecutor",
            abi::MANDATE_EXECUTOR_RUNTIME,
            "deployedBytecode",
        ),
        ("RecurringPayer", abi::RECURRING_PAYER_INIT, "bytecode"),
        (
            "RecurringPayer",
            abi::RECURRING_PAYER_RUNTIME,
            "deployedBytecode",
        ),
    ] {
        let out = Command::new("forge")
            .args(["inspect", name, field])
            .current_dir(&dir)
            .output()
            .expect("running forge. Is Foundry installed and on PATH?");
        assert!(out.status.success(), "forge inspect {name} failed");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            embedded.trim(),
            "contracts/bytecode/{name} ({field}) is stale: re-export it with forge inspect"
        );
    }
}

fn mandates(k: usize) -> Vec<Mandate> {
    (0..k)
        .map(|i| Mandate {
            id: format!("m{i}"),
            payee: PayeeRef::Name(format!("p{i}")),
            amount_wei: U256::from(1_000u64),
            start: 0,
            every: Every::Days(30),
            cycles: 3,
            cap_wei: None,
        })
        .collect()
}

/// Runs one execution day through `plan::day_plan` and pays its batch on chain, checking
/// every payee received exactly its amount and the live estimate stayed within the model.
fn pay_one_day(
    chain: &Chain,
    who: (&str, Address),
    target: Address,
    mode: Mode,
    payees: &[Address],
    prof: &policy_engine::batch::profile::GasProfile,
) -> u64 {
    let ms = mandates(payees.len());
    let facts: Vec<PayeeFacts> = payees
        .iter()
        .map(|a| PayeeFacts {
            address: *a,
            has_code: !chain.code(*a).unwrap().is_empty(),
            exists: chain.exists(*a).unwrap(),
        })
        .collect();
    let paid = vec![0; ms.len()];
    let input = PlanInput {
        mandates: &ms,
        payees: &facts,
        paid: &paid,
        profile: prof,
        setup: SetupState::default(),
        align_days: 0,
        block_share_pct: 25,
    };
    let pays: Vec<Payment> = (0..ms.len())
        .map(|i| Payment {
            mandate: i,
            cycle: 0,
            due: 0,
            creates_account: !facts[i].exists,
        })
        .collect();
    let day = plan::day_plan(&input, &pays, mode);
    assert_eq!(day.batches.len(), 1, "{mode:?}: {day:?}");
    let list: Vec<(Address, U256)> = day.batches[0]
        .iter()
        .map(|&i| (payees[i], U256::from(1_000u64 + i as u64)))
        .collect();
    let value = list.iter().fold(U256::ZERO, |a, (_, v)| a + *v);
    let data = abi::pay_calldata(&list);
    let est = chain.estimate(target, &data, value, who.1).unwrap();
    let before: Vec<U256> = list
        .iter()
        .map(|(a, _)| chain.balance(*a).unwrap())
        .collect();
    let sent = chain
        .send(&Tx {
            to: Some(target),
            data: &data,
            value,
            from: who.1,
            account: who.0,
            gas_limit: est,
            max_fee: fee(chain),
            auth: None,
        })
        .unwrap();
    assert!(sent.receipt.success);
    for ((a, v), b) in list.iter().zip(before) {
        assert_eq!(
            chain.balance(*a).unwrap(),
            b + *v,
            "payee {a} got the wrong amount"
        );
    }
    // The model the planner used predicts the real receipt to within 1%.
    let costs = match mode {
        Mode::BatchPayer => &prof.batch_payer,
        Mode::Delegated => &prof.executor,
    };
    let model: u64 = costs.fixed
        + day.batches[0]
            .iter()
            .map(|&i| {
                if pays[i].creates_account {
                    costs.per_new
                } else {
                    costs.per_existing
                }
            })
            .sum::<u64>();
    assert!(
        model.abs_diff(sent.receipt.gas_used) * 100 <= sent.receipt.gas_used,
        "{mode:?}: model {model} vs receipt {}",
        sent.receipt.gas_used
    );
    sent.receipt.gas_used
}

fn scenario(hardfork: &str) {
    let (_anvil, net) = start(&["--hardfork", hardfork, "--gas-limit", "60000000"]);
    let chain = Chain {
        net: &net,
        keys: Keys::User,
    };

    // Calibration forks this anvil, so it measures the same rules.
    let prof = calibrate::calibrate(&net).expect("calibrating on the anvil fork");
    assert_eq!(prof.plain_existing, 21_000);
    let metered = hardfork == "amsterdam";
    assert_eq!(prof.state_gas_metered, metered, "{prof:?}");
    if metered {
        assert!(
            prof.plain_new > 21_000 + 100_000,
            "EIP-8037 account creation: {prof:?}"
        );
        assert!(
            prof.batch_payer.setup > 1_000_000,
            "EIP-8037 deploy: {prof:?}"
        );
    } else {
        assert_eq!(prof.plain_new, 21_000);
        assert_eq!(
            prof.batch_payer.per_new - prof.batch_payer.per_existing,
            25_000
        );
    }
    assert!(prof.batch_payer.per_existing < prof.plain_existing);
    assert!(prof.executor.per_existing < prof.plain_existing);

    let (acct, me) = new_account(&chain, U256::from(10u128.pow(20)));
    let who = (acct.as_str(), me);

    // BatchPayer: deploy, then a day with 6 payees (2 of them new accounts).
    let init = abi::bytes(abi::BATCH_PAYER_INIT);
    let gas = chain.estimate_create(&init, me).unwrap();
    let sent = chain
        .send(&Tx {
            to: None,
            data: &init,
            value: U256::ZERO,
            from: me,
            account: who.0,
            gas_limit: gas,
            max_fee: fee(&chain),
            auth: None,
        })
        .unwrap();
    let bp = sent.contract.expect("deploy printed a contract address");
    let owner = chain.call(bp, &abi::OWNER_SELECTOR).unwrap();
    assert_eq!(Address::from_slice(&owner[12..]), me);
    let mut payees: Vec<Address> = (0..6u8)
        .map(|i| Address::left_padding_from(&[0x77, hardfork.len() as u8, i]))
        .collect();
    for a in &payees[..4] {
        chain
            .send(&Tx {
                to: Some(*a),
                data: &[],
                value: U256::from(1u64),
                from: me,
                account: who.0,
                gas_limit: 21_000,
                max_fee: fee(&chain),
                auth: None,
            })
            .unwrap();
    }
    pay_one_day(&chain, who, bp, Mode::BatchPayer, &payees, &prof);

    // Someone else cannot use this payer's BatchPayer.
    let (other, stranger) = new_account(&chain, U256::from(10u128.pow(18)));
    let data = abi::pay_calldata(&[(payees[0], U256::from(1u64))]);
    assert!(
        chain
            .estimate(bp, &data, U256::from(1u64), stranger)
            .is_err(),
        "a stranger's batch must revert"
    );

    // EIP-7702: deploy the shared executor at its CREATE2 address, delegate, batch, revoke.
    let executor = abi::executor_address();
    assert!(chain.code(executor).unwrap().is_empty());
    let deploy = abi::executor_deploy_calldata();
    let gas = chain
        .estimate(abi::CREATE2_DEPLOYER, &deploy, U256::ZERO, me)
        .unwrap();
    chain
        .send(&Tx {
            to: Some(abi::CREATE2_DEPLOYER),
            data: &deploy,
            value: U256::ZERO,
            from: me,
            account: who.0,
            gas_limit: gas,
            max_fee: fee(&chain),
            auth: None,
        })
        .unwrap();
    assert_eq!(
        chain.code(executor).unwrap(),
        abi::bytes(abi::BATCH_EXECUTOR_RUNTIME),
        "the executor landed at its predicted address with the expected code"
    );
    let delegate = |target: Address| {
        chain
            .send(&Tx {
                to: Some(me),
                data: &[],
                value: U256::ZERO,
                from: me,
                account: who.0,
                gas_limit: 150_000,
                max_fee: fee(&chain),
                auth: Some(target),
            })
            .unwrap()
    };
    assert!(delegate(executor).receipt.success);
    assert_eq!(chain.code(me).unwrap(), abi::delegation_code(executor));
    payees.push(Address::left_padding_from(&[0x78, hardfork.len() as u8]));
    pay_one_day(&chain, who, me, Mode::Delegated, &payees, &prof);

    // Only the account itself can spend through its delegation.
    let data = abi::pay_calldata(&[(payees[0], U256::from(1u64))]);
    assert!(
        chain
            .estimate(me, &data, U256::from(1u64), stranger)
            .is_err()
    );
    // The delegated account still receives plain ETH.
    let before = chain.balance(me).unwrap();
    chain
        .send(&Tx {
            to: Some(me),
            data: &[],
            value: U256::from(5u64),
            from: stranger,
            account: &other,
            gas_limit: 100_000,
            max_fee: fee(&chain),
            auth: None,
        })
        .unwrap();
    assert_eq!(chain.balance(me).unwrap(), before + U256::from(5u64));

    // Revoking (delegating to the zero address) makes it an ordinary account again.
    assert!(delegate(Address::ZERO).receipt.success);
    assert!(chain.code(me).unwrap().is_empty());
    assert!(
        chain.code_hash(executor).unwrap() == keccak256(abi::bytes(abi::BATCH_EXECUTOR_RUNTIME))
    );

    // Limits. Under osaka the per-transaction cap (2^24) counts every unit; under EIP-8037
    // account creation is state gas outside it. Either way the planner's largest batch of
    // existing payees fits the cap with room to spare.
    let lim_k = plan::plan(&PlanInput {
        mandates: &mandates(1),
        payees: &[PayeeFacts {
            address: payees[0],
            has_code: false,
            exists: true,
        }],
        paid: &[0],
        profile: &prof,
        setup: SetupState::default(),
        align_days: 0,
        block_share_pct: 25,
    })
    .mode(Mode::BatchPayer)
    .max_batch;
    assert!(prof.batch_payer.fixed + lim_k as u64 * prof.batch_payer.per_existing < TX_GAS_CAP);
    // A batch of new accounts just over the cap is refused by the node under osaka only.
    let over = (TX_GAS_CAP / prof.batch_payer.per_new + 2) as usize;
    let list: Vec<(Address, U256)> = (0..over)
        .map(|i| {
            let mut b = [0u8; 20];
            b[0] = 0x99;
            b[1] = hardfork.len() as u8;
            b[12..20].copy_from_slice(&(i as u64).to_be_bytes());
            (Address::from(b), U256::from(1u64))
        })
        .collect();
    let value = U256::from(over as u64);
    let data = abi::pay_calldata(&list);
    // eth_estimateGas does not apply the cap: it happily returns more than 2^24. The node
    // refuses the transaction itself, which is why `batch run` checks the estimate.
    let est = chain.estimate(bp, &data, value, me).unwrap();
    assert!(est > TX_GAS_CAP, "{est}");
    // A real anvil 1.9 rejects anything above 2^24 at the RPC under osaka; under amsterdam
    // the excess is state gas and the transaction is mined.
    let sent = chain.send(&Tx {
        to: Some(bp),
        data: &data,
        value,
        from: me,
        account: who.0,
        gas_limit: est,
        max_fee: fee(&chain),
        auth: None,
    });
    if metered {
        assert!(sent.expect("state gas is outside the cap").receipt.success);
    } else {
        let err = sent
            .err()
            .expect("over the 2^24 cap must be refused")
            .to_string();
        assert!(err.to_lowercase().contains("gas"), "{err}");
    }
}

#[test]
fn batching_on_osaka_and_amsterdam() {
    bytecode_matches_forge();
    let home = TempHome(std::env::temp_dir().join(format!("pe-batch-test-{}", nanos())));
    std::fs::create_dir(&home.0).unwrap();
    let password_file = home.0.join("password");
    std::fs::write(&password_file, PASSWORD).unwrap();
    // The only test in this binary (see the module comment).
    unsafe {
        std::env::set_var("HOME", &home.0);
        std::env::set_var("ETH_PASSWORD", &password_file);
    }
    scenario("osaka");
    scenario("amsterdam");
}
