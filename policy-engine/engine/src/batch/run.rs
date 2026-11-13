//! f020202. The interactive commands: plan, setup, run (batch and send), revoke,
//! clear-pending, calibrate. Every send goes through the same gates as `policy-engine run`:
//! resolved data only, caps through Cedar, one approval screen with full addresses, a
//! write-ahead ledger entry per payment, keystore signing through cast.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use alloy_primitives::{Address, U256, keccak256};
use anyhow::{Context, Result, anyhow, bail};
use dialoguer::{Confirm, Select};

use super::abi;
use super::calibrate;
use super::chain::{Chain, Keys, Tx};
use super::explain::{self, CONTRACT_EXPLAINED, DELEGATION_EXPLAINED, gas_eth};
use super::mandate::{self, MandateFile, fmt_day};
use super::plan::{self, Mode, PayeeFacts, Payment, PlanInput, Recommendation, SetupState};
use super::profile::{GasProfile, TX_GAS_CAP};
use super::state::{self, Setup, SetupKind, State};
use crate::input::{fmt_eth, fmt_units};
use crate::resolve::{self, Lookup};
use crate::store::{self, Payer, Store};
use crate::types::{Network, Receipt, ResolvedTx};
use crate::{approval, caps, cast, password, policy, prompt};

/// A profile older than this is measured again before planning: forks change gas rules.
const PROFILE_MAX_AGE_DAYS: u64 = 30;
pub const DEFAULT_BLOCK_SHARE_PCT: u64 = 25;

pub struct Options {
    pub align_days: u32,
    pub block_share_pct: u64,
    pub recalibrate: bool,
    /// `batch run` only: pay just the latest overdue cycle of each mandate and record the
    /// earlier ones as skipped, instead of paying the backlog in one go.
    pub skip_missed: bool,
}

struct Ctx {
    net: Network,
    file: MandateFile,
    store: Store,
    state: State,
    state_path: std::path::PathBuf,
    payer: Payer,
    /// Resolved payee per mandate: address and saved payee (None = one-off).
    payees: Vec<(Address, Option<store::Payee>)>,
}

fn open(file: &Path, network: &str, store_path: &Path) -> Result<Ctx> {
    let net = cast::network(network)?;
    let file = mandate::load(file)?;
    // Held for the whole command: no second run can pay the same cycle.
    let store = Store::open(store_path)?;
    let state_path = state::path_for(store_path);
    let state = State::load(&state_path)?;
    let payer = store.data.payer(&file.payer).cloned().ok_or_else(|| {
        anyhow!(
            "unknown wallet \"{}\": add it with `policy-engine payer add`",
            file.payer
        )
    })?;
    let mut payees = Vec::with_capacity(file.mandates.len());
    for m in &file.mandates {
        payees.push(match resolve::lookup(&m.payee, &store.data) {
            Lookup::Saved(p) => (p.address, Some(p)),
            // A one-off payee: no cap applies, and the approval screen says so.
            Lookup::UnknownAddress(a) => (a, None),
            Lookup::UnknownName(n) => bail!(
                "mandate {:?}: \"{n}\" isn't in your payee list. Add it with `policy-engine payee add`, or use its address.",
                m.id
            ),
        });
    }
    Ok(Ctx {
        net,
        file,
        store,
        state,
        state_path,
        payer,
        payees,
    })
}

fn chain(net: &Network) -> Chain<'_> {
    Chain {
        net,
        keys: Keys::User,
    }
}

pub(crate) fn facts(
    c: &Chain,
    payees: &[(Address, Option<store::Payee>)],
) -> Result<Vec<PayeeFacts>> {
    let mut cache: HashMap<Address, PayeeFacts> = HashMap::new();
    let mut out = Vec::with_capacity(payees.len());
    for (a, _) in payees {
        if let Some(f) = cache.get(a) {
            out.push(*f);
            continue;
        }
        let code = c.code(*a)?;
        let f = PayeeFacts {
            address: *a,
            has_code: !code.is_empty(),
            exists: !code.is_empty() || c.exists(*a)?,
        };
        cache.insert(*a, f);
        out.push(f);
    }
    Ok(out)
}

/// What is already on chain for this payer, verified (not just read from batch.json).
pub(crate) fn setup_state(
    c: &Chain,
    state: &State,
    payer: Address,
) -> Result<(SetupState, Option<Setup>)> {
    let executor = abi::executor_address();
    let executor_deployed = c.code(executor)? == abi::bytes(abi::BATCH_EXECUTOR_RUNTIME);
    let payer_code = c.code(payer)?;
    let delegated = executor_deployed && payer_code == abi::delegation_code(executor);
    let saved = state.setup(c.net.chain_id, payer).cloned();
    let mut batch_payer_deployed = false;
    if let Some(s) = &saved
        && s.kind == SetupKind::BatchPayer
    {
        verify_batch_payer(c, s, payer)?;
        batch_payer_deployed = true;
    }
    Ok((
        SetupState {
            batch_payer_deployed,
            executor_deployed,
            delegated,
        },
        saved,
    ))
}

fn verify_batch_payer(c: &Chain, s: &Setup, payer: Address) -> Result<()> {
    let code = c.code(s.contract)?;
    if code.is_empty() || keccak256(&code) != s.code_hash {
        bail!(
            "the BatchPayer recorded at {} no longer has the code it was deployed with; refusing to use it",
            s.contract
        );
    }
    let owner = c.call(s.contract, &abi::OWNER_SELECTOR)?;
    if owner.len() != 32 || Address::from_slice(&owner[12..]) != payer {
        bail!("the BatchPayer at {} is not owned by {payer}", s.contract);
    }
    Ok(())
}

pub(crate) fn profile(
    c: &Chain,
    state: &mut State,
    path: &Path,
    recalibrate: bool,
) -> Result<GasProfile> {
    let stale = state
        .profile(c.net.chain_id)
        .is_none_or(|p| p.age_days(store::now()) > PROFILE_MAX_AGE_DAYS);
    if recalibrate || stale {
        let p = calibrate::calibrate(c.net)?;
        state.set_profile(p);
        state.save(path)?;
    }
    let mut p = state
        .profile(c.net.chain_id)
        .cloned()
        .expect("profile was just saved");
    // Limits follow the chain today, not the day it was measured.
    p.block_gas_limit = c.block_gas_limit()?;
    Ok(p)
}

