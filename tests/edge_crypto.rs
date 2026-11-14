//! Edge cases of the one place a key is decrypted (`daemon/sign.rs`, D74) and of the policy
//! password hash. Every case here is a control that HELD.

use policy_engine::daemon::sign;
use policy_engine::password;
use serde_json::Value;

fn keystore(pw: &str) -> Value {
    serde_json::from_slice(&sign::new_keystore(pw).unwrap().0).unwrap()
}

#[test]
fn edge_keystore_round_trip_and_wrong_password() {
    let (bytes, addr) = sign::new_keystore("right-password").unwrap();
    let key = sign::unlock(&bytes, "right-password").unwrap().expect("unlocks");
    assert_eq!(sign::address_of(&key), addr);
    assert!(sign::unlock(&bytes, "wrong").unwrap().is_none(), "a wrong password is None, not an error");
    assert!(sign::unlock(&bytes, "").unwrap().is_none());
}

#[test]
fn edge_hostile_scrypt_parameters_are_refused_before_scrypt_runs() {
    // Each would make the daemon spend GiBs or minutes (BUG-01 of the first pentest).
    for (field, v) in [
        ("n", 1u64 << 31),
        ("n", 3),    // not a power of two
        ("n", 1),
        ("r", 33),
        ("r", 0),
        ("p", 9),
        ("dklen", 64),
    ] {
        let mut ks = keystore("pw");
        ks["crypto"]["kdfparams"][field] = Value::from(v);
        let t = std::time::Instant::now();
        assert!(sign::unlock(&serde_json::to_vec(&ks).unwrap(), "pw").is_err(), "{field}={v}");
        assert!(t.elapsed().as_secs() < 2);
    }
    // 128 * r * n over 256 MiB, with each value in range on its own.
    let mut ks = keystore("pw");
    ks["crypto"]["kdfparams"]["n"] = Value::from(1u64 << 20);
    ks["crypto"]["kdfparams"]["r"] = Value::from(8);
    assert!(sign::unlock(&serde_json::to_vec(&ks).unwrap(), "pw").is_err());
}

#[test]
fn edge_other_kdfs_ciphers_and_garbage_are_refused() {
    for (path, v) in [
        (("crypto", "kdf"), "pbkdf2"),
        (("crypto", "cipher"), "aes-128-cbc"),
        (("crypto", "mac"), "zz"),
    ] {
        let mut ks = keystore("pw");
        ks[path.0][path.1] = Value::from(v);
        let r = sign::unlock(&serde_json::to_vec(&ks).unwrap(), "pw");
        assert!(r.is_err() || r.unwrap().is_none(), "{path:?}={v}");
    }
    assert!(sign::unlock(b"not json", "pw").is_err());
    assert!(sign::unlock(b"{}", "pw").is_err());
}

#[test]
fn edge_signer_only_takes_unsigned_type_2_or_4() {
    let key = sign::unlock(&sign::new_keystore("pw").unwrap().0, "pw").unwrap().unwrap();
    for raw in [
        "",
        "0x",
        "0xf86c", // legacy (type 0) RLP list
        "0x01c0", // type 1
        "0x03c0", // blob
        "0x02zz",
        "02c0", // no 0x
        "0x02c0", // type 2 with no fields
    ] {
        assert!(sign::sign(&key, raw).is_err(), "{raw:?}");
    }
}

#[test]
fn edge_policy_password_hash() {
    let phc = password::hash("correct horse").unwrap();
    assert!(phc.starts_with("$argon2"), "{phc}");
    assert!(password::verify(&phc, "correct horse"));
    assert!(!password::verify(&phc, "correct horse "));
    assert!(!password::verify(&phc, ""));
    assert!(!password::verify("not a phc string", "x"));
    assert_ne!(phc, password::hash("correct horse").unwrap(), "salted");
}
