//! What a request's transactions would do, run on the node before the card and again before
//! signing (D223). Only the node the payment goes to is asked (`eth_simulateV1`, the standard
//! JSON-RPC method), through Tor when Tor is on: no simulation service learns anything.
//!
//! The node runs the exact calls the engine is about to sign, in order, on top of the latest
//! block, with `traceTransfers` so a plain ETH movement shows as a transfer log from
//! [`ETH_EMITTER`] or the EIP-7708 system address. From those logs the engine sums what each address gains or
//! loses per asset, and compares that with what the request asked for: the payer pays each
//! payee the amount on the card, and nothing else moves. Approvals the payer would give are
//! always a mismatch: no payment here needs one.

use std::collections::BTreeMap;
use std::str::FromStr;

use alloy_primitives::{Address, U256, address};
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

use super::activity::NATIVE_LOG;
use crate::cast;
use crate::types::{Asset, Network, ResolvedTx, TOKENS};

/// The emitter `eth_simulateV1` gives the transfer logs it adds for ETH (execution-apis).
pub const ETH_EMITTER: Address = address!("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee");
/// `Transfer(address,address,uint256)`.
const TRANSFER: &str = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";
/// `Approval(address,address,uint256)`.
const APPROVAL: &str = "0x8c5be1e5ebec7d5bd14f71427d1e84f3dd0314c0f7b2291e5b200ac8c7c3b925";
/// `ApprovalForAll(address,address,bool)`.
const APPROVAL_FOR_ALL: &str = "0x17307eab39ab6107e8899845ad3d59bd9653f200f220920489ca2b5937696c31";

/// One transaction as it will be signed.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub from: Address,
    pub to: Address,
    pub data: Vec<u8>,
    pub value: U256,
    pub gas: u64,
}

/// What an address gains (`In`) or loses (`Out`) of one asset, all calls together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Delta {
    In(U256),
    Out(U256),
}

/// Net movements keyed by (emitter, address): the emitter is [`ETH_EMITTER`] or a token.
pub type Movements = BTreeMap<(Address, Address), Delta>;
type Flows = BTreeMap<(Address, Address), (U256, U256)>;

/// What the calls did on the node.
#[derive(Debug, Clone, PartialEq)]
pub struct Effects {
    pub block: u64,
    pub movements: Movements,
    /// (token, owner, spender) for every approval the calls give.
    pub approvals: Vec<(Address, Address, Address)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ran(Effects),
    /// A call failed: its index and the node's reason.
    Reverted {
        call: usize,
        reason: String,
    },
    /// The node can't simulate (no `eth_simulateV1`): the card says so.
    Unavailable,
}

/// Runs `calls` in one simulated block on top of the latest.
pub fn run(net: &Network, calls: &[Call]) -> Result<Outcome> {
    let calls: Vec<Value> = calls
        .iter()
        .map(|c| {
            json!({
                "from": format!("{:#x}", c.from),
                "to": format!("{:#x}", c.to),
                "value": format!("{:#x}", c.value),
                "gas": format!("{:#x}", c.gas),
                "input": format!("0x{}", alloy_primitives::hex::encode(&c.data)),
            })
        })
        .collect();
    let request = json!({
        "blockStateCalls": [{"calls": calls}],
        "traceTransfers": true,
        "validation": false,
    });
    match cast::rpc(
        net,
        "eth_simulateV1",
        &[request.to_string(), "\"latest\"".to_string()],
    ) {
        Ok(text) => parse(&serde_json::from_str(&text).context("the node's simulation")?),
        Err(e) if unsupported(&e) => Ok(Outcome::Unavailable),
        Err(e) => Err(e),
    }
}

/// Whether a failed call means the node has no `eth_simulateV1`.
fn unsupported(e: &anyhow::Error) -> bool {
    let m = format!("{e:#}").to_ascii_lowercase();
    m.contains("-32601")
        || m.contains("method not found")
        || m.contains("not supported")
        || m.contains("unsupported")
        || (m.contains("eth_simulatev1")
            && (m.contains("does not exist") || m.contains("not available")))
}

