//! f020203. `policy-engine run` for more than one payment, and `policy-engine settings`.
//!
//! Every payment has already passed resolution and Cedar (with any cap override) in
//! `main.rs`. From there: the saved mode → first-use method choice and setup → the decider →
//! live estimates → one approval screen with the mode reminder → write-ahead ledger entries
//! → broadcast and watch → per-payment outcomes → ledger settled → report.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use alloy_primitives::{Address, B256, U256, keccak256};
use anyhow::{Context, Result, anyhow, bail};
use dialoguer::{Confirm, Select};

use crate::batch::abi;
use crate::batch::chain::{Chain, Keys};
use crate::batch::explain::{CONTRACT_EXPLAINED, DELEGATION_EXPLAINED};
use crate::batch::plan::{Limits, limits};
use crate::batch::profile::TX_GAS_CAP;
use crate::batch::run::{
    SetupCtx, delegate, deploy_batch_payer, describe_code, facts, max_fee, profile, setup_state,
};
use crate::batch::state::{self, SetupKind, State};
use crate::input::{fmt_eth, fmt_units};
use crate::password;
use crate::store::{Payer, Store};
use crate::types::{Network, ResolvedTx};

use super::plan::{Costs, Decision, Fact, Single, decide};
use super::screen::{self, Action, TxView, View};
use super::send::{
    self, Fees, Kind, OnBroadcastError, OnStuck, Operator, Planned, StuckInfo, ledger_receipt,
};
use super::settings::{self, Method, Mode, Settings};

/// Block share a chunk may use, as in `batch` (D34).
const BLOCK_SHARE_PCT: u64 = 25;

fn cancelled() -> Result<ExitCode> {
    println!("Cancelled. Nothing was sent.");
    Ok(ExitCode::from(1))
}

/// A run id short enough to read out: 8 hex characters from the time, the process and the
/// payments. Shown on screen and in the report; the chunk ids on chain derive from it.
fn run_id(txs: &[ResolvedTx]) -> String {
    let mut seed = Vec::new();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    seed.extend_from_slice(&now.to_be_bytes());
    seed.extend_from_slice(&std::process::id().to_be_bytes());
    for t in txs {
        seed.extend_from_slice(t.payee_address.as_slice());
        seed.extend_from_slice(&t.amount_wei.to_be_bytes::<32>());
    }
    format!("R-{}", &alloy_primitives::hex::encode(keccak256(seed))[..8])
}

/// The bytes32 a chunk is logged under on chain.
pub fn chunk_id(run: &str, label: &str) -> B256 {
    keccak256(format!("policy-engine/f020203/{run}/{label}"))
}

struct Ready {
    method: Option<Method>,
    /// The BatchPayer, or the payer's own (delegated) address.
    target: Option<Address>,
    costs: Costs,
    lim: Limits,
    state_gas_metered: bool,
    setup_needed: bool,
}

/// Costs for mode A only need plain transfers; no profile, no setup.
pub(crate) fn plain_costs() -> (Costs, Limits) {
    (
        Costs {
            plain_existing: 21_000,
            plain_new: 21_000,
            fixed: 0,
            per_existing: 0,
            per_new: 0,
            state_gas_new: 0,
            setup: 0,
        },
        Limits {
            regular: u64::MAX,
            total: u64::MAX,
            calldata: u64::MAX,
        },
    )
}

fn ask_method(c: &Chain, payer: &Payer) -> Result<Option<Method>> {
    let code = c.code(payer.address)?;
    let ours = code.is_empty() || code == abi::delegation_code(abi::executor_address());
    println!(
        "\"{}\" hasn't chosen how to batch yet. This is asked once; change it later with `policy-engine settings` (needs the policy password).\n",
        payer.name
    );
    print!("{CONTRACT_EXPLAINED}\n{DELEGATION_EXPLAINED}\n");
    let mut items = vec![Method::Contract.label()];
    if ours {
        items.push(Method::Delegated.label());
    } else {
        eprintln!(
            "{} {}, so delegating would replace it. Only the contract is offered.",
            payer.address,
            describe_code(&code)
        );
    }
    items.push("Cancel");
    let pick = Select::new()
        .with_prompt("How should this wallet batch?")
        .items(&items)
        .default(0)
        .interact()?;
    Ok(match (pick, ours) {
        (0, _) => Some(Method::Contract),
        (1, true) => Some(Method::Delegated),
        _ => None,
    })
}

