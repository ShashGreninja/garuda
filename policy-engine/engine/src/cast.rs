//! f010202. Everything that talks to the chain, via the `cast` binary (no shell).

use std::process::{Command, ExitStatus, Output, Stdio};

use alloy_primitives::{Address, U256, keccak256};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::input::fmt_eth;
use crate::types::{Network, Preflight, Receipt, ResolvedTx};

use std::ops::RangeInclusive;

const SEPOLIA_CHAIN_ID: u64 = 11_155_111;
const HOODI_CHAIN_ID: u64 = 560_048;
const ANVIL_CHAIN_ID: u64 = 31_337;
/// Ephemery's chain ID is this plus the iteration, new at each ~28-day reset: iteration 165
/// was 39438165 (ephemery.dev `latestInfo.php`, 2026-11-13), 166 is 39438166
/// (ephemery-testnet/ephemery-genesis `values.env`). D92.
const EPHEMERY_BASE: u64 = 39_438_000;
const SEPOLIA_RPC: &str = "https://ethereum-sepolia-rpc.publicnode.com";
const ANVIL_RPC: &str = "http://127.0.0.1:8545";
/// Longest provider URL accepted (`POLICY_RPC_URL`, `rpc_add`).
const MAX_URL: usize = 512;

/// A pinned test network (D92): the chain IDs a provider may report for it, and its built-in
/// providers. Nothing else is reachable, so no provider can move the wallet to mainnet.
pub struct Pin {
    pub name: &'static str,
    /// One ID, or Ephemery's: from the iteration current when pinned to 999.
    pub chain_ids: RangeInclusive<u64>,
    /// `(name, url)`, the first being the default. They can't be removed.
    pub presets: &'static [(&'static str, &'static str)],
}

pub static PINS: [Pin; 4] = [
    Pin {
        name: "sepolia",
        chain_ids: SEPOLIA_CHAIN_ID..=SEPOLIA_CHAIN_ID,
        presets: &[("publicnode", SEPOLIA_RPC)],
    },
    Pin {
        name: "ephemery",
        chain_ids: EPHEMERY_BASE + 165..=EPHEMERY_BASE + 999,
        presets: &[
            ("ephemery-dev", "https://rpc.ephemery.dev"),
            ("bordel", "https://otter.bordel.wtf/erigon"),
        ],
    },
    Pin {
        name: "hoodi",
        chain_ids: HOODI_CHAIN_ID..=HOODI_CHAIN_ID,
        presets: &[("publicnode", "https://ethereum-hoodi-rpc.publicnode.com")],
    },
    Pin {
        name: "anvil",
        chain_ids: ANVIL_CHAIN_ID..=ANVIL_CHAIN_ID,
        presets: &[("local", ANVIL_RPC)],
    },
];

/// The pinned network called `name` (any case). Anything else is an error.
pub fn pin(name: &str) -> Result<&'static Pin> {
    let name = name.trim().to_ascii_lowercase();
    PINS.iter().find(|p| p.name == name).ok_or_else(|| {
        anyhow!(
            "unknown network {name:?}: only sepolia, ephemery, hoodi and anvil are pinned, so mainnet is never reachable"
        )
    })
}

/// The pinned network a chain ID belongs to.
pub fn pin_of(chain_id: u64) -> Option<&'static Pin> {
    PINS.iter().find(|p| p.chain_ids.contains(&chain_id))
}

/// A pinned network through its default provider (`sepolia`: POLICY_RPC_URL when set).
pub fn network(name: &str) -> Result<Network> {
    let pin = pin(name)?;
    let url = match pin.name {
        "sepolia" => rpc_override()?,
        _ => None,
    };
    connect(pin, url.unwrap_or_else(|| pin.presets[0].1.to_string()))
}

/// `pin` through `url`. A fixed chain ID comes from the pin and is checked before every send;
/// Ephemery's is read from the provider now and must be in the pinned range.
pub fn connect(pin: &'static Pin, url: String) -> Result<Network> {
    let chain_id = if pin.chain_ids.start() == pin.chain_ids.end() {
        *pin.chain_ids.start()
    } else {
        check(pin, &url)?
    };
    Ok(Network {
        name: pin.name,
        chain_id,
        rpc_url: url,
    })
}

