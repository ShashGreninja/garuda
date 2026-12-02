//! The zkAPI client's management API (`/admin/*` and `/v1/models` on `clientd.sock`), for
//! the F7 panel. The same calls upstream's `zkapi-clientd fund`, `withdraw` and `fund return`
//! make: the local bearer key from `config.json` and the owner-only `management-token`, over
//! the private UDS only. Every quote and status is checked against the configured network
//! before the panel shows it; the approval lines are built from these checked values only.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use zeroize::Zeroizing;

use crate::server_manager::RuntimePaths;

pub const SEPOLIA: u64 = 11_155_111;
pub const MAINNET: u64 = 1;
/// The local anvil chain the zkAPI test client uses (`~/zkapi-anvil-test`).
pub const ANVIL: u64 = 31_337;
/// Upstream's management calls wait up to ten minutes (deposits sign and broadcast).
const TIMEOUT: Duration = Duration::from_secs(600);
const MAX_BODY: usize = 64 * 1024;

#[derive(Clone)]
pub struct Admin {
    socket: PathBuf,
    api_key: Zeroizing<String>,
    token: Zeroizing<String>,
    pub chain_id: u64,
    pub network: String,
}

fn private_file(path: &Path) -> io::Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || meta.permissions().mode() & 0o077 != 0
        || meta.uid() != unsafe { libc::geteuid() }
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} must be a private owner-owned file", path.display()),
        ));
    }
    fs::read(path)
}

/// The active private note as the companion holds it: its id, balance (gwei) and the
/// vault's expiry for it (unix seconds). After that time anyone may call the vault's
/// `claimExpired`, which sends the whole deposit to the zkAPI treasury.
#[derive(Clone, Debug, PartialEq)]
pub struct NoteExpiry {
    pub note_id: u64,
    pub balance: u64,
    pub expiry_ts: u64,
}

