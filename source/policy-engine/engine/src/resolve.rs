//! development. Payer/payee names -> addresses and caps. `lookup` and `build` are pure; the daemon
//! asks about unknown payees over the socket (`daemon/pay.rs`).

use alloy_primitives::{Address, U256};

use crate::store::{Data, Payee, Payer};
use crate::types::{Asset, PayeeRef, ResolvedTx};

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
    (amount_wei, asset, token): (U256, Asset, Option<Address>),
    data: &Data,
    chain_id: u64,
    now: u64,
) -> ResolvedTx {
    let (tx_cap, weekly_cap) = saved.map_or((None, None), |p| p.caps(asset));
    let (wallet_tx, wallet_weekly) = data.wallet_caps_of(payer.address).caps(asset);
    ResolvedTx {
        payer_name: payer.name.clone(),
        payer_address: payer.address,
        keystore_account: payer.account.clone(),
        payee_name: saved.map(|p| p.name.clone()),
        payee_address,
        payee_known: saved.is_some(),
        asset,
        token,
        amount_wei,
        tx_cap_wei: tx_cap,
        weekly_cap_wei: weekly_cap,
        week_total_wei: data
            .week_total_of(payee_address, chain_id, asset, now)
            .saturating_add(amount_wei),
        cap_breaches: vec![],
        policy: crate::types::PolicyInputs {
            wallet_tx_cap_wei: wallet_tx,
            wallet_weekly_cap_wei: wallet_weekly,
            // This wallet's week so far and this payment; `pay::run` adds the request's earlier
            // payments and what the wallet's mandates can still collect (D205).
            wallet_week_total_wei: data
                .wallet_week_total(payer.address, chain_id, asset, now)
                .saturating_add(amount_wei),
            unsaved_rule: data.unsaved_rule(),
            payee_added_at: saved
                .and_then(|p| data.payee_added.get(&crate::store::key(p.address)).copied()),
            cooloff_secs: data.payee_cooloff_secs.unwrap_or(0),
            now,
        },
        overrides: vec![],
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
            retiring: None,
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
            payer: None,
            id: 1,
            chain_id: 7,
            payee: a,
            wei: U256::from(3u64),
            timestamp: 100,
            status: Status::Pending,
            tx_hash: None,
            overridden: false,
            request: None,
            history_id: None,
            asset: None,
        });
        let payer = Payer {
            name: "savings".into(),
            address: Address::repeat_byte(1),
            account: "savings-ks".into(),
            locked: false,
            ledger: None,
        };
        let saved = d.payees[0].clone();
        let tx = build(
            &payer,
            a,
            Some(&saved),
            (U256::from(2u64), Asset::Eth, None),
            &d,
            7,
            200,
        );
        assert_eq!(tx.week_total_wei, U256::from(5u64));
        assert_eq!(tx.tx_cap_wei, Some(U256::from(5u64)));
        assert_eq!(tx.keystore_account, "savings-ks");
        assert!(tx.payee_known);

        let one_off = build(
            &payer,
            Address::repeat_byte(0xb),
            None,
            (U256::from(2u64), Asset::Eth, None),
            &d,
            7,
            200,
        );
        assert!(!one_off.payee_known);
        assert_eq!((one_off.tx_cap_wei, one_off.weekly_cap_wei), (None, None));
    }
}
