//! f020203. One-off multi-payee sends on a local anvil: `payChunk` through a BatchPayer and
//! through an EIP-7702 delegated wallet, modes B.1 and B.2, outcomes read from receipt logs,
//! a broadcast failure whose nonce is reused, and stuck transactions sped up or cancelled.
//!
//! One test, so the process-wide `HOME` and `ETH_PASSWORD` can't race another test. Keys are
//! generated at runtime in a throwaway HOME, never printed or committed (as in `anvil.rs`).

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alloy_primitives::{Address, U256, hex};
use anyhow::Result;
use policy_engine::batch::abi;
use policy_engine::batch::chain::{Chain, Keys, Tx};
use policy_engine::multi::flow::chunk_id;
use policy_engine::multi::send::{
    self, Fees, Kind, OnBroadcastError, OnStuck, Operator, Outcome, Planned, StuckInfo,
};
use policy_engine::types::Network;

const PASSWORD: &str = "policy-engine-multi-test";
/// Runtime `PUSH0 PUSH0 REVERT`: refuses any ETH sent to it.
const REJECTS_INIT: &str = "60038060095f395ff35f5ffd";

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

fn start() -> (Anvil, Network) {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = Command::new("anvil")
        .args(["--port", &port.to_string(), "--silent"])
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

fn eth(n: u64) -> U256 {
    U256::from(n) * U256::from(10u64).pow(U256::from(18u64))
}

fn new_account(c: &Chain, wei: U256) -> (String, Address) {
    let name = format!("pe-multi-{}-{}", std::process::id(), nanos());
    let out = Command::new("cast")
        .args(["wallet", "new", &name, "--unsafe-password", PASSWORD])
        .output()
        .unwrap();
    let addr = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .find_map(|w| Address::from_str(w).ok())
        .expect("cast wallet new printed an address");
    rpc(
        c,
        "anvil_setBalance",
        &[&addr.to_string(), &format!("0x{wei:x}")],
    );
    (name, addr)
}

fn rpc(c: &Chain, method: &str, params: &[&str]) {
    let mut args = vec!["rpc", method];
    args.extend_from_slice(params);
    c.read(&args).unwrap();
}

fn fees(c: &Chain) -> Fees {
    let max_fee = c.gas_price().unwrap() * U256::from(2u64);
    Fees {
        max_fee,
        tip: c.priority_fee().unwrap().min(max_fee),
    }
}

fn deploy(c: &Chain, from: Address, account: &str, init: &[u8]) -> Address {
    let gas = c.estimate_create(init, from).unwrap();
    let sent = c
        .send(&Tx {
            to: None,
            data: init,
            value: U256::ZERO,
            from,
            account,
            gas_limit: gas,
            max_fee: fees(c).max_fee,
            auth: None,
        })
        .unwrap();
    assert!(sent.receipt.success);
    sent.contract.unwrap()
}

fn fresh(i: u64) -> Address {
    let mut b = [0u8; 20];
    b[..8].copy_from_slice(&(nanos() as u64).to_be_bytes());
    b[12..].copy_from_slice(&i.to_be_bytes());
    Address::from(b)
}

#[allow(clippy::too_many_arguments)] // a test helper; each argument is one field of the chunk
fn chunk(
    c: &Chain,
    run: &str,
    label: &str,
    target: Address,
    from: Address,
    items: Vec<usize>,
    list: &[(Address, U256)],
    atomic: bool,
) -> Planned {
    let id = chunk_id(run, label);
    let data = abi::pay_chunk_calldata(id, list, atomic);
    let value = list.iter().fold(U256::ZERO, |a, (_, v)| a + *v);
    // The estimate for a chunk with a refusing payee in atomic mode would fail (it reverts),
    // so the test signs with a fixed generous limit, as the engine does for B.2 headroom.
    let gas_limit = c
        .estimate(target, &data, value, from)
        .map(|g| g + g / 10 + 15_000)
        .unwrap_or(300_000);
    Planned {
        label: label.into(),
        kind: Kind::Chunk {
            emitter: target,
            chunk_id: id,
        },
        items,
        to: target,
        data,
        value,
        gas_limit,
    }
}

fn single(label: &str, item: usize, to: Address, value: U256, gas_limit: u64) -> Planned {
    Planned {
        label: label.into(),
        kind: Kind::Single,
        items: vec![item],
        to,
        data: vec![],
        value,
        gas_limit,
    }
}

/// Answers like a user would, and drives anvil's mining for the stuck scenarios.
#[derive(Default)]
struct TestOp {
    on_broadcast_error: Vec<OnBroadcastError>,
    on_stuck: Vec<OnStuck>,
    stuck_seen: Vec<(String, Vec<String>)>,
    /// Manual mining: each tick mines one block, first raising the next base fee if set.
    manual: Option<(String, Option<U256>)>,
    ticks: u32,
}

impl Operator for TestOp {
    fn broadcast_failed(&mut self, _label: &str, _err: &anyhow::Error) -> Result<OnBroadcastError> {
        Ok(self.on_broadcast_error.remove(0))
    }
    fn stuck(&mut self, s: &StuckInfo) -> Result<OnStuck> {
        assert!(s.proposed.max_fee > s.current.max_fee && s.proposed.tip > s.current.tip);
        self.stuck_seen.push((
            s.label.to_string(),
            s.behind.iter().map(|b| b.to_string()).collect(),
        ));
        // A replacement must be mineable: after this, stop raising the base fee.
        if let Some((_, f)) = &mut self.manual {
            *f = None;
        }
        Ok(self.on_stuck.remove(0))
    }
    fn note(&mut self, _line: &str) {}
    fn tick(&mut self) {
        self.ticks += 1;
        assert!(self.ticks < 200, "watch did not finish");
        if let Some((url, base)) = &self.manual {
            let cast = |args: &[&str]| {
                Command::new("cast")
                    .args(args)
                    .args(["--rpc-url", url])
                    .output()
                    .unwrap()
            };
            if let Some(b) = base {
                cast(&[
                    "rpc",
                    "anvil_setNextBlockBaseFeePerGas",
                    &format!("0x{b:x}"),
                ]);
            }
            cast(&["rpc", "evm_mine"]);
        }
    }
    fn poll_interval(&self) -> Duration {
        Duration::from_millis(50)
    }
}

#[test]
fn multi_payee_sends_on_anvil() {
    let home = TempHome(std::env::temp_dir().join(format!("pe-multi-home-{}", nanos())));
    std::fs::create_dir_all(home.0.join(".foundry/keystores")).unwrap();
    let pw = home.0.join("password");
    std::fs::write(&pw, PASSWORD).unwrap();
    // SAFETY: one test in this binary, set before any other thread starts.
    unsafe {
        std::env::set_var("HOME", &home.0);
        std::env::set_var("ETH_PASSWORD", &pw);
    }
    let (_anvil, net) = start();
    let c = Chain {
        net: &net,
        keys: Keys::Throwaway {
            home: &home.0,
            password_file: &pw,
        },
    };
    let (account, payer) = new_account(&c, eth(100));
    let batch_payer = deploy(&c, payer, &account, &abi::bytes(abi::BATCH_PAYER_INIT));
    assert!(abi::is_current_batch_payer(
        &c.code(batch_payer).unwrap(),
        payer
    ));
    assert!(!abi::is_current_batch_payer(
        &c.code(batch_payer).unwrap(),
        Address::with_last_byte(1)
    ));
    let rejects = deploy(&c, payer, &account, &hex::decode(REJECTS_INIT).unwrap());
    let one = eth(1);

    // --- B.2 through the BatchPayer: the refusing payee is skipped and refunded. ---
    let p: Vec<Address> = (0..4).map(fresh).collect();
    let before = c.balance(payer).unwrap();
    let plan = vec![
        chunk(
            &c,
            "R-t1",
            "C1",
            batch_payer,
            payer,
            vec![0, 1, 2],
            &[(p[0], one), (rejects, one), (p[1], one)],
            false,
        ),
        single("S1", 3, p[2], one, 21_000),
    ];
    let ts = send::execute(&c, payer, &account, plan, fees(&c), &mut TestOp::default()).unwrap();
    let out = send::outcomes(&ts, 4);
    assert!(out[0].is_paid() && out[2].is_paid() && out[3].is_paid());
    assert!(matches!(&out[1], Outcome::Failed { why, .. } if why.contains("refunded")));
    for a in [p[0], p[1], p[2]] {
        assert_eq!(c.balance(a).unwrap(), one);
    }
    assert_eq!(c.balance(rejects).unwrap(), U256::ZERO);
    assert_eq!(c.balance(batch_payer).unwrap(), U256::ZERO);
    let spent = before - c.balance(payer).unwrap();
    assert!(spent > eth(3) && spent < eth(3) + eth(1) / U256::from(100u64));

    // --- B.1: chunk C1 reverts, chunk C2 (next nonce) is still mined and paid. ---
    let q: Vec<Address> = (10..14).map(fresh).collect();
    let plan = vec![
        chunk(
            &c,
            "R-t2",
            "C1",
            batch_payer,
            payer,
            vec![0, 1],
            &[(q[0], one), (rejects, one)],
            true,
        ),
        chunk(
            &c,
            "R-t2",
            "C2",
            batch_payer,
            payer,
            vec![2, 3],
            &[(q[1], one), (q[2], one)],
            true,
        ),
    ];
    let ts = send::execute(&c, payer, &account, plan, fees(&c), &mut TestOp::default()).unwrap();
    let out = send::outcomes(&ts, 4);
    assert!(
        matches!(&out[0], Outcome::Failed { why, .. } if why.contains("C1 reverted"))
            && matches!(&out[1], Outcome::Failed { .. })
    );
    assert!(out[2].is_paid() && out[3].is_paid());
    assert_eq!(c.balance(q[0]).unwrap(), U256::ZERO);
    assert_eq!(c.balance(q[2]).unwrap(), one);

    // --- A broadcast that fails is skipped and its nonce reused: no gap, nothing stuck. ---
    let r = [fresh(20), fresh(21)];
    let nonce = c.nonce(payer).unwrap();
    let plan = vec![
        single("S1", 0, r[0], one, 20_000), // under the 21,000 intrinsic gas: refused
        single("S2", 1, r[1], one, 21_000),
    ];
    let mut op = TestOp {
        on_broadcast_error: vec![OnBroadcastError::Skip],
        ..Default::default()
    };
    let ts = send::execute(&c, payer, &account, plan, fees(&c), &mut op).unwrap();
    let out = send::outcomes(&ts, 2);
    assert!(matches!(&out[0], Outcome::NotSent(_)));
    assert!(out[1].is_paid());
    assert_eq!(ts[1].nonce, Some(nonce));
    assert_eq!(c.nonce(payer).unwrap(), nonce + 1);

    // --- Stuck: under the base fee. S1 is sped up and mined; S2 waited behind it. ---
    rpc(&c, "evm_setAutomine", &["false"]);
    let s = [fresh(30), fresh(31)];
    let low = fees(&c);
    let plan = vec![
        single("S1", 0, s[0], one, 21_000),
        single("S2", 1, s[1], one, 21_000),
    ];
    let mut op = TestOp {
        on_stuck: vec![OnStuck::SpeedUp, OnStuck::SpeedUp],
        manual: Some((net.rpc_url.clone(), Some(low.max_fee * U256::from(4u64)))),
        ..Default::default()
    };
    let ts = send::execute(&c, payer, &account, plan, low, &mut op).unwrap();
    let out = send::outcomes(&ts, 2);
    assert!(out[0].is_paid() && out[1].is_paid(), "{out:?}");
    assert_eq!(op.stuck_seen[0], ("S1".to_string(), vec!["S2".to_string()]));
    assert_eq!(ts[0].hashes.len(), 2, "S1 was replaced once");
    assert!(
        matches!(&out[0], Outcome::Paid { hash } if *hash == ts[0].hashes[1]),
        "the sped-up version is the one mined"
    );

    // --- Stuck and cancelled: the payment is reported cancelled and never made. ---
    let x = fresh(40);
    let low = fees(&c);
    let mut op = TestOp {
        on_stuck: vec![OnStuck::Cancel],
        manual: Some((net.rpc_url.clone(), Some(low.max_fee * U256::from(4u64)))),
        ..Default::default()
    };
    let ts = send::execute(
        &c,
        payer,
        &account,
        vec![single("S1", 0, x, one, 21_000)],
        low,
        &mut op,
    )
    .unwrap();
    assert!(matches!(
        &send::outcomes(&ts, 1)[0],
        Outcome::Cancelled { .. }
    ));
    assert_eq!(c.balance(x).unwrap(), U256::ZERO);
    rpc(&c, "evm_setAutomine", &["true"]);

    // --- B.2 through an EIP-7702 delegated wallet: logs come from the wallet itself. ---
    let (acc2, payer2) = new_account(&c, eth(10));
    let exec = abi::executor_address();
    rpc(
        &c,
        "anvil_setCode",
        &[
            &exec.to_string(),
            &format!("0x{}", hex::encode(abi::bytes(abi::BATCH_EXECUTOR_RUNTIME))),
        ],
    );
    let sent = c
        .send(&Tx {
            to: Some(payer2),
            data: &[],
            value: U256::ZERO,
            from: payer2,
            account: &acc2,
            gas_limit: 150_000,
            max_fee: fees(&c).max_fee,
            auth: Some(exec),
        })
        .unwrap();
    assert!(sent.receipt.success);
    assert_eq!(c.code(payer2).unwrap(), abi::delegation_code(exec));
    let d = [fresh(50), fresh(51)];
    let before = c.balance(payer2).unwrap();
    let plan = vec![chunk(
        &c,
        "R-t3",
        "C1",
        payer2,
        payer2,
        vec![0, 1, 2],
        &[(d[0], one), (rejects, one), (d[1], one)],
        false,
    )];
    let ts = send::execute(&c, payer2, &acc2, plan, fees(&c), &mut TestOp::default()).unwrap();
    let out = send::outcomes(&ts, 3);
    assert!(out[0].is_paid() && out[2].is_paid());
    assert!(matches!(&out[1], Outcome::Failed { .. }));
    let spent = before - c.balance(payer2).unwrap();
    assert!(spent > eth(2) && spent < eth(2) + eth(1) / U256::from(100u64));
}
