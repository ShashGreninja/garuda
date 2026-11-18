//! USDT branch. The ERC-20 tokens the engine can pay with (D136): a closed list of symbols,
//! each with its decimals and its contract address on each pinned network. Nothing in a
//! request names a contract: the payload gives a symbol, and the address comes from here.
//! A symbol not listed, or listed but not on the active network, is answered `unsupported`.
//!
//! Adding a token is one `Asset` entry plus its addresses; every flow reads this table.

use alloy_primitives::{Address, U256, address};
use anyhow::{Result, bail};

/// A token symbol the engine knows, with its decimals (the same on every network).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub symbol: &'static str,
    pub decimals: u8,
}

/// An `Asset` on one network: what a payment in it calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub symbol: &'static str,
    pub decimals: u8,
    pub address: Address,
}

pub const USDT: Asset = Asset {
    symbol: "USDT",
    decimals: 6,
};

/// Every token the engine pays with. ETH is native and not listed.
pub const ASSETS: &[Asset] = &[USDT];

/// Aave's faucet USDT on Sepolia (6 decimals, minted at app.aave.com/faucet). Checked on
/// chain when pinned (2026-11-18): `symbol()` "USDT", `decimals()` 6.
pub const SEPOLIA_USDT: Address = address!("aA8E23Fb1079EA71e0a56F48a2aA51851D8433D0");

/// Where `scripts/demo.sh` plants `contracts/src/TestUSDT.sol` on anvil (`anvil_setCode`):
/// the last 20 bytes of keccak256("policy-engine anvil USDT"), so no key controls it.
pub const ANVIL_USDT: Address = address!("8e73cdddF734E804a63042b33004584dB1f7596F");

/// The TestUSDT runtime the demo plants; `tests/bytecode.rs` checks it against forge.
pub const TEST_USDT_RUNTIME: &str = include_str!("../../contracts/bytecode/TestUSDT.runtime.hex");

/// `(chain_id, symbol, address)`. Ephemery resets every few weeks and Hoodi has no common
/// test USDT, so neither is listed.
const DEPLOYED: &[(u64, &str, Address)] = &[
    (11_155_111, "USDT", SEPOLIA_USDT),
    (31_337, "USDT", ANVIL_USDT),
];

/// The listed asset called `symbol` (already uppercased by `input::asset`).
pub fn asset(symbol: &str) -> Option<Asset> {
    ASSETS.iter().copied().find(|a| a.symbol == symbol)
}

/// `symbol` on `chain_id`, or why it can't be paid there.
pub fn on_chain(symbol: &str, chain_id: u64, network: &str) -> Result<Token> {
    let Some(a) = asset(symbol) else {
        bail!(
            "{symbol} is not a token this wallet pays with; it pays ETH and {}",
            listed()
        );
    };
    match DEPLOYED
        .iter()
        .find(|(c, s, _)| *c == chain_id && *s == symbol)
    {
        Some((_, _, address)) => Ok(Token {
            symbol: a.symbol,
            decimals: a.decimals,
            address: *address,
        }),
        None => bail!(
            "{symbol} isn't available on {network}; it is on {}",
            networks(symbol)
        ),
    }
}

/// Every token on `chain_id`, for `status` balances and `query context`.
pub fn on(chain_id: u64) -> Vec<Token> {
    DEPLOYED
        .iter()
        .filter(|(c, _, _)| *c == chain_id)
        .filter_map(|(_, s, address)| {
            asset(s).map(|a| Token {
                symbol: a.symbol,
                decimals: a.decimals,
                address: *address,
            })
        })
        .collect()
}

/// An amount with its unit: `0.5 ETH` (wei in) or `20 USDT` (atomic units in). A symbol
/// the engine doesn't list is printed in its raw units.
pub fn display(amount: U256, asset: Option<&str>) -> String {
    match asset {
        None => format!("{} ETH", crate::input::fmt_eth(amount)),
        Some(s) => match self::asset(s) {
            Some(a) => format!(
                "{} {s}",
                crate::input::fmt_units(amount, usize::from(a.decimals))
            ),
            None => format!("{amount} (raw units of {s})"),
        },
    }
}

/// Just the number of `display` ("20", "0.5"), for fields that carry the asset beside it.
pub fn amount(amount: U256, asset: Option<&str>) -> String {
    let decimals = asset.and_then(self::asset).map_or(18, |a| a.decimals);
    crate::input::fmt_units(amount, usize::from(decimals))
}

fn listed() -> String {
    ASSETS
        .iter()
        .map(|a| a.symbol)
        .collect::<Vec<_>>()
        .join(", ")
}