/// Cycles done per mandate. A paused mandate counts as fully done, so it is neither
/// planned nor paid until `batch resume`. Refuses a mandate that starts in the past and has
/// never run (I19, D43), so `plan`, `setup` and `run` all stop.
fn paid_counts(ctx: &Ctx) -> Result<Vec<u32>> {
    let today = mandate::today();
    ctx.file
        .mandates
        .iter()
        .map(|m| {
            ctx.state
                .check_first_start(ctx.net.chain_id, &ctx.payer.name, m, today)?;
            let paid = ctx.state.paid(ctx.net.chain_id, &ctx.payer.name, m)?;
            Ok(
                if ctx
                    .state
                    .is_paused(ctx.net.chain_id, &ctx.payer.name, &m.id)
                {
                    m.cycles
                } else {
                    paid
                },
            )
        })
        .collect()
}

fn paused_ids(ctx: &Ctx) -> Vec<&str> {
    ctx.file
        .mandates
        .iter()
        .filter(|m| {
            ctx.state
                .is_paused(ctx.net.chain_id, &ctx.payer.name, &m.id)
        })
        .map(|m| m.id.as_str())
        .collect()
}

fn find_mandate(ctx: &Ctx, id: &str) -> Result<super::mandate::Mandate> {
    ctx.file
        .mandates
        .iter()
        .find(|m| m.id == id)
        .cloned()
        .ok_or_else(|| anyhow!("no mandate {id:?} in this file"))
}

/// `batch pause <id>`: the mandate is left out of every plan and run until resumed.
pub fn pause_cmd(file: &Path, id: &str, network: &str, store_path: &Path) -> Result<()> {
    let mut ctx = open(file, network, store_path)?;
    let m = find_mandate(&ctx, id)?;
    let (chain_id, payer) = (ctx.net.chain_id, ctx.payer.name.clone());
    ctx.state.paid(chain_id, &payer, &m)?;
    ctx.state.set_paused(chain_id, &payer, &m, true);
    ctx.state.save(&ctx.state_path)?;
    println!(
        "Paused mandate {id:?} on {}. Nothing is paid for it until `batch resume`.",
        ctx.net.name
    );
    Ok(())
}

/// `batch resume <id>`: cycles that fell due while paused are skipped (never paid in a lump)
/// unless `pay_missed`; a cycle due today stays payable.
pub fn resume_cmd(
    file: &Path,
    id: &str,
    network: &str,
    store_path: &Path,
    pay_missed: bool,
) -> Result<()> {
    let mut ctx = open(file, network, store_path)?;
    let m = find_mandate(&ctx, id)?;
    let (chain_id, payer) = (ctx.net.chain_id, ctx.payer.name.clone());
    if !ctx.state.is_paused(chain_id, &payer, id) {
        bail!("mandate {id:?} isn't paused");
    }
    let paid = ctx.state.paid(chain_id, &payer, &m)?;
    let today = mandate::today();
    let mut skipped = Vec::new();
    if !pay_missed {
        for cycle in paid..m.cycles {
            if m.due(cycle) >= today {
                break;
            }
            ctx.state.mark_skipped(chain_id, &payer, &m, cycle)?;
            skipped.push(cycle + 1);
        }
    }
    ctx.state.set_paused(chain_id, &payer, &m, false);
    ctx.state.save(&ctx.state_path)?;
    if skipped.is_empty() {
        println!("Resumed mandate {id:?}. Nothing was skipped.");
    } else {
        println!(
            "Resumed mandate {id:?}. Skipped cycle(s) {skipped:?}, which fell due while it was paused; they will never be paid. Use --pay-missed to pay them instead."
        );
    }
    Ok(())
}

pub fn calibrate_cmd(network: &str, store_path: &Path) -> Result<()> {
    let net = cast::network(network)?;
    let _store = Store::open(store_path)?;
    let path = state::path_for(store_path);
    let mut st = State::load(&path)?;
    let p = calibrate::calibrate(&net)?;
    println!("{}", serde_json::to_string_pretty(&p)?);
    st.set_profile(p);
    st.save(&path)?;
    println!("Saved to {}.", path.display());
    Ok(())
}

/// `batch plan`: prints the decision. Sends nothing.
pub fn plan_cmd(file: &Path, network: &str, store_path: &Path, opt: &Options) -> Result<()> {
    let mut ctx = open(file, network, store_path)?;
    let net = ctx.net.clone();
    let c = chain(&net);
    c.check_chain()?;
    let prof = profile(&c, &mut ctx.state, &ctx.state_path, opt.recalibrate)?;
    let f = facts(&c, &ctx.payees)?;
    let (setup, _) = setup_state(&c, &ctx.state, ctx.payer.address)?;
    let paid = paid_counts(&ctx)?;
    let price = c.gas_price()?;
    let input = PlanInput {
        mandates: &ctx.file.mandates,
        payees: &f,
        paid: &paid,
        profile: &prof,
        setup,
        align_days: opt.align_days,
        block_share_pct: opt.block_share_pct,
    };
    let pl = plan::plan(&input);
    print!(
        "{}",
        explain::render_plan(&pl, &ctx.file.mandates, &prof, price)
    );
    let paused = paused_ids(&ctx);
    if !paused.is_empty() {
        println!(
            "Note: paused, so left out of this plan: {}.",
            paused.join(", ")
        );
    }
    if opt.align_days == 0 && pl.recommendation == Recommendation::DontBatch {
        for days in [3, 7] {
            let alt = plan::plan(&PlanInput {
                align_days: days,
                ..input
            });
            if let Recommendation::Batch { cheapest, .. } = alt.recommendation {
                let saved = alt.baseline_total - alt.mode(cheapest).total_gas;
                println!(
                    "What if: paying up to {days} day(s) early to group due dates (--align-days {days}) would let the {} save {saved} gas.",
                    cheapest.label()
                );
                break;
            }
        }
    }
    let other = !ctx.payer_code_is_ours(&c)?;
    if other {
        println!(
            "Note: {} {}. Delegating would replace it, so `batch setup` only offers the BatchPayer contract.",
            ctx.payer.address,
            describe_code(&c.code(ctx.payer.address)?)
        );
    }
    Ok(())
}

impl Ctx {
    /// True when the payer has no code, or only our delegation.
    fn payer_code_is_ours(&self, c: &Chain) -> Result<bool> {
        let code = c.code(self.payer.address)?;
        Ok(code.is_empty() || code == abi::delegation_code(abi::executor_address()))
    }
}