/// Asks for the policy password, then for the mode to use. `Err` after three wrong tries.
fn change_mode(store: &Store, current: Mode) -> Result<Option<(Mode, bool)>> {
    if store.data.password_hash.is_none() {
        eprintln!(
            "No policy password is set, so the mode can't be changed here. Set one with `policy-engine password set`."
        );
        return Ok(None);
    }
    password::check(store)?;
    let items: Vec<String> = Mode::ALL
        .iter()
        .map(|m| format!("{}  ({})", m.label(), m.example()))
        .collect();
    let pick = Select::new()
        .with_prompt("Batching mode for this run")
        .items(&items)
        .default(Mode::ALL.iter().position(|m| *m == current).unwrap_or(1))
        .interact()?;
    let mode = Mode::ALL[pick];
    let save = Confirm::new()
        .with_prompt("Also save it as your default?")
        .default(false)
        .interact()?;
    Ok(Some((mode, save)))
}

pub fn run(
    txs: Vec<ResolvedTx>,
    net: &Network,
    store: &mut Store,
    store_path: &Path,
) -> Result<ExitCode> {
    let settings_path = settings::path_for(store_path);
    let mut settings = Settings::load(&settings_path)?;
    let state_path: PathBuf = state::path_for(store_path);
    let payer = store
        .data
        .payer(&txs[0].payer_name)
        .cloned()
        .ok_or_else(|| anyhow!("unknown wallet \"{}\"", txs[0].payer_name))?;
    let c = Chain {
        net,
        keys: Keys::User,
    };
    c.check_chain()?;
    let payees: Vec<(Address, Option<crate::store::Payee>)> =
        txs.iter().map(|t| (t.payee_address, None)).collect();
    let fs: Vec<Fact> = facts(&c, &payees)?
        .into_iter()
        .map(|f| Fact {
            has_code: f.has_code,
            creates_account: !f.exists,
        })
        .collect();
    let run = run_id(&txs);
    let saved_mode = settings.mode();
    let mut mode = saved_mode;

    let (planned, ids, fees) = loop {
        // 1. Method and setup, only if this mode batches.
        let ready = if mode.batches() {
            let method = match settings.method(&payer.name) {
                Some(m) => m,
                None => match ask_method(&c, &payer)? {
                    Some(m) => {
                        // A first choice is like a first cap: no password yet (D47).
                        settings.set_method(&payer.name, m);
                        settings.save(&settings_path)?;
                        m
                    }
                    None => return cancelled(),
                },
            };
            let mut st = State::load(&state_path)?;
            let (setup, saved) = setup_state(&c, &st, payer.address)?;
            let prof = profile(&c, &mut st, &state_path, false)?;
            let (ready, target) = match method {
                Method::Contract => match &saved {
                    Some(s)
                        if s.kind == SetupKind::BatchPayer
                            && abi::is_current_batch_payer(&c.code(s.contract)?, payer.address) =>
                    {
                        (true, Some(s.contract))
                    }
                    _ => (false, None),
                },
                Method::Delegated => (setup.delegated, Some(payer.address)),
            };
            Ready {
                method: Some(method),
                target: target.filter(|_| ready),
                costs: Costs::from_profile(&prof, method, !ready),
                lim: limits(&prof, BLOCK_SHARE_PCT),
                state_gas_metered: prof.state_gas_metered,
                setup_needed: !ready,
            }
        } else {
            let (costs, lim) = plain_costs();
            Ready {
                method: None,
                target: None,
                costs,
                lim,
                state_gas_metered: false,
                setup_needed: false,
            }
        };

        // 2. Decide.
        let decision = match decide(mode, &fs, &ready.costs, &ready.lim) {
            Ok(d) => d,
            Err(e) => {
                eprintln!(
                    "Mode B needs every payment in one transaction, but these {} payments need {} transactions under the per-transaction gas and size limits.",
                    e.batchable, e.chunks_needed
                );
                eprintln!(
                    "Choose another mode for this run (B.1 keeps all or nothing within each chunk)."
                );
                match change_mode(store, Mode::PerChunk) {
                    Ok(Some((m, save))) => {
                        mode = m;
                        if save {
                            settings.mode = Some(m);
                            settings.save(&settings_path)?;
                        }
                        continue;
                    }
                    Ok(None) => return cancelled(),
                    Err(e) => {
                        eprintln!("{e:#}. The run is cancelled.");
                        return cancelled();
                    }
                }
            }
        };

        // 3. First-use setup, with its own approval screen, then plan again.
        if decision.batches() && ready.setup_needed {
            let method = ready.method.expect("batching modes have a method");
            println!(
                "Batching these payments needs a one-time setup for \"{}\" on {}: {}.",
                payer.name,
                net.name,
                method.label()
            );
            let mut st = State::load(&state_path)?;
            let (setup, _) = setup_state(&c, &st, payer.address)?;
            let mut sc = SetupCtx {
                net,
                payer: &payer,
                state: &mut st,
                state_path: &state_path,
            };
            let done = match method {
                Method::Contract => deploy_batch_payer(&mut sc, &c)?,
                Method::Delegated => delegate(&mut sc, &c, &setup)?,
            };
            if !done {
                return cancelled();
            }
            continue;
        }

        // 4. Live estimates and fees: what is signed is what the screen shows.
        let gas_price = c.gas_price()?;
        let fee = max_fee(&c)?;
        let tip = c
            .priority_fee()
            .unwrap_or(U256::from(1_000_000_000u64))
            .min(fee);
        let fees = Fees { max_fee: fee, tip };
        let balance = c.balance(payer.address)?;
        let value_total = txs
            .iter()
            .fold(U256::ZERO, |a, t| a.saturating_add(t.amount_wei));
        // The same floor as preflight (D14): a transfer can't use less than 21,000 gas.
        let floor = value_total
            .saturating_add(U256::from(21_000u64 * txs.len() as u64).saturating_mul(fee));
        if balance < floor {
            bail!(
                "insufficient funds: \"{}\" has {} ETH, but these payments plus gas need more than {} ETH",
                payer.name,
                fmt_eth(balance),
                fmt_eth(floor)
            );
        }
        let (planned, views, ids) = build(&c, &run, mode, &decision, &ready, &payer, &txs)?;
        let needed = planned.iter().fold(U256::ZERO, |a, p| {
            a.saturating_add(p.value)
                .saturating_add(U256::from(p.gas_limit).saturating_mul(fee))
        });
        if balance < needed {
            bail!(
                "insufficient funds: \"{}\" has {} ETH, but these payments plus gas need up to {} ETH",
                payer.name,
                fmt_eth(balance),
                fmt_eth(needed)
            );
        }

        // 5. One screen, with the reminder; [m] goes through the password.
        let lines = screen::lines(&View {
            net,
            payer: &payer,
            run_id: &run,
            mode,
            saved_mode,
            method: ready.method,
            payments: &txs,
            ids: &ids,
            txs: &views,
            decision: &decision,
            fees,
            gas_price,
            balance,
            setup_note: None,
        });
        match screen::approve(&lines)? {
            Action::Send => break (planned, ids, fees),
            Action::Cancel => return cancelled(),
            Action::ChangeMode => match change_mode(store, mode) {
                Ok(Some((m, save))) => {
                    mode = m;
                    if save {
                        settings.mode = Some(m);
                        settings.save(&settings_path)?;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    // A wrong password three times, or the prompt itself failed or was aborted.
                    eprintln!("{e:#}. The run is cancelled and nothing was sent.");
                    return Ok(ExitCode::from(1));
                }
            },
        }
    };
    // 6. Write-ahead: every payment is pending in the ledger before anything is broadcast.
    let mut entries = Vec::with_capacity(txs.len());
    for t in &txs {
        entries.push(store.reserve(t, net.chain_id)?);
    }
    let tracked = send::execute(
        &c,
        payer.address,
        &payer.account,
        planned,
        fees,
        &mut TerminalOperator,
    )?;
    let out = send::outcomes(&tracked, txs.len());
    for (e, o) in entries.iter().zip(&out) {
        if let Some(r) = ledger_receipt(o) {
            store.settle(*e, &r)?;
        } // Unknown: stays pending and keeps counting toward weekly caps (D8).
    }
    print!("\n{}", screen::report(&run, &txs, &ids, &out));
    Ok(if out.iter().all(|o| o.is_paid()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

type Built = (Vec<Planned>, Vec<TxView>, Vec<String>);

fn build(
    c: &Chain,
    run: &str,
    mode: Mode,
    d: &Decision,
    ready: &Ready,
    payer: &Payer,
    txs: &[ResolvedTx],
) -> Result<Built> {
    let mut planned = Vec::new();
    let mut views = Vec::new();
    let mut ids = vec![String::new(); txs.len()];
    let atomic = mode != Mode::PerPayment;
    for (k, chunk) in d.chunks.iter().enumerate() {
        let label = format!("C{}", k + 1);
        let target = ready
            .target
            .ok_or_else(|| anyhow!("batching is not set up"))?;
        let list: Vec<(Address, U256)> = chunk
            .iter()
            .map(|&i| (txs[i].payee_address, txs[i].amount_wei))
            .collect();
        let value = list
            .iter()
            .fold(U256::ZERO, |a, (_, v)| a.saturating_add(*v));
        let id = chunk_id(run, &label);
        let data = abi::pay_chunk_calldata(id, &list, atomic);
        let est = c
            .estimate(target, &data, value, payer.address)
            .with_context(|| format!("estimating chunk {label}"))?;
        // A skipped payment logs and refunds, which the success-path estimate doesn't
        // include; without headroom one failure could run the chunk out of gas and revert
        // everyone, which is exactly what B.2 promises not to do.
        let gas_limit = if atomic { est } else { est + est / 10 + 15_000 };
        if !ready.state_gas_metered && gas_limit > TX_GAS_CAP {
            bail!("chunk {label} needs {gas_limit} gas, over the 2^24 per-transaction cap");
        }
        for &i in chunk {
            ids[i] = format!("{run}-{label}-P{}", i + 1);
        }
        views.push(TxView {
            label: label.clone(),
            heading: format!(
                "Chunk {label} ({})",
                match mode {
                    Mode::AllOrNothing if d.singles.is_empty() => {
                        "all or nothing: every payment in this run"
                    }
                    // Separate transactions aren't in the batch, so B can't cover them.
                    Mode::AllOrNothing => "all or nothing for this chunk only",
                    Mode::PerChunk => "all or nothing within this chunk",
                    _ => "each payment on its own; a failed one is refunded",
                }
            ),
            items: chunk.clone(),
            value,
            gas_limit,
        });
        planned.push(Planned {
            label,
            kind: Kind::Chunk {
                emitter: target,
                chunk_id: id,
            },
            items: chunk.clone(),
            to: target,
            data,
            value,
            gas_limit,
        });
    }
    for (k, (i, why)) in d.singles.iter().enumerate() {
        let label = format!("S{}", k + 1);
        let t = &txs[*i];
        let gas_limit = c
            .estimate(t.payee_address, &[], t.amount_wei, payer.address)
            .with_context(|| format!("estimating {label}"))?;
        crate::cast::check_payment_gas(gas_limit, t.payee_address, || {
            Ok(!c.code(t.payee_address)?.is_empty())
        })?;
        ids[*i] = format!("{run}-{label}-P{}", i + 1);
        views.push(TxView {
            label: label.clone(),
            heading: match why {
                Single::Separate => format!("Separate {label}"),
                other => format!("Separate {label} ({})", other.reason()),
            },
            items: vec![*i],
            value: t.amount_wei,
            gas_limit,
        });
        planned.push(Planned {
            label,
            kind: Kind::Single,
            items: vec![*i],
            to: t.payee_address,
            data: vec![],
            value: t.amount_wei,
            gas_limit,
        });
    }
    Ok((planned, views, ids))
}

/// Asks at the terminal. The status "screen" is these lines: functional first.
struct TerminalOperator;

impl Operator for TerminalOperator {
    fn broadcast_failed(&mut self, label: &str, err: &anyhow::Error) -> Result<OnBroadcastError> {
        eprintln!("Could not broadcast {label}: {err:#}");
        let pick = Select::new()
            .with_prompt(format!("{label} was not sent"))
            .items([
                "Retry",
                "Skip it (its payments are reported as not sent; the rest still go)",
                "Stop: send nothing more",
            ])
            .default(0)
            .interact()?;
        Ok(match pick {
            0 => OnBroadcastError::Retry,
            1 => OnBroadcastError::Skip,
            _ => OnBroadcastError::StopAll,
        })
    }

    fn stuck(&mut self, s: &StuckInfo) -> Result<OnStuck> {
        let gwei = |x: U256| fmt_units(x, 9);
        eprintln!(
            "\n{} (nonce {}) is not mined after {} block(s). Base fee {} gwei; it pays at most {} gwei.",
            s.label,
            s.nonce,
            s.blocks_waited,
            gwei(s.base_fee),
            gwei(s.current.max_fee)
        );
        if !s.behind.is_empty() {
            eprintln!(
                "  Waiting behind it (same wallet, later nonces): {}",
                s.behind.join(", ")
            );
        }
        eprintln!(
            "  Speed up: resend the same transaction at the same nonce with max fee {} -> {} gwei and tip {} -> {} gwei; at most {} ETH more gas.",
            gwei(s.current.max_fee),
            gwei(s.proposed.max_fee),
            gwei(s.current.tip),
            gwei(s.proposed.tip),
            fmt_eth(s.extra_cost_wei)
        );
        let pick = Select::new()
            .with_prompt(format!("What should happen to {}?", s.label))
            .items([
                "Wait 3 more blocks",
                "Speed it up (keystore password needed)",
                "Cancel it (a 0-ETH send to yourself at its nonce; its payments won't be made)",
                "Stop watching (outcomes stay unknown and keep counting toward weekly caps)",
            ])
            .default(0)
            .interact()?;
        Ok(match pick {
            0 => OnStuck::Wait,
            1 => OnStuck::SpeedUp,
            2 => OnStuck::Cancel,
            _ => OnStuck::StopWatching,
        })
    }

    fn note(&mut self, line: &str) {
        println!("{line}");
    }
}

/// `policy-engine settings`: shows and changes the saved mode and each wallet's method.
/// Every change needs the policy password (D47); if none exists yet, one is created first.
pub fn settings_cmd(store_path: &Path) -> Result<()> {
    let mut store = Store::open(store_path)?;
    let path = settings::path_for(store_path);
    let mut s = Settings::load(&path)?;
    loop {
        println!(
            "\nBatching mode for payments to several payees: {}{}",
            s.mode().label(),
            if s.mode.is_none() { " (default)" } else { "" }
        );
        println!("  {}", s.mode().example());
        for p in &store.data.payers {
            println!(
                "Wallet \"{}\": {}",
                p.name,
                s.method(&p.name)
                    .map(Method::label)
                    .unwrap_or("not chosen yet (asked on its first batched run)")
            );
        }
        let pick = Select::new()
            .with_prompt("Settings")
            .items([
                "Change the batching mode",
                "Change a wallet's batching method",
                "Done",
            ])
            .default(2)
            .interact()?;
        if pick == 2 {
            return Ok(());
        }
        if store.data.password_hash.is_none() {
            eprintln!("Changing a setting needs a policy password, and none is set yet.");
            password::create(&mut store)?;
            store.save()?;
        } else {
            password::check(&store)?;
        }
        if pick == 0 {
            let items: Vec<String> = Mode::ALL
                .iter()
                .map(|m| format!("{}\n      {}", m.label(), m.example()))
                .collect();
            let k = Select::new()
                .with_prompt("Batching mode")
                .items(&items)
                .default(Mode::ALL.iter().position(|m| *m == s.mode()).unwrap_or(1))
                .interact()?;
            s.mode = Some(Mode::ALL[k]);
            s.save(&path)?;
            println!("Saved: {}.", Mode::ALL[k].label());
        } else {
            if store.data.payers.is_empty() {
                println!("No wallets yet: add one with `policy-engine payer add`.");
                continue;
            }
            let names: Vec<&str> = store.data.payers.iter().map(|p| p.name.as_str()).collect();
            let w = Select::new()
                .with_prompt("Wallet")
                .items(&names)
                .default(0)
                .interact()?;
            print!("{CONTRACT_EXPLAINED}\n{DELEGATION_EXPLAINED}\n");
            let m = Select::new()
                .with_prompt("Batching method")
                .items([Method::Contract.label(), Method::Delegated.label()])
                .default(0)
                .interact()?;
            let method = [Method::Contract, Method::Delegated][m];
            s.set_method(names[w], method);
            s.save(&path)?;
            println!(
                "Saved. The next batched run from \"{}\" sets it up if needed, after its own approval screen.",
                names[w]
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_ids_differ_per_run_and_label() {
        assert_ne!(chunk_id("R-1", "C1"), chunk_id("R-1", "C2"));
        assert_ne!(chunk_id("R-1", "C1"), chunk_id("R-2", "C1"));
        assert_eq!(chunk_id("R-1", "C1"), chunk_id("R-1", "C1"));
    }
}
