//! Ledger hardware wallets (D227). The key never leaves the device: the engine sends it the
//! exact unsigned transaction, the user checks and confirms it on the device's own screen,
//! and the device returns a signature. The engine attaches it and checks it recovers to the
//! wallet's address before anything is published, as for a keystore (`sign::check`).
//!
//! Only Ledger's Ethereum app protocol, spoken directly over USB HID on this machine: no
//! Ledger Live, no bridge, no service. Tests use Ledger's emulator, Speculos, over its local
//! APDU port (`POLICY_LEDGER_TCP`, loopback only).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use alloy_primitives::Address;
use anyhow::{Context, Result, anyhow, bail};
use engine_proto::{Answer, ConfigLine, Prompt};
use serde_json::json;

use super::conn::{Conn, Outcome, Stop, stop};
use super::{Ctx, new_wallet_name, policy_password, sign};
use crate::store::{Payer, Store};

/// The first account Ledger Live uses (BIP-44, Ethereum).
pub const DEFAULT_PATH: &str = "m/44'/60'/0'/0/0";
/// Tests and the emulator only: Speculos's APDU port, `127.0.0.1:<port>`.
const TCP_ENV: &str = "POLICY_LEDGER_TCP";
const LEDGER_VENDOR: u16 = 0x2c97;
const CLA: u8 = 0xe0;
const INS_ADDRESS: u8 = 0x02;
const INS_SIGN: u8 = 0x04;
/// HID framing: 64-byte reports on channel 0x0101, tag 0x05, with a sequence number.
const PACKET: usize = 64;
const CHANNEL: u16 = 0x0101;
const TAG: u8 = 0x05;
const MAX_APDU_DATA: usize = 255;
/// How long the device may take: the user reads the transaction and confirms it.
const USER_WAIT: Duration = Duration::from_secs(180);

/// A connection to the device: one APDU in, its data out (status checked).
pub trait Transport {
    fn exchange(&mut self, apdu: &[u8]) -> Result<Vec<u8>>;
}

/// What a status word means, said the way the user can act on it.
fn status(sw: u16) -> Result<()> {
    match sw {
        0x9000 => Ok(()),
        0x6985 => bail!("declined on the Ledger"),
        0x5515 | 0x6b0c => bail!("the Ledger is locked: unlock it with its PIN"),
        0x6511 | 0x6d00 | 0x6e00 | 0x6e01 => {
            bail!("open the Ethereum app on the Ledger")
        }
        0x6a80 => bail!(
            "the Ledger's Ethereum app refused the data; for a contract call, turn on blind signing in its settings"
        ),
        other => bail!("the Ledger answered status {other:#06x}"),
    }
}

/// Speculos's APDU server: a 4-byte length and the APDU; back, a 4-byte length, the data
/// and a 2-byte status word.
pub struct Tcp(TcpStream);

impl Tcp {
    pub fn connect(addr: &str) -> Result<Tcp> {
        let a: SocketAddr = addr
            .parse()
            .with_context(|| format!("{TCP_ENV} must be 127.0.0.1:<port>, not {addr:?}"))?;
        if !a.ip().is_loopback() {
            bail!("{TCP_ENV} must be on this machine (127.0.0.1), not {a}");
        }
        let s = TcpStream::connect_timeout(&a, Duration::from_secs(5))
            .with_context(|| format!("connecting to the Ledger emulator at {a}"))?;
        s.set_read_timeout(Some(USER_WAIT))?;
        Ok(Tcp(s))
    }
}

