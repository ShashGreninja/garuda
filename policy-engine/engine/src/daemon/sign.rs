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

/// Bytes from the kernel's CSPRNG.
pub fn random(n: usize) -> Result<Zeroizing<Vec<u8>>> {
    use std::io::Read;
    let mut b = Zeroizing::new(vec![0u8; n]);
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .context("reading /dev/urandom")?;
    Ok(b)
}

/// A new random key, encrypted with `password` as a Foundry keystore (scrypt n = 2^13,
/// r = 8, p = 1, Foundry's defaults), and its address. The executor key (D88) is the only
/// key the engine creates; the plain key is wiped when this returns.
pub fn new_keystore(password: &str) -> Result<(Vec<u8>, Address)> {
    let key = loop {
        if let Ok(k) = SigningKey::from_slice(&random(32)?) {
            break k;
        }
    };
    let (salt, iv) = (random(32)?, random(16)?);
    let params = scrypt::Params::new(13, 8, 1).map_err(|e| anyhow!("scrypt parameters: {e}"))?;
    let mut dk = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password.as_bytes(), &salt, &params, dk.as_mut())
        .map_err(|e| anyhow!("scrypt: {e}"))?;
    let mut ciphertext = key.to_bytes().to_vec();
    ctr::Ctr128BE::<aes::Aes128>::new_from_slices(&dk[..16], &iv)
        .map_err(|_| anyhow!("iv is not 16 bytes"))?
        .apply_keystream(&mut ciphertext);
    let mut mac_input = dk[16..32].to_vec();
    mac_input.extend_from_slice(&ciphertext);
    let address = address_of(&key);
    let h = |b: &[u8]| alloy_primitives::hex::encode(b);
    let json = serde_json::json!({
        "address": h(address.as_slice()),
        "crypto": {
            "cipher": "aes-128-ctr",
            "cipherparams": { "iv": h(&iv) },
            "ciphertext": h(&ciphertext),
            "kdf": "scrypt",
            "kdfparams": { "dklen": 32, "n": 8192, "p": 1, "r": 8, "salt": h(&salt) },
            "mac": h(keccak256(&mac_input).as_slice()),
        },
        "id": h(&random(16)?),
        "version": 3,
    });
    Ok((serde_json::to_vec(&json)?, address))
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