/// What other code the payer's account runs, in words. A 7702 delegation (for example to the
/// RecurringPayments hub's RecurringDelegate, from f020201) names its target.
pub(crate) fn describe_code(code: &[u8]) -> String {
    match code {
        [0xef, 0x01, 0x00, rest @ ..] if rest.len() == 20 => format!(
            "is already delegated (EIP-7702) to {}, perhaps a RecurringPayments hub's RecurringDelegate or another wallet app",
            Address::from_slice(rest)
        ),
        _ => "already has contract code".to_string(),
    }
}

pub(crate) fn max_fee(c: &Chain) -> Result<U256> {
    c.gas_price()?
        .checked_mul(U256::from(2u64))
        .ok_or_else(|| anyhow!("max fee does not fit in 256 bits"))
}

fn confirm(prompt: &str) -> Result<bool> {
    // Same terminal rule as the single-payment approval (stdin and stdout).
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("approval needs an interactive terminal (stdin and stdout); nothing was sent");
    }
    Ok(Confirm::new()
        .with_prompt(prompt)
        .default(false)
        .interact()?)
}

/// `batch setup`: shows both ways with costs and risks, lets the user choose, then deploys
/// the BatchPayer or signs the delegation after an approval screen.
pub fn setup_cmd(file: &Path, network: &str, store_path: &Path, opt: &Options) -> Result<()> {
    let mut ctx = open(file, network, store_path)?;
    let net = ctx.net.clone();
    let c = chain(&net);
    c.check_chain()?;
    let prof = profile(&c, &mut ctx.state, &ctx.state_path, opt.recalibrate)?;
    let f = facts(&c, &ctx.payees)?;
    let (setup, saved) = setup_state(&c, &ctx.state, ctx.payer.address)?;
    if let Some(s) = &saved {
        println!(
            "Batching is already set up for \"{}\" on {}: {} at {}.",
            ctx.payer.name,
            ctx.net.name,
            Mode::from(s.kind).label(),
            s.contract
        );
        println!("Run `policy-engine batch revoke` first to switch.");
        return Ok(());
    }
    let paid = paid_counts(&ctx)?;
    let price = c.gas_price()?;
    let pl = plan::plan(&PlanInput {
        mandates: &ctx.file.mandates,
        payees: &f,
        paid: &paid,
        profile: &prof,
        setup,
        align_days: opt.align_days,
        block_share_pct: opt.block_share_pct,
    });
    print!(
        "{}",
        explain::render_plan(&pl, &ctx.file.mandates, &prof, price)
    );
    println!();
    print!("{CONTRACT_EXPLAINED}");
    println!();
    print!("{DELEGATION_EXPLAINED}");
    println!();

    let ours = ctx.payer_code_is_ours(&c)?;
    let mut items = vec![format!(
        "BatchPayer contract (safer): about {} ETH over the schedule",
        gas_eth(pl.mode(Mode::BatchPayer).total_gas, price)
    )];
    if ours {
        items.push(format!(
            "EIP-7702 delegated wallet: about {} ETH over the schedule",
            gas_eth(pl.mode(Mode::Delegated).total_gas, price)
        ));
    } else {
        eprintln!(
            "{} {}, so delegating here would replace it. Only the contract is offered.",
            ctx.payer.address,
            describe_code(&c.code(ctx.payer.address)?)
        );
    }
    items.push("Cancel: don't batch".to_string());
    if pl.recommendation == Recommendation::DontBatch {
        eprintln!(
            "Warning: for this schedule, batching costs more than sending separately. Choose Cancel unless you plan to add mandates."
        );
    }
    let choice = Select::new()
        .with_prompt("How should your recurring payments be batched?")
        .items(&items)
        .default(items.len() - 1)
        .interact()?;
    let mode = match (choice, ours) {
        (0, _) => Mode::BatchPayer,
        (1, true) => Mode::Delegated,
        _ => {
            println!("Cancelled. Nothing was sent.");
            return Ok(());
        }
    };
    let mut s = SetupCtx {
        net: &ctx.net,
        payer: &ctx.payer,
        state: &mut ctx.state,
        state_path: &ctx.state_path,
    };
    match mode {
        Mode::BatchPayer => deploy_batch_payer(&mut s, &c).map(|_| ()),
        Mode::Delegated => delegate(&mut s, &c, &setup).map(|_| ()),
    }
}

/// What a setup step needs, without a mandates file, so f020203's one-off `pay` runs can
/// set up batching on first use with the same screens and checks.
pub(crate) struct SetupCtx<'a> {
    pub net: &'a Network,
    pub payer: &'a Payer,
    pub state: &'a mut State,
    pub state_path: &'a Path,
}

fn setup_screen(
    net: &Network,
    payer: &Payer,
    what: &str,
    gas: u64,
    fee: U256,
    balance: U256,
) -> String {
    let cost = U256::from(gas).saturating_mul(fee);
    let mut s = String::new();
    let _ = writeln!(
        s,
        "You are about to {what} on {} (testnet, chain {}).",
        net.name, net.chain_id
    );
    let _ = writeln!(s, "  Wallet  {}", payer.name);
    let _ = writeln!(s, "          {}", payer.address);
    let _ = writeln!(
        s,
        "  Gas, at most {} ETH ({gas} units at up to {} gwei). Balance {} ETH.",
        fmt_eth(cost),
        fmt_units(fee, 9),
        fmt_eth(balance)
    );
    let _ = writeln!(s, "  No payment is sent by this step.");
    s
}

/// True once deployed; false if the user cancelled.
pub(crate) fn deploy_batch_payer(ctx: &mut SetupCtx, c: &Chain) -> Result<bool> {
    let init = abi::bytes(abi::BATCH_PAYER_INIT);
    let gas = c
        .estimate_create(&init, ctx.payer.address)
        .context("estimating the BatchPayer deploy")?;
    let fee = max_fee(c)?;
    let balance = c.balance(ctx.payer.address)?;
    if balance < U256::from(gas).saturating_mul(fee) {
        bail!("insufficient funds to deploy the BatchPayer");
    }
    println!(
        "{}",
        setup_screen(
            ctx.net,
            ctx.payer,
            "deploy your BatchPayer contract",
            gas,
            fee,
            balance
        )
    );
    if !confirm("Deploy it? [y] deploy / [n] cancel")? {
        println!("Cancelled. Nothing was sent.");
        return Ok(false);
    }
    let sent = c.send(&Tx {
        to: None,
        data: &init,
        value: U256::ZERO,
        from: ctx.payer.address,
        account: &ctx.payer.account,
        gas_limit: gas,
        max_fee: fee,
        auth: None,
    })?;
    if !sent.receipt.success {
        bail!("the deploy {} reverted", sent.receipt.tx_hash);
    }
    let contract = sent.contract.ok_or_else(|| {
        anyhow!(
            "cast printed no contract address for {}",
            sent.receipt.tx_hash
        )
    })?;
    let setup = Setup {
        chain_id: ctx.net.chain_id,
        payer: ctx.payer.address,
        kind: SetupKind::BatchPayer,
        contract,
        code_hash: c.code_hash(contract)?,
        tx_hash: sent.receipt.tx_hash.clone(),
    };
    verify_batch_payer(c, &setup, ctx.payer.address)?;
    ctx.state.set_setup(setup);
    ctx.state.save(ctx.state_path)?;
    println!(
        "Deployed BatchPayer at {contract} (tx {}, gas used {}).",
        sent.receipt.tx_hash, sent.receipt.gas_used
    );
    Ok(true)
}