impl Transport for Tcp {
    fn exchange(&mut self, apdu: &[u8]) -> Result<Vec<u8>> {
        let mut out = (apdu.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(apdu);
        self.0.write_all(&out)?;
        let mut len = [0u8; 4];
        self.0.read_exact(&mut len)?;
        let mut data = vec![0u8; u32::from_be_bytes(len) as usize];
        self.0.read_exact(&mut data)?;
        let mut sw = [0u8; 2];
        self.0.read_exact(&mut sw)?;
        status(u16::from_be_bytes(sw))?;
        Ok(data)
    }
}

/// A Ledger on USB.
pub struct Hid(hidapi::HidDevice);

impl Hid {
    pub fn open() -> Result<Hid> {
        let api = hidapi::HidApi::new().context("opening USB HID")?;
        let info = api
            .device_list()
            .filter(|d| d.vendor_id() == LEDGER_VENDOR)
            // The APDU interface: usage page 0xffa0, or interface 0 where the OS gives no usage.
            .find(|d| d.usage_page() == 0xffa0 || d.interface_number() == 0)
            .ok_or_else(|| {
                anyhow!("no Ledger found: plug it in, unlock it and open the Ethereum app")
            })?;
        Ok(Hid(info.open_device(&api).context("opening the Ledger")?))
    }
}

/// Splits an APDU into HID reports (Ledger's framing).
pub fn frames(apdu: &[u8]) -> Vec<[u8; PACKET]> {
    let mut payload = (apdu.len() as u16).to_be_bytes().to_vec();
    payload.extend_from_slice(apdu);
    payload
        .chunks(PACKET - 5)
        .enumerate()
        .map(|(seq, chunk)| {
            let mut p = [0u8; PACKET];
            p[..2].copy_from_slice(&CHANNEL.to_be_bytes());
            p[2] = TAG;
            p[3..5].copy_from_slice(&(seq as u16).to_be_bytes());
            p[5..5 + chunk.len()].copy_from_slice(chunk);
            p
        })
        .collect()
}

/// Joins HID reports back into a response (data and status word), checking the framing.
pub fn unframe(next: &mut dyn FnMut() -> Result<[u8; PACKET]>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut want = None;
    let mut seq = 0u16;
    loop {
        let p = next()?;
        if u16::from_be_bytes([p[0], p[1]]) != CHANNEL || p[2] != TAG {
            bail!("the Ledger answered on another channel");
        }
        if u16::from_be_bytes([p[3], p[4]]) != seq {
            bail!("the Ledger's answer is out of order");
        }
        let body = if seq == 0 {
            want = Some(usize::from(u16::from_be_bytes([p[5], p[6]])));
            &p[7..]
        } else {
            &p[5..]
        };
        out.extend_from_slice(body);
        let n = want.unwrap_or(0);
        if out.len() >= n {
            out.truncate(n);
            return Ok(out);
        }
        seq += 1;
    }
}

impl Transport for Hid {
    fn exchange(&mut self, apdu: &[u8]) -> Result<Vec<u8>> {
        for f in frames(apdu) {
            // hidapi takes the report number first: 0, the Ledger's only report.
            let mut report = vec![0u8];
            report.extend_from_slice(&f);
            self.0.write(&report).context("writing to the Ledger")?;
        }
        let mut read = || -> Result<[u8; PACKET]> {
            let mut buf = [0u8; PACKET];
            let n = self
                .0
                .read_timeout(&mut buf, USER_WAIT.as_millis() as i32)
                .context("reading from the Ledger")?;
            if n == 0 {
                bail!("the Ledger didn't answer in time");
            }
            Ok(buf)
        };
        let mut resp = unframe(&mut read)?;
        if resp.len() < 2 {
            bail!("the Ledger's answer is too short");
        }
        let sw = u16::from_be_bytes([resp[resp.len() - 2], resp[resp.len() - 1]]);
        resp.truncate(resp.len() - 2);
        status(sw)?;
        Ok(resp)
    }
}

/// The device: the emulator when `POLICY_LEDGER_TCP` is set (loopback only), else USB.
pub fn open() -> Result<Box<dyn Transport>> {
    match std::env::var(TCP_ENV) {
        Ok(addr) => Ok(Box::new(Tcp::connect(&addr)?)),
        Err(_) => Ok(Box::new(Hid::open()?)),
    }
}

/// `m/44'/60'/0'/0/0` as the app takes it: a count, then each index, hardened ones with the
/// top bit set.
pub fn path_bytes(path: &str) -> Result<Vec<u8>> {
    let parts: Vec<&str> = path
        .strip_prefix("m/")
        .ok_or_else(|| anyhow!("a Ledger path starts with m/"))?
        .split('/')
        .collect();
    if parts.is_empty() || parts.len() > 10 {
        bail!("a Ledger path has 1 to 10 parts");
    }
    let mut out = vec![parts.len() as u8];
    for p in parts {
        let (n, hard) = match p.strip_suffix('\'') {
            Some(n) => (n, true),
            None => (p, false),
        };
        let n: u32 = n
            .parse()
            .with_context(|| format!("{p:?} in a Ledger path"))?;
        if n >= 0x8000_0000 {
            bail!("{p:?} is out of range in a Ledger path");
        }
        out.extend_from_slice(&(if hard { n | 0x8000_0000 } else { n }).to_be_bytes());
    }
    Ok(out)
}

fn apdu(ins: u8, p1: u8, p2: u8, data: &[u8]) -> Vec<u8> {
    let mut a = vec![CLA, ins, p1, p2, data.len() as u8];
    a.extend_from_slice(data);
    a
}

/// The address at `path`. With `show`, the device displays it and the user confirms it
/// matches what the wallet will save.
pub fn address(t: &mut dyn Transport, path: &str, show: bool) -> Result<Address> {
    let data = t.exchange(&apdu(INS_ADDRESS, u8::from(show), 0, &path_bytes(path)?))?;
    let pk_len = usize::from(*data.first().ok_or_else(|| anyhow!("an empty answer"))?);
    let at = 1 + pk_len;
    let addr_len = usize::from(
        *data
            .get(at)
            .ok_or_else(|| anyhow!("the Ledger's address answer is too short"))?,
    );
    let hex = data
        .get(at + 1..at + 1 + addr_len)
        .ok_or_else(|| anyhow!("the Ledger's address answer is too short"))?;
    let hex = std::str::from_utf8(hex).context("the Ledger's address")?;
    format!("0x{}", hex.trim_start_matches("0x"))
        .parse()
        .context("the Ledger's address")
}

/// Signs `unsigned` on the device at `path`, for `payer`: the user reads and confirms it on
/// the Ledger's screen. The signature must recover to `payer` (`sign::check`).
pub fn sign_tx(
    t: &mut dyn Transport,
    path: &str,
    unsigned: &str,
    payer: Address,
) -> Result<String> {
    let mut data = path_bytes(path)?;
    data.extend_from_slice(&sign::signing_payload(unsigned)?);
    let mut answer = Vec::new();
    for (i, chunk) in data.chunks(MAX_APDU_DATA).enumerate() {
        answer = t.exchange(&apdu(INS_SIGN, if i == 0 { 0x00 } else { 0x80 }, 0, chunk))?;
    }
    if answer.len() != 65 {
        bail!("the Ledger's signature is {} bytes, not 65", answer.len());
    }
    let (r, s): ([u8; 32], [u8; 32]) = (
        answer[1..33].try_into().unwrap(),
        answer[33..65].try_into().unwrap(),
    );
    // The app gives the parity as 0/1 or 27/28 (or with the chain id folded in, legacy):
    // whichever recovers to the payer is the one.
    for parity in [answer[0] & 1, (answer[0] & 1) ^ 1] {
        let signed = sign::attach(unsigned, &r, &s, parity)?;
        if sign::check(unsigned, &signed, payer).is_ok() {
            return Ok(signed);
        }
    }
    bail!(
        "the Ledger's signature doesn't recover to {payer}: is this the right device and account?"
    )
}

/// `wallet add_ledger <name>`: the first Ethereum address of the Ledger the user has plugged
/// in, shown on the device for them to check, added as a wallet. Behind the policy password,
/// like any wallet.
pub fn add(c: &mut Conn, ctx: &Ctx, re: &str, name: &str) -> Outcome {
    let mut store = Store::open(&ctx.store_path)?;
    let name = new_wallet_name(&store, name)?;
    let lines = vec![ConfigLine {
        text: format!(
            "Add the Ledger wallet \"{name}\": its first Ethereum account ({DEFAULT_PATH}). Plug the Ledger in, unlock it and open the Ethereum app; it will show the address for you to check."
        ),
        needs_password: true,
    }];
    if c.ask(re, Prompt::Confirm { lines })? != Answer::Yes {
        return Err(stop("declined", "the user declined the change"));
    }
    policy_password(c, re, &mut store, "add a wallet", vec![name.clone()])?;
    let mut device = open().map_err(ledger_stop)?;
    let address = address(device.as_mut(), DEFAULT_PATH, true).map_err(ledger_stop)?;
    if let Some(p) = store.data.payers.iter().find(|p| p.address == address) {
        return Err(stop(
            "exists",
            format!("{address} is already the wallet \"{}\"", p.name),
        ));
    }
    store.data.payers.push(Payer {
        name: name.clone(),
        address,
        account: String::new(),
        locked: false,
        ledger: Some(DEFAULT_PATH.to_string()),
    });
    store.save()?;
    Ok((
        format!("Ledger wallet \"{name}\" added ({address})"),
        json!({"name": name, "address": address, "ledger": DEFAULT_PATH}),
    ))
}

/// A device error as an answer: a decline on the device is the user's no.
pub fn ledger_stop(e: anyhow::Error) -> Stop {
    let m = format!("{e:#}");
    if m.contains("declined on the Ledger") {
        stop("declined", "declined on the Ledger; nothing was sent")
    } else {
        stop("ledger_failed", m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_encode_as_the_app_takes_them() {
        assert_eq!(
            path_bytes(DEFAULT_PATH).unwrap(),
            [
                vec![5u8],
                0x8000_002cu32.to_be_bytes().to_vec(),
                0x8000_003cu32.to_be_bytes().to_vec(),
                0x8000_0000u32.to_be_bytes().to_vec(),
                0u32.to_be_bytes().to_vec(),
                0u32.to_be_bytes().to_vec(),
            ]
            .concat()
        );
        for bad in [
            "44'/60'",
            "m/",
            "m/x",
            "m/2147483648",
            "m/1/2/3/4/5/6/7/8/9/10/11",
        ] {
            assert!(path_bytes(bad).is_err(), "{bad}");
        }
    }

    // regression: D227
    #[test]
    fn hid_frames_round_trip_across_several_reports() {
        let apdu: Vec<u8> = (0..300u16).map(|i| i as u8).collect();
        let f = frames(&apdu);
        assert_eq!(f.len(), (2 + 300usize).div_ceil(59));
        // The device answers with the same framing: feed the frames back.
        let mut it = f.into_iter();
        let back = unframe(&mut || it.next().ok_or_else(|| anyhow!("ran out"))).unwrap();
        assert_eq!(back, apdu);
        let mut wrong = frames(&apdu);
        wrong[1][3..5].copy_from_slice(&5u16.to_be_bytes());
        let mut it = wrong.into_iter();
        assert!(unframe(&mut || it.next().ok_or_else(|| anyhow!("ran out"))).is_err());
    }

    #[test]
    fn device_statuses_say_what_to_do() {
        assert!(status(0x9000).is_ok());
        for (sw, says) in [
            (0x6985, "declined"),
            (0x5515, "unlock"),
            (0x6e00, "Ethereum app"),
            (0x6a80, "blind signing"),
        ] {
            assert!(
                status(sw).unwrap_err().to_string().contains(says),
                "{sw:#x}"
            );
        }
        assert_eq!(
            ledger_stop(anyhow!("declined on the Ledger")).code,
            "declined"
        );
    }

    #[test]
    fn the_emulator_port_must_be_on_this_machine() {
        assert!(Tcp::connect("10.0.0.5:9999").is_err());
        assert!(Tcp::connect("speculos:9999").is_err());
    }

    /// A device that signs with a known key, as the app would, to check the engine assembles
    /// and checks the signature: both parities and the 27/28 form.
    struct FakeLedger {
        key: k256::ecdsa::SigningKey,
        v_offset: u8,
        got: Vec<u8>,
        /// A hostile device: signs this payload instead of the one it was sent.
        swap: Option<Vec<u8>>,
    }

    impl Transport for FakeLedger {
        fn exchange(&mut self, apdu: &[u8]) -> Result<Vec<u8>> {
            assert_eq!(apdu[0], CLA);
            assert_eq!(usize::from(apdu[4]), apdu.len() - 5);
            self.got.extend_from_slice(&apdu[5..]);
            if apdu[1] != INS_SIGN || apdu.len() - 5 == MAX_APDU_DATA {
                return Ok(vec![]);
            }
            let sent = &self.got[path_bytes(DEFAULT_PATH).unwrap().len()..];
            let payload = self.swap.as_deref().unwrap_or(sent);
            let (sig, id) = self
                .key
                .sign_prehash_recoverable(alloy_primitives::keccak256(payload).as_slice())
                .unwrap();
            let mut out = vec![id.to_byte() + self.v_offset];
            out.extend_from_slice(&sig.r().to_bytes());
            out.extend_from_slice(&sig.s().to_bytes());
            Ok(out)
        }
    }

    // regression: D227
    #[test]
    fn a_device_signature_is_attached_and_checked_against_the_wallet() {
        let (json, address) = sign::new_keystore("pw").unwrap();
        let key = sign::unlock(&json, "pw").unwrap().unwrap();
        let unsigned = sign::unsigned_1559(&sign::Eip1559 {
            chain_id: 11155111,
            nonce: 3,
            tip: alloy_primitives::U256::from(1_000_000_000u64),
            max_fee: alloy_primitives::U256::from(30_000_000_000u64),
            gas: 21_000,
            to: Some(Address::repeat_byte(2)),
            value: alloy_primitives::U256::from(10u64).pow(alloy_primitives::U256::from(16u64)),
            data: &[],
        });
        for v_offset in [0, 27] {
            let mut dev = FakeLedger {
                key: key.clone(),
                v_offset,
                got: vec![],
                swap: None,
            };
            let signed = sign_tx(&mut dev, DEFAULT_PATH, &unsigned, address).unwrap();
            assert!(sign::check(&unsigned, &signed, address).is_ok());
        }
        // Another account's signature is refused.
        let mut dev = FakeLedger {
            key: key.clone(),
            v_offset: 0,
            got: vec![],
            swap: None,
        };
        assert!(sign_tx(&mut dev, DEFAULT_PATH, &unsigned, Address::repeat_byte(9)).is_err());
    }

    /// SIG-A on the Ledger path: a device that signs a transaction with any one field changed
    /// from the approved one is refused, and nothing comes back to broadcast.
    #[test]
    fn a_device_that_signs_another_transaction_is_refused() {
        use sign::tests::{FIELDS, Fields, tampered};
        let (json, address) = sign::new_keystore("pw").unwrap();
        let key = sign::unlock(&json, "pw").unwrap().unwrap();
        let f = Fields {
            chain_id: 11155111,
            nonce: 3,
            tip: 1_000_000_000,
            max_fee: 30_000_000_000,
            gas: 21_000,
            to: [2; 20],
            value: 10u128.pow(16),
            data: vec![],
        };
        let other = Fields {
            chain_id: 1,
            nonce: 4,
            tip: 2_000_000_000,
            max_fee: 31_000_000_000,
            gas: 60_000,
            to: [9; 20],
            value: 10u128.pow(18),
            data: vec![0xa9, 0x05, 0x9c, 0xbb],
        };
        let unsigned = f.unsigned();
        let device = |swap| FakeLedger {
            key: key.clone(),
            v_offset: 0,
            got: vec![],
            swap,
        };
        assert!(sign_tx(&mut device(None), DEFAULT_PATH, &unsigned, address).is_ok());
        for (i, name) in FIELDS.iter().enumerate() {
            let swap = sign::signing_payload(&tampered(&f, &other, i).unsigned()).unwrap();
            let err =
                sign_tx(&mut device(Some(swap)), DEFAULT_PATH, &unsigned, address).unwrap_err();
            assert!(err.to_string().contains("doesn't recover"), "{name}: {err}");
        }
    }
}