/// Signs an unsigned type 2 transaction (`cast mktx --raw-unsigned` output) or type 4 one
/// (`unsigned_7702`) and checks the result with `check` before returning it.
pub fn sign(key: &SigningKey, unsigned: &str) -> Result<String> {
    let parsed = parse(&decode_hex(unsigned)?)?;
    if parsed.signature.is_some() {
        bail!("the transaction to sign already carries a signature");
    }
    let (sig, id) = key
        .sign_prehash_recoverable(keccak256(&parsed.unsigned).as_slice())
        .context("signing")?;
    let fields = unsigned_fields(parsed.kind);
    let rlp = rlp::Rlp::new(&parsed.unsigned[1..]);
    let mut stream = RlpStream::new_list(fields + 3);
    for i in 0..fields {
        stream.append_raw(rlp.at(i)?.as_raw(), 1);
    }
    stream.append(&u64::from(id.to_byte()));
    // r and s are integers: RLP wants them without leading zero bytes.
    stream.append(&trim(&sig.r().to_bytes()));
    stream.append(&trim(&sig.s().to_bytes()));
    let mut out = vec![parsed.kind];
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

/// Reads a signed transaction's nonce, gas and fees (type 2 and type 4 keep them at the
/// same places).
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
    let fields = unsigned_fields(p.kind);
    let mut s = RlpStream::new_list(fields);
    for i in 0..fields {
        match i {
            2 => s.append(&trim(&tip.to_be_bytes::<32>())),
            3 => s.append(&trim(&max_fee.to_be_bytes::<32>())),
            // A type 4 keeps its authorization: it is signed for the account's next nonce
            // after this transaction's, which a speed-up doesn't change.
            _ => s.append_raw(rlp.at(i)?.as_raw(), 1),
        };
    }
    let mut out = vec![p.kind];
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
/// EIP-7702 (set code) transaction type byte.
const TYPE_4: u8 = 0x04;
/// The most scrypt may allocate to try a keystore password (`128 * r * n`).
const MAX_SCRYPT_BYTES: u64 = 256 << 20;
/// chain id, nonce, tip, max fee, gas, to, value, data, access list.
const UNSIGNED_FIELDS: usize = 9;
/// EIP-7702 authorization signatures sign `MAGIC || rlp([chain_id, address, nonce])`.
const AUTH_MAGIC: u8 = 0x05;

/// Unsigned fields of a type: type 4 adds the authorization list after the access list.
/// A signed transaction has three more (y parity, r and s).
fn unsigned_fields(kind: u8) -> usize {
    if kind == TYPE_4 {
        UNSIGNED_FIELDS + 1
    } else {
        UNSIGNED_FIELDS
    }
}

struct Parsed {
    kind: u8,
    /// The type byte followed by the RLP list of the unsigned fields, exactly as approved.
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
    let kind = match raw.first() {
        Some(&TYPE_2) => TYPE_2,
        Some(&TYPE_4) => TYPE_4,
        _ => bail!("only EIP-1559 (type 2) and EIP-7702 (type 4) transactions are accepted"),
    };
    let fields = unsigned_fields(kind);
    let rlp = rlp::Rlp::new(&raw[1..]);
    let count = rlp.item_count().context("reading the transaction fields")?;
    if count != fields && count != fields + 3 {
        bail!(
            "a type {kind} transaction has {fields} or {} fields, not {count}",
            fields + 3
        );
    }
    let mut items = Vec::with_capacity(fields);
    for i in 0..fields {
        let item = rlp.at(i).with_context(|| format!("field {i}"))?;
        items.push(item.as_raw().to_vec());
    }
    let mut stream = RlpStream::new_list(fields);
    for item in &items {
        stream.append_raw(item, 1);
    }
    let body = stream.out();
    let mut unsigned = Vec::with_capacity(body.len() + 1);
    unsigned.push(kind);
    unsigned.extend_from_slice(&body);

    let signature = if count == fields + 3 {
        let y = parity(rlp.at(fields)?.data()?)?;
        let r = rlp.at(fields + 1)?.data()?.to_vec();
        let s = rlp.at(fields + 2)?.data()?.to_vec();
        Some((y, word(&r, "r")?, word(&s, "s")?))
    } else {
        None
    };
    Ok(Parsed {
        kind,
        unsigned,
        signature,
    })
}

fn parity(b: &[u8]) -> Result<u8> {
    match b {
        // RLP writes zero as the empty byte string.
        [] | [0] => Ok(0),
        [1] => Ok(1),
        other => bail!("y parity is {other:?}, not 0 or 1"),
    }
}

/// An EIP-7702 authorization, signed: the account that signs it runs `address`'s code from
/// the transaction that carries it until another authorization replaces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorization {
    pub chain_id: u64,
    pub address: Address,
    pub nonce: u64,
    pub y: u8,
    pub r: [u8; 32],
    pub s: [u8; 32],
}

fn auth_hash(chain_id: u64, address: Address, nonce: u64) -> B256 {
    let mut s = RlpStream::new_list(3);
    s.append(&chain_id)
        .append(&address.as_slice())
        .append(&nonce);
    let mut msg = vec![AUTH_MAGIC];
    msg.extend_from_slice(&s.out());
    keccak256(&msg)
}

/// Signs an authorization to run `address`'s code (`Address::ZERO` clears a delegation) for
/// this chain only. `nonce` is the account's nonce when the authorization is applied: the
/// carrying transaction's nonce plus one when the account sends it itself.
pub fn authorize(
    key: &SigningKey,
    chain_id: u64,
    address: Address,
    nonce: u64,
) -> Result<Authorization> {
    let (sig, id) = key
        .sign_prehash_recoverable(auth_hash(chain_id, address, nonce).as_slice())
        .context("signing the authorization")?;
    let a = Authorization {
        chain_id,
        address,
        nonce,
        y: id.to_byte(),
        r: word(&sig.r().to_bytes(), "r")?,
        s: word(&sig.s().to_bytes(), "s")?,
    };
    if authority(&a)? != address_of(key) {
        bail!("the authorization does not recover the signing account");
    }
    Ok(a)
}

/// The account an authorization was signed by.
pub fn authority(a: &Authorization) -> Result<Address> {
    signer(auth_hash(a.chain_id, a.address, a.nonce), a.y, a.r, a.s)
}

