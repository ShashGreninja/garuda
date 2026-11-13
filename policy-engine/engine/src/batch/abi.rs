//! f020202. Contract bytecode compiled into the engine, and calldata encoding.
//!
//! The hex files are `forge inspect` output for `policy-engine/contracts` (solc 0.8.30, pinned
//! in its foundry.toml). `tests/batch_anvil.rs` rebuilds them with forge and fails if they
//! differ, so the engine never deploys code that isn't the reviewed source.

use alloy_primitives::{Address, B256, U256, address, hex, keccak256};

pub const BATCH_PAYER_INIT: &str = include_str!("../../../contracts/bytecode/BatchPayer.hex");
/// f020203: a recorded BatchPayer must have exactly this runtime code to be used for
/// `payChunk`; one deployed before `payChunk` existed has a different hash.
pub const BATCH_PAYER_RUNTIME: &str =
    include_str!("../../../contracts/bytecode/BatchPayer.runtime.hex");
pub const BATCH_EXECUTOR_INIT: &str = include_str!("../../../contracts/bytecode/BatchExecutor.hex");
pub const BATCH_EXECUTOR_RUNTIME: &str =
    include_str!("../../../contracts/bytecode/BatchExecutor.runtime.hex");
pub const RECURRING_INIT: &str = include_str!("../../../contracts/bytecode/RecurringPayment.hex");
/// The daemon's recurring delegate: a payer delegates to it once and its payees collect.
pub const MANDATE_EXECUTOR_INIT: &str =
    include_str!("../../../contracts/bytecode/MandateExecutor.hex");
pub const MANDATE_EXECUTOR_RUNTIME: &str =
    include_str!("../../../contracts/bytecode/MandateExecutor.runtime.hex");
/// daemon-recurring commit 2: one per payer, paying mandates from a deposit when the
/// engine's executor key calls `runDue`.
pub const RECURRING_PAYER_INIT: &str =
    include_str!("../../../contracts/bytecode/RecurringPayer.hex");
pub const RECURRING_PAYER_RUNTIME: &str =
    include_str!("../../../contracts/bytecode/RecurringPayer.runtime.hex");

/// `pay(address[],uint256[])`
pub const PAY_SELECTOR: [u8; 4] = [0x08, 0x4c, 0xe7, 0x08];
/// `owner()`
pub const OWNER_SELECTOR: [u8; 4] = [0x8d, 0xa5, 0xcb, 0x5b];

/// The deterministic CREATE2 deployer (Arachnid's), present on Sepolia and on anvil, so the
/// shared BatchExecutor has one address per chain that anyone can verify.
pub const CREATE2_DEPLOYER: Address = address!("4e59b44847b379578588920cA78FbF26c0B4956C");
pub const EXECUTOR_SALT: B256 = B256::ZERO;

/// EIP-7702 delegation indicator: an account delegated to `x` has code `0xef0100 || x`.
pub fn delegation_code(target: Address) -> Vec<u8> {
    let mut code = vec![0xef, 0x01, 0x00];
    code.extend_from_slice(target.as_slice());
    code
}

pub fn bytes(hex_str: &str) -> Vec<u8> {
    hex::decode(hex_str.trim()).expect("embedded bytecode is valid hex")
}

pub fn executor_address() -> Address {
    CREATE2_DEPLOYER.create2(EXECUTOR_SALT, keccak256(bytes(BATCH_EXECUTOR_INIT)))
}

/// Calldata for the CREATE2 deployer: salt followed by init code.
pub fn executor_deploy_calldata() -> Vec<u8> {
    let mut data = EXECUTOR_SALT.to_vec();
    data.extend(bytes(BATCH_EXECUTOR_INIT));
    data
}

/// The shared MandateExecutor's address on every chain (CREATE2, salt 0).
pub fn mandate_executor_address() -> Address {
    CREATE2_DEPLOYER.create2(EXECUTOR_SALT, keccak256(bytes(MANDATE_EXECUTOR_INIT)))
}

/// Calldata for the CREATE2 deployer that deploys the MandateExecutor.
pub fn mandate_executor_deploy_calldata() -> Vec<u8> {
    let mut data = EXECUTOR_SALT.to_vec();
    data.extend(bytes(MANDATE_EXECUTOR_INIT));
    data
}

/// `MandateLib.Mandate`, as `addMandates` takes it.
pub const ADD_MANDATES_SIG: &str =
    "addMandates((address,uint128,uint128,uint32,uint32,uint32,uint32,bool,bool)[])";
