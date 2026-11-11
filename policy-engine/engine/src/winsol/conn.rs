//! The engine's client for `engine.sock`: the `hello` handshake, one JSON object per line,
//! and the messages the two sides exchange (docs/extension/PROTOCOL.md 1.2 and 2.2).
//!
//! Winsol trust rule: nothing the engine sends is free text. Codes, names, addresses and
//! numbers only; the extension renders its own labels.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use alloy_primitives::Address;
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::store::Data;

/// `winsol-protocol/1`.
pub const VERSION: u64 = 1;
/// Most the bridge accepts from a client on `engine.sock` (its `MAX_FROM_ENGINE`). It stays
/// under Chrome's 1 MiB limit on a native message, because the bridge forwards the line to
/// the extension in one frame; a larger limit would get the bridge disconnected by Chrome.
pub const MAX_LINE: usize = 900 * 1024;
/// The extension gives the user 5 minutes on an approval and 10 on a prompt; one read
/// timeout covers both and a silent peer is treated as a dropped connection.
const READ_TIMEOUT: Duration = Duration::from_secs(660);

pub fn home() -> Result<PathBuf> {
    match std::env::var_os("WINSOL_HOME").filter(|v| !v.is_empty()) {
        Some(p) => Ok(PathBuf::from(p)),
        None => Ok(PathBuf::from(
            std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?,
        )
        .join(".winsol")),
    }
}

pub fn socket_path(home: &Path) -> PathBuf {
    home.join("engine.sock")
}

/// `$WINSOL_HOME/engine.token`, created (0600) by the bridge on its first start.
pub fn token(home: &Path) -> Result<String> {
    let path = home.join("engine.token");
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "reading {} (start winsol-bridge once so it creates the token)",
            path.display()
        )
    })?;
    let token = text.trim().to_string();
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{} is not a 64-hex-character token", path.display());
    }
    Ok(token)
}

/// One incoming message, after the bridge's checks and after the engine's own strict ones.
#[derive(Debug, PartialEq)]
pub enum Msg {
    Review {
        id: String,
        request: String,
    },
    Choice {
        id: String,
        re: String,
        request: String,
        option: String,
    },
    Password {
        id: String,
        re: String,
        request: String,
        secret: Secret,
    },
    Approval {
        id: String,
        re: String,
        request: String,
        decision: Decision,
        signed: Vec<SignedTx>,
    },
    DirectoryGet {
        id: String,
    },
    AccountRegister {
        id: String,
        name: String,
        address: Address,
    },
    HelloOk,
    HelloErr {
        code: String,
    },
    /// The bridge refused a line (`{"type":"error","id":…,"code":…}`).
    Refused {
        code: String,
    },
    /// A type this engine does not use, or one out of sequence. Ignored, never acted on.
    Other(String),
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    Approve,
    Reject,
}

