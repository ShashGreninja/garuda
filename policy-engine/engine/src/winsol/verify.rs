//! Checking a signed transaction the extension returned against the unsigned one the engine
//! approved (PROTOCOL.md 2.4, "G6").
//!
//! The engine builds the unsigned EIP-1559 transaction with `cast mktx --raw-unsigned`. The
//! signed one must carry exactly those nine fields, byte for byte, and recover to the payer's
//! address. The extension's guards are the first line; this is the engine refusing to
//! publish anything it did not approve, even if the extension is wrong or hostile.

use alloy_primitives::{Address, B256, keccak256};
use anyhow::{Context, Result, anyhow, bail};
use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use rlp::RlpStream;

/// EIP-1559 transaction type byte.
const TYPE_2: u8 = 0x02;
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
        .ok_or_else(|| anyhow!("the extension returned an unsigned transaction"))?;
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
    use k256::ecdsa::SigningKey;

    /// An unsigned EIP-1559 transfer built the way `cast mktx --raw-unsigned` builds it.
    fn unsigned(nonce: u64, value: u64) -> Vec<u8> {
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
        raw
    }

    fn address_of(key: &SigningKey) -> Address {
        let point = key.verifying_key().to_encoded_point(false);
        Address::from_slice(&keccak256(&point.as_bytes()[1..])[12..])
    }

    fn signed(unsigned: &[u8], key: &SigningKey) -> String {
        let hash = keccak256(unsigned);
        let (sig, id) = key.sign_prehash_recoverable(hash.as_slice()).unwrap();
        let r = B256::from_slice(&sig.r().to_bytes());
        let s = B256::from_slice(&sig.s().to_bytes());
        let rlp = rlp::Rlp::new(&unsigned[1..]);
        let mut fields = Vec::new();
        for i in 0..UNSIGNED_FIELDS {
            fields.push(rlp.at(i).unwrap().as_raw().to_vec());
        }
        let mut stream = RlpStream::new_list(SIGNED_FIELDS);
        for f in &fields {
            stream.append_raw(f, 1);
        }
        stream.append(&u64::from(id.to_byte()));
        stream.append(&r.as_slice().to_vec());
        stream.append(&s.as_slice().to_vec());
        let mut out = vec![TYPE_2];
        out.extend_from_slice(&stream.out());
        format!("0x{}", alloy_primitives::hex::encode(&out))
    }

    #[test]
    fn a_faithful_signature_over_the_approved_bytes_passes() {
        let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let payer = address_of(&key);
        let raw = unsigned(3, 12_345);
        let hex = format!("0x{}", alloy_primitives::hex::encode(&raw));
        check(&hex, &signed(&raw, &key), payer).unwrap();
    }

    #[test]
    fn a_changed_value_or_payee_is_refused() {
        let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let payer = address_of(&key);
        let approved = format!("0x{}", alloy_primitives::hex::encode(unsigned(3, 12_345)));
        // Signed a different amount: the bytes no longer match, whatever the signature says.
        let other = signed(&unsigned(3, 999_999), &key);
        let err = check(&approved, &other, payer).unwrap_err();
        assert!(
            err.to_string().contains("not the one that was approved"),
            "{err}"
        );
        // A different nonce is caught too.
        let other = signed(&unsigned(4, 12_345), &key);
        assert!(check(&approved, &other, payer).is_err());
    }

    #[test]
    fn another_key_is_refused() {
        let signer_key = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let payer_key = SigningKey::from_slice(&[9u8; 32]).unwrap();
        let raw = unsigned(1, 1);
        let hex = format!("0x{}", alloy_primitives::hex::encode(&raw));
        let err = check(&hex, &signed(&raw, &signer_key), address_of(&payer_key)).unwrap_err();
        assert!(err.to_string().contains("not by the payer"), "{err}");
    }

    #[test]
    fn only_type_2_and_unspoofable_hex() {
        let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let payer = address_of(&key);
        assert!(check("not hex", "0x02c0", payer).is_err());
        assert!(check("0x02c0", "0x01c0", payer).is_err());
        // A signed transaction handed in as the "unsigned" side is refused outright.
        let raw = unsigned(1, 1);
        assert!(
            check(&signed(&raw, &key), &signed(&raw, &key), payer)
                .unwrap_err()
                .to_string()
                .contains("already carries a signature")
        );
    }
}