/// True once delegated; false if the user cancelled.
pub(crate) fn delegate(ctx: &mut SetupCtx, c: &Chain, setup: &SetupState) -> Result<bool> {
    let executor = abi::executor_address();
    let fee = max_fee(c)?;
    let balance = c.balance(ctx.payer.address)?;
    if !setup.executor_deployed {
        if !c.code(executor)?.is_empty() {
            bail!("{executor} has unexpected code; refusing to delegate to it");
        }
        let data = abi::executor_deploy_calldata();
        let gas = c.estimate(abi::CREATE2_DEPLOYER, &data, U256::ZERO, ctx.payer.address)?;
        println!(
            "{}",
            setup_screen(
                ctx.net,
                ctx.payer,
                &format!("deploy the shared BatchExecutor at {executor} (nobody has yet)"),
                gas,
                fee,
                balance
            )
        );
        if !confirm("Deploy it? [y] deploy / [n] cancel")? {
            println!("Cancelled. Nothing was sent.");
            return Ok(false);
        }
        let sent = c.send(&Tx {
            to: Some(abi::CREATE2_DEPLOYER),
            data: &data,
            value: U256::ZERO,
            from: ctx.payer.address,
            account: &ctx.payer.account,
            gas_limit: gas,
            max_fee: fee,
            auth: None,
        })?;
        if !sent.receipt.success {
            bail!("the executor deploy {} reverted", sent.receipt.tx_hash);
        }
    }
    if c.code(executor)? != abi::bytes(abi::BATCH_EXECUTOR_RUNTIME) {
        bail!("the code at {executor} is not the expected BatchExecutor; refusing to delegate");
    }
    // A delegation transaction: 21,000 + the authorization, with room for fork changes.
    let gas = 150_000;
    let mut screen = setup_screen(
        ctx.net,
        ctx.payer,
        &format!("delegate your wallet to the BatchExecutor at {executor} (EIP-7702)"),
        gas,
        fee,
        c.balance(ctx.payer.address)?,
    );
    screen.push_str(
        "  !!! After this, your wallet runs the BatchExecutor's code. Undo it with `policy-engine batch revoke`. !!!\n",
    );
    println!("{screen}");
    if !confirm("Delegate? [y] delegate / [n] cancel")? {
        println!("Cancelled. Nothing was sent.");
        return Ok(false);
    }
    let sent = c.send(&Tx {
        to: Some(ctx.payer.address),
        data: &[],
        value: U256::ZERO,
        from: ctx.payer.address,
        account: &ctx.payer.account,
        gas_limit: gas,
        max_fee: fee,
        auth: Some(executor),
    })?;
    if !sent.receipt.success || c.code(ctx.payer.address)? != abi::delegation_code(executor) {
        bail!(
            "the delegation {} did not take effect",
            sent.receipt.tx_hash
        );
    }
    ctx.state.set_setup(Setup {
        chain_id: ctx.net.chain_id,
        payer: ctx.payer.address,
        kind: SetupKind::Delegated,
        contract: executor,
        code_hash: keccak256(abi::bytes(abi::BATCH_EXECUTOR_RUNTIME)),
        tx_hash: sent.receipt.tx_hash.clone(),
    });
    ctx.state.save(ctx.state_path)?;
    println!(
        "Delegated {} to {executor} (tx {}).",
        ctx.payer.address, sent.receipt.tx_hash
    );
    Ok(true)
}

/// `batch revoke`: clears the EIP-7702 delegation (or forgets the BatchPayer, which needs no
/// transaction: it can't spend anything on its own).
pub fn revoke_cmd(file: &Path, network: &str, store_path: &Path) -> Result<()> {
    let mut ctx = open(file, network, store_path)?;
    let net = ctx.net.clone();
    let c = chain(&net);
    c.check_chain()?;
    let Some(s) = ctx
        .state
        .setup(ctx.net.chain_id, ctx.payer.address)
        .cloned()
    else {
        bail!(
            "no batching is set up for \"{}\" on {}",
            ctx.payer.name,
            ctx.net.name
        );
    };
    if s.kind == SetupKind::BatchPayer {
        ctx.state.setups.retain(|x| x != &s);
        ctx.state.save(&ctx.state_path)?;
        println!(
            "Stopped using the BatchPayer at {}. It holds no funds and only you could call it, so nothing needs to be sent.",
            s.contract
        );
        return Ok(());
    }
    let fee = max_fee(&c)?;
    let gas = 150_000;
    println!(
        "{}",
        setup_screen(
            &ctx.net,
            &ctx.payer,
            "remove your wallet's EIP-7702 delegation",
            gas,
            fee,
            c.balance(ctx.payer.address)?
        )
    );
    if !confirm("Remove it? [y] remove / [n] cancel")? {
        println!("Cancelled. Nothing was sent.");
        return Ok(());
    }
    let sent = c.send(&Tx {
        to: Some(ctx.payer.address),
        data: &[],
        value: U256::ZERO,
        from: ctx.payer.address,
        account: &ctx.payer.account,
        gas_limit: gas,
        max_fee: fee,
        auth: Some(Address::ZERO),
    })?;
    if !sent.receipt.success || !c.code(ctx.payer.address)?.is_empty() {
        bail!(
            "the revocation {} did not take effect",
            sent.receipt.tx_hash
        );
    }
    ctx.state.setups.retain(|x| x != &s);
    ctx.state.save(&ctx.state_path)?;
    println!(
        "Delegation removed (tx {}). Your wallet is an ordinary account again.",
        sent.receipt.tx_hash
    );
    Ok(())
}

