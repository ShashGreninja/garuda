//! development. Measures a [`GasProfile`] from real receipts on a throwaway anvil fork of the
//! target chain: same fork rules (Fusaka, Glamsterdam, ...), same state, no faucet, and
//! nothing touches the real chain.
//!
//! The fork always starts from the network's built-in public RPC, never `POLICY_RPC_URL`:
//! anvil only takes the fork URL on its command line, where any user can read it with `ps`,
//! and a keyed URL must not go there.

use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, anyhow, bail};

use super::abi;
use super::chain::{Chain, Keys, Tx, redact};
use super::profile::{BatchCosts, GasProfile, RecurringCosts, fit_linear};
use crate::types::Network;

/// Payee counts measured for each batch shape; the middle one checks the line is straight.
const KS: [usize; 3] = [1, 10, 20];
const ACCOUNT: &str = "pe-calibrate";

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
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The RPC calibration forks from (see the module comment): the network's first built-in
/// public endpoint, or the local anvil itself (localhost URLs carry no key). A user's
/// provider may hold a key, and anvil's `--fork-url` is in argv.
pub fn fork_source(net: &Network) -> String {
    match crate::cast::pin(net.name) {
        Ok(pin) if pin.name != "anvil" => pin.presets[0].1.to_string(),
        _ => net.rpc_url.clone(),
    }
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

fn start_fork(source: &str) -> Result<(Anvil, String)> {
    let port = free_port()?;
    let mut cmd = Command::new("anvil");
    // The fork reads state from `source`: through Tor like any other chain read (D185).
    crate::daemon::tor::apply(&mut cmd, source);
    let child = cmd
        .args([
            "--port",
            &port.to_string(),
            "--silent",
            "--fork-url",
            source,
        ])
        // Enforce the EIP-7825 per-transaction cap like a real node.
        .arg("--enable-tx-gas-limit")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("starting anvil (is Foundry installed and on PATH?)")?;
    let anvil = Anvil(child);
    let url = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let ok = Command::new("cast")
            .arg("chain-id")
            .env("ETH_RPC_URL", &url)
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            return Ok((anvil, url));
        }
        if Instant::now() > deadline {
            bail!(
                "the anvil fork of {} did not start within 60 seconds",
                redact(source)
            );
        }
        sleep(Duration::from_millis(200));
    }
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// An address nobody has used: derived from the clock and a counter, then checked empty.
fn fresh(chain: &Chain, seed: u128, i: u64) -> Result<Address> {
    let mut bytes = [0u8; 20];
    bytes[..16].copy_from_slice(&seed.to_be_bytes());
    bytes[12..20].copy_from_slice(&(i ^ 0x5eed_0000_0000_0000).to_be_bytes());
    bytes[0] = 0xca;
    let a = Address::from(bytes);
    if chain.exists(a)? {
        bail!("calibration address {a} unexpectedly exists");
    }
    Ok(a)
}

