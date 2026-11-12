//! f03_engine_refactor. Signing inside the daemon (D72).
//!
//! The payer's Foundry keystore (Web3 Secret Storage v3: scrypt, AES-128-CTR, keccak MAC)
//! stays encrypted on disk. The keystore password the user types on the approval card
//! decrypts it here, the key signs the approved transactions, and it is wiped when the
//! call returns. The key never leaves this process: no argv, env, pipe, file or socket.
//! Every signed transaction is checked against the approved bytes and the payer's address
//! before it is published (`check`, carried over from WinSol's G6 check).

use std::path::Path;

use alloy_primitives::{Address, B256, keccak256};
use anyhow::{Context, Result, anyhow, bail};
use ctr::cipher::{KeyIvInit, StreamCipher};
use k256::ecdsa::{RecoveryId, Signature, SigningKey, VerifyingKey};
use rlp::RlpStream;
use serde::Deserialize;
use zeroize::Zeroizing;

#[derive(Deserialize)]
struct Keystore {
    #[serde(alias = "Crypto")]
    crypto: Crypto,
}

#[derive(Deserialize)]
struct Crypto {
    cipher: String,
    cipherparams: CipherParams,
    ciphertext: String,
    kdf: String,
    kdfparams: KdfParams,
    mac: String,
}

#[derive(Deserialize)]
struct CipherParams {
    iv: String,
}

#[derive(Deserialize)]
struct KdfParams {
    dklen: usize,
    n: u64,
    p: u32,
    r: u32,
    salt: String,
}

/// Decrypts a keystore. `Ok(None)` is a wrong password (the MAC doesn't match).
pub fn unlock(keystore: &[u8], password: &str) -> Result<Option<SigningKey>> {
    let ks: Keystore = serde_json::from_slice(keystore).context("not a keystore file")?;
    let c = ks.crypto;
    if c.kdf != "scrypt" || c.cipher != "aes-128-ctr" {
        bail!(
            "keystore uses {}/{}; only scrypt/aes-128-ctr (Foundry's) is supported",
            c.kdf,
            c.cipher
        );
    }
    let k = &c.kdfparams;
    // scrypt allocates 128 * r * n bytes before the MAC can say anything, and the client
    // chose these numbers: bound the memory, not just n (Foundry's own keystores use 8 MiB).
    if k.dklen != 32
        || !k.n.is_power_of_two()
        || k.n < 2
        || !(1..=32).contains(&k.r)
        || !(1..=8).contains(&k.p)
        || 128 * u64::from(k.r) * k.n > MAX_SCRYPT_BYTES
    {
        bail!("keystore scrypt parameters are out of range");
    }
    let params = scrypt::Params::new(k.n.trailing_zeros() as u8, k.r, k.p)
        .map_err(|e| anyhow!("keystore scrypt parameters: {e}"))?;
    let salt = hex(&k.salt, "salt")?;
    let mut dk = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password.as_bytes(), &salt, &params, dk.as_mut())
        .map_err(|e| anyhow!("scrypt: {e}"))?;
    let ciphertext = hex(&c.ciphertext, "ciphertext")?;
    let mut mac_input = dk[16..32].to_vec();
    mac_input.extend_from_slice(&ciphertext);
    if keccak256(&mac_input).as_slice() != hex(&c.mac, "mac")?.as_slice() {
        return Ok(None);
    }
    let iv = hex(&c.cipherparams.iv, "iv")?;
    let mut key = Zeroizing::new(ciphertext);
    ctr::Ctr128BE::<aes::Aes128>::new_from_slices(&dk[..16], &iv)
        .map_err(|_| anyhow!("keystore iv is not 16 bytes"))?
        .apply_keystream(&mut key);
    Ok(Some(
        SigningKey::from_slice(&key).context("keystore holds an invalid key")?,
    ))
}

/// `unlock` from a file.
pub fn unlock_file(path: &Path, password: &str) -> Result<Option<SigningKey>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    unlock(&bytes, password)
}

pub fn address_of(key: &SigningKey) -> Address {
    let point = key.verifying_key().to_encoded_point(false);
    Address::from_slice(&keccak256(&point.as_bytes()[1..])[12..])
}