/// One payment in today's run.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub mandate: usize,
    pub id: String,
    pub cycle: u32,
    pub cycles: u32,
    pub due: i64,
    pub tx: ResolvedTx,
    pub creates_account: bool,
    /// The mandate's per-payment cap from its `recurring` request, if any.
    pub cap_wei: Option<U256>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Send {
    Batch { target: Address, via: Mode },
    Plain,
}

/// One transaction of today's run.
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub send: Send,
    /// Indices into the items.
    pub items: Vec<usize>,
    pub gas_limit: u64,
    pub value: U256,
}

pub struct View<'a> {
    pub net: &'a Network,
    pub payer: &'a Payer,
    pub balance: U256,
    pub max_fee: U256,
    pub today: i64,
    pub items: &'a [Item],
    pub txs: &'a [Planned],
    /// Gas the same payments would use sent separately (from the profile).
    pub separate_gas: u64,
    /// Overdue cycles left unpaid on purpose (`--skip-missed`).
    pub skipped: &'a [Skipped],
}

/// An overdue cycle the user chose not to pay.
#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    pub mandate: usize,
    pub id: String,
    pub cycle: u32,
    pub cycles: u32,
    pub due: i64,
}

pub(crate) fn pct(part: U256, whole: U256) -> String {
    if whole.is_zero() {
        return "-".to_string();
    }
    let p = part.saturating_mul(U256::from(100u64));
    let (q, r) = p.div_rem(whole);
    let q = if r.is_zero() { q } else { q + U256::from(1u64) };
    format!("{q}%")
}

pub(crate) fn cap_line(tx: &ResolvedTx) -> String {
    let mut parts = Vec::new();
    if let Some(cap) = tx.tx_cap_wei {
        parts.push(format!("{} of per-tx cap", pct(tx.amount_wei, cap)));
    }
    if let Some(cap) = tx.weekly_cap_wei {
        parts.push(format!("{} of weekly cap", pct(tx.week_total_wei, cap)));
    }
    if !tx.payee_known {
        parts.push("one-off payee: no cap applies".to_string());
    } else if parts.is_empty() {
        parts.push("no caps set".to_string());
    }
    parts.join(", ")
}

/// The approval screen for a run. Pure; built only from resolved data and chain reads.
pub fn render_run(v: &View) -> String {
    let mut s = String::new();
    let value: U256 = v
        .items
        .iter()
        .fold(U256::ZERO, |a, i| a.saturating_add(i.tx.amount_wei));
    let gas: u64 = v.txs.iter().map(|t| t.gas_limit).sum();
    let gas_cost = U256::from(gas).saturating_mul(v.max_fee);
    let total = value.saturating_add(gas_cost);
    let _ = writeln!(
        s,
        "You are about to make {} payment(s) totalling {} ETH from \"{}\" on {} (testnet) in {} transaction(s).",
        v.items.len(),
        fmt_eth(value),
        v.payer.name,
        v.net.name,
        v.txs.len()
    );
    let _ = writeln!(s, "  From  {}", v.payer.name);
    let _ = writeln!(s, "        {}", v.payer.address);
    for (n, t) in v.txs.iter().enumerate() {
        let _ = writeln!(s);
        match &t.send {
            Send::Batch { target, via } => {
                let _ = writeln!(
                    s,
                    "  Transaction {}: one batch of {} payment(s) through the {} at",
                    n + 1,
                    t.items.len(),
                    via.label()
                );
                let _ = writeln!(s, "        {target}");
            }
            Send::Plain => {
                let _ = writeln!(s, "  Transaction {}: a separate transfer", n + 1);
            }
        }
        for &i in &t.items {
            let it = &v.items[i];
            let when = match it.due.cmp(&v.today) {
                std::cmp::Ordering::Less => format!(
                    "due {} (OVERDUE {} day(s))",
                    fmt_day(it.due),
                    v.today - it.due
                ),
                std::cmp::Ordering::Equal => format!("due {} (today)", fmt_day(it.due)),
                std::cmp::Ordering::Greater => format!(
                    "due {} (EARLY by {} day(s))",
                    fmt_day(it.due),
                    it.due - v.today
                ),
            };
            let _ = writeln!(
                s,
                "    {} ETH to {}  [{} cycle {}/{}, {when}]",
                fmt_eth(it.tx.amount_wei),
                it.tx.payee_name.as_deref().unwrap_or("one-off payee"),
                it.id,
                it.cycle + 1,
                it.cycles
            );
            let _ = writeln!(s, "        {}", it.tx.payee_address);
            let _ = writeln!(s, "        {}", cap_line(&it.tx));
            if let Some(cap) = it.cap_wei {
                let _ = writeln!(
                    s,
                    "        plan cap: at most {} ETH per payment",
                    fmt_eth(cap)
                );
            }
            if !it.tx.cap_breaches.is_empty() {
                let _ = writeln!(s, "        !!! cap overridden with policy password !!!");
            }
            if it.creates_account {
                let _ = writeln!(
                    s,
                    "        this payee's account doesn't exist yet: this payment creates it"
                );
            }
        }
        let _ = writeln!(
            s,
            "    Gas, at most {} ETH ({} units at up to {} gwei)",
            fmt_eth(U256::from(t.gas_limit).saturating_mul(v.max_fee)),
            t.gas_limit,
            fmt_units(v.max_fee, 9)
        );
    }
    if !v.skipped.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(
            s,
            "  Skipped on purpose (--skip-missed): never paid, not even later"
        );
        for k in v.skipped {
            let _ = writeln!(
                s,
                "    {} cycle {}/{}, due {}",
                k.id,
                k.cycle + 1,
                k.cycles,
                fmt_day(k.due)
            );
        }
    }
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "  {} ETH  ─── {} ETH + gas ───▶  ≥ {} ETH",
        fmt_eth(v.balance),
        fmt_eth(value),
        fmt_eth(v.balance.saturating_sub(total))
    );
    let _ = writeln!(
        s,
        "  Total, at most {} ETH (payments + gas)",
        fmt_eth(total)
    );
    if v.txs.iter().any(|t| matches!(t.send, Send::Batch { .. })) {
        let _ = writeln!(
            s,
            "  Batching: these limits add up to {gas} gas; sent one by one they'd use about {} gas.",
            v.separate_gas
        );
        let _ = writeln!(
            s,
            "  A batch is all or nothing: if any payee in it can't be paid, none of it is sent."
        );
    }
    let _ = writeln!(
        s,
        "  {} testnet (chain {}): no real value",
        if v.net.name == "sepolia" {
            "Sepolia"
        } else {
            "Local anvil"
        },
        v.net.chain_id
    );
    s
}

