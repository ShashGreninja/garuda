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
    // The engine's own executor keys: their password sits beside them, so a slower KDF
    // would only slow scheduled payments down (D225).
    Ok((encrypt(&key, password, EXECUTOR_LOG_N)?, address_of(&key)))
}

/// The scrypt cost wallets' keystores are kept at: n = 2^18, r = 8, p = 1 (256 MiB), the
/// Web3 Secret Storage standard and Geth's default. Foundry writes n = 2^13 (D225).
pub const STRONG_LOG_N: u8 = 18;
const EXECUTOR_LOG_N: u8 = 13;

/// `key` as a Web3 Secret Storage v3 keystore (scrypt, AES-128-CTR, keccak MAC) at scrypt
/// cost 2^`log_n`, readable by Foundry and Geth.
pub fn encrypt(key: &SigningKey, password: &str, log_n: u8) -> Result<Vec<u8>> {
    let (salt, iv) = (random(32)?, random(16)?);
    let params = scrypt::Params::new(log_n, 8, 1).map_err(|e| anyhow!("scrypt parameters: {e}"))?;
    let mut dk = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password.as_bytes(), &salt, &params, dk.as_mut())
        .map_err(|e| anyhow!("scrypt: {e}"))?;
    let mut ciphertext = Zeroizing::new(key.to_bytes().to_vec());
    ctr::Ctr128BE::<aes::Aes128>::new_from_slices(&dk[..16], &iv)
        .map_err(|_| anyhow!("iv is not 16 bytes"))?
        .apply_keystream(&mut ciphertext);
    let mut mac_input = Zeroizing::new(dk[16..32].to_vec());
    mac_input.extend_from_slice(&ciphertext);
    let h = |b: &[u8]| alloy_primitives::hex::encode(b);
    let json = serde_json::json!({
        "address": h(address_of(key).as_slice()),
        "crypto": {
            "cipher": "aes-128-ctr",
            "cipherparams": { "iv": h(&iv) },
            "ciphertext": h(&ciphertext),
            "kdf": "scrypt",
            "kdfparams": { "dklen": 32, "n": 1u64 << log_n, "p": 1, "r": 8, "salt": h(&salt) },
            "mac": h(keccak256(&*mac_input).as_slice()),
        },
        "id": h(&random(16)?),
        "version": 3,
    });
    Ok(serde_json::to_vec(&json)?)
}

/// Whether a keystore's scrypt cost is below [`STRONG_LOG_N`] (unreadable files count as not
/// weak: `unlock` reports them).
pub fn is_weak(keystore: &[u8]) -> bool {
    serde_json::from_slice::<Keystore>(keystore)
        .map(|k| k.crypto.kdfparams.n < 1u64 << STRONG_LOG_N)
        .unwrap_or(false)
}

/// `key`, which `password` just opened, re-encrypted at the standard cost (D225). The new
/// keystore is opened once more and must hold the same address before it is returned, so a
/// bad write can never replace a working keystore.
pub fn strengthen(key: &SigningKey, password: &str) -> Result<Vec<u8>> {
    let json = encrypt(key, password, STRONG_LOG_N)?;
    match unlock(&json, password)? {
        Some(k) if address_of(&k) == address_of(key) => Ok(json),
        _ => bail!("the re-encrypted keystore didn't open to the same address"),
    }
}

/// Replaces the key file at `path` with `bytes`, atomically: a private temporary file in the
/// same folder, synced, then renamed over it.
pub fn replace_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("strengthening");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