/// Signs an unsigned type 2 transaction (`cast mktx --raw-unsigned` output) and checks the
/// result with `check` before returning it.
pub fn sign(key: &SigningKey, unsigned: &str) -> Result<String> {
    let parsed = parse(&decode_hex(unsigned)?)?;
    if parsed.signature.is_some() {
        bail!("the transaction to sign already carries a signature");
    }
    let (sig, id) = key
        .sign_prehash_recoverable(keccak256(&parsed.unsigned).as_slice())
        .context("signing")?;
    let rlp = rlp::Rlp::new(&parsed.unsigned[1..]);
    let mut stream = RlpStream::new_list(SIGNED_FIELDS);
    for i in 0..UNSIGNED_FIELDS {
        stream.append_raw(rlp.at(i)?.as_raw(), 1);
    }
    stream.append(&u64::from(id.to_byte()));
    // r and s are integers: RLP wants them without leading zero bytes.
    stream.append(&trim(&sig.r().to_bytes()));
    stream.append(&trim(&sig.s().to_bytes()));
    let mut out = vec![TYPE_2];
    out.extend_from_slice(&stream.out());
    let raw = format!("0x{}", alloy_primitives::hex::encode(&out));
    check(unsigned, &raw, address_of(key))?;
    Ok(raw)
}

/// A sent transaction's nonce, gas limit and fees (tip, max fee).
pub struct Priced {
    pub nonce: u64,
    pub gas: u64,
    pub tip: alloy_primitives::U256,
    pub max_fee: alloy_primitives::U256,
}

/// Reads a signed type 2 transaction's nonce, gas and fees.
pub fn priced(signed: &str) -> Result<Priced> {
    let raw = decode_hex(signed)?;
    let p = parse(&raw)?;
    let rlp = rlp::Rlp::new(&p.unsigned[1..]);
    let u = |i: usize| -> Result<alloy_primitives::U256> {
        let b = rlp.at(i)?.data()?.to_vec();
        alloy_primitives::U256::try_from_be_slice(&b).ok_or_else(|| anyhow!("field {i} is too big"))
    };
    let small =
        |i: usize| -> Result<u64> { u64::try_from(u(i)?).map_err(|_| anyhow!("field {i}")) };
    Ok(Priced {
        nonce: small(1)?,
        tip: u(2)?,
        max_fee: u(3)?,
        gas: small(4)?,
    })
}

/// The same transaction, unsigned, with new fees: a speed-up changes nothing else, so it
/// pays the same payees the same amounts at the same nonce (D83).
pub fn repriced(
    signed: &str,
    tip: alloy_primitives::U256,
    max_fee: alloy_primitives::U256,
) -> Result<String> {
    let p = parse(&decode_hex(signed)?)?;
    let rlp = rlp::Rlp::new(&p.unsigned[1..]);
    let mut s = RlpStream::new_list(UNSIGNED_FIELDS);
    for i in 0..UNSIGNED_FIELDS {
        match i {
            2 => s.append(&trim(&tip.to_be_bytes::<32>())),
            3 => s.append(&trim(&max_fee.to_be_bytes::<32>())),
            _ => s.append_raw(rlp.at(i)?.as_raw(), 1),
        };
    }
    let mut out = vec![TYPE_2];
    out.extend_from_slice(&s.out());
    Ok(format!("0x{}", alloy_primitives::hex::encode(&out)))
}

fn trim(b: &[u8]) -> Vec<u8> {
    b.iter().copied().skip_while(|&x| x == 0).collect()
}

fn hex(s: &str, what: &str) -> Result<Vec<u8>> {
    alloy_primitives::hex::decode(s.trim_start_matches("0x"))
        .with_context(|| format!("keystore {what} is not hex"))
}

/// EIP-1559 transaction type byte.
const TYPE_2: u8 = 0x02;
/// The most scrypt may allocate to try a keystore password (`128 * r * n`).
const MAX_SCRYPT_BYTES: u64 = 256 << 20;
/// chain id, nonce, tip, max fee, gas, to, value, data, access list.
const UNSIGNED_FIELDS: usize = 9;
/// … plus y parity, r and s.
const SIGNED_FIELDS: usize = 12;

struct Parsed {
    /// `0x02` followed by the RLP list of the nine unsigned fields, exactly as approved.
    unsigned: Vec<u8>,
    signature: Option<(u8, [u8; 32], [u8; 32])>,
}

fn decode_hex(raw: &str) -> Result<Vec<u8>> {
    let text = raw.trim();
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .ok_or_else(|| anyhow!("transaction is not 0x-prefixed hex"))?;
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("transaction carries a non-hex character");
    }
    alloy_primitives::hex::decode(hex).context("transaction is not valid hex")
}