/// Asks `url` for its chain ID (`eth_chainId`) and refuses one that isn't `pin`'s.
pub fn check(pin: &Pin, url: &str) -> Result<u64> {
    let probe = Network {
        name: pin.name,
        chain_id: 0,
        rpc_url: url.to_string(),
    };
    let id = u64_out(
        &cast(&probe, &["chain-id"]).context("checking the RPC's chain id")?,
        "chain-id",
    )?;
    if !pin.chain_ids.contains(&id) {
        bail!(
            "{} reports chain id {id}, which isn't {} ({}..={})",
            redact(url),
            pin.name,
            pin.chain_ids.start(),
            pin.chain_ids.end()
        );
    }
    Ok(id)
}

/// An RPC URL as given: http(s), at most 512 bytes, no spaces or control characters. The
/// error never repeats the URL: it may hold an API key.
pub fn rpc_url(raw: &str) -> Result<String> {
    let url = raw.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("an RPC URL must start with http:// or https://");
    }
    if url.len() > MAX_URL || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("an RPC URL is at most {MAX_URL} bytes, with no spaces or control characters");
    }
    Ok(url.to_string())
}

/// A keyed provider is fine for a demo, but nothing else belongs in this variable.
fn rpc_override() -> Result<Option<String>> {
    match std::env::var("POLICY_RPC_URL") {
        Ok(raw) if !raw.trim().is_empty() => rpc_url(&raw).map(Some).context("POLICY_RPC_URL"),
        Ok(_) => Ok(None),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(e) => Err(e).context("POLICY_RPC_URL"),
    }
}

/// Most gas a plain ETH payment may use. An EOA takes 21,000 and a wallet contract's
/// `receive` a few thousand more; a payee whose code burns more is refused, because caps
/// limit the value sent but not the gas the payer pays on top.
pub const MAX_PAYMENT_GAS: u64 = 100_000;
/// Most gas a payment to an address with no code may use. A network that prices new state
/// higher charges for creating the account on its first ETH: Ephemery (2026-11) estimates
/// 207,391 gas for paying an empty address and 21,000 for one that holds ETH. No code runs, so
/// the cost is the protocol's, fixed and shown on the card; the ceiling still bounds it.
pub const MAX_NEW_ACCOUNT_GAS: u64 = 300_000;

/// Refuses a payment whose gas suggests the payee's code runs on receipt. `has_code` is read
/// only when the estimate is over [`MAX_PAYMENT_GAS`]: an address with no code (an EOA, not
/// delegated with EIP-7702) may then cost up to [`MAX_NEW_ACCOUNT_GAS`].
pub fn check_payment_gas(
    gas_units: u64,
    payee: alloy_primitives::Address,
    has_code: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    if gas_units <= MAX_PAYMENT_GAS {
        return Ok(());
    }
    if has_code().context("reading the payee's code")? {
        bail!(
            "refusing: paying {payee} would use {gas_units} gas, over the {MAX_PAYMENT_GAS} allowed for one ETH payment (the payee's code runs on receipt)"
        );
    }
    if gas_units > MAX_NEW_ACCOUNT_GAS {
        bail!(
            "refusing: paying {payee} would use {gas_units} gas, over the {MAX_NEW_ACCOUNT_GAS} allowed for a payment to a new account"
        );
    }
    Ok(())
}

/// Whether `who` has code on `net` (a contract, or an EOA delegated with EIP-7702).
fn has_code(net: &Network, who: alloy_primitives::Address) -> Result<bool> {
    let chain = crate::batch::chain::Chain {
        net,
        keys: crate::batch::chain::Keys::User,
    };
    Ok(!chain.code(who)?.is_empty())
}

