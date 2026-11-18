//! f010201. Payer/payee names -> addresses and caps. `lookup` and `build` are pure; the daemon
//! asks about unknown payees over the socket (`daemon/pay.rs`).

use alloy_primitives::{Address, U256};

use crate::store::{Data, Payee, Payer};
use crate::types::{PayeeRef, ResolvedTx};

#[derive(Debug, PartialEq)]
pub enum Lookup {
    Saved(Payee),
    UnknownName(String),
    UnknownAddress(Address),
    /// An ENS name no payee was saved from: the daemon looks it up (D106).
    UnknownEns(String),
}

pub fn lookup(payee: &PayeeRef, data: &Data) -> Lookup {
    match payee {
        PayeeRef::Name(n) => data
            .payee_by_name(n)
            .cloned()
            .map_or_else(|| Lookup::UnknownName(n.clone()), Lookup::Saved),
        PayeeRef::Address(a) => data
            .payee_by_address(*a)
            .cloned()
            .map_or(Lookup::UnknownAddress(*a), Lookup::Saved),
        PayeeRef::Ens(n) => data
            .payee_by_ens(n)
            .cloned()
            .map_or_else(|| Lookup::UnknownEns(n.clone()), Lookup::Saved),
    }
}

pub fn build(
    payer: &Payer,
    payee_address: Address,
    saved: Option<&Payee>,
    amount_wei: U256,
    data: &Data,
    chain_id: u64,
    now: u64,
) -> ResolvedTx {
    build_in(
        payer,
        payee_address,
        saved,
        amount_wei,
        data,
        (chain_id, now),
        None,
    )
}

/// `build` for a payment in `token` (`None`: ETH): the payee's caps for that asset and the
/// week's total in it (D136).
pub fn build_in(
    payer: &Payer,
    payee_address: Address,
    saved: Option<&Payee>,
    amount_wei: U256,
    data: &Data,
    (chain_id, now): (u64, u64),
    token: Option<crate::token::Token>,
) -> ResolvedTx {
    let asset = token.map(|t| t.symbol);
    let (tx_cap_wei, weekly_cap_wei) = saved.map_or((None, None), |p| p.caps(asset));
    ResolvedTx {
        payer_name: payer.name.clone(),
        payer_address: payer.address,
        keystore_account: payer.account.clone(),
        payee_name: saved.map(|p| p.name.clone()),
        payee_address,
        payee_known: saved.is_some(),
        token,
        amount_wei,
        tx_cap_wei,
        weekly_cap_wei,
        week_total_wei: data
            .week_total_in(payee_address, chain_id, now, asset)
            .saturating_add(amount_wei),
        cap_breaches: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{LedgerEntry, Status};

    fn data() -> Data {
        let mut d = Data::default();
        d.payees.push(Payee {
            name: "alice".into(),
            address: Address::repeat_byte(0xa),
            tx_cap_wei: Some(U256::from(5u64)),
            weekly_cap_wei: Some(U256::from(9u64)),
            ens: None,
            token_caps: Default::default(),
        });
        d
    }

    #[test]
    fn lookup_rows() {
        let mut d = data();
        d.payees[0].ens = Some("alice.eth".into());
        assert_eq!(
            lookup(&PayeeRef::Ens("alice.eth".into()), &d),
            Lookup::Saved(d.payees[0].clone()),
            "a saved ENS payee keeps its address"
        );
        assert_eq!(
            lookup(&PayeeRef::Ens("bob.eth".into()), &d),
            Lookup::UnknownEns("bob.eth".into())
        );
        d.payees[0].ens = None;
        let alice = d.payees[0].clone();
        assert_eq!(
            lookup(&PayeeRef::Name("alice".into()), &d),
            Lookup::Saved(alice.clone())
        );
        assert_eq!(
            lookup(&PayeeRef::Address(Address::repeat_byte(0xa)), &d),
            Lookup::Saved(alice),
            "a saved address keeps its caps even without the name"
        );
        assert_eq!(
            lookup(&PayeeRef::Name("bob".into()), &d),
            Lookup::UnknownName("bob".into())
        );
        let other = Address::repeat_byte(0xb);
        assert_eq!(
            lookup(&PayeeRef::Address(other), &d),
            Lookup::UnknownAddress(other)
        );
    }

    #[test]
    fn build_carries_caps_and_week_total() {
        let mut d = data();
        let a = Address::repeat_byte(0xa);
        d.ledger.push(LedgerEntry {
            id: 1,
            chain_id: 7,
            payee: a,
            wei: U256::from(3u64),
            asset: None,
            timestamp: 100,
            status: Status::Pending,
            tx_hash: None,
            overridden: false,
            request: None,
            history_id: None,
        });
        let payer = Payer {
            name: "savings".into(),
            address: Address::repeat_byte(1),
            account: "savings-ks".into(),
        };
        let saved = d.payees[0].clone();
        let tx = build(&payer, a, Some(&saved), U256::from(2u64), &d, 7, 200);
        assert_eq!(tx.week_total_wei, U256::from(5u64));
        assert_eq!(tx.tx_cap_wei, Some(U256::from(5u64)));
        assert_eq!(tx.keystore_account, "savings-ks");
        assert!(tx.payee_known);

        let one_off = build(
            &payer,
            Address::repeat_byte(0xb),
            None,
            U256::from(2u64),
            &d,
            7,
            200,
        );
        assert!(!one_off.payee_known);
        assert_eq!((one_off.tx_cap_wei, one_off.weekly_cap_wei), (None, None));
    }
}
