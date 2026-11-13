//! policy-engine-daemon-intents-remaining. ERC-20 tokens (D101): a pinned table per chain
//! plus tokens the user added with `admin token_add` (policy password), and their prices
//! from Uniswap v3's QuoterV2 on Sepolia, read with `cast call` (no API key).
//!
//! A payload names a token by symbol only; its address and decimals come from here, never
//! from the payload. Prices are only ever used to count a token amount against the ETH caps
//! and to show a swap's quote; a price that can't be read fails closed.

use alloy_primitives::{Address, U256, address};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::batch::chain::{Chain, Keys};
use crate::store::Data;
use crate::types::Network;

pub const SEPOLIA: u64 = 11_155_111;

/// A token the engine knows: its address and decimals come from the table or the chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub symbol: String,
    pub address: Address,
    pub decimals: u8,
    /// In the compiled-in table (as opposed to added by the user).
    pub pinned: bool,
}

/// A token the user added on one chain (`admin token_add`), saved in the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddedToken {
    pub chain_id: u64,
    pub symbol: String,
    pub address: Address,
    pub decimals: u8,
}

/// Checked on Sepolia on 2026-11-14 (symbol, decimals, and a Uniswap v3 WETH pool in every
/// fee tier). Of the several Sepolia "DAI"s, this is the one with liquid pools.
const PINNED_SEPOLIA: [(&str, Address, u8); 4] = [
    (
        "WETH",
        address!("fFf9976782d46CC05630D1f6eBAb18b2324d6B14"),
        18,
    ),
    (
        "USDC",
        address!("1c7D4B196Cb0C7B01d743Fbc6116a902379C7238"),
        6,
    ),
    (
        "DAI",
        address!("FF34B3d4Aee8ddCd6F9AFFFB6Fe49bD371b8a357"),
        18,
    ),
    (
        "LINK",
        address!("779877A7B0D9E8603169DdbD7836e478b4624789"),
        18,
    ),
];

/// Uniswap v3 on Sepolia: the factory, QuoterV2 and SwapRouter02 (whose `factory()` and
/// `WETH9()` were checked against these).
pub mod uniswap {
    use alloy_primitives::{Address, address};
    pub const FACTORY: Address = address!("0227628f3F023bb0B980b67D528571c95c6DaC1c");
    pub const QUOTER_V2: Address = address!("Ed1f6473345F45b75F8179591dd5bA1888cf2FB3");
    pub const SWAP_ROUTER_02: Address = address!("3bFA4769FB09eefC5a80d6E87c3B9C650f7Ae48E");
    /// The fee tiers tried, in hundredths of a basis point.
    pub const FEES: [u32; 3] = [500, 3000, 10_000];
}

/// Every token on `chain_id`: the pinned ones, then the user's.
pub fn list(chain_id: u64, data: &Data) -> Vec<Token> {
    let pinned = match chain_id {
        SEPOLIA => &PINNED_SEPOLIA[..],
        _ => &[],
    };
    pinned
        .iter()
        .map(|(s, a, d)| Token {
            symbol: s.to_string(),
            address: *a,
            decimals: *d,
            pinned: true,
        })
        .chain(
            (data.tokens.iter())
                .filter(|t| t.chain_id == chain_id)
                .map(|t| Token {
                    symbol: t.symbol.clone(),
                    address: t.address,
                    decimals: t.decimals,
                    pinned: false,
                }),
        )
        .collect()
}

/// The token `symbol` (already uppercased by the input parser) on `chain_id`.
pub fn find(chain_id: u64, data: &Data, symbol: &str) -> Result<Token> {
    list(chain_id, data)
        .into_iter()
        .find(|t| t.symbol == symbol)
        .ok_or_else(|| anyhow!("no token {symbol} on this network; `token add <address>` adds one"))
}

/// The wrapped ETH swaps and prices go through, where there is one.
pub fn weth(chain_id: u64) -> Option<Address> {
    (chain_id == SEPOLIA).then_some(PINNED_SEPOLIA[0].1)
}

/// A decimal amount in a token's smallest units: more than zero, at most `decimals` places.
pub fn units(amount: &str, decimals: u8) -> Result<U256> {
    let s = amount.trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let digits = |d: &str| d.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && frac.is_empty()) || !digits(whole) || !digits(frac) {
        bail!("{s:?} is not a plain amount like 12.5");
    }
    if frac.len() > decimals as usize {
        bail!("{s:?} has more than this token's {decimals} decimals");
    }
    let scale = U256::from(10u64).pow(U256::from(decimals));
    let whole = if whole.is_empty() {
        U256::ZERO
    } else {
        U256::from_str_radix(whole, 10)?
    };
    let frac = if frac.is_empty() {
        U256::ZERO
    } else {
        U256::from_str_radix(&format!("{frac:0<width$}", width = decimals as usize), 10)?
    };
    let v = whole
        .checked_mul(scale)
        .and_then(|w| w.checked_add(frac))
        .ok_or_else(|| anyhow!("{s:?} is too large"))?;
    if v.is_zero() {
        bail!("{s:?} must be more than zero");
    }
    Ok(v)
}

pub fn fmt(units: U256, decimals: u8) -> String {
    crate::input::fmt_units(units, decimals as usize)
}

fn chain(net: &Network) -> Chain<'_> {
    Chain {
        net,
        keys: Keys::User,
    }
}

/// The first number `cast call` prints (it may add a `[1.2e18]` hint after it).
fn first_number(text: &str) -> Result<U256> {
    let t = text
        .split_whitespace()
        .next()
        .ok_or_else(|| anyhow!("empty answer"))?;
    U256::from_str_radix(t, 10).with_context(|| format!("{t:?} is not a number"))
}