pub const MANDATE_ADDED_SIG: &str =
    "MandateAdded(uint256,address,uint128,uint128,uint32,uint32,uint32)";
pub const MANDATE_CHANGED_SIG: &str = "MandateChanged(uint256,uint8)";
pub const CYCLE_PAID_SIG: &str = "CyclePaid(uint256,address,uint32,uint32,uint256)";
pub const CYCLES_SKIPPED_SIG: &str = "CyclesSkipped(uint256,uint32,uint32)";
/// RecurringPayer: `addMandates(list, terms)`, terms = (alignDays, skipMissed).
pub const RP_ADD_MANDATES_SIG: &str =
    "addMandates((address,uint128,uint128,uint32,uint32,uint32,uint32,bool,bool)[],(uint8,bool))";
pub const RUN_DUE_SIG: &str = "runDue(uint256[])";
pub const DUE_NOW_SIG: &str = "dueNow(uint256)";
pub const WITHDRAW_SIG: &str = "withdraw(uint256)";
pub const SET_EXECUTOR_SIG: &str = "setExecutor(address)";
pub const CYCLE_UNPAID_SIG: &str = "CycleUnpaid(uint256,uint32,uint32,uint8)";
pub const DEPOSITED_SIG: &str = "Deposited(address,uint256)";
pub const WITHDRAWN_SIG: &str = "Withdrawn(uint256)";
pub const EXECUTOR_SET_SIG: &str = "ExecutorSet(address)";
/// RecurringPayer numbers its mandates from here (`FIRST_ID`), above any MandateExecutor id.
pub const RP_FIRST_ID: u64 = 1_000_001;
/// `every` for a monthly mandate (`MandateLib.MONTHLY`); any other value is days.
pub const MONTHLY: u32 = 0;

/// One mandate for `addMandates`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMandate {
    pub payee: Address,
    pub amount: U256,
    pub cap: U256,
    /// Days since 1970-01-01 (UTC).
    pub start: u32,
    pub every: u32,
    pub count: u32,
}

fn word_u(v: U256) -> [u8; 32] {
    v.to_be_bytes::<32>()
}

/// ABI encoding of `addMandates(list)`: an array of static tuples, nine words each. With
/// `terms` it is RecurringPayer's `addMandates(list, (alignDays, skipMissed))`.
pub fn add_mandates_calldata(list: &[NewMandate], terms: Option<(u8, bool)>) -> Vec<u8> {
    let w = |n: u64| word_u(U256::from(n));
    let mut out = match terms {
        None => {
            let mut o = selector(ADD_MANDATES_SIG).to_vec();
            o.extend_from_slice(&w(32));
            o
        }
        Some((align, skip)) => {
            let mut o = selector(RP_ADD_MANDATES_SIG).to_vec();
            o.extend_from_slice(&w(3 * 32));
            o.extend_from_slice(&w(u64::from(align)));
            o.extend_from_slice(&w(u64::from(skip)));
            o
        }
    };
    out.extend_from_slice(&w(list.len() as u64));
    for m in list {
        out.extend_from_slice(B256::left_padding_from(m.payee.as_slice()).as_slice());
        out.extend_from_slice(&word_u(m.amount));
        out.extend_from_slice(&word_u(m.cap));
        for v in [m.start, m.every, m.count, 0] {
            out.extend_from_slice(&w(u64::from(v)));
        }
        // paused, cancelled: ignored by the contract.
        out.extend_from_slice(&w(0));
        out.extend_from_slice(&w(0));
    }
    out
}

/// `runDue(ids)`.
pub fn run_due_calldata(ids: &[u64]) -> Vec<u8> {
    let mut out = selector(RUN_DUE_SIG).to_vec();
    out.extend_from_slice(&word_u(U256::from(32u64)));
    out.extend_from_slice(&word_u(U256::from(ids.len())));
    for id in ids {
        out.extend_from_slice(&word_u(U256::from(*id)));
    }
    out
}

/// Init code deploying a RecurringPayer whose executor is `executor`.
pub fn recurring_payer_init(executor: Address) -> Vec<u8> {
    let mut out = bytes(RECURRING_PAYER_INIT);
    out.extend_from_slice(B256::left_padding_from(executor.as_slice()).as_slice());
    out
}