/// `batch run`: pays every cycle due today (and overdue ones), batched as planned.
pub fn run_cmd(file: &Path, network: &str, store_path: &Path, opt: &Options) -> Result<()> {
    let mut ctx = open(file, network, store_path)?;
    let net = ctx.net.clone();
    let c = chain(&net);
    c.check_chain()?;
    let today = mandate::today();
    let (setup, saved) = setup_state(&c, &ctx.state, ctx.payer.address)?;
    let mode = saved.as_ref().map(|s| Mode::from(s.kind));
    if mode == Some(Mode::Delegated) && !setup.delegated {
        bail!(
            "batch.json says this wallet is delegated, but it isn't on chain. Run `policy-engine batch revoke`, then `batch setup`."
        );
    }

    // Due payments: every unpaid cycle due today or earlier, plus cycles up to
    // `align_days` early when asked. Cycles of a mandate always go in order.
    let paid = paid_counts(&ctx)?;
    let f = facts(&c, &ctx.payees)?;
    let mut due: Vec<(usize, u32, i64)> = Vec::new();
    for (i, m) in ctx.file.mandates.iter().enumerate() {
        for cycle in paid[i]..m.cycles {
            let d = m.due(cycle);
            if d > today + i64::from(opt.align_days) {
                break;
            }
            due.push((i, cycle, d));
        }
    }
    let paused = paused_ids(&ctx);
    if !paused.is_empty() {
        println!("Paused, not paid: {}.", paused.join(", "));
    }
    // --skip-missed: of each mandate's cycles due today or earlier, only the latest is paid.
    let mut skipped: Vec<Skipped> = Vec::new();
    if opt.skip_missed {
        for (i, m) in ctx.file.mandates.iter().enumerate() {
            let overdue: Vec<u32> = due
                .iter()
                .filter(|&&(j, _, d)| j == i && d <= today)
                .map(|&(_, c, _)| c)
                .collect();
            if let Some((_, earlier)) = overdue.split_last() {
                for &cycle in earlier {
                    skipped.push(Skipped {
                        mandate: i,
                        id: m.id.clone(),
                        cycle,
                        cycles: m.cycles,
                        due: m.due(cycle),
                    });
                }
            }
        }
        due.retain(|&(i, c, _)| !skipped.iter().any(|s| s.mandate == i && s.cycle == c));
    }
    if due.is_empty() {
        println!("Nothing is due today ({}).", fmt_day(today));
        return Ok(());
    }
    due.sort_by_key(|&(i, cycle, d)| (d, i, cycle));

    // Resolve and check caps, counting earlier payments in this run toward the weekly cap.
    let now = store::now();
    let mut extra: HashMap<Address, U256> = HashMap::new();
    let mut created: std::collections::HashSet<Address> = Default::default();
    let mut items = Vec::with_capacity(due.len());
    for &(i, cycle, d) in &due {
        let m = &ctx.file.mandates[i];
        let (addr, saved_payee) = &ctx.payees[i];
        let mut tx = resolve::build(
            &ctx.payer,
            *addr,
            saved_payee.as_ref(),
            m.amount_wei,
            &ctx.store.data,
            ctx.net.chain_id,
            now,
        );
        let before = extra.entry(*addr).or_insert(U256::ZERO);
        tx.week_total_wei = tx.week_total_wei.saturating_add(*before);
        *before = before.saturating_add(m.amount_wei);
        let creates_account = !f[i].exists && created.insert(*addr);
        // The parser already refuses an amount over its cap; checked again here because this
        // is the last step before signing (D31).
        if let Some(cap) = m.cap_wei
            && m.amount_wei > cap
        {
            bail!(
                "mandate {:?}: {} ETH is above its per-payment cap of {} ETH; nothing was sent",
                m.id,
                fmt_eth(m.amount_wei),
                fmt_eth(cap)
            );
        }
        items.push(Item {
            mandate: i,
            id: m.id.clone(),
            cycle,
            cycles: m.cycles,
            due: d,
            tx,
            creates_account,
            cap_wei: m.cap_wei,
        });
    }
    let mut breaches = Vec::new();
    for it in &items {
        if !policy::allows(&it.tx, false)? {
            let b = caps::breaches(&it.tx);
            if b.is_empty() {
                bail!("policy denied the payment for mandate {:?}", it.id);
            }
            breaches.push((it.id.clone(), b));
        }
    }
    if !breaches.is_empty() {
        for (id, b) in &breaches {
            eprintln!("Mandate {id:?}:");
            let it = items
                .iter()
                .find(|x| &x.id == id)
                .expect("breach has an item");
            prompt::over_cap_warning(&it.tx, b);
        }
        if !password::authorize_override(&ctx.store)? {
            println!("Cancelled. Nothing was sent.");
            return Ok(());
        }
        for it in &mut items {
            if !policy::allows(&it.tx, true)? {
                bail!("policy denied mandate {:?} even with the password", it.id);
            }
            it.tx.cap_breaches = caps::breaches(&it.tx);
        }
    }

    // Split into batches and separate transfers with the same logic `batch plan` uses.
    let prof = profile(&c, &mut ctx.state, &ctx.state_path, opt.recalibrate)?;
    let pays: Vec<Payment> = items
        .iter()
        .map(|it| Payment {
            mandate: it.mandate,
            cycle: it.cycle,
            due: it.due,
            creates_account: it.creates_account,
        })
        .collect();
    let paid_now = paid_counts(&ctx)?;
    let input = PlanInput {
        mandates: &ctx.file.mandates,
        payees: &f,
        paid: &paid_now,
        profile: &prof,
        setup,
        align_days: opt.align_days,
        block_share_pct: opt.block_share_pct,
    };
    let day = match mode {
        Some(m) => plan::day_plan(&input, &pays, m),
        None => plan::SlotPlan {
            batches: vec![],
            plain: (0..items.len()).collect(),
            gas: 0,
            gas_if_plain: 0,
        },
    };
    let separate_gas: u64 = pays.iter().map(|p| prof.plain(p.creates_account)).sum();

    let fee = max_fee(&c)?;
    let target = match (mode, &saved) {
        (Some(Mode::BatchPayer), Some(s)) => Some(s.contract),
        (Some(Mode::Delegated), _) => Some(ctx.payer.address),
        _ => None,
    };
    let mut txs: Vec<Planned> = Vec::new();
    let mut plain = day.plain.clone();
    for b in &day.batches {
        let mut b = b.clone();
        b.sort_by_key(|&i| (items[i].due, items[i].mandate, items[i].cycle));
        let list: Vec<(Address, U256)> = b
            .iter()
            .map(|&i| (items[i].tx.payee_address, items[i].tx.amount_wei))
            .collect();
        let value = list
            .iter()
            .fold(U256::ZERO, |a, (_, v)| a.saturating_add(*v));
        let to = target.expect("batches only exist with a setup");
        let est = c
            .estimate(to, &abi::pay_calldata(&list), value, ctx.payer.address)
            .context("estimating the batch")?;
        let alone: u64 = b
            .iter()
            .map(|&i| prof.plain(items[i].creates_account))
            .sum();
        // The live estimate overrides the model: a batch that wouldn't save gas, or that
        // breaks the per-transaction cap (e.g. after a fork changed prices), goes separately.
        if est >= alone || (!prof.state_gas_metered && est > TX_GAS_CAP) {
            eprintln!(
                "Note: a batch of {} would use {est} gas against about {alone} sent separately; sending them separately. Run `batch plan --recalibrate`.",
                b.len()
            );
            plain.extend(b);
            continue;
        }
        txs.push(Planned {
            send: Send::Batch {
                target: to,
                via: mode.expect("batch implies a mode"),
            },
            items: b,
            gas_limit: est,
            value,
        });
    }
    // Separate transfers that create an account go first, so every mandate's cycles
    // are paid in order (see the execution note below); the rest go last.
    plain.sort_by_key(|&i| {
        (
            !items[i].creates_account,
            items[i].due,
            items[i].mandate,
            items[i].cycle,
        )
    });
    let mut first = Vec::new();
    let mut last = Vec::new();
    let mut plain_pre = HashMap::new();
    for &i in &plain {
        let pre = cast::preflight(&items[i].tx, &ctx.net)?;
        let t = Planned {
            send: Send::Plain,
            items: vec![i],
            gas_limit: pre.gas_units,
            value: items[i].tx.amount_wei,
        };
        plain_pre.insert(i, pre);
        if items[i].creates_account {
            first.push(t);
        } else {
            last.push(t);
        }
    }
    let mut ordered = first;
    ordered.extend(txs);
    ordered.extend(last);
    let txs = ordered;

    let balance = c.balance(ctx.payer.address)?;
    let needed = txs.iter().fold(U256::ZERO, |a, t| {
        a.saturating_add(t.value)
            .saturating_add(U256::from(t.gas_limit).saturating_mul(fee))
    });
    if balance < needed {
        bail!(
            "insufficient funds: \"{}\" has {} ETH, but today's payments plus gas need up to {} ETH",
            ctx.payer.name,
            fmt_eth(balance),
            fmt_eth(needed)
        );
    }

    println!(
        "{}",
        render_run(&View {
            net: &ctx.net,
            payer: &ctx.payer,
            balance,
            max_fee: fee,
            today,
            items: &items,
            txs: &txs,
            separate_gas,
            skipped: &skipped,
        })
    );
    if !approval_confirm(&txs)? {
        println!("Cancelled. Nothing was sent.");
        return Ok(());
    }
    // Skips are the user's decision, approved on the screen. They are recorded before any
    // send and come before every paid cycle of the same mandate, so the order rule holds.
    for sk in &skipped {
        let m = &ctx.file.mandates[sk.mandate];
        ctx.state
            .mark_skipped(ctx.net.chain_id, &ctx.payer.name, m, sk.cycle)?;
    }
    if !skipped.is_empty() {
        ctx.state.save(&ctx.state_path)?;
    }

    // Execution: stops at the first failure, so a later cycle is never paid before an
    // earlier one of the same mandate.
    for (n, t) in txs.iter().enumerate() {
        let mut entries = Vec::new();
        for &i in &t.items {
            entries.push(ctx.store.reserve(&items[i].tx, ctx.net.chain_id)?);
        }
        let result = match &t.send {
            Send::Batch { target, .. } => {
                let list: Vec<(Address, U256)> = t
                    .items
                    .iter()
                    .map(|&i| (items[i].tx.payee_address, items[i].tx.amount_wei))
                    .collect();
                c.send(&Tx {
                    to: Some(*target),
                    data: &abi::pay_calldata(&list),
                    value: t.value,
                    from: ctx.payer.address,
                    account: &ctx.payer.account,
                    gas_limit: t.gas_limit,
                    max_fee: fee,
                    auth: None,
                })
                .map(|s| s.receipt)
            }
            Send::Plain => {
                let i = t.items[0];
                cast::send(&items[i].tx, &plain_pre[&i], &ctx.net)
            }
        };
        record(&mut ctx, &items, t, &entries, &result)?;
        match result {
            Ok(r) if r.success => println!(
                "Sent transaction {} of {}: {} (block {}, gas used {}).",
                n + 1,
                txs.len(),
                r.tx_hash,
                r.block,
                r.gas_used
            ),
            Ok(r) => bail!(
                "transaction {} of {} ({}) was mined but reverted; nothing in it was paid and nothing after it was sent",
                n + 1,
                txs.len(),
                r.tx_hash
            ),
            Err(e) => {
                return Err(e.context(format!(
                    "transaction {} of {} failed; its payments are marked pending (see `batch clear-pending`) and nothing after it was sent",
                    n + 1,
                    txs.len()
                )));
            }
        }
    }
    Ok(())
}

