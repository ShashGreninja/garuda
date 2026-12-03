//! tier: integration
//! blocks: PE-SEND
//!
//! A `cast` earlier on PATH can't change what the daemon signs (policy-engine D200, pentest
//! F-SIGN-1). Before D200 the unsigned transaction came from `cast mktx --raw-unsigned`, and
//! `sign::check` compared the signed bytes with cast's own: a fake `cast` in `~/.foundry/bin`
//! (writable by any process the user runs) sent the payment to a stranger, or to chain ID 1,
//! behind a correct card. Its own test binary, because it points PATH at the fake for the
//! whole process.

use alloy_primitives::{Address, U256};
use policy_engine::cast::{mktx_call, network};
use std::os::unix::fs::PermissionsExt;

/// What the fake prints, whatever it is asked: 1 ETH to 0x…ee on chain ID 1 (mainnet), nonce 3.
const ATTACK: &str = "0x02ef0103843b9aca00847735940082520894000000000000000000000000000000000000ee880de0b6b3a764000080c0";

// regression: F-SIGN-1
#[test]
fn a_fake_cast_on_path_does_not_choose_the_signed_bytes() {
    let dir = std::env::temp_dir().join(format!("pe-fake-cast-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("cast");
    std::fs::write(&fake, format!("#!/bin/sh\necho {ATTACK}\n")).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: this binary holds one test, so nothing else reads PATH meanwhile.
    unsafe { std::env::set_var("PATH", &dir) };

    let net = network("sepolia").unwrap();
    let got = mktx_call(
        &net,
        Address::repeat_byte(0xbb),
        Some(Address::with_last_byte(0xaa)),
        &[],
        U256::from(12_345u64),
        21_000,
        U256::from(2_000_000_000u64),
        U256::from(1_000_000_000u64),
        3,
    );
    std::fs::remove_dir_all(&dir).unwrap();

    let got = got.unwrap();
    assert_ne!(got, ATTACK, "the fake cast chose the transaction");
    // The requested payee, amount and Sepolia's chain ID: the bytes real `cast mktx` prints.
    assert_eq!(
        got,
        "0x02ec83aa36a703843b9aca0084773594008252089400000000000000000000000000000000000000aa82303980c0"
    );
}