pub fn calibrate(net: &Network) -> Result<GasProfile> {
    let source = fork_source(net);
    eprintln!(
        "Measuring gas on a local anvil fork of {} ({}). Nothing is sent to the real chain.",
        net.name,
        redact(&source)
    );
    let (_anvil, url) = start_fork(&source)?;
    let fork_net = Network {
        name: net.name,
        chain_id: net.chain_id,
        rpc_url: url.clone(),
    };

    let home = TempHome(std::env::temp_dir().join(format!(
        "pe-calibrate-{}-{}",
        std::process::id(),
        nanos()
    )));
    fs::create_dir_all(&home.0)?;
    let password_file = home.0.join("password");
    fs::write(&password_file, "calibration-only")?;
    let chain = Chain {
        net: &fork_net,
        keys: Keys::Throwaway {
            home: &home.0,
            password_file: &password_file,
        },
    };
    chain.check_chain()?;
    let fork_block = chain.block_number()?;
    let block_gas_limit = chain.block_gas_limit()?;

    // A throwaway key, generated inside the throwaway HOME and funded on the fork only.
    let out = Command::new("cast")
        .args([
            "wallet",
            "new",
            ACCOUNT,
            "--unsafe-password",
            "calibration-only",
        ])
        .env("HOME", &home.0)
        .stdin(Stdio::null())
        .output()
        .context("cast wallet new")?;
    let me = String::from_utf8_lossy(&out.stdout)
        .lines()
        .rev()
        .find_map(|l| {
            l.split_whitespace()
                .find_map(|w| Address::from_str(w.trim()).ok())
        })
        .ok_or_else(|| anyhow!("cast wallet new printed no address"))?;
    chain.read(&[
        "rpc",
        "anvil_setBalance",
        &me.to_string(),
        "0x56BC75E2D63100000", // 100 ETH, on the fork only
    ])?;

    let send = |to: Option<Address>, data: &[u8], value: u64, auth: Option<Address>| {
        let sent = chain.send(&Tx {
            to,
            data,
            value: U256::from(value),
            from: me,
            account: ACCOUNT,
            gas_limit: 16_000_000,
            max_fee: U256::from(100_000_000_000u64),
            auth,
        })?;
        if !sent.receipt.success {
            bail!("calibration transaction {} reverted", sent.receipt.tx_hash);
        }
        Ok(sent)
    };
    let gas = |s: super::chain::Sent| s.receipt.gas_used;

    let seed = nanos();
    let mut counter = 0u64;
    let mut next_fresh = || -> Result<Address> {
        counter += 1;
        fresh(&chain, seed, counter)
    };

    // Payees that already exist: give each 1 wei first.
    let existing: Vec<Address> = (0..KS[2]).map(|_| next_fresh()).collect::<Result<_>>()?;
    for a in &existing {
        send(Some(*a), &[], 1, None)?;
    }

    let plain_existing = gas(send(Some(existing[0]), &[], 1_000, None)?);
    let plain_new = gas(send(Some(next_fresh()?), &[], 1_000, None)?);

    let deployed = send(None, &abi::bytes(abi::BATCH_PAYER_INIT), 0, None)?;
    let bp_setup = deployed.receipt.gas_used;
    let bp = deployed
        .contract
        .ok_or_else(|| anyhow!("BatchPayer deploy printed no contract address"))?;

    // The shared executor, through the CREATE2 deployer, unless the fork already has it.
    let executor = abi::executor_address();
    let shared_deploy = if chain.code(executor)?.is_empty() {
        if chain.code(abi::CREATE2_DEPLOYER)?.is_empty() {
            bail!(
                "the CREATE2 deployer {} is missing on this chain",
                abi::CREATE2_DEPLOYER
            );
        }
        gas(send(
            Some(abi::CREATE2_DEPLOYER),
            &abi::executor_deploy_calldata(),
            0,
            None,
        )?)
    } else {
        // Already on chain: measure what a deploy would have cost, for the record.
        chain.estimate_create(&abi::bytes(abi::BATCH_EXECUTOR_INIT), me)?
    };
    if chain.code(executor)? != abi::bytes(abi::BATCH_EXECUTOR_RUNTIME) {
        bail!("code at the executor address {executor} is not the expected BatchExecutor");
    }

    // One RecurringPayment, due every second, so both pays are allowed back to back.
    let now = chain
        .read(&["block", "latest", "--field", "timestamp"])
        .and_then(|t| super::chain::parse_u64(&t))?;
    let args = chain.read(&[
        "abi-encode",
        "c(address,uint256,uint64,uint64,uint32)",
        &existing[1].to_string(),
        "1000",
        &now.to_string(),
        "1",
        "100",
    ])?;
    let mut init = abi::bytes(abi::RECURRING_INIT);
    init.extend(alloy_primitives::hex::decode(args.trim())?);
    let rc = send(None, &init, 0, None)?;
    let recurring_deploy = rc.receipt.gas_used;
    let rc = rc
        .contract
        .ok_or_else(|| anyhow!("no RecurringPayment address"))?;
    let pay_sel = alloy_primitives::keccak256("pay()")[..4].to_vec();
    let first_pay = gas(send(Some(rc), &pay_sel, 1_000, None)?);
    let next_pay = gas(send(Some(rc), &pay_sel, 1_000, None)?);

    let mut measure_batch = |target: Address| -> Result<(u64, u64, u64)> {
        let mut points = Vec::new();
        for k in KS {
            let pays: Vec<(Address, U256)> = existing[..k]
                .iter()
                .map(|a| (*a, U256::from(1_000u64)))
                .collect();
            let g = gas(send(
                Some(target),
                &abi::pay_calldata(&pays),
                1_000 * k as u64,
                None,
            )?);
            points.push((k as u64, g));
        }
        let (fixed, per_existing) = fit_linear(&points).ok_or_else(|| {
            anyhow!("batch gas is not linear in the number of payees: {points:?}")
        })?;
        let new = next_fresh()?;
        let g_new = gas(send(
            Some(target),
            &abi::pay_calldata(&[(new, U256::from(1_000u64))]),
            1_000,
            None,
        )?);
        Ok((fixed, per_existing, g_new.saturating_sub(fixed)))
    };

    let (bp_fixed, bp_per, bp_new) = measure_batch(bp)?;
    let delegate = gas(send(Some(me), &[], 0, Some(executor))?);
    if chain.code(me)? != abi::delegation_code(executor) {
        bail!("the delegation did not take effect on the fork");
    }
    let (ex_fixed, ex_per, ex_new) = measure_batch(me)?;

    let profile = GasProfile {
        chain_id: net.chain_id,
        measured_at: crate::store::now(),
        fork_block,
        block_gas_limit,
        state_gas_metered: plain_new > plain_existing,
        plain_existing,
        plain_new,
        recurring: RecurringCosts {
            deploy: recurring_deploy,
            first_pay,
            next_pay,
        },
        batch_payer: BatchCosts {
            setup: bp_setup,
            shared_deploy: 0,
            fixed: bp_fixed,
            per_existing: bp_per,
            per_new: bp_new,
        },
        executor: BatchCosts {
            setup: delegate,
            shared_deploy,
            fixed: ex_fixed,
            per_existing: ex_per,
            per_new: ex_new,
        },
    };
    Ok(profile)
}