/// The fields of an unsigned type 2 (EIP-1559) transaction: what the engine decided to send.
pub struct Eip1559<'a> {
    pub chain_id: u64,
    pub nonce: u64,
    pub tip: alloy_primitives::U256,
    pub max_fee: alloy_primitives::U256,
    pub gas: u64,
    /// `None` creates a contract (`data` is then the init code).
    pub to: Option<Address>,
    pub value: alloy_primitives::U256,
    pub data: &'a [u8],
}

/// An unsigned EIP-1559 transaction with an empty access list, as `0x02 || rlp([...])`.
/// `cast::mktx_call` requires `cast mktx` to print exactly these bytes, so a replaced `cast`
/// can't change the recipient, amount, calldata or chain behind the card.
pub fn unsigned_1559(t: &Eip1559<'_>) -> String {
    let int = |v: alloy_primitives::U256| trim(&v.to_be_bytes::<32>());
    let mut s = RlpStream::new_list(UNSIGNED_FIELDS);
    s.append(&t.chain_id)
        .append(&t.nonce)
        .append(&int(t.tip))
        .append(&int(t.max_fee))
        .append(&t.gas);
    match t.to {
        Some(to) => s.append(&to.as_slice()),
        None => s.append_empty_data(),
    };
    s.append(&int(t.value)).append(&t.data.to_vec());
    s.begin_list(0); // access list
    let mut raw = vec![TYPE_2];
    raw.extend_from_slice(&s.out());
    format!("0x{}", alloy_primitives::hex::encode(raw))
}

/// The fields of an unsigned type 4 transaction.
pub struct SetCode<'a> {
    pub chain_id: u64,
    pub nonce: u64,
    pub tip: alloy_primitives::U256,
    pub max_fee: alloy_primitives::U256,
    pub gas: u64,
    pub to: Address,
    pub data: &'a [u8],
    pub auth: &'a Authorization,
}

/// An unsigned EIP-7702 transaction carrying one authorization, as `0x04 || rlp([...])`.
pub fn unsigned_7702(t: &SetCode<'_>) -> String {
    let int = |v: alloy_primitives::U256| trim(&v.to_be_bytes::<32>());
    let mut s = RlpStream::new_list(UNSIGNED_FIELDS + 1);
    s.append(&t.chain_id)
        .append(&t.nonce)
        .append(&int(t.tip))
        .append(&int(t.max_fee))
        .append(&t.gas)
        .append(&t.to.as_slice())
        .append(&Vec::<u8>::new()) // value: always 0
        .append(&t.data.to_vec());
    s.begin_list(0); // access list
    s.begin_list(1);
    let a = t.auth;
    s.begin_list(6)
        .append(&a.chain_id)
        .append(&a.address.as_slice())
        .append(&a.nonce)
        .append(&a.y)
        .append(&trim(&a.r))
        .append(&trim(&a.s));
    let mut raw = vec![TYPE_4];
    raw.extend_from_slice(&s.out());
    format!("0x{}", alloy_primitives::hex::encode(raw))
}