#[derive(Debug, PartialEq)]
pub enum Secret {
    Password(String),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignedTx {
    pub tx: String,
    pub raw: String,
}

#[derive(Deserialize)]
struct Typed {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewMsg {
    #[serde(rename = "type")]
    _kind: String,
    id: String,
    request: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChoiceMsg {
    #[serde(rename = "type")]
    _kind: String,
    id: String,
    re: String,
    request: String,
    option: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordMsg {
    #[serde(rename = "type")]
    _kind: String,
    id: String,
    re: String,
    request: String,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    cancelled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalMsg {
    #[serde(rename = "type")]
    _kind: String,
    id: String,
    re: String,
    request: String,
    decision: String,
    #[serde(default)]
    signed: Vec<SignedRaw>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedRaw {
    tx: String,
    raw: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneId {
    #[serde(rename = "type")]
    _kind: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterMsg {
    #[serde(rename = "type")]
    _kind: String,
    id: String,
    name: String,
    address: Address,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeMsg {
    #[serde(rename = "type")]
    _kind: String,
    /// Present on `hello.err` and on the bridge's `error`.
    #[serde(rename = "id")]
    _id: String,
    #[serde(default)]
    code: String,
    #[serde(default, rename = "re")]
    _re: Option<String>,
}

/// What one read produced. A `Bad` line is refused without touching the connection: the
/// bridge keeps the socket open, so the next line still lines up.
#[derive(Debug)]
pub enum Incoming {
    Msg(Msg),
    Bad {
        why: String,
        /// The `request` field, when the line named one, so the extension can be told.
        request: Option<String>,
    },
}

/// One line from a socket: data, a line that was too long (its bytes were discarded up to the
/// newline), or a clean end of input.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Data(Vec<u8>),
    TooLong,
    Eof,
}

/// Reads one `\n`-terminated line without ever buffering more than `max` bytes. A long line
/// is dropped byte by byte, so the connection stays at the next line boundary (the bridge
/// does the same; PROTOCOL.md 1.2).
pub fn read_line_limited<R: BufRead>(r: &mut R, max: usize) -> std::io::Result<Line> {
    let mut out = Vec::new();
    let mut too_long = false;
    loop {
        let (consumed, done) = {
            let buf = match r.fill_buf() {
                Ok(b) => b,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if buf.is_empty() {
                return Ok(if out.is_empty() && !too_long {
                    Line::Eof
                } else if too_long {
                    Line::TooLong
                } else {
                    // A final line without a newline is still a line.
                    Line::Data(out)
                });
            }
            match buf.iter().position(|&b| b == b'\n') {
                Some(i) => {
                    if !too_long {
                        if out.len() + i > max {
                            too_long = true;
                        } else {
                            out.extend_from_slice(&buf[..i]);
                        }
                    }
                    (i + 1, true)
                }
                None => {
                    if !too_long {
                        if out.len() + buf.len() > max {
                            too_long = true;
                        } else {
                            out.extend_from_slice(buf);
                        }
                    }
                    (buf.len(), false)
                }
            }
        };
        r.consume(consumed);
        if done {
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Data(out)
            });
        }
    }
}

/// The `request` an unusable line named, if any. Only ids the protocol allows are echoed back.
fn loose_request(line: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(line).ok()?;
    let id = v.get("request")?.as_str()?;
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(id.to_string())
}

/// Parses one line. `deny_unknown_fields` on every shape: a message with an extra field is
/// refused, like the extension does.
pub fn parse(line: &str) -> Result<Msg> {
    let v: Value = serde_json::from_str(line).context("not JSON")?;
    let typed: Typed = serde_json::from_value(v.clone()).context("no type")?;
    let m = match typed.kind.as_str() {
        "review" => {
            let m: ReviewMsg = strict(v)?;
            Msg::Review {
                id: m.id,
                request: m.request,
            }
        }
        "choice.result" => {
            let m: ChoiceMsg = strict(v)?;
            Msg::Choice {
                id: m.id,
                re: m.re,
                request: m.request,
                option: m.option,
            }
        }
        "password.result" => {
            let m: PasswordMsg = strict(v)?;
            let secret = match (m.password, m.cancelled.unwrap_or(false)) {
                (Some(p), false) => Secret::Password(p),
                _ => Secret::Cancelled,
            };
            Msg::Password {
                id: m.id,
                re: m.re,
                request: m.request,
                secret,
            }
        }
        "approval.result" => {
            let m: ApprovalMsg = strict(v)?;
            let decision = match m.decision.as_str() {
                "approve" => Decision::Approve,
                "reject" => Decision::Reject,
                other => bail!("unknown decision {other:?}"),
            };
            Msg::Approval {
                id: m.id,
                re: m.re,
                request: m.request,
                decision,
                signed: m
                    .signed
                    .into_iter()
                    .map(|s| SignedTx {
                        tx: s.tx,
                        raw: s.raw,
                    })
                    .collect(),
            }
        }
        "directory.get" => Msg::DirectoryGet {
            id: strict::<OneId>(v)?.id,
        },
        "account.register" => {
            let m: RegisterMsg = strict(v)?;
            Msg::AccountRegister {
                id: m.id,
                name: m.name,
                address: m.address,
            }
        }
        "hello.ok" => Msg::HelloOk,
        "hello.err" => Msg::HelloErr {
            code: strict::<CodeMsg>(v)?.code,
        },
        "error" => Msg::Refused {
            code: strict::<CodeMsg>(v)?.code,
        },
        other => Msg::Other(other.to_string()),
    };
    Ok(m)
}

fn strict<T: serde::de::DeserializeOwned>(v: Value) -> Result<T> {
    serde_json::from_value(v).context("a field doesn't match the protocol")
}

/// A connected, handshaken `engine.sock`.
pub struct Conn {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    next: u64,
}

impl Conn {
    /// Connects, sends `hello` and waits for `hello.ok`. `Err` when the bridge isn't
    /// running, another client holds the socket (`busy`) or the token is wrong.
    pub fn open(home: &Path) -> Result<Conn> {
        let path = socket_path(home);
        let token = token(home)?;
        let stream = UnixStream::connect(&path)
            .with_context(|| format!("connecting to {}", path.display()))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let reader = BufReader::new(stream.try_clone()?);
        let mut conn = Conn {
            stream,
            reader,
            next: 1,
        };
        let id = conn.id();
        conn.send(json!({
            "type": "hello", "id": id, "v": VERSION, "role": "engine", "token": token,
        }))?;
        match conn.read_message()? {
            Incoming::Msg(Msg::HelloOk) => {}
            Incoming::Msg(Msg::HelloErr { code }) | Incoming::Msg(Msg::Refused { code }) => {
                bail!("winsol-bridge refused the engine: {code}")
            }
            Incoming::Msg(other) => bail!("winsol-bridge sent {other:?} instead of hello.ok"),
            Incoming::Bad { why, .. } => bail!("winsol-bridge sent an unusable hello: {why}"),
        }
        // The handshake is done; approvals and prompts may take minutes.
        conn.stream.set_read_timeout(Some(READ_TIMEOUT))?;
        Ok(conn)
    }

    fn id(&mut self) -> String {
        let id = format!("e-{}", self.next);
        self.next += 1;
        id
    }

    fn send(&mut self, msg: Value) -> Result<()> {
        let mut body = serde_json::to_vec(&msg)?;
        if body.len() > MAX_LINE {
            bail!("message over the {MAX_LINE}-byte line limit");
        }
        body.push(b'\n');
        self.stream
            .write_all(&body)
            .context("writing to winsol-bridge")?;
        self.stream.flush().context("writing to winsol-bridge")
    }

    /// Reads one message. `Err` means the connection itself is gone; `Incoming::Bad` means
    /// one message was unusable and the connection is still in sync.
    pub fn read_message(&mut self) -> Result<Incoming> {
        let line =
            read_line_limited(&mut self.reader, MAX_LINE).context("reading from winsol-bridge")?;
        let bytes = match line {
            Line::Eof => bail!("winsol-bridge closed the connection"),
            Line::TooLong => {
                return Ok(Incoming::Bad {
                    why: format!("a line over the {MAX_LINE}-byte limit"),
                    request: None,
                });
            }
            Line::Data(bytes) => bytes,
        };
        let text = match std::str::from_utf8(&bytes) {
            Ok(t) => t,
            Err(e) => {
                return Ok(Incoming::Bad {
                    why: format!("not UTF-8: {e}"),
                    request: None,
                });
            }
        };
        Ok(match parse(text) {
            Ok(msg) => Incoming::Msg(msg),
            Err(e) => Incoming::Bad {
                why: format!("{e:#}"),
                request: loose_request(&bytes),
            },
        })
    }

    /// `engine.status` (health).
    pub fn status(&mut self, busy: bool, network: &str) -> Result<()> {
        let id = self.id();
        self.send(json!({
            "type": "engine.status", "id": id,
            "state": if busy { "busy" } else { "ready" }, "network": network,
        }))
    }

    /// `directory`: the names the extension's address book shows. 100 wallets and 1,000
    /// payees, the protocol's limits.
    pub fn directory(&mut self, data: &Data) -> Result<()> {
        let names = |items: Vec<(&str, Address)>| -> Value {
            Value::Array(
                items
                    .into_iter()
                    .map(|(name, address)| json!({ "name": name, "address": address }))
                    .collect(),
            )
        };
        let wallets = names(
            data.payers
                .iter()
                .take(100)
                .map(|p| (&*p.name, p.address))
                .collect(),
        );
        let payees = names(
            data.payees
                .iter()
                .take(1000)
                .map(|p| (&*p.name, p.address))
                .collect(),
        );
        let id = self.id();
        self.send(json!({
            "type": "directory", "id": id, "wallets": wallets, "payees": payees,
        }))
    }

    /// `request.error`: the engine stopped the request. Codes only, never a sentence.
    pub fn request_error(&mut self, request: &str, code: &str) -> Result<()> {
        let id = self.id();
        self.send(json!({
            "type": "request.error", "id": id, "request": request, "code": code,
        }))
    }

    /// `tx.result` for one transaction of one request.
    pub fn tx_result(
        &mut self,
        request: &str,
        tx: &str,
        status: &str,
        hash: Option<&str>,
    ) -> Result<()> {
        let id = self.id();
        let mut msg = json!({
            "type": "tx.result", "id": id, "request": request, "tx": tx, "status": status,
        });
        if let Some(h) = hash {
            msg["hash"] = Value::from(h);
        }
        self.send(msg)
    }

    /// `password.request` for a cap override. Returns the message id `password.result` echoes.
    pub fn password_request(&mut self, request: &str, breaches: &[Value]) -> Result<String> {
        let id = self.id();
        self.send(json!({
            "type": "password.request", "id": id, "request": request,
            "reason": "over_cap", "breaches": breaches,
        }))?;
        Ok(id)
    }

    /// `approval.request`. Returns the message id `approval.result` echoes.
    pub fn approval_request(&mut self, request: &str, body: Value) -> Result<String> {
        let id = self.id();
        let mut msg = body;
        msg["type"] = Value::from("approval.request");
        msg["id"] = Value::from(id.clone());
        msg["request"] = Value::from(request);
        self.send(msg)?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::os::unix::net::UnixStream;

    #[test]
    fn an_over_long_line_is_dropped_without_losing_the_next_one() {
        let mut data = vec![b'{'; 10];
        data.extend(std::iter::repeat_n(b'x', 500));
        data.push(b'\n');
        data.extend_from_slice(b"{\"type\":\"directory.get\",\"id\":\"m-2\"}\n");
        let mut r = Cursor::new(data);

        assert_eq!(read_line_limited(&mut r, 100).unwrap(), Line::TooLong);
        assert_eq!(
            read_line_limited(&mut r, 100).unwrap(),
            Line::Data(br#"{"type":"directory.get","id":"m-2"}"#.to_vec())
        );
        assert_eq!(read_line_limited(&mut r, 100).unwrap(), Line::Eof);
    }

    #[test]
    fn a_bad_line_is_refused_and_the_connection_keeps_its_place() {
        let (engine, mut bridge) = UnixStream::pair().unwrap();
        let mut conn = Conn {
            reader: BufReader::new(engine.try_clone().unwrap()),
            stream: engine,
            next: 1,
        };
        // An extra field is refused, but the request it named is echoed for `request.error`.
        bridge
            .write_all(b"{\"type\":\"review\",\"id\":\"m-1\",\"request\":\"r-1\",\"pad\":1}\n")
            .unwrap();
        match conn.read_message().unwrap() {
            Incoming::Bad { request, .. } => assert_eq!(request.as_deref(), Some("r-1")),
            other => panic!("{other:?}"),
        }
        // The next line still reads as a message.
        bridge
            .write_all(b"{\"type\":\"directory.get\",\"id\":\"m-2\"}\n")
            .unwrap();
        match conn.read_message().unwrap() {
            Incoming::Msg(Msg::DirectoryGet { id }) => assert_eq!(id, "m-2"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_long_line_over_a_socket_does_not_kill_the_connection() {
        let (engine, mut bridge) = UnixStream::pair().unwrap();
        let mut conn = Conn {
            reader: BufReader::new(engine.try_clone().unwrap()),
            stream: engine,
            next: 1,
        };
        let mut big = br#"{"type":"review","id":"x","request":"r-2","pad":""#.to_vec();
        big.extend(std::iter::repeat_n(b'x', MAX_LINE));
        big.extend_from_slice(b"\"}\n");
        // From another thread: the line is larger than the socket buffer.
        let writer = std::thread::spawn(move || {
            bridge.write_all(&big).unwrap();
            bridge
                .write_all(b"{\"type\":\"directory.get\",\"id\":\"m-3\"}\n")
                .unwrap();
        });

        match conn.read_message().unwrap() {
            Incoming::Bad { why, request } => {
                assert!(why.contains("limit"), "{why}");
                assert_eq!(
                    request, None,
                    "the line was too long to read a request from"
                );
            }
            other => panic!("{other:?}"),
        }
        match conn.read_message().unwrap() {
            Incoming::Msg(Msg::DirectoryGet { id }) => assert_eq!(id, "m-3"),
            other => panic!("{other:?}"),
        }
        writer.join().unwrap();
    }
}