fn parse(raw: &[u8]) -> Result<Parsed> {
    if raw.first() != Some(&TYPE_2) {
        bail!("only EIP-1559 (type 2) transactions are accepted");
    }
    let rlp = rlp::Rlp::new(&raw[1..]);
    let count = rlp.item_count().context("reading the transaction fields")?;
    if count != UNSIGNED_FIELDS && count != SIGNED_FIELDS {
        bail!("a type 2 transaction has 9 or 12 fields, not {count}");
    }
    let mut items = Vec::with_capacity(UNSIGNED_FIELDS);
    for i in 0..UNSIGNED_FIELDS {
        let item = rlp.at(i).with_context(|| format!("field {i}"))?;
        items.push(item.as_raw().to_vec());
    }
    let mut stream = RlpStream::new_list(UNSIGNED_FIELDS);
    for item in &items {
        stream.append_raw(item, 1);
    }
    let body = stream.out();
    let mut unsigned = Vec::with_capacity(body.len() + 1);
    unsigned.push(TYPE_2);
    unsigned.extend_from_slice(&body);

    let signature = if count == SIGNED_FIELDS {
        let parity = rlp.at(9)?.data()?.to_vec();
        let y = match parity.as_slice() {
            // RLP writes zero as the empty byte string.
            [] | [0] => 0u8,
            [1] => 1u8,
            other => bail!("y parity is {other:?}, not 0 or 1"),
        };
        let r = rlp.at(10)?.data()?.to_vec();
        let s = rlp.at(11)?.data()?.to_vec();
        Some((y, word(&r, "r")?, word(&s, "s")?))
    } else {
        None
    };
    Ok(Parsed {
        unsigned,
        signature,
    })
}

/// A signature value as 32 big-endian bytes: RLP drops leading zeros.
fn word(bytes: &[u8], what: &str) -> Result<[u8; 32]> {
    if bytes.len() > 32 {
        bail!("{what} is longer than 32 bytes");
    }
    let mut out = [0u8; 32];
    out[32 - bytes.len()..].copy_from_slice(bytes);
    Ok(out)
}

/// The address that signed `hash`, recovering from the signature.
fn signer(hash: B256, y: u8, r: [u8; 32], s: [u8; 32]) -> Result<Address> {
    let signature =
        Signature::from_scalars(r, s).context("the signature values are out of range")?;
    let parity = RecoveryId::from_byte(y).ok_or_else(|| anyhow!("y parity {y} is not 0 or 1"))?;
    let key = VerifyingKey::recover_from_prehash(hash.as_slice(), &signature, parity)
        .context("the signature does not recover a key")?;
    let point = key.to_encoded_point(false);
    let digest = keccak256(&point.as_bytes()[1..]);
    Ok(Address::from_slice(&digest[12..]))
}