/// `unlock` from a file.
/// Refuses a key file someone other than this process's user could read, change or swap
/// (D225): the file must be a plain file owned by this user with no group or other access,
/// and its folder owned by this user and writable by no one else. Checked before a key file
/// is read or a password asked for, so a loosened copy is never used.
pub fn check_private(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions and can't fail.
    let me = unsafe { libc::geteuid() };
    let file =
        std::fs::symlink_metadata(path).with_context(|| format!("reading {}", path.display()))?;
    if !file.file_type().is_file() {
        bail!(
            "{} is not a plain file (a link or something else); key files must be plain files",
            path.display()
        );
    }
    if file.uid() != me || file.mode() & 0o077 != 0 {
        bail!(
            "{} can be read or changed by another user (mode {:o}, owner {}); run `chmod 600` on it as its owner",
            path.display(),
            file.mode() & 0o777,
            file.uid()
        );
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let folder = std::fs::metadata(dir).with_context(|| format!("reading {}", dir.display()))?;
    if folder.uid() != me || folder.mode() & 0o022 != 0 {
        bail!(
            "{} can be written by another user (mode {:o}, owner {}), so its key files could be swapped; run `chmod 700` on it as its owner",
            dir.display(),
            folder.mode() & 0o777,
            folder.uid()
        );
    }
    Ok(())
}

pub fn unlock_file(path: &Path, password: &str) -> Result<Option<SigningKey>> {
    check_private(path)?;
    // Only whether it opened and how long scrypt took; nothing about the key or the password.
    let mut span = telemetry::Span::start("engine.unlock");
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let key = unlock(&bytes, password);
    let outcome = match &key {
        Ok(Some(_)) => "ok",
        Ok(None) => "wrong_password",
        Err(_) => "error",
    };
    span.set("unlock.outcome", outcome);
    if outcome != "ok" {
        span.fail();
    }
    key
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
    let raw = attach(
        unsigned,
        &sig.r().to_bytes().into(),
        &sig.s().to_bytes().into(),
        id.to_byte(),
    )?;
    check(unsigned, &raw, address_of(key))?;
    Ok(raw)
}

/// `unsigned` with a signature attached: `parity` (0 or 1), `r` and `s`. The caller checks
/// the result recovers to the signer it expects ([`check`]); a Ledger signs this way (D227).
pub fn attach(unsigned: &str, r: &[u8; 32], s: &[u8; 32], parity: u8) -> Result<String> {
    if parity > 1 {
        bail!("a signature's y parity is 0 or 1, not {parity}");
    }
    let parsed = parse(&decode_hex(unsigned)?)?;
    if parsed.signature.is_some() {
        bail!("the transaction to sign already carries a signature");
    }
    let fields = unsigned_fields(parsed.kind);
    let rlp = rlp::Rlp::new(&parsed.unsigned[1..]);
    let mut stream = RlpStream::new_list(fields + 3);
    for i in 0..fields {
        stream.append_raw(rlp.at(i)?.as_raw(), 1);
    }
    stream.append(&u64::from(parity));
    // r and s are integers: RLP wants them without leading zero bytes.
    stream.append(&trim(r));
    stream.append(&trim(s));
    let mut out = vec![parsed.kind];
    out.extend_from_slice(&stream.out());
    Ok(format!("0x{}", alloy_primitives::hex::encode(&out)))
}

/// The bytes a signer signs for `unsigned`: the type byte and its RLP, as Ledger's Ethereum
/// app takes them (D227).
pub fn signing_payload(unsigned: &str) -> Result<Vec<u8>> {
    let parsed = parse(&decode_hex(unsigned)?)?;
    if parsed.signature.is_some() {
        bail!("the transaction to sign already carries a signature");
    }
    Ok(parsed.unsigned)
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

/// The fields of an unsigned type 2 (EIP-1559) transaction. `to: None` is a contract creation,
/// whose `data` is the init code.
pub struct Eip1559<'a> {
    pub chain_id: u64,
    pub nonce: u64,
    pub tip: alloy_primitives::U256,
    pub max_fee: alloy_primitives::U256,
    pub gas: u64,
    pub to: Option<Address>,
    pub value: alloy_primitives::U256,
    pub data: &'a [u8],
}

/// An unsigned EIP-1559 transaction with an empty access list, as `0x02 || rlp([...])`: the
/// bytes `cast mktx --raw-unsigned` prints for the same fields, built here so that what the
/// daemon signs is exactly what it asked for, whatever `cast` is on PATH (D209).
pub fn unsigned_1559(t: &Eip1559<'_>) -> String {
    let int = |v: alloy_primitives::U256| trim(&v.to_be_bytes::<32>());
    let to = t.to.map_or_else(Vec::new, |a| a.as_slice().to_vec());
    let mut s = RlpStream::new_list(UNSIGNED_FIELDS);
    s.append(&t.chain_id)
        .append(&t.nonce)
        .append(&int(t.tip))
        .append(&int(t.max_fee))
        .append(&t.gas)
        .append(&to)
        .append(&int(t.value))
        .append(&t.data.to_vec());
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
pub(crate) mod tests {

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

    /// SIG-A: the fields of an EIP-1559 payment, owned, so that one can be changed at a time.
    #[derive(Clone, Debug)]
    pub(crate) struct Fields {
        pub(crate) chain_id: u64,
        pub(crate) nonce: u64,
        pub(crate) tip: u128,
        pub(crate) max_fee: u128,
        pub(crate) gas: u64,
        pub(crate) to: [u8; 20],
        pub(crate) value: u128,
        pub(crate) data: Vec<u8>,
    }

    impl Fields {
        pub(crate) fn unsigned(&self) -> String {
            use alloy_primitives::U256;
            unsigned_1559(&Eip1559 {
                chain_id: self.chain_id,
                nonce: self.nonce,
                tip: U256::from(self.tip),
                max_fee: U256::from(self.max_fee),
                gas: self.gas,
                to: Some(Address::from(self.to)),
                value: U256::from(self.value),
                data: &self.data,
            })
        }
    }

    /// The fields `tampered` can change, by index.
    pub(crate) const FIELDS: [&str; 8] = [
        "recipient",
        "value",
        "nonce",
        "chain id",
        "calldata",
        "gas limit",
        "max fee",
        "priority fee",
    ];

    /// `f` with field `i` of `FIELDS` taken from `other`, nudged if the two happen to match.
    pub(crate) fn tampered(f: &Fields, other: &Fields, i: usize) -> Fields {
        let mut t = f.clone();
        match i {
            0 => {
                t.to = if other.to == f.to {
                    [f.to[0] ^ 1; 20]
                } else {
                    other.to
                }
            }
            1 => {
                t.value = if other.value == f.value {
                    f.value ^ 1
                } else {
                    other.value
                }
            }
            2 => {
                t.nonce = if other.nonce == f.nonce {
                    f.nonce ^ 1
                } else {
                    other.nonce
                }
            }
            3 => {
                t.chain_id = if other.chain_id == f.chain_id {
                    f.chain_id ^ 1
                } else {
                    other.chain_id
                }
            }
            4 => {
                t.data = other.data.clone();
                if t.data == f.data {
                    t.data.push(0);
                }
            }
            5 => {
                t.gas = if other.gas == f.gas {
                    f.gas ^ 1
                } else {
                    other.gas
                }
            }
            6 => {
                t.max_fee = if other.max_fee == f.max_fee {
                    f.max_fee ^ 1
                } else {
                    other.max_fee
                }
            }
            _ => {
                t.tip = if other.tip == f.tip {
                    f.tip ^ 1
                } else {
                    other.tip
                }
            }
        }
        t
    }

    fn fields() -> impl proptest::strategy::Strategy<Value = Fields> {
        use proptest::prelude::*;
        (
            1u64..,
            any::<u64>(),
            any::<u128>(),
            any::<u128>(),
            21_000u64..30_000_000,
            any::<[u8; 20]>(),
            any::<u128>(),
            proptest::collection::vec(any::<u8>(), 0..68),
        )
            .prop_map(
                |(chain_id, nonce, tip, max_fee, gas, to, value, data)| Fields {
                    chain_id,
                    nonce,
                    tip,
                    max_fee,
                    gas,
                    to,
                    value,
                    data,
                },
            )
    }

    /// SIG-A (METRICS/METRICS-PRESENT.md): 1,000 random payments, and for each one every field changed
    /// after the card, two ways: the signer hands back the other transaction signed by the right
    /// key, or the approved bytes carrying a signature over the other transaction. Plus the type
    /// swapped to 7702 and a signature by another key. `check` must refuse every one and pass the
    /// untouched payment. Seeded, so the counts are the same each run; `--nocapture` prints them.
    #[test]
    #[ignore = "SIG-A metric run, about 4 min in debug: cargo test --lib -- --ignored --nocapture a_change_to_any_field"]
    fn a_change_to_any_field_after_the_card_is_caught() {
        use alloy_primitives::U256;
        use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
        use std::cell::RefCell;
        use std::collections::BTreeMap;

        let mut runner = TestRunner::new_with_rng(
            Config::with_cases(1000),
            TestRng::deterministic_rng(RngAlgorithm::ChaCha),
        );
        // row -> (refused, tried); the control row counts passes.
        let tally = RefCell::new(BTreeMap::<String, (u32, u32)>::new());
        let note = |row: &str, ok: bool| {
            let mut t = tally.borrow_mut();
            let e = t.entry(row.to_string()).or_default();
            e.1 += 1;
            e.0 += u32::from(ok);
        };
        runner
            .run(
                &(fields(), fields(), 1u8..=254, 1u8..=254),
                |(f, other, kb, ob)| {
                    let k = key(kb);
                    let payer = address_of(&k);
                    let approved = f.unsigned();
                    let honest = sign(&k, &approved).unwrap();
                    note(
                        "control: untouched payment passes",
                        check(&approved, &honest, payer).is_ok(),
                    );
                    for (i, name) in FIELDS.iter().enumerate() {
                        let signed = sign(&k, &tampered(&f, &other, i).unsigned()).unwrap();
                        note(
                            &format!("{name}: other tx returned"),
                            check(&approved, &signed, payer).is_err(),
                        );
                        let (y, r, s) = parse(&decode_hex(&signed).unwrap())
                            .unwrap()
                            .signature
                            .unwrap();
                        let grafted = attach(&approved, &r, &s, y).unwrap();
                        note(
                            &format!("{name}: signature grafted"),
                            check(&approved, &grafted, payer).is_err(),
                        );
                    }
                    let auth = authorize(&k, f.chain_id, Address::from(other.to), f.nonce).unwrap();
                    let t4 = unsigned_7702(&SetCode {
                        chain_id: f.chain_id,
                        nonce: f.nonce,
                        tip: U256::from(f.tip),
                        max_fee: U256::from(f.max_fee),
                        gas: f.gas,
                        to: Address::from(f.to),
                        data: &f.data,
                        auth: &auth,
                    });
                    note(
                        "type 2 -> 4: other tx returned",
                        check(&approved, &sign(&k, &t4).unwrap(), payer).is_err(),
                    );
                    let other_key = key(if ob == kb {
                        kb.wrapping_add(1).max(1)
                    } else {
                        ob
                    });
                    note(
                        "signed by another key",
                        check(&approved, &sign(&other_key, &approved).unwrap(), payer).is_err(),
                    );
                    Ok(())
                },
            )
            .unwrap();
        let t = tally.into_inner();
        for (row, (n, tried)) in &t {
            println!("SIG-A {row}: {n}/{tried}");
        }
        assert_eq!(t.len(), 2 * FIELDS.len() + 3);
        assert!(
            t.values().all(|&(n, tried)| n == tried && tried == 1000),
            "{t:?}"
        );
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
        // Foundry writes keystores readable by everyone: the engine refuses that (D225).
        assert!(unlock_file(&file, "correct horse").is_err());
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let k = unlock_file(&file, "correct horse").unwrap().unwrap();
        assert!(printed.contains(&address_of(&k).to_string()), "{printed}");
        assert!(unlock_file(&file, "wrong").unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // regression: D225
    #[test]
    fn a_light_keystore_is_strengthened_to_the_same_key() {
        use std::os::unix::fs::PermissionsExt;
        let (light, address) = new_keystore("pw").unwrap();
        assert!(is_weak(&light), "Foundry's cost, 2^13");
        let key = unlock(&light, "pw").unwrap().unwrap();
        let strong = strengthen(&key, "pw").unwrap();
        assert!(!is_weak(&strong));
        let v: serde_json::Value = serde_json::from_slice(&strong).unwrap();
        assert_eq!(v["crypto"]["kdfparams"]["n"], 1u64 << STRONG_LOG_N);
        let started = std::time::Instant::now();
        let again = unlock(&strong, "pw").unwrap().unwrap();
        eprintln!("one unlock at 2^{STRONG_LOG_N}: {:?}", started.elapsed());
        assert_eq!(address_of(&again), address);
        assert!(unlock(&strong, "other").unwrap().is_none());
        // Written in place of the old file, privately, with no temporary file left behind.
        let dir = std::env::temp_dir().join(format!("pe-strong-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = dir.join("savings");
        std::fs::write(&file, &light).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        replace_private(&file, &strong).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), strong);
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert!(unlock_file(&file, "pw").unwrap().is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // regression: D225
    #[test]
    fn only_a_private_key_file_in_a_private_folder_is_used() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        let dir = std::env::temp_dir().join(format!("pe-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        mode(&dir, 0o700);
        let file = dir.join("key");
        std::fs::write(&file, b"{}").unwrap();
        for (m, ok) in [
            (0o600, true),
            (0o400, true),
            (0o640, false),
            (0o604, false),
            (0o644, false),
        ] {
            mode(&file, m);
            assert_eq!(check_private(&file).is_ok(), ok, "file mode {m:o}");
        }
        mode(&file, 0o600);
        // A folder others can read is fine; one others can write is not (files could be swapped).
        for (m, ok) in [(0o700, true), (0o755, true), (0o775, false), (0o777, false)] {
            mode(&dir, m);
            assert_eq!(check_private(&file).is_ok(), ok, "folder mode {m:o}");
        }
        mode(&dir, 0o700);
        // A link to a private file is still refused: the link itself could be swapped.
        let link = dir.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(
            check_private(&link)
                .unwrap_err()
                .to_string()
                .contains("not a plain file")
        );
        assert!(check_private(&dir.join("missing")).is_err());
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