/// The authorizations a type 4 transaction carries (none for type 2): `(chain id, address,
/// nonce, authority)`. Used to check that a signed delegation is the approved one.
pub fn authorizations(raw: &str) -> Result<Vec<(u64, Address, u64, Address)>> {
    let p = parse(&decode_hex(raw)?)?;
    if p.kind != TYPE_4 {
        return Ok(Vec::new());
    }
    let rlp = rlp::Rlp::new(&p.unsigned[1..]);
    let list = rlp.at(UNSIGNED_FIELDS)?;
    let mut out = Vec::new();
    for i in 0..list.item_count()? {
        let item = list.at(i)?;
        let u = |j: usize| -> Result<u64> { Ok(item.at(j)?.as_val::<u64>()?) };
        let a = Authorization {
            chain_id: u(0)?,
            address: Address::from_slice(&word(item.at(1)?.data()?, "address")?[12..]),
            nonce: u(2)?,
            y: parity(item.at(3)?.data()?)?,
            r: word(item.at(4)?.data()?, "r")?,
            s: word(item.at(5)?.data()?, "s")?,
        };
        out.push((a.chain_id, a.address, a.nonce, authority(&a)?));
    }
    Ok(out)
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

    #[test]
    fn a_new_keystore_unlocks_with_its_password_only() {
        let (json, address) = new_keystore("pw").unwrap();
        let key = unlock(&json, "pw").unwrap().unwrap();
        assert_eq!(address_of(&key), address);
        assert!(unlock(&json, "other").unwrap().is_none());
        assert_ne!(new_keystore("pw").unwrap().1, address);
    }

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
    /// it anyway). Skipped otherwise, unless `TEST_REQUIRE_TOOLS=1` (CI).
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
            assert!(
                std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
                "cast is missing"
            );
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

    #[test]
    fn a_set_code_transaction_signs_checks_and_reprices() {
        use alloy_primitives::U256;
        let k = key(7);
        let me = address_of(&k);
        let target = Address::repeat_byte(0xbb);
        let auth = authorize(&k, 31337, target, 6).unwrap();
        assert_eq!(authority(&auth).unwrap(), me);
        // Another chain, address or nonce recovers someone else.
        for other in [
            Authorization {
                chain_id: 1,
                ..auth.clone()
            },
            Authorization {
                nonce: 7,
                ..auth.clone()
            },
            Authorization {
                address: Address::ZERO,
                ..auth.clone()
            },
        ] {
            assert_ne!(authority(&other).ok(), Some(me));
        }
        let gwei = |n: u64| U256::from(n * 1_000_000_000);
        let u = unsigned_7702(&SetCode {
            chain_id: 31337,
            nonce: 5,
            tip: gwei(1),
            max_fee: gwei(2),
            gas: 200_000,
            to: me,
            data: &[1, 2, 3],
            auth: &auth,
        });
        assert!(u.starts_with("0x04"));
        let signed = sign(&k, &u).unwrap();
        check(&u, &signed, me).unwrap();
        assert!(check(&u, &signed, address_of(&key(9))).is_err());
        assert_eq!(
            authorizations(&signed).unwrap(),
            vec![(31337, target, 6, me)]
        );
        assert!(
            authorizations(&sign(&k, &unsigned(1, 1)).unwrap())
                .unwrap()
                .is_empty()
        );
        let p = priced(&signed).unwrap();
        assert_eq!((p.nonce, p.gas, p.max_fee), (5, 200_000, gwei(2)));
        // A speed-up keeps the authorization and the call.
        let r = repriced(&signed, gwei(3), gwei(4)).unwrap();
        assert!(r.starts_with("0x04"));
        assert_eq!(priced(&r).unwrap().tip, gwei(3));
        assert_eq!(repriced(&r, gwei(1), gwei(2)).unwrap(), u);
        check(&r, &sign(&k, &r).unwrap(), me).unwrap();
    }

    /// The engine's own type 2 encoding is byte for byte what `cast mktx --raw-unsigned`
    /// prints (vectors taken from Foundry 1.5) for a transfer, a call and a creation, and it
    /// signs and checks like `cast`'s.
    // regression: D164
    #[test]
    fn unsigned_1559_matches_cast_mktx() {
        use alloy_primitives::U256;
        let to: Address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
            .parse()
            .unwrap();
        let tx = |chain_id, nonce, tip: u64, max_fee: u64, gas, to, value: u128, data| {
            unsigned_1559(&Eip1559 {
                chain_id,
                nonce,
                tip: U256::from(tip),
                max_fee: U256::from(max_fee),
                gas,
                to,
                value: U256::from(value),
                data,
            })
        };
        assert_eq!(
            tx(
                31337,
                7,
                1_000_000_000,
                2_000_000_000,
                21000,
                Some(to),
                10u128.pow(16),
                &[]
            ),
            "0x02f0827a6907843b9aca0084773594008252089470997970c51812dc3a010c7d01b50e0d17dc79c8872386f26fc1000080c0"
        );
        assert_eq!(
            tx(
                11155111,
                0,
                0,
                3,
                50000,
                Some(to),
                0,
                &[0xde, 0xad, 0xbe, 0xef]
            ),
            "0x02e683aa36a780800382c3509470997970c51812dc3a010c7d01b50e0d17dc79c88084deadbeefc0"
        );
        assert_eq!(
            tx(31337, 1, 1, 3, 500000, None, 0, &[0x60, 0x80]),
            "0x02d0827a690101038307a1208080826080c0"
        );
        let k = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let u = tx(31337, 0, 1, 2, 21000, Some(to), 1, &[]);
        check(&u, &sign(&k, &u).unwrap(), address_of(&k)).unwrap();
    }

    /// BUG-01: a client's keystore sets scrypt's memory; anything over the bound is refused
    /// before scrypt runs (128 GiB here would abort the daemon).
    // regression: D90 BUG-01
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