/// One-word calls: `withdraw(amount)`, `setExecutor(addr)`.
pub fn word_call(sig: &str, v: U256) -> Vec<u8> {
    let mut out = selector(sig).to_vec();
    out.extend_from_slice(&word_u(v));
    out
}

/// Calldata of a one-argument self-call such as `pause(uint256)`.
pub fn mandate_call(sig: &str, id: u64, flag: Option<bool>) -> Vec<u8> {
    let mut out = selector(sig).to_vec();
    out.extend_from_slice(&word_u(U256::from(id)));
    if let Some(f) = flag {
        out.extend_from_slice(&word_u(U256::from(f as u64)));
    }
    out
}

/// ABI encoding of `pay(address[] to, uint256[] amounts)`.
pub fn pay_calldata(payments: &[(Address, U256)]) -> Vec<u8> {
    let n = payments.len();
    let word = |v: U256| v.to_be_bytes::<32>();
    let mut out = Vec::with_capacity(super::plan::calldata_len(n) as usize);
    out.extend_from_slice(&PAY_SELECTOR);
    // Head: offsets of the two dynamic arrays, measured from the start of the arguments.
    out.extend_from_slice(&word(U256::from(64u64)));
    out.extend_from_slice(&word(U256::from(64 + 32 + 32 * n as u64)));
    out.extend_from_slice(&word(U256::from(n as u64)));
    for (to, _) in payments {
        out.extend_from_slice(B256::left_padding_from(to.as_slice()).as_slice());
    }
    out.extend_from_slice(&word(U256::from(n as u64)));
    for (_, amount) in payments {
        out.extend_from_slice(&word(*amount));
    }
    out
}

/// f020203. True when `code` is today's BatchPayer (the one with `payChunk`) owned by
/// `owner`. forge's runtime bytecode leaves the immutable `owner` as zero words, so the
/// owner's padded word is zeroed in the deployed code before comparing; it must appear.
pub fn is_current_batch_payer(code: &[u8], owner: Address) -> bool {
    is_runtime_owned_by(code, BATCH_PAYER_RUNTIME, owner)
}

/// `is_current_batch_payer` for the RecurringPayer.
pub fn is_recurring_payer(code: &[u8], owner: Address) -> bool {
    is_runtime_owned_by(code, RECURRING_PAYER_RUNTIME, owner)
}

fn is_runtime_owned_by(code: &[u8], runtime_hex: &str, owner: Address) -> bool {
    let word = B256::left_padding_from(owner.as_slice());
    let runtime = bytes(runtime_hex);
    if code.len() != runtime.len() {
        return false;
    }
    let mut norm = code.to_vec();
    let mut found = false;
    let mut i = 0;
    while i + 32 <= norm.len() {
        if norm[i..i + 32] == word[..] && runtime[i..i + 32] == [0u8; 32] {
            norm[i..i + 32].fill(0);
            found = true;
            i += 32;
        } else {
            i += 1;
        }
    }
    found && norm == runtime
}

/// f020203. `payChunk(bytes32,address[],uint256[],bool)`, on both BatchPayer and BatchExecutor.
pub const PAY_CHUNK_SIG: &str = "payChunk(bytes32,address[],uint256[],bool)";
pub const CHUNK_PAID_SIG: &str = "ChunkPaid(bytes32,uint256,uint256,uint256)";
pub const PAYMENT_FAILED_SIG: &str = "PaymentFailed(bytes32,uint256,address,uint256)";
/// D96. `payTokenChunk(bytes32,address,address[],uint256[],bool)`, on both contracts.
pub const PAY_TOKEN_CHUNK_SIG: &str = "payTokenChunk(bytes32,address,address[],uint256[],bool)";
pub const TOKEN_CHUNK_PAID_SIG: &str = "TokenChunkPaid(bytes32,address,uint256,uint256,uint256)";
pub const TOKEN_PAYMENT_FAILED_SIG: &str = "TokenPaymentFailed(bytes32,uint256,address,uint256)";

pub fn selector(sig: &str) -> [u8; 4] {
    let h = keccak256(sig.as_bytes());
    [h[0], h[1], h[2], h[3]]
}

