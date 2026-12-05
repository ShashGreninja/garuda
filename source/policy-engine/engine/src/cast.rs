//! development. Everything that talks to the chain, via the `cast` binary (no shell).

use std::process::{Command, Output, Stdio};

use alloy_primitives::{Address, U256, keccak256};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::input::fmt_eth;
use crate::types::{Network, Preflight, Receipt, ResolvedTx, Token};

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

/// Circle's test USDC on Sepolia. Anvil uses the same address: the e2e test and `demo.sh`
/// put a mock token there (D187).
pub const USDC_SEPOLIA: Address =
    alloy_primitives::address!("1c7D4B196Cb0C7B01d743Fbc6116a902379C7238");

/// Aave's faucet USDT on Sepolia (6 decimals, minted at app.aave.com/faucet), D188. Checked
/// on chain when pinned (2026-11-18): `symbol()` "USDT", `decimals()` 6.
pub const USDT_SEPOLIA: Address =
    alloy_primitives::address!("aA8E23Fb1079EA71e0a56F48a2aA51851D8433D0");

/// Where `scripts/demo.sh` and `tests/usdt.rs` plant `contracts/src/TestUSDT.sol` on anvil
/// (`anvil_setCode`, D188): the last 20 bytes of keccak256("policy-engine anvil USDT"), so no
/// key controls it.
pub const USDT_ANVIL: Address =
    alloy_primitives::address!("8e73cdddF734E804a63042b33004584dB1f7596F");

/// The TestUSDT runtime planted at `USDT_ANVIL`; `tests/bytecode.rs` checks it against forge.
pub const TEST_USDT_RUNTIME: &str = include_str!("../../contracts/bytecode/TestUSDT.runtime.hex");

/// Where `token` lives on `net` (D187). Pinned in the code like the networks themselves, so
/// no request, provider or file can point a payment at a look-alike contract. `None`: the
/// token isn't paid on that network.
pub fn token_address(net: &Network, token: &Token) -> Option<Address> {
    match (net.name, token.symbol) {
        ("sepolia" | "anvil", "USDC") => Some(USDC_SEPOLIA),
        ("sepolia", "USDT") => Some(USDT_SEPOLIA),
        ("anvil", "USDT") => Some(USDT_ANVIL),
        _ => None,
    }
}

/// ERC-20 `transfer(to, amount)` calldata.
pub fn transfer_data(to: Address, amount: U256) -> Vec<u8> {
    let mut data = Vec::with_capacity(68);
    data.extend_from_slice(&alloy_primitives::hex!("a9059cbb"));
    data.extend_from_slice(&[0u8; 12]);
    data.extend_from_slice(to.as_slice());
    data.extend_from_slice(&amount.to_be_bytes::<32>());
    data
}

/// `keccak256("Transfer(address,address,uint256)")`.
pub const TRANSFER_TOPIC: alloy_primitives::B256 =
    alloy_primitives::b256!("ddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef");

/// Whether `logs` hold `token` emitting `Transfer(from, to, amount)` (D187). A token
/// transfer counts as paid only on this log, never on the receipt's status alone: some
/// tokens return false instead of reverting.
pub fn transferred(
    logs: &[crate::batch::chain::Log],
    token: Address,
    from: Address,
    to: Address,
    amount: U256,
) -> bool {
    let word = |a: Address| alloy_primitives::B256::left_padding_from(a.as_slice());
    logs.iter().any(|l| {
        l.address == token
            && l.topics.len() == 3
            && l.topics[0] == TRANSFER_TOPIC
            && l.topics[1] == word(from)
            && l.topics[2] == word(to)
            && l.data.len() == 32
            && U256::from_be_slice(&l.data) == amount
    })
}

/// `holder`'s balance of the ERC-20 at `token`, in its smallest unit.
pub fn token_balance(net: &Network, token: Address, holder: Address) -> Result<U256> {
    let out = cast(
        net,
        &[
            "call",
            &token.to_string(),
            "balanceOf(address)(uint256)",
            &holder.to_string(),
        ],
    )
    .with_context(|| format!("reading the token balance of {holder}"))?;
    // cast prints `1000000 [1e6]`: the number is the first word.
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.split_whitespace().next().unwrap_or("");
    U256::from_str_radix(first, 10)
        .with_context(|| format!("cast returned {text:?} for balanceOf, not a whole number"))
}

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