/// Chain-id check, balance, gas estimate and max fee. Errors if funds can't cover amount + gas.
///
/// `gas_price_wei` is the max fee per gas that `send` signs with: twice `eth_gasPrice`,
/// so the base fee can rise before the user approves. The node checks the balance against
/// `value + gas_limit * max_fee`, which is exactly what this checks.
pub fn preflight(tx: &ResolvedTx, net: &Network) -> Result<Preflight> {
    let chain = u64_out(
        &cast(net, &["chain-id"]).context("checking the RPC's chain id")?,
        "chain-id",
    )?;
    if chain != net.chain_id {
        bail!(
            "refusing to sign: {} reports chain id {chain}, but {} expects {}. Check --network or POLICY_RPC_URL.",
            redact(&net.rpc_url),
            net.name,
            net.chain_id
        );
    }

    let balance_wei = u256_out(
        &cast(net, &["balance", &tx.payer_address.to_string()])
            .with_context(|| format!("reading the balance of {}", tx.payer_address))?,
        "balance",
    )?;
    // Read the price and reject an unfunded account before `cast estimate` fails with its
    // own RPC error. A plain value transfer cannot cost less than 21,000 gas.
    let gas_price_wei = u256_out(&cast(net, &["gas-price"])?, "gas-price")?
        .checked_mul(U256::from(2u64))
        .ok_or_else(|| anyhow!("max fee does not fit in 256 bits"))?;
    let minimum_gas = U256::from(21_000u64)
        .checked_mul(gas_price_wei)
        .ok_or_else(|| anyhow!("minimum gas cost does not fit in 256 bits"))?;
    let minimum_needed = tx
        .amount_wei
        .checked_add(minimum_gas)
        .ok_or_else(|| anyhow!("payment plus gas does not fit in 256 bits"))?;
    if balance_wei < minimum_needed {
        bail!(
            "insufficient funds: \"{}\" has {} ETH, but the payment plus at least {} ETH of gas needs {} ETH",
            tx.payer_name,
            fmt_eth(balance_wei),
            fmt_eth(minimum_gas),
            fmt_eth(minimum_needed)
        );
    }

    let gas_units = u64_out(
        &cast(
            net,
            &[
                "estimate",
                &tx.payee_address.to_string(),
                "--value",
                &tx.amount_wei.to_string(),
                "--from",
                &tx.payer_address.to_string(),
            ],
        )
        .with_context(|| format!("estimating gas for a payment to {}", tx.payee_address))?,
        "estimate",
    )?;
    check_payment_gas(gas_units, tx.payee_address, || {
        has_code(net, tx.payee_address)
    })?;

    let gas_cost = U256::from(gas_units)
        .checked_mul(gas_price_wei)
        .ok_or_else(|| anyhow!("gas cost does not fit in 256 bits"))?;
    let needed = tx
        .amount_wei
        .checked_add(gas_cost)
        .ok_or_else(|| anyhow!("payment plus gas does not fit in 256 bits"))?;
    if balance_wei < needed {
        bail!(
            "insufficient funds: \"{}\" has {} ETH, but this needs {} ETH ({} ETH payment + {} ETH gas)",
            tx.payer_name,
            fmt_eth(balance_wei),
            fmt_eth(needed),
            fmt_eth(tx.amount_wei),
            fmt_eth(gas_cost)
        );
    }

    Ok(Preflight {
        balance_wei,
        gas_units,
        gas_price_wei,
    })
}

/// `preflight` for every payment, then the check a batch needs on top: the balance must
/// cover all payments plus all max gas fees together, not just each one alone.
pub fn preflight_all(txs: &[ResolvedTx], net: &Network) -> Result<Vec<Preflight>> {
    let pres = txs
        .iter()
        .map(|tx| preflight(tx, net))
        .collect::<Result<Vec<_>>>()?;
    let needed = txs
        .iter()
        .zip(&pres)
        .try_fold(U256::ZERO, |sum, (tx, pre)| {
            U256::from(pre.gas_units)
                .checked_mul(pre.gas_price_wei)?
                .checked_add(tx.amount_wei)?
                .checked_add(sum)
        })
        .ok_or_else(|| anyhow!("payments plus gas do not fit in 256 bits"))?;
    let balance = pres.iter().map(|p| p.balance_wei).min().unwrap_or_default();
    if balance < needed {
        bail!(
            "insufficient funds: \"{}\" has {} ETH, but these {} payments plus gas need {} ETH",
            txs[0].payer_name,
            fmt_eth(balance),
            txs.len(),
            fmt_eth(needed)
        );
    }
    Ok(pres)
}