/// Reads the companion's `/wallet/status` (on `walletd.sock`, with the profile's bridge
/// token, as the client does). `Ok(None)`: no active note.
pub fn note_expiry(paths: &RuntimePaths) -> Result<Option<NoteExpiry>, String> {
    let config: Value = private_file(&paths.config_dir.join("config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or("zkapi-clientd config.json is unreadable")?;
    let token = config["zkapi"]["bridge_token"]
        .as_str()
        .filter(|t| t.len() >= 32 && !t.contains(['\r', '\n']))
        .ok_or("the zkAPI bridge token is missing")?;
    crate::zkapi_proxy::verify_peer_socket(&paths.wallet_socket)
        .map_err(|e| format!("zkAPI companion unavailable: {e}"))?;
    let (status, body) =
        crate::server_manager::request(&paths.wallet_socket, "GET", "/wallet/status", Some(token))
            .map_err(|e| format!("zkAPI companion unavailable: {e}"))?;
    if status != 200 {
        return Err(format!("zkAPI companion status: HTTP {status}"));
    }
    parse_note_expiry(&serde_json::from_str(&body).unwrap_or(Value::Null))
}

fn parse_note_expiry(v: &Value) -> Result<Option<NoteExpiry>, String> {
    match v["has_note"].as_bool() {
        Some(false) => Ok(None),
        Some(true) => {
            let n = &v["note"];
            match (
                n["note_id"].as_u64(),
                n["current_balance"].as_u64(),
                n["expiry_ts"].as_u64(),
            ) {
                (Some(note_id), Some(balance), Some(expiry_ts))
                    if note_id <= u64::from(u32::MAX) && expiry_ts > 0 =>
                {
                    Ok(Some(NoteExpiry {
                        note_id,
                        balance,
                        expiry_ts,
                    }))
                }
                _ => Err("the zkAPI companion's note status is invalid".into()),
            }
        }
        None => Err("the zkAPI companion's status is invalid".into()),
    }
}

impl Admin {
    pub fn load(paths: &RuntimePaths) -> io::Result<Admin> {
        let config: Value =
            serde_json::from_slice(&private_file(&paths.config_dir.join("config.json"))?)
                .map_err(|_| io::Error::other("zkapi-clientd config.json is invalid"))?;
        let api_key = config["api_key"]
            .as_str()
            .filter(|k| k.len() >= 32 && !k.contains(['\r', '\n']))
            .ok_or_else(|| io::Error::other("zkapi-clientd API key is missing"))?;
        let network = config["zkapi"]["network"]
            .as_str()
            .unwrap_or("mainnet")
            .to_string();
        let chain_id = match network.as_str() {
            "mainnet" => MAINNET,
            "sepolia" => SEPOLIA,
            "anvil" => ANVIL,
            _ => return Err(io::Error::other("zkAPI network setting is unsupported")),
        };
        let token = private_file(&paths.config_dir.join("management-token"))?;
        let token = String::from_utf8(token)
            .map_err(|_| io::Error::other("management-token is invalid"))?;
        let token = token.trim();
        if token.len() < 32 || token.contains(['\r', '\n']) {
            return Err(io::Error::other("management-token is invalid"));
        }
        Ok(Admin {
            socket: paths.client_socket.clone(),
            api_key: Zeroizing::new(api_key.to_string()),
            token: Zeroizing::new(token.to_string()),
            chain_id,
            network,
        })
    }

    pub fn get(&self, path: &str) -> Result<Value, String> {
        self.request("GET", path, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.request("POST", path, Some(body))
    }

    fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        self.exchange(method, path, body)
            .map_err(|e| format!("zkAPI client unavailable: {e}"))?
    }

    fn exchange(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> io::Result<Result<Value, String>> {
        crate::zkapi_proxy::verify_peer_socket(&self.socket)?;
        let mut stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let payload = body.map(Value::to_string).unwrap_or_default();
        let mut head = Zeroizing::new(format!(
            "{method} {path} HTTP/1.1\r\nHost: zkapi-clientd\r\nConnection: close\r\n\
             Authorization: Bearer {}\r\nX-OA-Management-Token: {}\r\n",
            self.api_key.as_str(),
            self.token.as_str()
        ));
        if body.is_some() {
            head.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(payload.as_bytes())?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let status: u16 = line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| io::Error::other("invalid response status"))?;
        let (mut chunked, mut length) = (false, None);
        loop {
            line.clear();
            reader.read_line(&mut line)?;
            let header = line.trim_end();
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                let value = value.trim();
                if name.eq_ignore_ascii_case("transfer-encoding") {
                    chunked = value.eq_ignore_ascii_case("chunked");
                } else if name.eq_ignore_ascii_case("content-length") {
                    length = value.parse::<usize>().ok();
                }
            }
        }
        let mut raw = Vec::new();
        let limit = MAX_BODY as u64 + 1;
        if chunked {
            crate::zkapi_proxy::ChunkedReader::new(reader)
                .take(limit)
                .read_to_end(&mut raw)?;
        } else if let Some(n) = length {
            if n > MAX_BODY {
                return Err(io::Error::other("response too large"));
            }
            raw.resize(n, 0);
            reader.read_exact(&mut raw)?;
        } else {
            reader.take(limit).read_to_end(&mut raw)?;
        }
        if raw.len() > MAX_BODY {
            return Err(io::Error::other("response too large"));
        }
        let value: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        if status != 200 {
            // Funding routes answer {"error": "…"}, the API {"error": {"message": "…"}}.
            let why = value["error"]
                .as_str()
                .or_else(|| value["error"]["message"].as_str())
                .map(|s| s.chars().filter(|c| !c.is_control()).take(300).collect())
                .unwrap_or_else(|| format!("HTTP {status}"));
            return Ok(Err(why));
        }
        if value.is_null() {
            return Err(io::Error::other("invalid JSON response"));
        }
        Ok(Ok(value))
    }

    /// A status (funding, withdrawal or return) on this network, with a valid address.
    pub fn state(&self, v: Value) -> Result<Value, String> {
        if v["chain_id"].as_u64() != Some(self.chain_id) || !is_address(&v["address"]) {
            return Err("the zkAPI client answered for a different network".into());
        }
        Ok(v)
    }

    /// A payment quote of `kind` on this network, checked as upstream's CLI checks it.
    pub fn quote(&self, v: Value, kind: &str) -> Result<Quote, String> {
        let q = Quote::from_value(&v).ok_or_else(|| "invalid zkAPI quote".to_string())?;
        let quantities = [
            &q.principal_wei,
            &q.balance_wei,
            &q.expected_fee_wei,
            &q.required_total_wei,
            &q.shortfall_wei,
        ];
        if q.chain_id != self.chain_id
            || q.kind != kind
            || q.id.len() != 64
            || !q.id.bytes().all(|b| b.is_ascii_hexdigit())
            || !is_address(&Value::String(q.address.clone()))
            || !is_address(&Value::String(q.contract_address.clone()))
            || !quantities.iter().all(|s| is_amount(s))
            || q.destination
                .as_ref()
                .is_some_and(|d| !d.is_empty() && !is_address(&Value::String(d.clone())))
        {
            return Err("the zkAPI quote is invalid or for a different network".into());
        }
        Ok(q)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Quote {
    pub id: String,
    pub kind: String,
    pub address: String,
    pub chain_id: u64,
    pub contract_address: String,
    /// Gwei, for deposits and withdrawals.
    pub amount: u64,
    pub destination: Option<String>,
    pub note_id: u64,
    pub principal_wei: String,
    pub balance_wei: String,
    pub expected_fee_wei: String,
    pub required_total_wei: String,
    pub shortfall_wei: String,
}

#[cfg(test)]
impl Admin {
    /// A quote as `quote` parses it, without a client (panel tests).
    pub fn parse_quote_for_tests(v: &Value) -> Quote {
        Quote::from_value(v).expect("a well-formed quote")
    }
}

impl Quote {
    fn from_value(v: &Value) -> Option<Quote> {
        let text = |k: &str| v[k].as_str().map(String::from);
        Some(Quote {
            id: text("id")?,
            kind: text("kind")?,
            address: text("address")?,
            chain_id: v["chain_id"].as_u64()?,
            contract_address: text("contract_address")?,
            amount: v["amount"].as_u64().unwrap_or(0),
            destination: text("destination"),
            note_id: v["note_id"].as_u64().unwrap_or(0),
            principal_wei: text("principal_wei")?,
            balance_wei: text("balance_wei")?,
            expected_fee_wei: text("expected_fee_wei")?,
            required_total_wei: text("required_total_wei")?,
            shortfall_wei: text("shortfall_wei")?,
        })
    }

    pub fn short(&self) -> bool {
        self.shortfall_wei.parse::<u128>().unwrap_or(0) > 0
    }
}

pub fn is_address(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 42 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
    })
}

fn is_amount(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_digit())
}

/// Wei (a decimal string) as ETH with up to 6 decimals.
pub fn eth_wei(wei: &str) -> String {
    let w = wei.parse::<u128>().unwrap_or(0);
    trim(
        format!("{}.{:018}", w / 10u128.pow(18), w % 10u128.pow(18)),
        6,
    )
}

/// Gwei as ETH with up to 6 decimals.
pub fn eth_gwei(gwei: u64) -> String {
    trim(
        format!("{}.{:09}", gwei / 1_000_000_000, gwei % 1_000_000_000),
        6,
    )
}

fn trim(s: String, places: usize) -> String {
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let frac: String = frac.chars().take(places).collect();
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        int.to_string()
    } else {
        format!("{int}.{frac}")
    }
}