/// Refuses a payment whose gas suggests the payee's code runs on receipt. On a network that
/// charges for new accounts (`new_accounts_cost`: Ephemery only, the one seen doing it) an
/// estimate over [`MAX_PAYMENT_GAS`] reads `has_code`, and an address with no code (an EOA,
/// not delegated with EIP-7702) may then cost up to [`MAX_NEW_ACCOUNT_GAS`]. Elsewhere the
/// plain ceiling holds, so the wider one is never there to be used by code deployed (or a
/// delegation set) between this check and the send.
pub fn check_payment_gas(
    gas_units: u64,
    payee: alloy_primitives::Address,
    new_accounts_cost: bool,
    has_code: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    if gas_units <= MAX_PAYMENT_GAS {
        return Ok(());
    }
    if !new_accounts_cost {
        bail!(
            "refusing: paying {payee} would use {gas_units} gas, over the {MAX_PAYMENT_GAS} allowed for one ETH payment"
        );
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
    // A token payment moves no ETH: the ETH balance only has to cover the gas (D187).
    let value = if tx.token.is_some() {
        U256::ZERO
    } else {
        tx.amount_wei
    };
    let minimum_needed = value
        .checked_add(minimum_gas)
        .ok_or_else(|| anyhow!("payment plus gas does not fit in 256 bits"))?;
    let token_balance = match tx.token {
        Some(token) => {
            let held = token_balance(net, token, tx.payer_address)?;
            if held < tx.amount_wei {
                bail!(
                    "insufficient funds: \"{}\" has {}, but this payment needs {}",
                    tx.payer_name,
                    tx.asset.show(held),
                    tx.asset.show(tx.amount_wei)
                );
            }
            Some(held)
        }
        None => None,
    };
    if balance_wei < minimum_needed {
        bail!(
            "insufficient funds: \"{}\" has {} ETH, but the payment plus at least {} ETH of gas needs {} ETH",
            tx.payer_name,
            fmt_eth(balance_wei),
            fmt_eth(minimum_gas),
            fmt_eth(minimum_needed)
        );
    }

    let estimate = match tx.token {
        // The token's own `transfer`: a blacklisted payee or a paused token fails here,
        // before any card (D187).
        Some(token) => cast(
            net,
            &[
                "estimate",
                &token.to_string(),
                "transfer(address,uint256)",
                &tx.payee_address.to_string(),
                &tx.amount_wei.to_string(),
                "--from",
                &tx.payer_address.to_string(),
            ],
        ),
        None => cast(
            net,
            &[
                "estimate",
                &tx.payee_address.to_string(),
                "--value",
                &tx.amount_wei.to_string(),
                "--from",
                &tx.payer_address.to_string(),
            ],
        ),
    };
    let gas_units = u64_out(
        &estimate
            .with_context(|| format!("estimating gas for a payment to {}", tx.payee_address))?,
        "estimate",
    )?;
    check_payment_gas(gas_units, tx.payee_address, net.name == "ephemery", || {
        has_code(net, tx.payee_address)
    })?;

    let gas_cost = U256::from(gas_units)
        .checked_mul(gas_price_wei)
        .ok_or_else(|| anyhow!("gas cost does not fit in 256 bits"))?;
    let needed = value
        .checked_add(gas_cost)
        .ok_or_else(|| anyhow!("payment plus gas does not fit in 256 bits"))?;
    if balance_wei < needed {
        bail!(
            "insufficient funds: \"{}\" has {} ETH, but this needs {} ETH ({} ETH payment + {} ETH gas)",
            tx.payer_name,
            fmt_eth(balance_wei),
            fmt_eth(needed),
            fmt_eth(value),
            fmt_eth(gas_cost)
        );
    }

    Ok(Preflight {
        balance_wei,
        gas_units,
        gas_price_wei,
        token_balance,
    })
}

/// Runs one chain call inside an `engine.rpc` span and counts it (reference/OBSERVABILITY.md): the
/// `cast` subcommand (an `rpc` call's method), the network and how it ended, never the
/// arguments (addresses, raw transactions) or the RPC URL. Just `f()` while telemetry is off.
pub(crate) fn observed<T>(
    net: &Network,
    args: &[&str],
    f: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if !telemetry::enabled() {
        return f();
    }
    let cmd = match args {
        ["rpc", method, ..] => format!("rpc:{method}"),
        [first, ..] => (*first).to_string(),
        [] => "cast".to_string(),
    };
    // A receipt poll runs every second or so while a payment waits: counted, but without a span
    // of its own (the `engine.wait_receipt` span covers the wait).
    let mut span = if QUIET.contains(&cmd.as_str()) {
        telemetry::Span::none()
    } else {
        telemetry::Span::start("engine.rpc")
    };
    span.set("rpc.cmd", cmd.as_str())
        .set("network", net.name)
        .set("tor", crate::daemon::tor::proxy_for(&net.rpc_url).is_some());
    let started = std::time::Instant::now();
    let r = f();
    let outcome = match &r {
        Ok(_) => "ok",
        Err(e) if format!("{e:#}").contains("Tor isn't reachable") => "tor_unreachable",
        Err(_) => "error",
    };
    span.code(outcome);
    telemetry::count(
        "ef_engine_rpc_calls_total",
        &[("cmd", &cmd), ("network", net.name), ("outcome", outcome)],
    );
    telemetry::observe(
        "ef_engine_rpc_seconds",
        &[("cmd", &cmd), ("network", net.name)],
        started.elapsed().as_secs_f64(),
    );
    r
}

/// Chain calls counted in the metrics but given no span.
const QUIET: &[&str] = &["rpc:eth_getTransactionReceipt"];

fn cast(net: &Network, args: &[&str]) -> Result<Output> {
    observed(net, args, || cast_unobserved(net, args))
}

fn cast_unobserved(net: &Network, args: &[&str]) -> Result<Output> {
    let mut cmd = Command::new("cast");
    // Through Tor unless the preference is off or the RPC is on this machine (D185).
    crate::daemon::tor::apply(&mut cmd, &net.rpc_url);
    let out = cmd
        .args(args)
        // Every call names the RPC explicitly (cast would otherwise default to localhost),
        // through the env so a keyed URL stays out of argv.
        .env("ETH_RPC_URL", &net.rpc_url)
        .stdin(Stdio::null())
        .output()
        .context("running `cast` (is Foundry installed and on PATH?)")?;
    if !out.status.success() {
        return Err(read_failed(
            &out,
            args.first().copied().unwrap_or("cast"),
            net,
        ));
    }
    Ok(out)
}

fn read_failed(out: &Output, what: &str, net: &Network) -> anyhow::Error {
    let detail = error_detail(&String::from_utf8_lossy(&out.stdout))
        .or_else(|| non_empty(&out.stderr))
        .unwrap_or_else(|| "no details from cast".to_string());
    let detail = scrub(&detail, &net.rpc_url);
    if let Some(tor) = crate::daemon::tor::explain(&detail) {
        return anyhow!("cast {what} failed: {tor}");
    }
    anyhow!("cast {what} failed ({}): {detail}", out.status)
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

/// `cast call`: a read-only contract call (`eth_call`, nothing is signed or sent). Returns
/// what cast prints, one line per returned value. `to`, `sig` and `args` are built by the
/// engine from pinned addresses and numbers, never from request text.
pub fn call(net: &Network, to: &str, sig: &str, args: &[&str]) -> Result<String> {
    let mut argv = vec!["call", to, sig];
    argv.extend_from_slice(args);
    let out = cast(net, &argv).context("calling a contract")?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `cast rpc <method> <params>...`: one raw JSON-RPC call to the network's node, through Tor
/// like every other call, with the keyed URL kept out of argv and scrubbed from errors.
/// `params` are JSON the engine built. Returns the result's JSON text.
pub fn rpc(net: &Network, method: &str, params: &[String]) -> Result<String> {
    let mut argv = vec!["rpc", method];
    argv.extend(params.iter().map(String::as_str));
    let out = cast(net, &argv).with_context(|| format!("calling {method}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether a failed `call` was the contract reverting, not the RPC or `cast` failing.
pub fn is_revert(e: &anyhow::Error) -> bool {
    format!("{e:#}").to_ascii_lowercase().contains("revert")
}

/// Reads one receipt over RPC.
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
/// (`data` is then the init code): every transaction the daemon signs that isn't a type 4.
///
/// Built in-process, not by `cast mktx` (D209): the daemon signs these bytes after the card, and
/// `sign::check` compares the signed transaction with them, so a `cast` earlier on PATH (any
/// process the user runs can put one in `~/.foundry/bin`) could otherwise change the payee, the
/// amount or the chain behind a correct card. The chain ID is the pinned network's, never the
/// node's. `from` is the payer: the signature, not the transaction, names it.
#[allow(clippy::too_many_arguments)]
pub fn mktx_call(
    net: &Network,
    _from: Address,
    to: Option<Address>,
    data: &[u8],
    value: U256,
    gas: u64,
    max_fee_wei: U256,
    tip_wei: U256,
    nonce: u64,
) -> Result<String> {
    if tip_wei > max_fee_wei {
        bail!("the priority fee {tip_wei} is above the max fee {max_fee_wei}");
    }
    Ok(crate::daemon::sign::unsigned_1559(
        &crate::daemon::sign::Eip1559 {
            chain_id: net.chain_id,
            nonce,
            tip: tip_wei,
            max_fee: max_fee_wei,
            gas,
            to,
            value,
            data,
        },
    ))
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
    use super::*;

    fn sepolia(rpc: &str) -> Network {
        Network {
            rpc_url: rpc.into(),
            ..network("sepolia").unwrap()
        }
    }

    /// D209: what the daemon signs is built in-process from the engine's own fields, with the
    /// pinned chain ID, so no `cast` (a fake one on PATH included) chooses these bytes. A node
    /// that can't be reached doesn't matter: nothing is asked of it.
    // regression: F-SIGN-1
    #[test]
    fn the_unsigned_transaction_is_built_in_process_not_by_cast() {
        let got = mktx_call(
            &sepolia("http://127.0.0.1:1"),
            Address::repeat_byte(0xbb),
            Some(Address::with_last_byte(0xaa)),
            &[],
            U256::from(12_345u64),
            21_000,
            U256::from(2_000_000_000u64),
            U256::from(1_000_000_000u64),
            3,
        )
        .unwrap();
        // The bytes `cast mktx --raw-unsigned` 1.9.0 prints for these fields on chain 11155111.
        assert_eq!(
            got,
            "0x02ec83aa36a703843b9aca0084773594008252089400000000000000000000000000000000000000aa82303980c0"
        );
    }

    #[test]
    fn a_tip_above_the_max_fee_is_refused() {
        let err = mktx_call(
            &sepolia("http://127.0.0.1:1"),
            Address::ZERO,
            Some(Address::ZERO),
            &[],
            U256::ZERO,
            21_000,
            U256::from(1u64),
            U256::from(2u64),
            0,
        )
        .unwrap_err();
        assert!(err.to_string().contains("above the max fee"), "{err}");
    }

    /// D209: the in-process bytes equal real `cast mktx --raw-unsigned` for a transfer, a call
    /// with calldata, a contract creation and zero values. Skipped without Foundry, unless
    /// `TEST_REQUIRE_TOOLS=1` (CI).
    #[test]
    fn the_unsigned_bytes_match_cast_mktx() {
        let net = sepolia("http://127.0.0.1:1");
        let gwei = |n: u64| U256::from(n) * U256::from(1_000_000_000u64);
        let calldata = alloy_primitives::hex::decode("a9059cbb000000000000000000000000000000000000000000000000000000000000beef0000000000000000000000000000000000000000000000000000000000000064").unwrap();
        let init = alloy_primitives::hex::decode("6080604052348015600f57600080fd5b50").unwrap();
        // (to, data, value, gas, max fee, tip, nonce)
        type Case<'a> = (Option<Address>, &'a [u8], U256, u64, U256, U256, u64);
        let cases: [Case; 4] = [
            (
                Some(Address::with_last_byte(0xaa)),
                &[],
                gwei(12_345),
                21_000,
                gwei(30),
                gwei(2),
                7,
            ),
            (
                Some(Address::repeat_byte(0x1c)),
                &calldata,
                U256::ZERO,
                65_000,
                gwei(5),
                gwei(1),
                0,
            ),
            (None, &init, U256::ZERO, 1_200_000, gwei(3), gwei(3), 41),
            (
                Some(Address::repeat_byte(0x02)),
                &[],
                U256::from(1u64),
                21_000,
                U256::from(7u64),
                U256::ZERO,
                1,
            ),
        ];
        for (to, data, value, gas, fee, tip, nonce) in cases {
            let ours = mktx_call(
                &net,
                Address::repeat_byte(0xbb),
                to,
                data,
                value,
                gas,
                fee,
                tip,
                nonce,
            )
            .unwrap();
            let hex = format!("0x{}", alloy_primitives::hex::encode(data));
            let (value, nonce, gas, fee, tip) = (
                value.to_string(),
                nonce.to_string(),
                gas.to_string(),
                fee.to_string(),
                tip.to_string(),
            );
            let mut cmd = Command::new("cast");
            cmd.args(["mktx", "--raw-unsigned"]);
            if let Some(t) = to {
                cmd.arg(t.to_string());
                if !data.is_empty() {
                    cmd.arg(&hex);
                }
            }
            cmd.args([
                "--from",
                &Address::repeat_byte(0xbb).to_string(),
                "--value",
                &value,
                "--nonce",
                &nonce,
                "--chain",
                "11155111",
                "--gas-limit",
                &gas,
                "--gas-price",
                &fee,
                "--priority-gas-price",
                &tip,
            ])
            .env("ETH_RPC_URL", "http://127.0.0.1:1");
            if to.is_none() {
                cmd.args(["--create", &hex]);
            }
            let Ok(out) = cmd.output() else {
                assert!(
                    std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
                    "cast is missing"
                );
                return;
            };
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                ours,
                String::from_utf8_lossy(&out.stdout).trim(),
                "to {to:?} nonce {nonce}"
            );
        }
    }

    /// D188: USDT is pinned on Sepolia and anvil only, at different addresses.
    #[test]
    fn usdt_is_pinned_on_sepolia_and_anvil_only() {
        let usdt = &crate::types::USDT;
        assert_eq!(
            token_address(&network("sepolia").unwrap(), usdt),
            Some(USDT_SEPOLIA)
        );
        assert_eq!(
            token_address(&network("anvil").unwrap(), usdt),
            Some(USDT_ANVIL)
        );
        assert_eq!(token_address(&network("hoodi").unwrap(), usdt), None);
        let h = alloy_primitives::keccak256("policy-engine anvil USDT");
        assert_eq!(Address::from_slice(&h[12..]), USDT_ANVIL);
    }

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

    // regression: D149, D154
    #[test]
    fn payment_gas_ceiling() {
        let a = alloy_primitives::Address::ZERO;
        let never = || -> Result<bool> { panic!("code read for a cheap payment") };
        assert!(check_payment_gas(21_000, a, true, never).is_ok());
        assert!(check_payment_gas(MAX_PAYMENT_GAS, a, true, never).is_ok());
        // Code runs on receipt: the plain ceiling.
        let e = check_payment_gas(MAX_PAYMENT_GAS + 1, a, true, || Ok(true)).unwrap_err();
        assert!(e.to_string().contains("code runs on receipt"), "{e}");
        // No code: Ephemery's charge for a new account (paying an empty address, 2026-11).
        assert!(check_payment_gas(207_391, a, true, || Ok(false)).is_ok());
        assert!(check_payment_gas(MAX_NEW_ACCOUNT_GAS + 1, a, true, || Ok(false)).is_err());
        // Unknown is refused.
        assert!(check_payment_gas(207_391, a, true, || anyhow::bail!("rpc down")).is_err());
        // Another network: the plain ceiling, without reading the code.
        assert!(check_payment_gas(207_391, a, false, never).is_err());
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