/// `cast send` with --account (never --private-key), signed with preflight's gas limit and
/// max fee so the node's balance check matches the one preflight did; parses the receipt.
pub fn send(tx: &ResolvedTx, pre: &Preflight, net: &Network) -> Result<Receipt> {
    // Addresses are checksummed Display strings and the value is integer wei, so cast
    // never gets a name to resolve or a float to round.
    let to = tx.payee_address.to_string();
    let from = tx.payer_address.to_string();
    let value = tx.amount_wei.to_string();
    let chain = net.chain_id.to_string();
    let gas_limit = pre.gas_units.to_string();
    let max_fee = pre.gas_price_wei.to_string();

    let out = Command::new("cast")
        .arg("send")
        .arg(&to)
        .args(["--value", &value])
        .args(["--from", &from])
        .args(["--account", &tx.keystore_account])
        .args(["--chain", &chain])
        .args(["--gas-limit", &gas_limit])
        .args(["--gas-price", &max_fee])
        .arg("--json")
        // The URL may carry an API key: keep it out of argv (and so out of `ps`).
        .env("ETH_RPC_URL", &net.rpc_url)
        // cast reads the keystore password from /dev/tty (rpassword), not from stderr, so
        // stderr can be captured and scrubbed of a keyed RPC URL before the user sees it.
        .stdin(Stdio::inherit())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .output()
        .context("running `cast send` (is Foundry installed and on PATH?)")?;
    pass_stderr(&out, &net.rpc_url);

    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        // Never treat a failed cast as success. If it printed a receipt anyway, name the
        // hash so the user can look it up; the ledger entry stays pending either way.
        if let Ok(r) = parse_receipt(&stdout) {
            return Err(Unconfirmed {
                status: out.status,
                tx_hash: r.tx_hash,
            }
            .into());
        }
        return Err(cast_failed(&stdout, out.status, net));
    }
    parse_receipt(&stdout)
}

/// `cast send` exited non-zero after printing a receipt, so the transaction was broadcast
/// but its outcome is not trusted. `run` keeps the hash on the pending history row so
/// `reconcile` can check it (D67). `tx_hash` passed `parse_hash`.
#[derive(Debug)]
pub struct Unconfirmed {
    pub status: ExitStatus,
    pub tx_hash: String,
}

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`cast send` failed ({}) after printing a receipt for {}; check it on a block explorer",
            self.status, self.tx_hash
        )
    }
}

impl std::error::Error for Unconfirmed {}

fn cast(net: &Network, args: &[&str]) -> Result<Output> {
    let run = || {
        Command::new("cast")
            .args(args)
            // Every call names the RPC explicitly (cast would otherwise default to localhost),
            // through the env so a keyed URL stays out of argv.
            .env("ETH_RPC_URL", &net.rpc_url)
            .stdin(Stdio::null())
            .output()
            .context("running `cast` (is Foundry installed and on PATH?)")
    };
    let mut out = run()?;
    // E10: a public RPC drops a request now and then. A read is retried once when the node
    // couldn't be reached; `publish` is never repeated, because the first try may have landed.
    if !out.status.success()
        && args.first() != Some(&"publish")
        && transient(&String::from_utf8_lossy(&out.stderr))
    {
        std::thread::sleep(std::time::Duration::from_millis(400));
        out = run()?;
    }
    if !out.status.success() {
        return Err(read_failed(
            &out,
            args.first().copied().unwrap_or("cast"),
            net,
        ));
    }
    Ok(out)
}

/// Whether cast's error says the node couldn't be reached (a dropped request or a gateway
/// error), as opposed to an answer such as a revert or a bad argument.
fn transient(stderr: &str) -> bool {
    let e = stderr.to_ascii_lowercase();
    [
        "error sending request",
        "timed out",
        "connection reset",
        "connection closed",
        "connection refused",
        "502 bad gateway",
        "503 service",
        "504 gateway",
        "status 520",
    ]
    .iter()
    .any(|t| e.contains(t))
}

fn read_failed(out: &Output, what: &str, net: &Network) -> anyhow::Error {
    let detail = error_detail(&String::from_utf8_lossy(&out.stdout))
        .or_else(|| non_empty(&out.stderr))
        .unwrap_or_else(|| "no details from cast".to_string());
    let detail = scrub(&detail, &net.rpc_url);
    anyhow!("cast {what} failed ({}): {detail}", out.status)
}

fn cast_failed(stdout: &str, status: ExitStatus, net: &Network) -> anyhow::Error {
    let detail = error_detail(stdout).unwrap_or_else(|| "no details from cast".to_string());
    let detail = scrub(&detail, &net.rpc_url);
    anyhow!("`cast send` failed ({status}): {detail}")
}