/// True only when `signed` is `unsigned` plus a signature from `payer`, byte for byte.
pub fn check(unsigned: &str, signed: &str, payer: Address) -> Result<()> {
    let want = parse(&decode_hex(unsigned)?)?;
    if want.signature.is_some() {
        bail!("the transaction that was sent for approval already carries a signature");
    }
    let got = parse(&decode_hex(signed)?)?;
    let (y, r, s) = got
        .signature
        .ok_or_else(|| anyhow!("the signed transaction carries no signature"))?;
    if got.unsigned != want.unsigned {
        bail!("the signed transaction is not the one that was approved");
    }
    let from = signer(keccak256(&want.unsigned), y, r, s)?;
    if from != payer {
        bail!("the transaction is signed by {from}, not by the payer {payer}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unsigned EIP-1559 transfer built the way `cast mktx --raw-unsigned` builds it.
    fn unsigned(nonce: u64, value: u64) -> String {
        let mut s = RlpStream::new_list(UNSIGNED_FIELDS);
        s.append(&31337u64)
            .append(&nonce)
            .append(&1_000_000_000u64)
            .append(&2_000_000_000u64)
            .append(&21_000u64)
            .append(&Address::repeat_byte(0xaa).as_slice().to_vec())
            .append(&value)
            .append(&Vec::<u8>::new())
            .begin_list(0);
        let mut raw = vec![TYPE_2];
        raw.extend_from_slice(&s.out());
        format!("0x{}", alloy_primitives::hex::encode(raw))
    }

    fn key(b: u8) -> SigningKey {
        SigningKey::from_slice(&[b; 32]).unwrap()
    }

    #[test]
    fn signs_and_checks() {
        let k = key(7);
        let tx = unsigned(3, 12_345);
        let signed = sign(&k, &tx).unwrap();
        check(&tx, &signed, address_of(&k)).unwrap();
        // A different amount or nonce is not the approved transaction.
        assert!(check(&unsigned(3, 999), &signed, address_of(&k)).is_err());
        assert!(check(&unsigned(4, 12_345), &signed, address_of(&k)).is_err());
        // Another payer's address is refused.
        let err = check(&tx, &signed, address_of(&key(9))).unwrap_err();
        assert!(err.to_string().contains("not by the payer"), "{err}");
        // Only type 2, and never a signed transaction as the unsigned side.
        assert!(check("not hex", "0x02c0", address_of(&k)).is_err());
        assert!(check("0x02c0", "0x01c0", address_of(&k)).is_err());
        assert!(sign(&k, &signed).is_err());
    }

    #[test]
    fn many_keys_and_nonces_sign_canonically() {
        // r or s with a leading zero byte happens 1 time in 128; trim keeps RLP canonical.
        for b in 1..=40u8 {
            let k = key(b);
            for n in 0..4 {
                let tx = unsigned(n, 1);
                let raw = sign(&k, &tx).unwrap();
                let bytes = decode_hex(&raw).unwrap();
                let rlp = rlp::Rlp::new(&bytes[1..]);
                for i in [10, 11] {
                    assert_ne!(rlp.at(i).unwrap().data().unwrap().first(), Some(&0));
                }
            }
        }
    }

    /// A keystore made by `cast wallet new`, if Foundry is installed (the anvil tests need
    /// it anyway). Skipped quietly otherwise.
    #[test]
    fn decrypts_a_foundry_keystore() {
        let dir = std::env::temp_dir().join(format!("pe-sign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let Ok(out) = std::process::Command::new("cast")
            .args(["wallet", "new"])
            .arg(&dir)
            .args(["--unsafe-password", "correct horse"])
            .output()
        else {
            return;
        };
        assert!(out.status.success());
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let printed = String::from_utf8_lossy(&out.stdout);
        let k = unlock_file(&file, "correct horse").unwrap().unwrap();
        assert!(printed.contains(&address_of(&k).to_string()), "{printed}");
        assert!(unlock_file(&file, "wrong").unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_speed_up_changes_only_the_fees() {
        use alloy_primitives::U256;
        let u = unsigned(7, 5);
        let p = priced(&u).unwrap();
        let gwei = |n: u64| U256::from(n * 1_000_000_000);
        assert_eq!(
            (p.nonce, p.gas, p.tip, p.max_fee),
            (7, 21_000, gwei(1), gwei(2))
        );
        let r = repriced(&u, gwei(3), gwei(4)).unwrap();
        let q = priced(&r).unwrap();
        assert_eq!(
            (q.nonce, q.gas, q.tip, q.max_fee),
            (7, 21_000, gwei(3), gwei(4))
        );
        assert_eq!(repriced(&r, gwei(1), gwei(2)).unwrap(), u);
        // From a signed transaction too, which is what the daemon keeps.
        let signed = sign(&key(7), &u).unwrap();
        assert_eq!(priced(&signed).unwrap().max_fee, gwei(2));
        assert_eq!(repriced(&signed, gwei(1), gwei(2)).unwrap(), u);
    }

    /// BUG-01: a client's keystore sets scrypt's memory; anything over the bound is refused
    /// before scrypt runs (128 GiB here would abort the daemon).
    #[test]
    fn scrypt_memory_is_bounded_before_it_runs() {
        let ks = |n: u64, r: u32, p: u32| {
            serde_json::json!({"crypto": {"cipher": "aes-128-ctr", "cipherparams": {"iv": "00"},
                "ciphertext": "00", "kdf": "scrypt", "mac": "00",
                "kdfparams": {"dklen": 32, "n": n, "r": r, "p": p, "salt": "00"}}})
            .to_string()
        };
        for (n, r, p) in [
            (1 << 20, 1024, 1),
            (1 << 20, 8, 1),
            (1 << 13, 8, 9),
            (1 << 13, 0, 1),
        ] {
            let e = unlock(ks(n, r, p).as_bytes(), "x").unwrap_err();
            assert!(e.to_string().contains("out of range"), "{n} {r} {p}: {e}");
        }
        // Foundry's own parameters (n = 2^13, r = 8, p = 1) get as far as the MAC.
        assert!(unlock(ks(1 << 13, 8, 1).as_bytes(), "x").unwrap().is_none());
    }
}