/// The node's answer: one block, one result per call.
pub fn parse(v: &Value) -> Result<Outcome> {
    let block = v
        .get(0)
        .ok_or_else(|| anyhow!("the simulation returned no block"))?;
    let number = block
        .get("number")
        .and_then(Value::as_str)
        .map(hex_u64)
        .transpose()?
        .unwrap_or(0);
    let calls = block
        .get("calls")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("the simulation returned no calls"))?;
    let mut flows = Flows::new();
    let mut approvals = Vec::new();
    for (i, call) in calls.iter().enumerate() {
        if call.get("status").and_then(Value::as_str) != Some("0x1") {
            let reason = call
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("reverted");
            return Ok(Outcome::Reverted {
                call: i,
                reason: clip(reason),
            });
        }
        let mut protocol_transfers = Vec::new();
        let mut synthetic_transfers = Vec::new();
        for log in call
            .get("logs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let emitter = addr(log.get("address").and_then(Value::as_str))?;
            let topics: Vec<&str> = log
                .get("topics")
                .and_then(Value::as_array)
                .map(|t| t.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            match topics.first().map(|t| t.to_ascii_lowercase()) {
                Some(t) if t == TRANSFER && topics.len() == 3 => {
                    let amount = word(log.get("data").and_then(Value::as_str))?;
                    let (from, to) = (topic_addr(topics[1])?, topic_addr(topics[2])?);
                    match emitter {
                        NATIVE_LOG => protocol_transfers.push((from, to, amount)),
                        ETH_EMITTER => synthetic_transfers.push((from, to, amount)),
                        _ => record_transfer(&mut flows, emitter, from, to, amount),
                    }
                }
                Some(t) if (t == APPROVAL || t == APPROVAL_FOR_ALL) && topics.len() == 3 => {
                    approvals.push((emitter, topic_addr(topics[1])?, topic_addr(topics[2])?));
                }
                _ => {}
            }
        }
        // Some nodes emit both forms for the same call. Compare the full lists, including
        // repeated transfers, before counting either as one set of ETH movements.
        if !protocol_transfers.is_empty() && !synthetic_transfers.is_empty() {
            protocol_transfers.sort_unstable();
            synthetic_transfers.sort_unstable();
            if protocol_transfers != synthetic_transfers {
                return Err(anyhow!(
                    "native ETH transfer logs disagree in call {}",
                    i + 1
                ));
            }
        }
        let native_transfers = if protocol_transfers.is_empty() {
            synthetic_transfers
        } else {
            protocol_transfers
        };
        for (from, to, amount) in native_transfers {
            record_transfer(&mut flows, ETH_EMITTER, from, to, amount);
        }
    }
    let movements = flows
        .into_iter()
        .filter_map(|(k, (gain, loss))| match gain.cmp(&loss) {
            std::cmp::Ordering::Greater => Some((k, Delta::In(gain - loss))),
            std::cmp::Ordering::Less => Some((k, Delta::Out(loss - gain))),
            std::cmp::Ordering::Equal => None,
        })
        .collect();
    Ok(Outcome::Ran(Effects {
        block: number,
        movements,
        approvals,
    }))
}

fn record_transfer(flows: &mut Flows, emitter: Address, from: Address, to: Address, amount: U256) {
    let from = flows.entry((emitter, from)).or_default();
    from.1 = from.1.saturating_add(amount);
    let to = flows.entry((emitter, to)).or_default();
    to.0 = to.0.saturating_add(amount);
}

/// What the request asks for: the payer pays each payee, per asset, and nothing else moves.
pub fn expected(txs: &[ResolvedTx], net: &Network) -> Movements {
    let mut flows = Flows::new();
    for tx in txs {
        let emitter = match tx.asset {
            Asset::Eth => ETH_EMITTER,
            Asset::Token(t) => tx
                .token
                .or_else(|| cast::token_address(net, t))
                .unwrap_or(Address::ZERO),
        };
        record_transfer(
            &mut flows,
            emitter,
            tx.payer_address,
            tx.payee_address,
            tx.amount_wei,
        );
    }
    flows
        .into_iter()
        .filter_map(|(k, (gain, loss))| match gain.cmp(&loss) {
            std::cmp::Ordering::Greater => Some((k, Delta::In(gain - loss))),
            std::cmp::Ordering::Less => Some((k, Delta::Out(loss - gain))),
            std::cmp::Ordering::Equal => None,
        })
        .collect()
}

/// How the simulation differs from what was asked: empty when it matches.
pub fn differences(
    expected: &Movements,
    effects: &Effects,
    net: &Network,
    name: &dyn Fn(Address) -> String,
) -> Vec<String> {
    let mut out = Vec::new();
    let keys: std::collections::BTreeSet<_> =
        expected.keys().chain(effects.movements.keys()).collect();
    for key in keys {
        let (want, got) = (expected.get(key), effects.movements.get(key));
        if want == got {
            continue;
        }
        let (emitter, who) = *key;
        let show = |d: Option<&Delta>| d.map_or("nothing".to_string(), |d| delta(net, emitter, *d));
        out.push(format!(
            "{} would {}, not {}",
            name(who),
            match got {
                None => "move nothing".to_string(),
                Some(d) => format!("change by {}", delta(net, emitter, *d)),
            },
            match want {
                None => "nothing".to_string(),
                Some(_) => show(want),
            }
        ));
    }
    for (token, owner, spender) in &effects.approvals {
        out.push(format!(
            "{} would let {} spend its {}",
            name(*owner),
            name(*spender),
            asset_name(net, *token)
        ));
    }
    out
}