/// Prints a `cast send`'s stderr (warnings, errors) with the RPC URL's secrets removed.
pub(crate) fn pass_stderr(out: &Output, rpc_url: &str) {
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.trim().is_empty() {
        eprint!("{}", scrub(&err, rpc_url));
    }
}

/// Removes the URL's secret parts (user info, path, query) from `text`, also where cast
/// prints them on their own or without a trailing slash.
pub fn scrub(text: &str, url: &str) -> String {
    let mut out = text.replace(url, &redact(url));
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if let Some((user, _)) = authority.rsplit_once('@') {
        out = out.replace(user, "***");
    }
    let tail = tail.trim_end_matches('/');
    if !tail.is_empty() {
        out = out.replace(tail, "/***");
    }
    out
}

/// `scheme://host[:port]` only: drops user info, path and query, where API keys live.
pub fn redact(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    format!("{scheme}://{host}")
}

/// `cast --json` errors arrive as `{"errors":[{"message": "..."}]}`.
fn error_detail(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout).ok()?;
    let msg = v
        .get("errors")?
        .as_array()?
        .first()?
        .get("message")?
        .as_str()?;
    Some(msg.trim().to_string())
}

fn non_empty(bytes: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(bytes);
    Some(s.trim().to_string()).filter(|s| !s.is_empty())
}

fn u64_out(out: &Output, what: &str) -> Result<u64> {
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim();
    text.parse()
        .with_context(|| format!("cast returned {text:?} for {what}, not a whole number"))
}

fn u256_out(out: &Output, what: &str) -> Result<U256> {
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim();
    U256::from_str_radix(text, 10)
        .with_context(|| format!("cast returned {text:?} for {what}, not a whole number"))
}

fn parse_receipt(text: &str) -> Result<Receipt> {
    let v: Value = serde_json::from_str(text).context("cast did not print a JSON receipt")?;
    let tx_hash = v
        .get("transactionHash")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("cast printed no transactionHash, so nothing was broadcast"))?;
    let tx_hash = parse_hash(tx_hash).context("transactionHash")?;
    let status = v
        .get("status")
        .ok_or_else(|| anyhow!("cast receipt has no status"))?;
    Ok(Receipt {
        tx_hash,
        block: json_u64(
            v.get("blockNumber")
                .ok_or_else(|| anyhow!("cast receipt has no blockNumber"))?,
        )?,
        gas_used: json_u64(
            v.get("gasUsed")
                .ok_or_else(|| anyhow!("cast receipt has no gasUsed"))?,
        )?,
        gas_price_wei: v
            .get("effectiveGasPrice")
            .or_else(|| v.get("gasPrice"))
            .and_then(|p| json_u256(p).ok()),
        success: json_u64(status)? != 0,
        raw: Some(text.trim().to_string()),
    })
}

/// Reads one receipt over RPC. Used by `policy-engine reconcile`, never by `run`.
pub fn receipt(net: &Network, hash: &str) -> Result<Receipt> {
    let out = cast(net, &["receipt", hash, "--json"]).context("reading the receipt")?;
    parse_receipt(&String::from_utf8_lossy(&out.stdout))
}

/// `cast resolve-name`: the address an ENS name points to on this network's ENS (D106). The
/// name passed `ens::name`, so it is plain ASCII; it goes in argv like any other argument.
pub fn resolve_name(net: &Network, name: &str) -> Result<Address> {
    let out = cast(net, &["resolve-name", name]).context("looking up the ENS name")?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .parse()
        .with_context(|| format!("cast resolve-name returned {:?}", text.trim()))
}

/// `cast lookup-address`: the address's primary ENS name, `None` when it has none.
pub fn lookup_address(net: &Network, who: Address) -> Result<Option<String>> {
    Ok(non_empty(
        &cast(net, &["lookup-address", &who.to_string()])?.stdout,
    ))
}

/// The payer's next nonce, counting transactions still in the mempool (the daemon's pay flow).
pub fn nonce(net: &Network, who: Address) -> Result<u64> {
    u64_out(
        &cast(net, &["nonce", &who.to_string(), "--block", "pending"])?,
        "nonce",
    )
}

/// The tip the daemon's transactions carry: the node's suggestion, never above the max fee.
pub fn priority_fee(net: &Network, max_fee_wei: U256) -> Result<U256> {
    let out = cast(net, &["rpc", "eth_maxPriorityFeePerGas"])?;
    let v: Value =
        serde_json::from_slice(&out.stdout).context("eth_maxPriorityFeePerGas is not JSON")?;
    Ok(json_u256(&v)?.min(max_fee_wei))
}

