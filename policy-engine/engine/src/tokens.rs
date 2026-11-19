//! The pinned assets and Uniswap V3 deployment per network: constants only, so no request,
//! LLM or provider can name an address the engine then trusts. Rates (`rates.rs`) and, later,
//! swaps read this list.
//!
//! Only Sepolia has an entry. Any other network answers `unsupported`.

use alloy_primitives::{Address, address};

/// Whether a rate for the asset can be trusted.
#[derive(Debug, PartialEq)]
pub enum Status {
    Enabled,
    /// Listed, but rates for it are refused as `unsupported`, with this reason.
    Disabled(&'static str),
}

#[derive(Debug)]
pub struct Token {
    pub symbol: &'static str,
    /// ETH is quoted as WETH, the token Uniswap pools hold.
    pub address: Address,
    pub decimals: u8,
    /// The amount (in the token's smallest unit) a rate quotes when the request names none.
    pub default_amount: u128,
    pub status: Status,
}

/// One network's Uniswap V3 contracts and the assets rates may name.
#[derive(Debug)]
pub struct Venue {
    pub network: &'static str,
    pub chain_id: u64,
    pub factory: Address,
    pub quoter: Address,
    pub tokens: &'static [Token],
}

impl Venue {
    pub fn token(&self, symbol: &str) -> Option<&Token> {
        self.tokens.iter().find(|t| t.symbol == symbol)
    }

    pub fn symbols(&self) -> String {
        let all: Vec<_> = self.tokens.iter().map(|t| t.symbol).collect();
        all.join(", ")
    }
}

/// USDT is listed but disabled. Both Sepolia USDT tokens that have Uniswap pools are priced
/// wrongly (measured 2026-11-18 with QuoterV2): 10 USDC quotes 670 to 959 USDT, and 0.01 ETH
/// quotes 905 to 19,832 USDT against about 303 USDC. Enabling it is one line, once a pool
/// there is priced sanely (docs/policy-engine/DECISIONS.md).
const USDT_WHY: &str = "Sepolia's USDT pools are mispriced (10 USDC quotes 670 to 959 USDT), so no trustworthy rate exists for it";

pub static SEPOLIA: Venue = Venue {
    network: "sepolia",
    chain_id: 11_155_111,
    factory: address!("0x0227628f3F023bb0B980b67D528571c95c6DaC1c"),
    quoter: address!("0xEd1f6473345F45b75F8179591dd5bA1888cf2FB3"),
    tokens: &[
        Token {
            symbol: "ETH",
            address: address!("0xfFf9976782d46CC05630D1f6eBAb18b2324d6B14"),
            decimals: 18,
            default_amount: 10_000_000_000_000_000, // 0.01 ETH
            status: Status::Enabled,
        },
        Token {
            symbol: "USDC",
            address: address!("0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238"),
            decimals: 6,
            default_amount: 10_000_000, // 10 USDC
            status: Status::Enabled,
        },
        Token {
            symbol: "USDT",
            address: address!("0xaA8E23Fb1079EA71e0a56F48a2aA51851D8433D0"),
            decimals: 6,
            default_amount: 10_000_000, // 10 USDT
            status: Status::Disabled(USDT_WHY),
        },
    ],
};

/// The venue for a chain ID, if rates exist there.
pub fn venue(chain_id: u64) -> Option<&'static Venue> {
    [&SEPOLIA].into_iter().find(|v| v.chain_id == chain_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sepolia_is_the_only_venue() {
        assert!(venue(11_155_111).is_some());
        assert!(venue(1).is_none(), "mainnet must never have a venue");
        assert!(venue(31_337).is_none());
    }

    #[test]
    fn tokens_are_pinned() {
        let v = &SEPOLIA;
        assert_eq!(v.token("ETH").unwrap().decimals, 18);
        assert_eq!(v.token("USDC").unwrap().decimals, 6);
        assert!(matches!(
            v.token("USDT").unwrap().status,
            Status::Disabled(_)
        ));
        assert!(v.token("DAI").is_none());
        assert_eq!(v.symbols(), "ETH, USDC, USDT");
    }
}