/// The card's lines (D223): engine-written, from the simulation only.
pub fn lines(outcome: &Outcome, net: &Network, name: &dyn Fn(Address) -> String) -> Vec<String> {
    match outcome {
        Outcome::Ran(e) => {
            let mut out = vec![format!(
                "Simulated just now on {} (block {}); gas aside, only this moves:",
                net.name, e.block
            )];
            for ((emitter, who), d) in &e.movements {
                out.push(format!("{}: {}", name(*who), delta(net, *emitter, *d)));
            }
            if e.movements.is_empty() {
                out.push("nothing".into());
            }
            out
        }
        Outcome::Unavailable => vec![
            "Not simulated: this network's node can't simulate transactions (eth_simulateV1). The balance, gas and policy checks still ran.".into(),
        ],
        Outcome::Reverted { call, reason } => {
            vec![format!("Simulated: transaction {} would fail ({reason}).", call + 1)]
        }
    }
}

/// `+0.01 ETH`, `−5 USDC`, or units of a token the engine doesn't know.
fn delta(net: &Network, emitter: Address, d: Delta) -> String {
    let (sign, units) = match d {
        Delta::In(u) => ("+", u),
        Delta::Out(u) => ("−", u),
    };
    match asset_of(net, emitter) {
        Some(a) => format!("{sign}{}", a.show(units)),
        None => format!("{sign}{units} units of the token at {emitter:#x}"),
    }
}

fn asset_of(net: &Network, emitter: Address) -> Option<Asset> {
    if emitter == ETH_EMITTER {
        return Some(Asset::Eth);
    }
    TOKENS
        .iter()
        .find(|t| cast::token_address(net, t) == Some(emitter))
        .map(|t| Asset::Token(t))
}

fn asset_name(net: &Network, emitter: Address) -> String {
    asset_of(net, emitter).map_or_else(
        || format!("token at {emitter:#x}"),
        |a| a.symbol().to_string(),
    )
}

fn hex_u64(s: &str) -> Result<u64> {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).context("a block number")
}

fn addr(s: Option<&str>) -> Result<Address> {
    Address::from_str(s.ok_or_else(|| anyhow!("a log without an address"))?)
        .context("a log's address")
}

/// The address in the low 20 bytes of a 32-byte topic.
fn topic_addr(t: &str) -> Result<Address> {
    let h = t.trim_start_matches("0x");
    if h.len() != 64 {
        return Err(anyhow!("a topic that isn't 32 bytes"));
    }
    Address::from_str(&h[24..]).context("a topic's address")
}

fn word(s: Option<&str>) -> Result<U256> {
    let h = s.unwrap_or("0x").trim_start_matches("0x");
    if h.is_empty() {
        return Ok(U256::ZERO);
    }
    U256::from_str_radix(&h[..h.len().min(64)], 16).context("a transfer amount")
}