/// An unsigned EIP-1559 call with raw calldata, or a contract creation when `to` is `None`
/// (`data` is then the init code): the daemon's batch and BatchPayer deploy transactions.
#[allow(clippy::too_many_arguments)]
pub fn mktx_call(
    net: &Network,
    from: Address,
    to: Option<Address>,
    data: &[u8],
    value: U256,
    gas: u64,
    max_fee_wei: U256,
    tip_wei: U256,
    nonce: u64,
) -> Result<String> {
    let data = format!("0x{}", alloy_primitives::hex::encode(data));
    let (from, value, nonce, chain, gas, fee, tip) = (
        from.to_string(),
        value.to_string(),
        nonce.to_string(),
        net.chain_id.to_string(),
        gas.to_string(),
        max_fee_wei.to_string(),
        tip_wei.to_string(),
    );
    let mut args = vec!["mktx", "--raw-unsigned"];
    let to_s = to.map(|a| a.to_string());
    if let Some(t) = &to_s {
        args.push(t);
        // A plain transfer has no calldata; `cast` would read "0x" as a signature.
        if data.len() > 2 {
            args.push(&data);
        }
    }
    args.extend([
        "--from",
        &from,
        "--value",
        &value,
        "--nonce",
        &nonce,
        "--chain",
        &chain,
        "--gas-limit",
        &gas,
        "--gas-price",
        &fee,
        "--priority-gas-price",
        &tip,
    ]);
    if to.is_none() {
        args.extend(["--create", data.as_str()]);
    }
    let text = String::from_utf8_lossy(&cast(net, &args)?.stdout)
        .trim()
        .to_string();
    let hex = text.strip_prefix("0x02").unwrap_or("");
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("cast mktx returned {text:?}, not an unsigned type 2 transaction");
    }
    Ok(text)
}

/// How many of `who`'s transactions are mined: every nonce below it is used for good.
pub fn mined_nonce(net: &Network, who: Address) -> Result<u64> {
    u64_out(
        &cast(net, &["nonce", &who.to_string(), "--block", "latest"])?,
        "nonce",
    )
}

/// The latest block's number and base fee: what decides whether a payment is stuck.
pub fn head(net: &Network) -> Result<(u64, U256)> {
    let block = u64_out(&cast(net, &["block-number"])?, "block number")?;
    let out = cast(net, &["base-fee"])?;
    let text = String::from_utf8_lossy(&out.stdout);
    let fee = U256::from_str_radix(text.trim(), 10)
        .with_context(|| format!("cast base-fee returned {text:?}"))?;
    Ok((block, fee))
}

/// `cast publish --async`: broadcasts a signed transaction and returns its hash.
pub fn publish(net: &Network, raw: &str) -> Result<String> {
    let out = cast(net, &["publish", "--async", raw])?;
    parse_hash(&String::from_utf8_lossy(&out.stdout))
}

/// The hash a signed transaction has on chain: keccak256 of its bytes.
pub fn raw_tx_hash(raw: &str) -> Result<String> {
    let hex = raw.trim().strip_prefix("0x").unwrap_or("");
    let bytes = alloy_primitives::hex::decode(hex).context("the signed transaction is not hex")?;
    Ok(keccak256(bytes).to_string())
}

/// Whether the node has the transaction, in its mempool or in a block.
pub fn knows_tx(net: &Network, hash: &str) -> Result<bool> {
    let out = cast(net, &["rpc", "eth_getTransactionByHash", hash])?;
    let v: Value = serde_json::from_slice(&out.stdout).context("eth_getTransactionByHash")?;
    Ok(!v.is_null())
}

