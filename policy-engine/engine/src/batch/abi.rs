//! f020202. Contract bytecode compiled into the engine, and calldata encoding.
//!
//! The hex files are `forge inspect` output for `policy-engine/contracts` (solc 0.8.30, pinned
//! in its foundry.toml). `tests/batch_anvil.rs` rebuilds them with forge and fails if they
//! differ, so the engine never deploys code that isn't the reviewed source.

use alloy_primitives::{Address, B256, U256, address, hex, keccak256};

pub const BATCH_PAYER_INIT: &str = include_str!("../../../contracts/bytecode/BatchPayer.hex");
pub const BATCH_EXECUTOR_INIT: &str = include_str!("../../../contracts/bytecode/BatchExecutor.hex");
pub const BATCH_EXECUTOR_RUNTIME: &str =
    include_str!("../../../contracts/bytecode/BatchExecutor.runtime.hex");
pub const RECURRING_INIT: &str = include_str!("../../../contracts/bytecode/RecurringPayment.hex");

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