fn approval_confirm(txs: &[Planned]) -> Result<bool> {
    if txs.len() == 1 && txs[0].send == Send::Plain {
        return approval::confirm(1);
    }
    confirm(&format!(
        "Send these {} transaction(s)? [y] send / [n] cancel",
        txs.len()
    ))
}

fn record(
    ctx: &mut Ctx,
    items: &[Item],
    t: &Planned,
    entries: &[u64],
    result: &Result<Receipt>,
) -> Result<()> {
    let mut order: Vec<usize> = t.items.clone();
    order.sort_by_key(|&i| (items[i].mandate, items[i].cycle));
    match result {
        Ok(r) => {
            for e in entries {
                ctx.store.settle(*e, r)?;
            }
            if r.success {
                for &i in &order {
                    let m = &ctx.file.mandates[items[i].mandate];
                    ctx.state
                        .mark_paid(ctx.net.chain_id, &ctx.payer.name, m, items[i].cycle)?;
                }
            }
        }
        Err(_) => {
            // Outcome unknown: ledger entries stay pending (they keep counting toward the
            // weekly cap), and these cycles are blocked until checked.
            for &i in &order {
                let m = &ctx.file.mandates[items[i].mandate];
                ctx.state
                    .mark_pending(ctx.net.chain_id, &ctx.payer.name, m, items[i].cycle, None);
            }
        }
    }
    ctx.state.save(&ctx.state_path)
}