/// Polls for the receipt every 250 ms, `tries` times. `Err` leaves the outcome unknown.
pub fn wait_receipt(net: &Network, hash: &str, tries: u32) -> Result<Receipt> {
    for _ in 0..tries {
        let out = cast(net, &["rpc", "eth_getTransactionReceipt", hash])?;
        let text = String::from_utf8_lossy(&out.stdout);
        if text.trim() != "null" {
            return parse_receipt(&text);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    bail!("no receipt for {hash} after {} s", tries / 4)
}

/// cast prints quantities as hex strings in --json, but accept decimal and JSON numbers too.
fn json_u64(v: &Value) -> Result<u64> {
    match v {
        Value::String(s) => parse_u64(s),
        Value::Number(n) => n
            .as_u64()
            .ok_or_else(|| anyhow!("receipt number {n} is not a whole u64")),
        Value::Bool(b) => Ok(u64::from(*b)),
        other => bail!("expected a receipt number, got {other}"),
    }
}

fn parse_u64(s: &str) -> Result<u64> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).with_context(|| format!("bad hex quantity {s:?}"))
    } else {
        s.parse()
            .with_context(|| format!("bad decimal quantity {s:?}"))
    }
}

fn json_u256(v: &Value) -> Result<U256> {
    match v {
        Value::String(s) => {
            let s = s.trim();
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                U256::from_str_radix(hex, 16).with_context(|| format!("bad hex quantity {s:?}"))
            } else {
                U256::from_str_radix(s, 10).with_context(|| format!("bad decimal quantity {s:?}"))
            }
        }
        Value::Number(n) => U256::from_str_radix(&n.to_string(), 10)
            .with_context(|| format!("bad receipt number {n}")),
        other => bail!("expected a receipt quantity, got {other}"),
    }
}

/// A transaction hash is exactly 32 bytes of hex. The value reaches SQLite and the
/// terminal, so a hostile RPC cannot use it to carry control characters.
fn parse_hash(s: &str) -> Result<String> {
    let s = s.trim();
    let hex = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or("");
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("{s:?} is not a 32-byte 0x transaction hash");
    }
    Ok(format!("0x{}", hex.to_ascii_lowercase()))
}

/// A wallet's balance in wei (`cast balance`), for `status`.
pub fn balance(net: &Network, who: Address) -> Result<U256> {
    let out = cast(net, &["balance", &who.to_string()])?;
    let text = String::from_utf8_lossy(&out.stdout);
    U256::from_str_radix(text.trim(), 10).with_context(|| format!("cast balance returned {text:?}"))
}