fn networks(symbol: &str) -> String {
    let names: Vec<&str> = DEPLOYED
        .iter()
        .filter(|(_, s, _)| *s == symbol)
        .filter_map(|(c, _, _)| crate::cast::pin_of(*c).map(|p| p.name))
        .collect();
    names.join(" and ")
}

/// `transfer(address,uint256)` calldata.
pub fn transfer_calldata(to: Address, amount: U256) -> Vec<u8> {
    let mut data = Vec::with_capacity(68);
    data.extend_from_slice(&crate::batch::abi::selector("transfer(address,uint256)"));
    data.extend_from_slice(&[0u8; 12]);
    data.extend_from_slice(to.as_slice());
    data.extend_from_slice(&amount.to_be_bytes::<32>());
    data
}

/// keccak256("Transfer(address,address,uint256)"): the event a token emits on a transfer.
pub const TRANSFER_TOPIC: &str =
    "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";

/// Whether `logs` (a receipt's `logs` array) hold a `Transfer(from, to, amount)` emitted by
/// `token`. A mined token call that didn't move the amount is not a payment: some tokens
/// return `false` instead of reverting.
pub fn moved(
    logs: &serde_json::Value,
    token: Address,
    from: Address,
    to: Address,
    amount: U256,
) -> bool {
    let topic = |a: Address| format!("0x{:0>64}", alloy_primitives::hex::encode(a.as_slice()));
    let Some(logs) = logs.as_array() else {
        return false;
    };
    logs.iter().any(|l| {
        let emitter = l
            .get("address")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Address>().ok());
        let topics: Vec<String> = l
            .get("topics")
            .and_then(|t| t.as_array())
            .map(|t| {
                t.iter()
                    .filter_map(|x| x.as_str().map(str::to_ascii_lowercase))
                    .collect()
            })
            .unwrap_or_default();
        let value = l
            .get("data")
            .and_then(|d| d.as_str())
            .and_then(|d| U256::from_str_radix(d.trim_start_matches("0x"), 16).ok());
        emitter == Some(token)
            && topics.len() == 3
            && topics[0] == TRANSFER_TOPIC
            && topics[1] == topic(from)
            && topics[2] == topic(to)
            && value == Some(amount)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usdt_is_pinned_on_sepolia_and_anvil_only() {
        let t = on_chain("USDT", 11_155_111, "sepolia").unwrap();
        assert_eq!((t.address, t.decimals), (SEPOLIA_USDT, 6));
        assert_eq!(
            on_chain("USDT", 31_337, "anvil").unwrap().address,
            ANVIL_USDT
        );
        let e = on_chain("USDT", 560_048, "hoodi").unwrap_err().to_string();
        assert!(e.contains("isn't available on hoodi"), "{e}");
        assert!(e.contains("sepolia and anvil"), "{e}");
        let e = on_chain("DAI", 11_155_111, "sepolia")
            .unwrap_err()
            .to_string();
        assert!(e.contains("not a token"), "{e}");
        assert!(on(560_048).is_empty());
        assert_eq!(on(31_337).len(), 1);
    }

    #[test]
    fn anvil_address_is_the_documented_hash() {
        let h = alloy_primitives::keccak256("policy-engine anvil USDT");
        assert_eq!(Address::from_slice(&h[12..]), ANVIL_USDT);
    }

    #[test]
    fn transfer_calldata_layout() {
        let to = Address::repeat_byte(0xab);
        let d = transfer_calldata(to, U256::from(20_000_000u64));
        assert_eq!(&d[..4], &[0xa9, 0x05, 0x9c, 0xbb]);
        assert_eq!(&d[16..36], to.as_slice());
        assert_eq!(U256::from_be_slice(&d[36..]), U256::from(20_000_000u64));
        assert_eq!(d.len(), 68);
    }

    #[test]
    fn moved_needs_the_exact_transfer_from_the_token() {
        let (token, from, to) = (ANVIL_USDT, Address::repeat_byte(1), Address::repeat_byte(2));
        let t = |a: Address| format!("0x{:0>64}", alloy_primitives::hex::encode(a.as_slice()));
        let log = |emitter: Address, value: u64| {
            serde_json::json!([{
                "address": format!("{emitter:#x}"),
                "topics": [TRANSFER_TOPIC, t(from), t(to)],
                "data": format!("0x{value:064x}"),
            }])
        };
        let amount = U256::from(5u64);
        assert!(moved(&log(token, 5), token, from, to, amount));
        assert!(
            !moved(&log(token, 4), token, from, to, amount),
            "wrong amount"
        );
        assert!(
            !moved(&log(from, 5), token, from, to, amount),
            "another contract's event"
        );
        assert!(
            !moved(&serde_json::json!([]), token, from, to, amount),
            "no event"
        );
        assert!(
            !moved(&log(token, 5), token, to, from, amount),
            "other direction"
        );
    }
}
