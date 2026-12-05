//! development. Helpers the daemon's batch, recurring and autopay paths share: payee facts read
//! from the chain, the fee ceiling a batch signs with, and other code on a payer's account
//! described in words.

use std::collections::HashMap;

use alloy_primitives::{Address, U256};
use anyhow::{Result, anyhow};

use super::chain::Chain;
use super::plan::PayeeFacts;
use crate::store;

/// Largest share of a block, in percent, one batch may use.
pub const DEFAULT_BLOCK_SHARE_PCT: u64 = 25;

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

/// What other code the payer's account runs, in words. A 7702 delegation names its target.
pub(crate) fn describe_code(code: &[u8]) -> String {
    match code {
        [0xef, 0x01, 0x00, rest @ ..] if rest.len() == 20 => format!(
            "is already delegated (EIP-7702) to {}, perhaps by another wallet app",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delegation_is_named_and_other_code_is_not() {
        let mut d = vec![0xef, 0x01, 0x00];
        d.extend_from_slice(Address::with_last_byte(0x42).as_slice());
        assert!(describe_code(&d).contains("delegated (EIP-7702) to 0x"));
        assert_eq!(describe_code(&[0x60, 0x80]), "already has contract code");
    }
}
