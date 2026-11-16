//! f010201. Payer/payee names -> addresses and caps, prompting for unknown payees.
//! `lookup` and `build` are pure; `resolve` layers the prompts on top.

use alloy_primitives::{Address, U256};
use anyhow::{Result, anyhow, bail};

use crate::store::{self, Data, Payee, Payer, Store};
use crate::types::{PayRequest, PayeeRef, ResolvedTx};
use crate::{admin, prompt};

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
    ResolvedTx {
        payer_name: payer.name.clone(),
        payer_address: payer.address,
        keystore_account: payer.account.clone(),
        payee_name: saved.map(|p| p.name.clone()),
        payee_address,
        payee_known: saved.is_some(),
        amount_wei,
        tx_cap_wei: saved.and_then(|p| p.tx_cap_wei),
        weekly_cap_wei: saved.and_then(|p| p.weekly_cap_wei),
        week_total_wei: data
            .week_total(payee_address, chain_id, now)
            .saturating_add(amount_wei),
        cap_breaches: vec![],
    }
}

/// One `ResolvedTx` per payment, in file order. Two entries that resolve to the same address
/// (a name and its address, or a new name typed as a saved address) stop the run.
pub fn resolve(req: &PayRequest, store: &mut Store, chain_id: u64) -> Result<Vec<ResolvedTx>> {
    let payer = store.data.payer(&req.payer).cloned().ok_or_else(|| {
        anyhow!(
            "unknown wallet \"{}\": add it with `policy-engine payer add`",
            req.payer
        )
    })?;
    let mut txs: Vec<ResolvedTx> = Vec::with_capacity(req.payments.len());
    for p in &req.payments {
        let (address, saved) = resolve_payee(&p.payee, store)?;
        if let Some(first) = txs.iter().find(|t| t.payee_address == address) {
            bail!(
                "{address} appears twice in this request (also as {}): a payee may be paid only once per request",
                first
                    .payee_name
                    .as_deref()
                    .map_or_else(|| "a one-off payee".into(), |n| format!("\"{n}\""))
            );
        }
        txs.push(build(
            &payer,
            address,
            saved.as_ref(),
            p.amount_wei,
            &store.data,
            chain_id,
            store::now(),
        ));
    }
    Ok(txs)
}

fn resolve_payee(payee: &PayeeRef, store: &mut Store) -> Result<(Address, Option<Payee>)> {
    Ok(match lookup(payee, &store.data) {
        Lookup::Saved(p) => (p.address, Some(p)),
        Lookup::UnknownName(name) => {
            eprintln!("\"{name}\" isn't in your payee list.");
            let addr = prompt::ask_address(&name)?;
            match store.data.payee_by_address(addr).cloned() {
                // A new name must not dodge the caps already set on this address.
                Some(p) => {
                    eprintln!(
                        "Warning: {addr} is already saved as \"{}\". Using that payee and its caps.",
                        p.name
                    );
                    (addr, Some(p))
                }
                None => (addr, offer_add(store, addr, Some(&name))?),
            }
        }
        Lookup::UnknownAddress(addr) => {
            eprintln!("{addr} isn't in your payee list.");
            (addr, offer_add(store, addr, None)?)
        }
        Lookup::UnknownEns(n) => {
            bail!("{n} isn't a saved payee; the CLI doesn't look up ENS names (the wallet does)")
        }
    })
}

/// [Add] / [Not now] / [Never ask again]. Never-ask is keyed by the name, or the address.
fn offer_add(store: &mut Store, addr: Address, name: Option<&str>) -> Result<Option<Payee>> {
    let key = name.map_or_else(|| format!("{addr:#x}"), str::to_string);
    if store.data.never_ask(&key) {
        return Ok(None);
    }
    let who = name.map_or_else(|| addr.to_string(), |n| format!("\"{n}\" ({addr})"));
    match prompt::ask_add(&who)? {
        prompt::AddChoice::NotNow => Ok(None),
        prompt::AddChoice::NeverAsk => {
            store.data.never_ask.push(key);
            store.save()?;
            Ok(None)
        }
        prompt::AddChoice::Add => {
            let name = loop {
                let n = prompt::ask_name(name)?;
                match store.data.payee_by_name(&n) {
                    Some(p) => eprintln!("\"{n}\" is already saved for {}.", p.address),
                    None => break n,
                }
            };
            let payee = Payee {
                name,
                address: addr,
                tx_cap_wei: prompt::ask_cap("Per-transaction cap")?,
                weekly_cap_wei: prompt::ask_cap("Weekly cap (rolling 7 days)")?,
                ens: None,
                retiring: None,
            };
            admin::save_new_payee(store, payee.clone())?;
            Ok(Some(payee))
        }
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

    #[test]
    fn a_name_and_its_address_are_one_payee() {
        use crate::types::Payment;
        let path = crate::store::tests::temp_store_path("resolve-dup");
        let mut store = Store::open(&path).unwrap();
        store.data = data();
        store.data.payers.push(Payer {
            name: "savings".into(),
            address: Address::repeat_byte(1),
            account: "savings".into(),
        });
        let pay = |payees: Vec<PayeeRef>| PayRequest {
            payer: "savings".into(),
            payments: payees
                .into_iter()
                .map(|payee| Payment {
                    payee,
                    amount_wei: U256::from(1u64),
                })
                .collect(),
            tags: Vec::new(),
        };
        let alice = PayeeRef::Name("alice".into());
        let alice_addr = PayeeRef::Address(Address::repeat_byte(0xa));
        let err = resolve(&pay(vec![alice.clone(), alice_addr]), &mut store, 7).unwrap_err();
        assert!(err.to_string().contains("appears twice"), "{err}");
        assert_eq!(resolve(&pay(vec![alice]), &mut store, 7).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