/// The node's reason, one short line of plain characters (it comes from the chain).
fn clip(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).take(160).collect();
    s.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAYER: Address = address!("1111111111111111111111111111111111111111");
    const PAYEE: Address = address!("2222222222222222222222222222222222222222");
    const THIEF: Address = address!("9999999999999999999999999999999999999999");

    fn net() -> Network {
        Network {
            name: "anvil",
            chain_id: 31337,
            rpc_url: "http://127.0.0.1:8545".into(),
        }
    }

    fn topic(a: Address) -> String {
        format!("0x{:0>64}", alloy_primitives::hex::encode(a))
    }

    fn transfer(emitter: Address, from: Address, to: Address, amount: u64) -> Value {
        json!({"address": format!("{emitter:#x}"), "topics": [TRANSFER, topic(from), topic(to)],
               "data": format!("0x{amount:064x}")})
    }

    fn answer(logs: Vec<Value>) -> Value {
        json!([{"number": "0x2a", "calls": [{"status": "0x1", "gasUsed": "0x5208", "logs": logs}]}])
    }

    fn eth_payment(amount: u64) -> ResolvedTx {
        let mut tx = crate::policy::tests::tx(1, 1, None, None);
        tx.payer_address = PAYER;
        tx.payee_address = PAYEE;
        tx.amount_wei = U256::from(amount);
        tx
    }

    fn short(a: Address) -> String {
        format!("{a:#x}")[..6].to_string()
    }

    // regression: D223
    #[test]
    fn an_honest_payment_matches_and_is_shown_as_it_moves() {
        let Outcome::Ran(e) =
            parse(&answer(vec![transfer(ETH_EMITTER, PAYER, PAYEE, 10)])).unwrap()
        else {
            panic!()
        };
        assert_eq!(e.block, 42);
        assert!(differences(&expected(&[eth_payment(10)], &net()), &e, &net(), &short).is_empty());
        let shown = lines(&Outcome::Ran(e), &net(), &short);
        assert_eq!(shown.len(), 3, "{shown:?}");
        assert!(shown[0].contains("block 42"));
    }

    // regression: D223
    #[test]
    fn protocol_eth_logs_match_the_payment_and_duplicate_traces_count_once() {
        let native = transfer(NATIVE_LOG, PAYER, PAYEE, 10);
        let trace = transfer(ETH_EMITTER, PAYER, PAYEE, 10);
        let want = expected(&[eth_payment(20)], &net());
        for logs in [
            vec![native.clone(), native.clone()],
            vec![trace.clone(), native.clone(), trace, native],
        ] {
            let Outcome::Ran(e) = parse(&answer(logs)).unwrap() else {
                panic!()
            };
            assert_eq!(e.movements, want);
        }
    }

    // regression: D223
    #[test]
    fn conflicting_native_eth_logs_fail_simulation() {
        let logs = vec![
            transfer(ETH_EMITTER, PAYER, PAYEE, 10),
            transfer(NATIVE_LOG, PAYER, THIEF, 10),
        ];
        assert!(parse(&answer(logs)).is_err());
    }

    // regression: D223
    #[test]
    fn money_to_anyone_else_or_a_different_amount_is_a_mismatch() {
        let want = expected(&[eth_payment(10)], &net());
        for logs in [
            // the payee gets less, a stranger gets the rest
            vec![
                transfer(ETH_EMITTER, PAYER, PAYEE, 7),
                transfer(ETH_EMITTER, PAYER, THIEF, 3),
            ],
            // the right payment, and a token leaves too
            vec![
                transfer(ETH_EMITTER, PAYER, PAYEE, 10),
                transfer(THIEF, PAYER, THIEF, 1),
            ],
            // nothing reaches the payee
            vec![],
        ] {
            let Outcome::Ran(e) = parse(&answer(logs)).unwrap() else {
                panic!()
            };
            assert!(!differences(&want, &e, &net(), &short).is_empty(), "{e:?}");
        }
    }

    // regression: D223
    #[test]
    fn an_approval_is_always_a_mismatch() {
        let approval = json!({"address": format!("{THIEF:#x}"), "topics": [APPROVAL, topic(PAYER), topic(THIEF)],
                              "data": format!("0x{:064x}", u64::MAX)});
        let Outcome::Ran(e) = parse(&answer(vec![
            transfer(ETH_EMITTER, PAYER, PAYEE, 10),
            approval,
        ]))
        .unwrap() else {
            panic!()
        };
        let d = differences(&expected(&[eth_payment(10)], &net()), &e, &net(), &short);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].contains("spend"));
    }

    // regression: D223
    #[test]
    fn money_through_a_contract_nets_out() {
        // A batch contract takes the ETH and pays it on: only the ends show.
        let batch = address!("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        let Outcome::Ran(e) = parse(&answer(vec![
            transfer(ETH_EMITTER, PAYER, batch, 10),
            transfer(ETH_EMITTER, batch, PAYEE, 10),
        ]))
        .unwrap() else {
            panic!()
        };
        assert!(differences(&expected(&[eth_payment(10)], &net()), &e, &net(), &short).is_empty());
    }

    // regression: D223
    #[test]
    fn a_failed_call_and_an_unsupported_node_are_told_apart() {
        let failed = json!([{"number": "0x1", "calls": [
            {"status": "0x1", "logs": []},
            {"status": "0x0", "logs": [], "error": {"message": "execution reverted\u{1b}[31m: paused"}}]}]);
        assert_eq!(
            parse(&failed).unwrap(),
            Outcome::Reverted {
                call: 1,
                reason: "execution reverted[31m: paused".into()
            }
        );
        assert!(unsupported(&anyhow!(
            "server returned an error response: error code -32601: Method not found"
        )));
        assert!(unsupported(&anyhow!(
            "the method eth_simulateV1 does not exist/is not available"
        )));
        assert!(!unsupported(&anyhow!("connection refused")));
        assert!(lines(&Outcome::Unavailable, &net(), &short)[0].starts_with("Not simulated"));
    }
}
