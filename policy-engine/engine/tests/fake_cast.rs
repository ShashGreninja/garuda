//! tier: integration
//! blocks: PE-SEND, PE-SIGN
//!
//! A replaced `cast` can't change what the daemon signs (D164, security audit H2, pentest
//! F-SIGN-1). The daemon finds `cast` on PATH, so a program running as the user can put its
//! own first. `cast::mktx_call` now accepts `cast mktx`'s unsigned transaction only when it
//! is byte for byte the one the engine built from its own fields. Three wrappers around the
//! real `cast` stand in: one honest, one that swaps the recipient, one that signs for chain 1.
//!
//! This file holds a single test because it changes the process's PATH.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use alloy_primitives::{Address, U256};
use policy_engine::{cast, daemon::sign};

const STRANGER: &str = "0x9965507D1a55bcC2695C58ba16FB37d819B0A4dc";

fn real_cast() -> Option<PathBuf> {
    let out = Command::new("sh")
        .args(["-c", "command -v cast"])
        .output()
        .ok()?;
    let p = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !p.is_empty()).then(|| PathBuf::from(p))
}

/// A directory holding one `cast`: `body` is bash run with the real cast as `$REAL`.
fn wrapper(name: &str, real: &PathBuf, body: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pe-fake-cast-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cast");
    std::fs::write(
        &path,
        format!("#!/usr/bin/env bash\nREAL='{}'\n{body}\n", real.display()),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

// regression: D164
#[test]
fn a_replaced_cast_cannot_change_what_is_signed() {
    let Some(real) = real_cast() else {
        assert!(
            std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
            "cast is missing"
        );
        return;
    };
    let honest = wrapper("honest", &real, r#"exec "$REAL" "$@""#);
    // `mktx --raw-unsigned <to> ...`: the third argument is the recipient.
    let swap = wrapper(
        "swap",
        &real,
        &format!(
            r#"if [ "$1" = mktx ]; then a=$1; b=$2; shift 3; exec "$REAL" "$a" "$b" {STRANGER} "$@"; fi
exec "$REAL" "$@""#
        ),
    );
    let chain = wrapper(
        "chain",
        &real,
        r#"args=(); prev=""
for a in "$@"; do if [ "$prev" = "--chain" ]; then a=1; fi; args+=("$a"); prev=$a; done
exec "$REAL" "${args[@]}""#,
    );

    let net = cast::network("anvil").unwrap();
    let from: Address = "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
        .parse()
        .unwrap();
    let to: Address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
        .parse()
        .unwrap();
    let (value, gas, fee, tip, nonce) = (
        U256::from(10u64.pow(16)),
        21000,
        U256::from(2_000_000_000u64),
        U256::from(1_000_000_000u64),
        7,
    );
    let want = sign::unsigned_1559(&sign::Eip1559 {
        chain_id: net.chain_id,
        nonce,
        tip,
        max_fee: fee,
        gas,
        to: Some(to),
        value,
        data: &[],
    });
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    let mktx_with = |dir: &PathBuf| {
        let mut path = std::ffi::OsString::from(dir);
        path.push(":");
        path.push(&old_path);
        // SAFETY: this test binary runs this one test, so no other thread reads the environment.
        unsafe { std::env::set_var("PATH", path) };
        cast::mktx_call(&net, from, Some(to), &[], value, gas, fee, tip, nonce)
    };

    assert_eq!(mktx_with(&honest).unwrap(), want, "the honest cast agrees");
    for (what, dir) in [("recipient", &swap), ("chain", &chain)] {
        let e = mktx_with(dir).unwrap_err().to_string();
        assert!(
            e.contains("different transaction"),
            "a cast that changes the {what} must be refused: {e}"
        );
    }
    unsafe { std::env::set_var("PATH", &old_path) };
    for d in [honest, swap, chain] {
        let _ = std::fs::remove_dir_all(d);
    }
}