/// What the chain says a token is: symbol and decimals, for `token add`.
pub fn describe(net: &Network, token: Address) -> Result<(String, u8)> {
    let c = chain(net);
    if c.code(token)?.is_empty() {
        bail!("{token} has no code: not a token");
    }
    let symbol = c
        .read(&["call", &token.to_string(), "symbol()(string)"])
        .context("reading symbol()")?;
    let symbol = symbol.trim().trim_matches('"').to_ascii_uppercase();
    crate::input::asset(&symbol).with_context(|| format!("its symbol {symbol:?}"))?;
    let decimals = first_number(
        &c.read(&["call", &token.to_string(), "decimals()(uint8)"])
            .context("reading decimals()")?,
    )?;
    let decimals = u8::try_from(decimals)
        .ok()
        .filter(|d| *d <= 36)
        .ok_or_else(|| anyhow!("decimals {decimals} is out of range"))?;
    Ok((symbol, decimals))
}

/// A token balance (`balanceOf`).
pub fn balance(net: &Network, token: Address, who: Address) -> Result<U256> {
    first_number(&chain(net).read(&[
        "call",
        &token.to_string(),
        "balanceOf(address)(uint256)",
        &who.to_string(),
    ])?)
}

/// A Uniswap quote: the amount on the other side and the fee tier it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    pub amount: U256,
    pub fee: u32,
}

fn sepolia_only(net: &Network) -> Result<()> {
    if net.chain_id != SEPOLIA {
        bail!(
            "prices come from Uniswap v3 on Sepolia; {} has none",
            net.name
        );
    }
    Ok(())
}

/// The most `token_out` that `amount_in` of `token_in` buys, over the fee tiers.
pub fn quote_in(
    net: &Network,
    token_in: Address,
    token_out: Address,
    amount_in: U256,
) -> Result<Quote> {
    sepolia_only(net)?;
    best(net, true, token_in, token_out, amount_in)
}

/// The least `token_in` that buys exactly `amount_out` of `token_out`, over the fee tiers.
pub fn quote_out(
    net: &Network,
    token_in: Address,
    token_out: Address,
    amount_out: U256,
) -> Result<Quote> {
    sepolia_only(net)?;
    best(net, false, token_in, token_out, amount_out)
}

fn best(net: &Network, exact_in: bool, a: Address, b: Address, amount: U256) -> Result<Quote> {
    let c = chain(net);
    let sig = if exact_in {
        "quoteExactInputSingle((address,address,uint256,uint24,uint160))(uint256,uint160,uint32,uint256)"
    } else {
        "quoteExactOutputSingle((address,address,uint256,uint24,uint160))(uint256,uint160,uint32,uint256)"
    };
    let mut found: Option<Quote> = None;
    for fee in uniswap::FEES {
        let params = format!("({a},{b},{amount},{fee},0)");
        // A tier with no pool, or too little liquidity, reverts: it is skipped.
        let Ok(text) = c.read(&["call", &uniswap::QUOTER_V2.to_string(), sig, &params]) else {
            continue;
        };
        let Ok(v) = first_number(&text) else { continue };
        if v.is_zero() {
            continue;
        }
        let better = match found {
            None => true,
            Some(q) if exact_in => v > q.amount,
            Some(q) => v < q.amount,
        };
        if better {
            found = Some(Quote { amount: v, fee });
        }
    }
    found.ok_or_else(|| {
        anyhow!(
            "no Uniswap v3 pool on {} can price {a} against {b}",
            net.name
        )
    })
}

/// What `units` of `token` are worth in wei, for the caps (D101). WETH is 1:1; anything
/// else is quoted into WETH. Fails (and the payment is refused) when it can't be priced.
pub fn eth_value(net: &Network, token: &Token, units: U256) -> Result<U256> {
    let weth = weth(net.chain_id).ok_or_else(|| {
        anyhow!(
            "{} has no price source, so {} can't be counted against the caps",
            net.name,
            token.symbol
        )
    })?;
    if token.address == weth {
        return Ok(units);
    }
    Ok(quote_in(net, token.address, weth, units)
        .with_context(|| {
            format!(
                "pricing {} {} in ETH",
                fmt(units, token.decimals),
                token.symbol
            )
        })?
        .amount)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_follow_the_token_decimals() {
        assert_eq!(units("12.5", 6).unwrap(), U256::from(12_500_000u64));
        assert_eq!(
            units("1", 18).unwrap(),
            U256::from(10u64).pow(U256::from(18))
        );
        assert_eq!(units(".000001", 6).unwrap(), U256::from(1u64));
        assert!(
            units("0.0000001", 6).is_err(),
            "more decimals than the token has"
        );
        assert!(units("0", 6).is_err());
        assert!(units("-1", 6).is_err());
        assert!(units("1e6", 6).is_err());
        assert_eq!(fmt(U256::from(12_500_000u64), 6), "12.5");
    }

    #[test]
    fn the_table_is_per_chain_and_the_user_adds_to_it() {
        let mut d = Data::default();
        assert_eq!(list(SEPOLIA, &d).len(), 4);
        assert!(list(31_337, &d).is_empty());
        d.tokens.push(AddedToken {
            chain_id: 31_337,
            symbol: "TST".into(),
            address: Address::repeat_byte(7),
            decimals: 6,
        });
        let t = find(31_337, &d, "TST").unwrap();
        assert!(!t.pinned && t.decimals == 6);
        assert!(find(SEPOLIA, &d, "TST").is_err());
        assert_eq!(find(SEPOLIA, &d, "USDC").unwrap().decimals, 6);
        assert_eq!(
            weth(SEPOLIA),
            Some(find(SEPOLIA, &d, "WETH").unwrap().address)
        );
    }
}