/// ABI encoding of `payChunk(chunk, to, amounts, atomic)`.
pub fn pay_chunk_calldata(chunk: B256, payments: &[(Address, U256)], atomic: bool) -> Vec<u8> {
    let n = payments.len() as u64;
    let word = |v: U256| v.to_be_bytes::<32>();
    let mut out = Vec::with_capacity(pay_chunk_calldata_len(payments.len()) as usize);
    out.extend_from_slice(&selector(PAY_CHUNK_SIG));
    out.extend_from_slice(chunk.as_slice());
    // Head: chunk, offset of `to`, offset of `amounts`, atomic (4 words = 128 bytes).
    out.extend_from_slice(&word(U256::from(128u64)));
    out.extend_from_slice(&word(U256::from(128 + 32 + 32 * n)));
    out.extend_from_slice(&word(U256::from(atomic as u64)));
    out.extend_from_slice(&word(U256::from(n)));
    for (to, _) in payments {
        out.extend_from_slice(B256::left_padding_from(to.as_slice()).as_slice());
    }
    out.extend_from_slice(&word(U256::from(n)));
    for (_, amount) in payments {
        out.extend_from_slice(&word(*amount));
    }
    out
}

/// ABI encoding of `payTokenChunk(chunk, token, to, amounts, atomic)` (D96).
pub fn pay_token_chunk_calldata(
    chunk: B256,
    token: Address,
    payments: &[(Address, U256)],
    atomic: bool,
) -> Vec<u8> {
    let n = payments.len() as u64;
    let word = |v: U256| v.to_be_bytes::<32>();
    let mut out = Vec::with_capacity(pay_chunk_calldata_len(payments.len()) as usize + 32);
    out.extend_from_slice(&selector(PAY_TOKEN_CHUNK_SIG));
    out.extend_from_slice(chunk.as_slice());
    out.extend_from_slice(B256::left_padding_from(token.as_slice()).as_slice());
    // Head: chunk, token, offset of `to`, offset of `amounts`, atomic (5 words = 160 bytes).
    out.extend_from_slice(&word(U256::from(160u64)));
    out.extend_from_slice(&word(U256::from(160 + 32 + 32 * n)));
    out.extend_from_slice(&word(U256::from(atomic as u64)));
    out.extend_from_slice(&word(U256::from(n)));
    for (to, _) in payments {
        out.extend_from_slice(B256::left_padding_from(to.as_slice()).as_slice());
    }
    out.extend_from_slice(&word(U256::from(n)));
    for (_, amount) in payments {
        out.extend_from_slice(&word(*amount));
    }
    out
}

/// ERC-20 `transfer(to, amount)` and `approve(spender, amount)` calldata.
pub fn erc20_call(sig: &str, who: Address, amount: U256) -> Vec<u8> {
    let mut out = selector(sig).to_vec();
    out.extend_from_slice(B256::left_padding_from(who.as_slice()).as_slice());
    out.extend_from_slice(&amount.to_be_bytes::<32>());
    out
}

pub const TRANSFER_SIG: &str = "transfer(address,uint256)";
pub const APPROVE_SIG: &str = "approve(address,uint256)";
/// An `approve` estimated while the allowance is 0 can run when it isn't, which costs more:
/// never give one less than this.
pub const APPROVE_GAS_FLOOR: u64 = 60_000;

/// Selector, 4 head words, two lengths, 64 bytes a payee.
pub fn pay_chunk_calldata_len(k: usize) -> u64 {
    4 + 6 * 32 + 64 * k as u64
}

/// What a chunk's logs say happened, read only from logs emitted by `emitter` (the
/// BatchPayer, or the delegated account itself) under this chunk's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkOutcome {
    pub paid: u64,
    /// Indices into the chunk's list.
    pub failed: Vec<u64>,
    /// The same payments' payees, from the same logs.
    pub failed_payees: Vec<Address>,
}

