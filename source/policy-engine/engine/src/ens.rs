//! policy-engine-daemon-features. ENS names as payees (D106).
//!
//! Only ASCII `.eth` names are accepted (INADEQUACIES #63): lowercase `[a-z0-9-]` labels, so
//! no Unicode look-alike can reach the card and no ENSIP-15 normalisation is needed. A name
//! is looked up only on Sepolia, the one pinned network with an ENS deployment; a name is
//! never resolved on one chain to pay on another. A saved ENS payee keeps the address it was
//! saved with and is never looked up again.

use alloy_primitives::Address;
use anyhow::{Context, Result, bail};

use crate::cast;
use crate::types::Network;

/// Sepolia's chain ID: the only network ENS names are looked up on.
pub const SEPOLIA: u64 = 11_155_111;

/// `s` as an ENS name: trimmed, lowercased, ASCII labels of `[a-z0-9-]` (1 to 63 each, no
/// `-` at either end), at least one label before `.eth`, at most 255 bytes.
pub fn name(s: &str) -> Result<String> {
    let n = s.trim().to_ascii_lowercase();
    if !n.is_ascii() {
        bail!("{s:?}: only ASCII .eth names are supported");
    }
    let Some(stem) = n.strip_suffix(".eth") else {
        bail!("{s:?}: only .eth ENS names are supported");
    };
    if n.len() > 255 || stem.is_empty() {
        bail!("{s:?} is not an ENS name");
    }
    for label in stem.split('.') {
        let ok = (1..=63).contains(&label.len())
            && label
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-');
        if !ok {
            bail!("{s:?}: each label is 1-63 of a-z, 0-9 and - (not at either end)");
        }
    }
    Ok(n)
}

/// The payee name an ENS name gets when the user gives none: its first label (`pay` for
/// `pay.alice.eth`). Its characters fit the name rules; a label over 32 characters doesn't,
/// and the caller asks for a name.
pub fn label(ens: &str) -> &str {
    ens.split('.').next().unwrap_or(ens)
}

/// What the address's reverse record (its primary name) says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reverse {
    /// The primary name of the address is this name.
    Matches,
    /// The address names another ENS name as its primary name.
    Other(String),
    /// No primary name is set, or it couldn't be read.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub name: String,
    pub address: Address,
    pub reverse: Reverse,
}

impl Resolved {
    /// The card's line for it, engine-written from the lookup alone.
    pub fn line(&self) -> String {
        let reverse = match &self.reverse {
            Reverse::Matches => {
                "its primary name is the same, so the name and address agree".into()
            }
            Reverse::Other(o) => format!(
                "warning: its primary name is {o}, not {}; check the address",
                self.name
            ),
            Reverse::None => "it has no primary name to cross-check".into(),
        };
        format!(
            "{} resolves on Sepolia ENS to {}; {reverse}.",
            self.name, self.address
        )
    }
}

/// Looks `name` up on the request's network, which must be Sepolia. A name with no address
/// (or the zero address) is refused.
pub fn resolve(net: &Network, name: &str) -> Result<Resolved> {
    if net.chain_id != SEPOLIA {
        bail!(
            "ENS names are looked up on Sepolia only; {} is on {}. Use the address, or save the payee on Sepolia first",
            name,
            net.name
        );
    }
    let address = cast::resolve_name(net, name).with_context(|| {
        format!("{name} could not be looked up on Sepolia ENS: it may not be registered, or the provider failed")
    })?;
    if address == Address::ZERO {
        bail!("{name} has no address on Sepolia ENS");
    }
    // The reverse record is the chain's text: only a name that passes the same rules is
    // shown as it is, so nothing odd reaches the card.
    let reverse = match cast::lookup_address(net, address) {
        Ok(Some(r)) => match self::name(&r) {
            Ok(r) if r == name => Reverse::Matches,
            Ok(r) => Reverse::Other(r),
            Err(_) => Reverse::Other("a name that isn't plain ASCII .eth".into()),
        },
        _ => Reverse::None,
    };
    Ok(Resolved {
        name: name.to_string(),
        address,
        reverse,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ascii_eth_names() {
        assert_eq!(name(" Alice.ETH ").unwrap(), "alice.eth");
        assert_eq!(name("pay.alice-2.eth").unwrap(), "pay.alice-2.eth");
        for bad in [
            "alice.xyz",
            ".eth",
            "eth",
            "al ice.eth",
            "-alice.eth",
            "alice-.eth",
            "a..b.eth",
            "аlice.eth", // Cyrillic а
            "alice_1.eth",
        ] {
            assert!(name(bad).is_err(), "{bad}");
        }
        assert!(name(&format!("{}.eth", "a".repeat(64))).is_err());
        assert_eq!(label("pay.alice.eth"), "pay");
    }

    #[test]
    fn off_sepolia_nothing_is_looked_up() {
        let net = Network {
            name: "hoodi",
            chain_id: 560_048,
            rpc_url: "http://127.0.0.1:1".into(),
        };
        let e = resolve(&net, "alice.eth").unwrap_err().to_string();
        assert!(e.contains("Sepolia only"), "{e}");
    }

    #[test]
    fn a_failed_lookup_reads_as_one_sentence() {
        // Sepolia's chain ID with nothing listening: cast fails, and the error's top line is
        // the engine's sentence, not cast's output.
        let net = Network {
            name: "sepolia",
            chain_id: SEPOLIA,
            rpc_url: "http://127.0.0.1:1".into(),
        };
        let e = resolve(&net, "alice.eth").unwrap_err().to_string();
        assert_eq!(
            e,
            "alice.eth could not be looked up on Sepolia ENS: it may not be registered, or the provider failed"
        );
    }

    #[test]
    fn the_card_line_warns_on_a_mismatch() {
        let r = |reverse| Resolved {
            name: "alice.eth".into(),
            address: Address::repeat_byte(0xa),
            reverse,
        };
        assert!(r(Reverse::Matches).line().contains("agree"));
        assert!(
            r(Reverse::Other("bob.eth".into()))
                .line()
                .contains("warning: its primary name is bob.eth")
        );
        assert!(r(Reverse::None).line().contains("no primary name"));
    }
}