/// "0.01" ETH as gwei (up to 9 decimals), positive.
pub fn parse_gwei(text: &str) -> Option<u64> {
    parse_units(text, 9)
        .and_then(|v| u64::try_from(v).ok())
        .filter(|v| *v > 0)
}

/// "0.01" ETH as wei (up to 18 decimals), positive.
pub fn parse_wei(text: &str) -> Option<String> {
    parse_units(text, 18)
        .filter(|v| *v > 0)
        .map(|v| v.to_string())
}

fn parse_units(text: &str, decimals: u32) -> Option<u128> {
    let text = text.trim();
    let (int, frac) = text.split_once('.').unwrap_or((text, ""));
    if (int.is_empty() && frac.is_empty())
        || frac.len() > decimals as usize
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let int: u128 = if int.is_empty() { 0 } else { int.parse().ok()? };
    let frac: u128 = if frac.is_empty() {
        0
    } else {
        format!("{frac:0<width$}", width = decimals as usize)
            .parse()
            .ok()?
    };
    int.checked_mul(10u128.pow(decimals))?.checked_add(frac)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixListener;

    /// A private dir with a mock client socket: answers each connection with `reply` and
    /// hands back the raw request it read.
    fn mock(tag: &str, replies: Vec<String>) -> (PathBuf, std::sync::mpsc::Receiver<String>) {
        let dir = std::env::temp_dir().join(format!("zkadm-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("clientd.sock");
        // A chmod, not the umask: the umask is process-wide and tests run in parallel.
        let listener = UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for reply in replies {
                let (mut s, _) = listener.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut req = String::new();
                let mut len = 0usize;
                loop {
                    let mut l = String::new();
                    r.read_line(&mut l).unwrap();
                    if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    req.push_str(&l);
                    if l == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                req.push_str(&String::from_utf8(body).unwrap());
                tx.send(req).unwrap();
                s.write_all(reply.as_bytes()).unwrap();
            }
        });
        (path, rx)
    }

    fn admin_at(socket: PathBuf) -> Admin {
        Admin {
            socket,
            api_key: Zeroizing::new("k".repeat(40)),
            token: Zeroizing::new("t".repeat(40)),
            chain_id: SEPOLIA,
            network: "sepolia".into(),
        }
    }

    #[test]
    fn requests_carry_both_credentials_and_read_every_reply_shape() {
        let body = r#"{"chain_id":11155111,"address":"0x1111111111111111111111111111111111111111","phase":"ready"}"#;
        let chunked = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        );
        let (path, rx) = mock(
            "shapes",
            vec![
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()),
                chunked,
                "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 40\r\n\r\n{\"error\":\"a private note is already on\"}".into(),
                "HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"Wallet management requires\"}}".into(),
            ],
        );
        let a = admin_at(path.clone());
        let v = a.get("/admin/funding/address").unwrap();
        assert_eq!(a.state(v).unwrap()["phase"], "ready");
        let req = rx.recv().unwrap();
        assert!(
            req.starts_with("GET /admin/funding/address HTTP/1.1\r\n"),
            "{req}"
        );
        assert!(req.contains(&format!("Authorization: Bearer {}\r\n", "k".repeat(40))));
        assert!(req.contains(&format!("X-OA-Management-Token: {}\r\n", "t".repeat(40))));
        assert!(!req.contains("Content-Type"), "a GET sends no body");

        let v = a
            .post("/admin/funding/quote", &serde_json::json!({"amount": 5}))
            .unwrap();
        assert_eq!(v["chain_id"], SEPOLIA);
        let req = rx.recv().unwrap();
        assert!(req.contains("Content-Type: application/json\r\n"));
        assert!(req.ends_with(r#"{"amount":5}"#), "{req}");

        assert_eq!(
            a.post("/admin/funding/deposit", &serde_json::json!({}))
                .unwrap_err(),
            "a private note is already on"
        );
        assert_eq!(
            a.get("/admin/withdrawal").unwrap_err(),
            "Wallet management requires"
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_status_for_another_network_or_a_missing_socket_is_refused() {
        let a = admin_at(PathBuf::from("/nonexistent/zk/clientd.sock"));
        assert!(
            a.get("/admin/funding/address")
                .unwrap_err()
                .starts_with("zkAPI client unavailable")
        );
        let other = serde_json::json!({"chain_id": 1, "address": format!("0x{}", "1".repeat(40))});
        assert!(a.state(other).is_err());
        let bad = serde_json::json!({"chain_id": SEPOLIA, "address": "0x12"});
        assert!(a.state(bad).is_err());
    }

    #[test]
    fn a_socket_that_is_not_private_is_never_sent_credentials() {
        let (path, _rx) = mock("perm", vec![]);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        let err = admin_at(path.clone())
            .get("/admin/funding/address")
            .unwrap_err();
        assert!(err.contains("0600"), "{err}");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn load_reads_the_key_network_and_owner_only_token() {
        let dir = std::env::temp_dir().join(format!("zkadm-load-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let paths = RuntimePaths {
            client_socket: dir.join("clientd.sock"),
            wallet_socket: dir.join("walletd.sock"),
            config_dir: dir.clone(),
        };
        let write = |name: &str, text: &str, mode: u32| {
            fs::write(dir.join(name), text).unwrap();
            fs::set_permissions(dir.join(name), fs::Permissions::from_mode(mode)).unwrap();
        };
        write(
            "config.json",
            &format!(
                r#"{{"api_key":"{}","zkapi":{{"network":"sepolia"}}}}"#,
                "k".repeat(40)
            ),
            0o600,
        );
        write("management-token", &format!("{}\n", "t".repeat(64)), 0o644);
        assert!(Admin::load(&paths).is_err(), "a readable token is refused");
        write("management-token", &format!("{}\n", "t".repeat(64)), 0o600);
        let a = Admin::load(&paths).unwrap();
        assert_eq!((a.chain_id, a.network.as_str()), (SEPOLIA, "sepolia"));
        assert_eq!(a.token.as_str(), "t".repeat(64));
        write(
            "config.json",
            &format!(
                r#"{{"api_key":"{}","zkapi":{{"network":"holesky"}}}}"#,
                "k".repeat(40)
            ),
            0o600,
        );
        assert!(
            Admin::load(&paths).is_err(),
            "an unknown network is refused"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Read-only calls against the user's real client: `cargo test -p wallet live_admin_read_only
    /// -- --ignored --nocapture` while `zkapi-clientd serve` (or its guided setup) runs.
    #[test]
    #[ignore]
    fn live_admin_read_only() {
        let a = Admin::load(&RuntimePaths::resolve().unwrap()).unwrap();
        println!("network {} (chain {})", a.network, a.chain_id);
        for path in [
            "/admin/funding/address",
            "/admin/withdrawal",
            "/admin/return",
        ] {
            let v = a.get(path).and_then(|v| a.state(v)).unwrap();
            println!("{path}: phase {} · {}", v["phase"], v["message"]);
        }
        let f = a.state(a.get("/admin/funding/address").unwrap()).unwrap();
        println!(
            "payment address {} · public {} ETH · saved deposit {} ETH",
            f["address"].as_str().unwrap(),
            eth_wei(f["eth_balance"].as_str().unwrap_or("0")),
            eth_gwei(f["amount"].as_u64().unwrap_or(0))
        );
        let q = a.get("/admin/funding/quote");
        println!(
            "saved deposit quote: {}",
            q.as_ref()
                .map(|v| {
                    a.quote(v.clone(), "deposit")
                        .map(|q| {
                            format!(
                                "{} ETH, send {} ETH more",
                                eth_gwei(q.amount),
                                eth_wei(&q.shortfall_wei)
                            )
                        })
                        .unwrap_or_else(|e| e)
                })
                .unwrap_or_else(|e| e.clone())
        );
        match a.get("/v1/models") {
            Ok(m) => println!(
                "models offered: {}",
                m["data"].as_array().map_or(0, Vec::len)
            ),
            Err(e) => println!("models: {e}"),
        }
    }

    #[test]
    fn amounts_parse_and_format_exactly() {
        assert_eq!(parse_gwei("0.01"), Some(10_000_000));
        assert_eq!(parse_gwei("1"), Some(1_000_000_000));
        assert_eq!(parse_gwei("0"), None);
        assert_eq!(parse_gwei("0.0000000001"), None);
        assert_eq!(parse_gwei("1e3"), None);
        assert_eq!(parse_wei("0.5").as_deref(), Some("500000000000000000"));
        assert_eq!(eth_gwei(12_300_000), "0.0123");
        assert_eq!(eth_wei("1000000000000000000"), "1");
        assert_eq!(eth_wei("1234567890000000"), "0.001234");
    }

    #[test]
    fn quotes_for_another_network_or_kind_are_refused() {
        let admin = Admin {
            socket: PathBuf::new(),
            api_key: Zeroizing::new(String::new()),
            token: Zeroizing::new(String::new()),
            chain_id: SEPOLIA,
            network: "sepolia".into(),
        };
        let q = serde_json::json!({
            "id": "a".repeat(64), "kind": "deposit", "chain_id": SEPOLIA,
            "address": format!("0x{}", "1".repeat(40)),
            "contract_address": format!("0x{}", "2".repeat(40)),
            "amount": 10_000_000u64, "principal_wei": "10000000000000000",
            "balance_wei": "0", "expected_fee_wei": "1000", "required_total_wei": "10000000000001000",
            "shortfall_wei": "10000000000001000"
        });
        let ok = admin.quote(q.clone(), "deposit").unwrap();
        assert!(ok.short());
        assert!(admin.quote(q.clone(), "withdrawal").is_err());
        let mut mainnet = q;
        mainnet["chain_id"] = 1.into();
        assert!(admin.quote(mainnet, "deposit").is_err());
    }
}