/// `batch clear-pending <id>`: resolves cycles whose outcome is unknown. With a transaction
/// hash the chain decides; without one the user must say, behind the policy password if one
/// is set, because marking a sent payment unpaid would pay it twice.
pub fn clear_pending_cmd(
    file: &Path,
    id: &str,
    network: &str,
    store_path: &Path,
    tx_hash: Option<&str>,
) -> Result<()> {
    let mut ctx = open(file, network, store_path)?;
    let net = ctx.net.clone();
    let c = chain(&net);
    c.check_chain()?;
    if !ctx.file.mandates.iter().any(|m| m.id == id) {
        bail!("no mandate {id:?} in this file");
    }
    let pending = ctx.state.pending(ctx.net.chain_id, &ctx.payer.name, id);
    if pending.is_empty() {
        println!("Mandate {id:?} has nothing pending.");
        return Ok(());
    }
    for p in pending {
        let hash = tx_hash.map(str::to_string).or(p.tx_hash.clone());
        let found = match &hash {
            Some(h) => c.receipt(h)?,
            None => None,
        };
        match found {
            Some(r) => {
                ctx.state.settle_pending(
                    ctx.net.chain_id,
                    &ctx.payer.name,
                    id,
                    p.cycle,
                    r.success,
                )?;
                println!(
                    "Cycle {} of {id:?}: {} in {} ({}).",
                    p.cycle + 1,
                    if r.success {
                        "paid"
                    } else {
                        "reverted, not paid"
                    },
                    r.tx_hash,
                    r.block
                );
            }
            None => {
                eprintln!(
                    "Cycle {} of {id:?}: no receipt found{}. Check the wallet's history on a block explorer first.",
                    p.cycle + 1,
                    hash.map_or(String::new(), |h| format!(" for {h}"))
                );
                let choice = Select::new()
                    .with_prompt(format!("Was cycle {} of {id:?} paid?", p.cycle + 1))
                    .items([
                        "Leave it pending",
                        "It was paid",
                        "It was NOT paid (allow paying it again)",
                    ])
                    .default(0)
                    .interact()?;
                match choice {
                    1 => ctx.state.settle_pending(
                        ctx.net.chain_id,
                        &ctx.payer.name,
                        id,
                        p.cycle,
                        true,
                    )?,
                    2 => {
                        if ctx.store.data.password_hash.is_some() {
                            password::check(&ctx.store)?;
                        }
                        ctx.state.settle_pending(
                            ctx.net.chain_id,
                            &ctx.payer.name,
                            id,
                            p.cycle,
                            false,
                        )?
                    }
                    _ => continue,
                }
            }
        }
        ctx.state.save(&ctx.state_path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tx(name: Option<&str>, amount: u64, cap: Option<u64>) -> ResolvedTx {
        ResolvedTx {
            payer_name: "savings".into(),
            payer_address: Address::with_last_byte(0xaa),
            keystore_account: "savings".into(),
            payee_name: name.map(str::to_string),
            payee_address: Address::with_last_byte(0xbb),
            payee_known: name.is_some(),
            amount_wei: U256::from(amount),
            tx_cap_wei: cap.map(U256::from),
            weekly_cap_wei: None,
            week_total_wei: U256::from(amount),
            token: None,
            cap_breaches: vec![],
            wallet_tx_cap_wei: None,
            wallet_weekly_cap_wei: None,
            wallet_week_total_wei: U256::ZERO,
        }
    }

    #[test]
    fn run_screen_lists_every_payment_in_full() {
        let net = Network {
            name: "sepolia",
            chain_id: 11_155_111,
            rpc_url: String::new(),
        };
        let payer = Payer {
            name: "savings".into(),
            address: Address::with_last_byte(0xaa),
            account: "savings".into(),
            tx_cap_wei: None,
            weekly_cap_wei: None,
        };
        let eth = 1_000_000_000_000_000_000u64;
        let items = vec![
            Item {
                mandate: 0,
                id: "rent".into(),
                cycle: 2,
                cycles: 12,
                due: 100,
                tx: tx(Some("alice"), eth / 10, Some(eth / 5)),
                creates_account: false,
                cap_wei: Some(U256::from(eth / 4)),
            },
            Item {
                mandate: 1,
                id: "gym".into(),
                cycle: 0,
                cycles: 3,
                due: 101,
                tx: tx(None, eth / 100, None),
                creates_account: true,
                cap_wei: None,
            },
        ];
        let txs = vec![Planned {
            send: Send::Batch {
                target: Address::with_last_byte(0xcc),
                via: Mode::BatchPayer,
            },
            items: vec![0, 1],
            gas_limit: 50_000,
            value: U256::from(eth / 10 + eth / 100),
        }];
        let screen = render_run(&View {
            net: &net,
            payer: &payer,
            balance: U256::from(eth),
            max_fee: U256::from(2_000_000_000u64),
            today: 101,
            items: &items,
            txs: &txs,
            separate_gas: 63_000,
            skipped: &[Skipped {
                mandate: 0,
                id: "rent".into(),
                cycle: 1,
                cycles: 12,
                due: 70,
            }],
        });
        for must in [
            "2 payment(s) totalling 0.11 ETH",
            "in 1 transaction(s)",
            &Address::with_last_byte(0xaa).to_string(),
            &Address::with_last_byte(0xbb).to_string(),
            &Address::with_last_byte(0xcc).to_string(),
            "rent cycle 3/12, due 1970-04-11 (OVERDUE 1 day(s))",
            "gym cycle 1/3, due 1970-04-12 (today)",
            "50% of per-tx cap",
            "one-off payee: no cap applies",
            "this payment creates it",
            "all or nothing",
            "about 63000 gas",
            "Sepolia testnet (chain 11155111)",
            "Skipped on purpose (--skip-missed)",
            "plan cap: at most 0.25 ETH per payment",
            "rent cycle 2/12, due 1970-03-12",
        ] {
            assert!(screen.contains(must), "missing {must:?} in\n{screen}");
        }
        assert_eq!(cap_line(&tx(Some("bob"), 1, None)), "no caps set");
        let other = abi::delegation_code(Address::with_last_byte(7));
        assert!(describe_code(&other).contains(&Address::with_last_byte(7).to_string()));
        assert_eq!(describe_code(&[0x60, 0x80]), "already has contract code");
        assert_eq!(pct(U256::from(1u64), U256::from(3u64)), "34%");
    }
}