/// The unix time of block `n` (`cast block <n> timestamp`), recorded as a payment's
/// `block_time` (D91).
pub fn block_time(net: &Network, n: u64) -> Result<u64> {
    u64_out(
        &cast(net, &["block", &n.to_string(), "--field", "timestamp"])?,
        "block timestamp",
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_an_unreachable_node_is_retried() {
        assert!(super::transient(
            "Error: error sending request for url (https://rpc/)"
        ));
        assert!(super::transient("operation timed out"));
        assert!(!super::transient(
            "execution reverted: Ownable: caller is not the owner"
        ));
        assert!(!super::transient("invalid address"));
    }

    use super::*;

    #[test]
    fn only_test_nets_are_reachable() {
        let anvil = network("anvil").unwrap();
        assert_eq!((anvil.name, anvil.chain_id), ("anvil", ANVIL_CHAIN_ID));

        let sepolia = network("sepolia").unwrap();
        assert_eq!(
            (sepolia.name, sepolia.chain_id),
            ("sepolia", SEPOLIA_CHAIN_ID)
        );
        assert!(sepolia.rpc_url.starts_with("http"));

        let hoodi = network("HOODI").unwrap();
        assert_eq!((hoodi.name, hoodi.chain_id), ("hoodi", HOODI_CHAIN_ID));

        for bad in ["mainnet", "", "holesky", "base"] {
            assert!(network(bad).is_err(), "{bad:?} must be refused");
        }
        // Each pin's chain IDs are its own, and mainnet's (1) is none of them.
        assert!(pin_of(1).is_none());
        assert_eq!(pin_of(39_438_166).unwrap().name, "ephemery");
        assert!(pin_of(39_438_000).is_none());
        for p in &PINS {
            assert!(
                p.chain_ids
                    .clone()
                    .all(|id| pin_of(id).unwrap().name == p.name)
            );
            assert!(!p.presets.is_empty() && p.presets.iter().all(|(_, u)| rpc_url(u).is_ok()));
        }
    }

    #[test]
    fn rpc_urls_are_http_and_never_echoed() {
        assert!(rpc_url(" https://x.example/v3/KEY ").is_ok());
        for bad in ["ftp://x", "x.example", "https://a b", "https://a\u{1b}b"] {
            let e = rpc_url(bad).unwrap_err().to_string();
            assert!(!e.contains("x.example") && !e.contains("a b"), "{e}");
        }
        assert!(rpc_url(&format!("https://{}", "a".repeat(MAX_URL))).is_err());
    }

    #[test]
    fn payment_gas_ceiling() {
        let a = alloy_primitives::Address::ZERO;
        let never = || -> Result<bool> { panic!("code read for a cheap payment") };
        assert!(check_payment_gas(21_000, a, never).is_ok());
        assert!(check_payment_gas(MAX_PAYMENT_GAS, a, never).is_ok());
        // Code runs on receipt: the plain ceiling.
        let e = check_payment_gas(MAX_PAYMENT_GAS + 1, a, || Ok(true)).unwrap_err();
        assert!(e.to_string().contains("code runs on receipt"), "{e}");
        // No code: Ephemery's charge for a new account (paying an empty address, 2026-11).
        assert!(check_payment_gas(207_391, a, || Ok(false)).is_ok());
        assert!(check_payment_gas(MAX_NEW_ACCOUNT_GAS + 1, a, || Ok(false)).is_err());
        // Unknown is refused.
        assert!(check_payment_gas(207_391, a, || anyhow::bail!("rpc down")).is_err());
    }

    #[test]
    fn scrub_hides_the_key_in_any_form() {
        let url = "https://user:PW@sepolia.infura.io/v3/SECRETKEY/";
        let text = format!(
            "error sending request for url ({url}) / https://sepolia.infura.io/v3/SECRETKEY: user:PW"
        );
        let s = scrub(&text, url);
        assert!(!s.contains("SECRETKEY") && !s.contains("PW"), "{s}");
        assert!(s.contains("sepolia.infura.io"), "{s}");
        assert_eq!(scrub("no url here", "http://127.0.0.1:8545"), "no url here");
    }

    #[test]
    fn redact_drops_keys() {
        assert_eq!(
            redact("https://sepolia.infura.io/v3/SECRETKEY"),
            "https://sepolia.infura.io"
        );
        assert_eq!(
            redact("https://user:SECRET@rpc.example:8545/?key=SECRET"),
            "https://rpc.example:8545"
        );
        assert_eq!(redact("http://127.0.0.1:8545"), "http://127.0.0.1:8545");
    }

    #[test]
    fn quantities_parse_as_hex_or_decimal() {
        assert_eq!(parse_u64("0x5208").unwrap(), 21_000);
        assert_eq!(parse_u64("21000").unwrap(), 21_000);
        assert!(parse_u64("-1").is_err());
        assert!(parse_u64("0xzz").is_err());
    }

    #[test]
    fn receipts_keep_reverts_apart_from_failures() {
        let ok_hash = format!("0x{}", "a".repeat(64));
        let ok = parse_receipt(&format!(
            r#"{{"transactionHash":"{ok_hash}","blockNumber":"0x2","gasUsed":"0x5208","status":"0x1"}}"#
        ))
        .unwrap();
        assert!(ok.success);
        assert_eq!((ok.block, ok.gas_used), (2, 21_000));
        assert_eq!(ok.tx_hash, ok_hash);

        let reverted_hash = format!("0x{}", "b".repeat(64));
        let reverted = parse_receipt(&format!(
            r#"{{"transactionHash":"{reverted_hash}","blockNumber":3,"gasUsed":21000,"status":"0x0"}}"#
        ))
        .unwrap();
        assert!(!reverted.success);

        // An error envelope has no transaction hash, so it is not a receipt.
        assert!(parse_receipt(r#"{"success":false,"errors":[{"message":"boom"}]}"#).is_err());
        // A short or non-hex hash must never reach SQLite or the terminal.
        assert!(
            parse_receipt(
                r#"{"transactionHash":"0xabc","blockNumber":1,"gasUsed":1,"status":"0x1"}"#
            )
            .is_err()
        );
        assert!(parse_receipt(
            r#"{"transactionHash":"0x\u001b[31mred","blockNumber":1,"gasUsed":1,"status":"0x1"}"#
        )
        .is_err());
    }

    #[test]
    fn error_envelopes_are_unwrapped() {
        let msg = error_detail(
            r#"{"schema_version":1,"success":false,"errors":[{"message":"  sender mismatch\n"}]}"#,
        )
        .unwrap();
        assert_eq!(msg, "sender mismatch");
        assert!(error_detail("not json").is_none());
    }
}