pub fn chunk_outcome(
    logs: &[super::chain::Log],
    emitter: Address,
    chunk: B256,
) -> Option<ChunkOutcome> {
    // ETH and token chunks (D96) log the same words under their own events.
    let paid_topics = [CHUNK_PAID_SIG, TOKEN_CHUNK_PAID_SIG].map(|s| keccak256(s.as_bytes()));
    let failed_topics =
        [PAYMENT_FAILED_SIG, TOKEN_PAYMENT_FAILED_SIG].map(|s| keccak256(s.as_bytes()));
    let word = |d: &[u8], i: usize| -> Option<U256> {
        d.get(i * 32..(i + 1) * 32).map(U256::from_be_slice)
    };
    let mut summary = None;
    let mut failed = Vec::new();
    let mut failed_payees = Vec::new();
    for l in logs {
        if l.address != emitter || l.topics.get(1) != Some(&chunk) {
            continue;
        }
        let topic = l.topics.first();
        if topic.is_some_and(|t| paid_topics.contains(t)) {
            let paid = word(&l.data, 0)?;
            let nfail = word(&l.data, 1)?;
            summary = Some((u64::try_from(paid).ok()?, u64::try_from(nfail).ok()?));
        } else if topic.is_some_and(|t| failed_topics.contains(t)) {
            failed.push(u64::try_from(word(&l.data, 0)?).ok()?);
            failed_payees.push(Address::from_word(word(&l.data, 1)?.into()));
        }
    }
    let (paid, nfail) = summary?;
    // The summary and the individual failure logs must agree, or the receipt is not trusted.
    (nfail == failed.len() as u64).then_some(ChunkOutcome {
        paid,
        failed,
        failed_payees,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executor_address_is_the_documented_one() {
        // ARCHITECTURE.md and ISSUES.md I13 name this address; it moves with the bytecode
        // (D49 added `payChunk`, D96 `payTokenChunk`). `cast create2 --deployer <CREATE2_DEPLOYER> --salt 0x00..00
        // --init-code <BatchExecutor.hex>` gives the same.
        assert_eq!(
            executor_address(),
            address!("5deE2a7E82Ae82593E1C5AF670647EBedE88883d")
        );
    }

    #[test]
    fn pay_chunk_calldata_matches_cast_abi_encoding() {
        // `cast calldata "payChunk(bytes32,address[],uint256[],bool)" 0x..07 "[0x..01,0x..02]" "[5,7]" false`
        let a = Address::with_last_byte(1);
        let b = Address::with_last_byte(2);
        let got = hex::encode(pay_chunk_calldata(
            B256::with_last_byte(7),
            &[(a, U256::from(5u64)), (b, U256::from(7u64))],
            false,
        ));
        let want = concat!(
            "9d742208",
            "0000000000000000000000000000000000000000000000000000000000000007",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "00000000000000000000000000000000000000000000000000000000000000e0",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000005",
            "0000000000000000000000000000000000000000000000000000000000000007",
        );
        assert_eq!(got, want);
        assert_eq!(
            pay_chunk_calldata(B256::ZERO, &[(a, U256::from(1u64)); 10], true).len() as u64,
            pay_chunk_calldata_len(10)
        );
    }

    #[test]
    fn token_calldata_matches_cast_abi_encoding() {
        // `cast calldata "payTokenChunk(bytes32,address,address[],uint256[],bool)" 0x..07 0x..09
        //   "[0x..01,0x..02]" "[5,7]" true` and `cast calldata "transfer(address,uint256)" 0x..01 5`
        let a = Address::with_last_byte(1);
        let b = Address::with_last_byte(2);
        let got = hex::encode(pay_token_chunk_calldata(
            B256::with_last_byte(7),
            Address::with_last_byte(9),
            &[(a, U256::from(5u64)), (b, U256::from(7u64))],
            true,
        ));
        let w = |v: &str| format!("{v:0>64}");
        let want = ["7", "9", "a0", "100", "1", "2", "1", "2", "2", "5", "7"]
            .map(w)
            .concat();
        assert_eq!(got, format!("82a1e2f8{want}"));
        assert_eq!(
            hex::encode(erc20_call(TRANSFER_SIG, a, U256::from(5u64))),
            format!("a9059cbb{}{}", w("1"), w("5"))
        );
    }

    #[test]
    fn chunk_outcome_reads_only_this_chunk_from_this_emitter() {
        use super::super::chain::Log;
        let me = Address::with_last_byte(0xaa);
        let chunk = B256::with_last_byte(1);
        let words = |ws: &[u64]| -> Vec<u8> {
            ws.iter()
                .flat_map(|w| U256::from(*w).to_be_bytes::<32>())
                .collect()
        };
        let log = |addr, topic: &str, ch, data| Log {
            address: addr,
            topics: vec![keccak256(topic.as_bytes()), ch],
            data,
        };
        let logs = vec![
            log(me, PAYMENT_FAILED_SIG, chunk, words(&[1, 9, 4])),
            log(me, CHUNK_PAID_SIG, chunk, words(&[2, 1, 4])),
            // Another chunk, and a look-alike from someone else: both ignored.
            log(
                me,
                CHUNK_PAID_SIG,
                B256::with_last_byte(2),
                words(&[9, 0, 0]),
            ),
            log(
                Address::with_last_byte(1),
                PAYMENT_FAILED_SIG,
                chunk,
                words(&[0, 9, 1]),
            ),
        ];
        assert_eq!(
            chunk_outcome(&logs, me, chunk),
            Some(ChunkOutcome {
                paid: 2,
                failed: vec![1],
                failed_payees: vec![Address::with_last_byte(9)],
            })
        );
        // No summary, or a summary that disagrees with the failure logs: not trusted.
        assert_eq!(chunk_outcome(&logs[..1], me, chunk), None);
        let bad = vec![log(me, CHUNK_PAID_SIG, chunk, words(&[1, 2, 0]))];
        assert_eq!(chunk_outcome(&bad, me, chunk), None);
    }

    #[test]
    fn pay_calldata_matches_cast_abi_encoding() {
        // `cast calldata "pay(address[],uint256[])" "[0x..01,0x..02]" "[5,7]"`
        let a = Address::with_last_byte(1);
        let b = Address::with_last_byte(2);
        let got = hex::encode(pay_calldata(&[
            (a, U256::from(5u64)),
            (b, U256::from(7u64)),
        ]));
        let want = concat!(
            "084ce708",
            "0000000000000000000000000000000000000000000000000000000000000040",
            "00000000000000000000000000000000000000000000000000000000000000a0",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000005",
            "0000000000000000000000000000000000000000000000000000000000000007",
        );
        assert_eq!(got, want);
        assert_eq!(
            pay_calldata(&[(a, U256::from(1u64)); 10]).len() as u64,
            super::super::plan::calldata_len(10)
        );
    }

    #[test]
    fn selectors_are_the_keccak_of_their_signatures() {
        assert_eq!(keccak256("pay(address[],uint256[])")[..4], PAY_SELECTOR);
        assert_eq!(keccak256("owner()")[..4], OWNER_SELECTOR);
    }

    #[test]
    fn embedded_bytecode_decodes_and_executor_address_is_stable() {
        for code in [
            BATCH_PAYER_INIT,
            BATCH_EXECUTOR_INIT,
            BATCH_EXECUTOR_RUNTIME,
            RECURRING_INIT,
        ] {
            assert!(!bytes(code).is_empty());
        }
        assert_eq!(executor_address(), executor_address());
        assert_eq!(delegation_code(executor_address()).len(), 23);
    }

    /// Same bytes as `cast calldata`, when Foundry is installed (the anvil tests need it).
    #[test]
    fn add_mandates_calldata_matches_cast() {
        let a = Address::repeat_byte(0x11);
        let list = [
            NewMandate {
                payee: a,
                amount: U256::from(5u64),
                cap: U256::from(6u64),
                start: 20_000,
                every: 7,
                count: 4,
            },
            NewMandate {
                payee: Address::repeat_byte(0x22),
                amount: U256::from(1u64),
                cap: U256::from(1u64),
                start: 20_001,
                every: MONTHLY,
                count: 12,
            },
        ];
        let Ok(out) = std::process::Command::new("cast")
            .args([
                "calldata",
                ADD_MANDATES_SIG,
                &format!(
                    "[({a},5,6,20000,7,4,0,false,false),({},1,1,20001,0,12,0,false,false)]",
                    Address::repeat_byte(0x22)
                ),
            ])
            .output()
        else {
            return;
        };
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let want = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(
            format!("0x{}", hex::encode(add_mandates_calldata(&list, None))),
            want
        );
        let out = std::process::Command::new("cast")
            .args([
                "calldata",
                RP_ADD_MANDATES_SIG,
                &format!("[({a},5,6,20000,7,4,0,false,false)]"),
                "(3,true)",
            ])
            .output()
            .unwrap();
        assert_eq!(
            format!(
                "0x{}",
                hex::encode(add_mandates_calldata(&list[..1], Some((3, true))))
            ),
            String::from_utf8_lossy(&out.stdout).trim()
        );
        let out = std::process::Command::new("cast")
            .args(["calldata", RUN_DUE_SIG, "[1000001,1000002]"])
            .output()
            .unwrap();
        assert_eq!(
            format!(
                "0x{}",
                hex::encode(run_due_calldata(&[1_000_001, 1_000_002]))
            ),
            String::from_utf8_lossy(&out.stdout).trim()
        );
        let mut pause = selector("pause(uint256)").to_vec();
        pause.extend_from_slice(&U256::from(3u64).to_be_bytes::<32>());
        assert_eq!(mandate_call("pause(uint256)", 3, None), pause);
    }
}
