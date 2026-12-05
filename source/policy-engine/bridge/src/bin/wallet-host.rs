//! Native-messaging host between the Chrome extension and the policy engine's socket.
//!
//! The browser sends text and fixed menu actions. CaMeL turns text into requests,
//! and the policy engine validates requests, obtains approval, and signs.

use std::collections::HashSet;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use zeroize::Zeroize;

/// The engine socket: the same default as the wallet's (engine_proto, D195 on macOS).
const DEFAULT_SOCKET: &str = engine_proto::DEFAULT_SOCKET;
#[path = "../camel.rs"]
mod camel;
#[path = "../../../wallet/src/helper.rs"]
#[allow(dead_code)]
mod camel_helper;
#[path = "../../../wallet/src/models.rs"]
#[allow(dead_code)]
mod camel_models;
#[path = "../pipeline_protocol.rs"]
mod pipeline_protocol;
#[path = "../../../wallet/src/server_manager.rs"]
#[allow(dead_code)]
mod server_manager;
#[path = "../../../wallet/src/trace.rs"]
#[allow(dead_code)]
mod trace;
#[path = "../zk.rs"]
mod zk;
#[path = "../../../wallet/src/zkapi_admin.rs"]
#[allow(dead_code)]
mod zkapi_admin;
#[path = "../../../wallet/src/zkapi_proxy.rs"]
#[allow(dead_code)]
mod zkapi_proxy;

enum Ev {
    Pipe(u64, Result<camel_helper::FromPipe, String>),
    PipeExit(u64),
}

const MAX_TO_CHROME: usize = 1_000_000;
const MAX_FROM_CHROME: usize = 1 << 20;
const MAX_TEXT: usize = 4000;

/// Reads the browser may ask for directly (the menu pages). `sql`, `schema`, `recent` and
/// `responses` are not here: free-form analytics goes through the pipeline's `insight` intent.
const UI_QUERIES: &[&str] = &[
    "directory",
    "caps",
    "tags",
    "mandates",
    "pending",
    "context",
    "log",
    "tx",
];
type Sh = Arc<Mutex<Shared>>;

struct Shared {
    zk_setup: Option<(String, bool)>,
    zk_terminal_running: bool,
    zk_move: Option<(String, zk::Move)>,
    zk_client: Option<server_manager::ServerManager>,
    engine: UnixStream,
    prompts: HashSet<String>,
    busy: Option<String>,
    n: u64,
    network: Option<String>,
    camel: camel::State,
    turn: bool,
    /// A tier 2 op waiting for the user's yes in the approval window: (the host's prompt id, the
    /// browser's id for the action, the op). Nothing is sent to the engine until the answer.
    held: Option<(String, String, Value)>,
}

/// `$XDG_STATE_HOME/ef-wallet/wallet-host.log`, else `~/.local/state/ef-wallet/wallet-host.log`:
/// the user's own directory, never a shared one like `/tmp`.
fn log_path() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
        let dir = base.join("ef-wallet");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .ok()?;
        Some(dir.join("wallet-host.log"))
    })
    .as_ref()
}

/// Appends one line to the log: only the user can read it (0600), and a symlink in its place
/// is refused. Never pass a secret or the size of a message that carries one.
fn log(msg: &str) {
    let Some(path) = log_path() else { return };
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        // A file left by an older host may be wider than 0600.
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "{t} pid={} {msg}", std::process::id());
    }
}

fn drop_group() -> anyhow::Result<()> {
    let (real, effective) = unsafe { (libc::getgid(), libc::getegid()) };
    if real != effective {
        // Linux: setresgid sets real, effective and saved at once. macOS has no setresgid;
        // setregid with the real group as both sets the saved group too (BSD), and the check
        // after it proves the group can't be taken back (D195).
        #[cfg(target_os = "linux")]
        let dropped = unsafe { libc::setresgid(real, real, real) } == 0;
        #[cfg(target_os = "macos")]
        let dropped = unsafe { libc::setregid(real, real) } == 0
            && unsafe { libc::getegid() } == real
            && unsafe { libc::setegid(effective) } != 0;
        if !dropped {
            anyhow::bail!(
                "could not drop the pe-clients group: {}",
                io::Error::last_os_error()
            );
        }
    }
    Ok(())
}

fn frame(b: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(&(b.len() as u32).to_le_bytes())?;
    out.write_all(b)?;
    out.flush()
}

fn to_chrome(v: &Value) {
    let s = v.to_string();
    if s.len() > MAX_TO_CHROME {
        log(&format!("dropped an oversized message ({} bytes)", s.len()));
        return;
    }
    if let Err(e) = frame(s.as_bytes()) {
        log(&format!("stdout write error: {e}"));
        std::process::exit(0);
    }
}

fn notice(re: &str, text: &str) {
    to_chrome(&json!({"type":"notice","re":re,"text":text}));
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A colon is reserved for ids allocated by the native host.
fn browser_id_ok(id: &str) -> bool {
    pipeline_protocol::valid_id(id) && !id.contains(':')
}

fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn wipe(v: &mut Value) {
    if let Some(Value::String(x)) = v.pointer_mut("/answer/secret") {
        x.zeroize();
    }
    if let Some(Value::String(x)) = v.get_mut("key") {
        x.zeroize();
    }
}

fn ui_query_allowed(what: &str) -> bool {
    UI_QUERIES.contains(&what)
}

fn prompt_allowed(busy: Option<&str>, re: &str) -> bool {
    busy.is_some_and(|b| !re.is_empty() && b == re)
}

/// Turn what the pipeline wrote into the request the engine gets: the host's clock and the
/// channel meta replace whatever the child put there.
fn stamp(request: &Value, prompt: &str, at: u64) -> Result<(String, Value), &'static str> {
    let Some(obj) = request.as_object() else {
        return Err("the request is not an object");
    };
    let Some(intent) = obj.get("intent").and_then(Value::as_str) else {
        return Err("the request has no intent");
    };
    let intent = if intent == "config" {
        "directory"
    } else {
        intent
    }
    .to_string();
    let mut out: Map<String, Value> = obj.clone();
    out.insert("intent".into(), json!(intent));
    out.insert("requested_at".into(), json!(at));
    out.insert(
        "meta".into(),
        json!({"102": "extension", "105": clip(prompt, 2000)}),
    );
    Ok((intent, Value::Object(out)))
}

/// The menu's reads: the host builds the request from a fixed shape, so the browser can only choose
/// among known sections and a row limit, never write an intent of its own.
fn read_request(m: &Value) -> Result<Value, &'static str> {
    const SECTIONS: &[&str] = &[
        "wallets", "caps", "mandates", "deposits", "pending", "settings", "tags", "payees",
        "requests",
    ];
    match m["intent"].as_str().unwrap_or("") {
        "status" => {
            let mut secs = Vec::new();
            for x in m["sections"].as_array().into_iter().flatten() {
                match x.as_str().filter(|x| SECTIONS.contains(x)) {
                    Some(x) => secs.push(json!(x)),
                    None => return Err("unknown section"),
                }
            }
            if secs.is_empty() || secs.len() > SECTIONS.len() {
                return Err("sections needed");
            }
            Ok(json!({"intent":"status","sections":secs}))
        }
        "history" => {
            let limit = m["limit"].as_u64().unwrap_or(20).clamp(1, 100);
            Ok(json!({"intent":"history","limit":limit}))
        }
        _ => Err("unknown read"),
    }
}

const NETWORKS: &[&str] = &["sepolia", "ephemery", "hoodi", "anvil"];

fn plain_name(x: &str, spaces: bool) -> bool {
    (1..=32).contains(&x.len())
        && x.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || b == b'-'
                || b == b'_'
                || (spaces && b == b' ')
        })
}

/// A cap typed in a form: an ETH amount, or (when `none_ok`) the word `none` to remove it. Blank
/// means "not given".
fn cap_arg(v: &Value, none_ok: bool) -> Result<Option<String>, &'static str> {
    match v.as_str().map(str::trim) {
        None | Some("") => Ok(None),
        Some("none") if none_ok => Ok(Some("none".into())),
        Some(x) if eth_text(x) => Ok(Some(x.to_string())),
        _ => Err("a cap is an amount such as 0.5"),
    }
}

/// The menu's buttons. Each one is a fixed template the host fills from validated fields, so the
/// browser still can't write an intent: it names an action and its one or two arguments.
fn action_request(m: &Value) -> Result<Value, &'static str> {
    let name = |k: &str, spaces: bool| -> Result<String, &'static str> {
        m["args"][k]
            .as_str()
            .map(str::trim)
            .filter(|x| plain_name(x, spaces))
            .map(str::to_string)
            .ok_or("that name isn't valid")
    };
    match m["action"].as_str().unwrap_or("") {
        a @ ("request_mark_paid" | "request_cancel") => {
            let id = m["args"]["id"]
                .as_u64()
                .filter(|n| (1..=1_000_000_000).contains(n))
                .ok_or("that request number isn't valid")?;
            let action = if a == "request_mark_paid" {
                "mark_paid"
            } else {
                "cancel"
            };
            Ok(json!({"intent":"request","action":action,"id":id}))
        }
        "network_use" => {
            let n = m["args"]["network"]
                .as_str()
                .filter(|n| NETWORKS.contains(n))
                .ok_or("that network isn't one of the pinned ones")?;
            let mut v = json!({"intent":"network","action":"use","network":n});
            if !m["args"]["rpc"].is_null() {
                v["rpc"] = json!(name("rpc", false)?);
            }
            Ok(v)
        }
        "wallet_add" => Ok(json!({"intent":"wallet","action":"add","name":name("name", false)?})),
        "payee_add" => {
            let addr = m["args"]["address"]
                .as_str()
                .map(str::trim)
                .filter(|a| {
                    a.len() == 42
                        && a.starts_with("0x")
                        && a[2..].bytes().all(|b| b.is_ascii_hexdigit())
                })
                .ok_or("that isn't an address: 0x and 40 hex characters")?;
            let mut c = json!({"change":"payee_add","name":name("name", true)?,"address":addr});
            for k in ["tx_cap", "weekly_cap"] {
                if let Some(v) = cap_arg(&m["args"][k], false)? {
                    c[k] = json!(v);
                }
            }
            Ok(json!({"intent":"config","changes":[c]}))
        }
        "payee_set_cap" => {
            let mut c = json!({"change":"payee_set_cap","name":name("name", true)?});
            let mut any = false;
            for k in ["tx_cap", "weekly_cap"] {
                if let Some(v) = cap_arg(&m["args"][k], true)? {
                    c[k] = json!(v);
                    any = true;
                }
            }
            if !any {
                return Err("enter a cap to change");
            }
            Ok(json!({"intent":"config","changes":[c]}))
        }
        "payee_remove" => Ok(json!({
            "intent":"config",
            "changes":[{"change":"payee_remove","name":name("name", true)?}]
        })),
        _ => Err("unknown action"),
    }
}

/// An ETH amount typed in a form: digits with at most one `.` and 18 decimals, never empty or zero-length.
fn eth_text(s: &str) -> bool {
    let mut parts = s.splitn(2, '.');
    let whole = parts.next().unwrap_or("");
    let frac = parts.next();
    !whole.is_empty()
        && whole.len() <= 12
        && whole.bytes().all(|b| b.is_ascii_digit())
        && frac
            .is_none_or(|f| !f.is_empty() && f.len() <= 18 && f.bytes().all(|b| b.is_ascii_digit()))
}

/// The menu's admin buttons (tier 2 and 3). Like `action_request`, each is a fixed template: the page
/// names an action and its fields, the host builds the op. Every op here is one the engine itself
/// answers with the policy password or an approval card (or, for `rpc_use`, one that only picks an
/// already-added provider), so a button can never act without the user's say-so in the approval
/// window. The ops that would run with no prompt at all (watchdog, tag_remove) are held by the host
/// until the user confirms them there (`confirm_text`). rpc_remove is not held: the engine's
/// `network` intent asks the user itself.
/// `Ok(None)` means the action isn't an admin one.
///
/// Tier 2 ops (`confirm_text` is `Some`) have no engine prompt, so the host holds them until the
/// user says yes in the approval window.
fn admin_action(m: &Value) -> Result<Option<Value>, &'static str> {
    let a = &m["args"];
    let wallet = || -> Result<String, &'static str> {
        a["payer"]
            .as_str()
            .map(str::trim)
            .filter(|x| plain_name(x, false))
            .map(str::to_string)
            .ok_or("that wallet name isn't valid")
    };
    let id = || -> Result<u64, &'static str> {
        a["id"]
            .as_u64()
            .filter(|n| (1..=1_000_000_000).contains(n))
            .ok_or("that mandate number isn't valid")
    };
    let amount = |k: &str| -> Result<String, &'static str> {
        match a[k].as_str().map(str::trim) {
            None | Some("") => Ok(String::new()),
            Some(x) if eth_text(x) => Ok(x.to_string()),
            _ => Err("that amount isn't valid"),
        }
    };
    let op = match m["action"].as_str().unwrap_or("") {
        "mandate_pause" => json!({"op":"mandate_pause","payer":wallet()?,"id":id()?}),
        "mandate_resume" => json!({
            "op":"mandate_resume","payer":wallet()?,"id":id()?,
            "pay_missed":a["pay_missed"].as_bool().unwrap_or(false)
        }),
        "mandate_cancel" => json!({"op":"mandate_cancel","payer":wallet()?,"id":id()?}),
        "mandate_revoke" => json!({"op":"mandate_revoke","payer":wallet()?}),
        "recurring_fund" => {
            let (deposit, gas) = (amount("deposit")?, amount("gas")?);
            if deposit.is_empty() && gas.is_empty() {
                return Err("enter an amount to add");
            }
            json!({"op":"recurring_fund","payer":wallet()?,"deposit":deposit,"gas":gas})
        }
        "recurring_withdraw" => {
            let amt = amount("amount")?;
            let mut v = json!({
                "op":"recurring_withdraw","payer":wallet()?,
                "sweep_gas":a["sweep_gas"].as_bool().unwrap_or(false)
            });
            if !amt.is_empty() {
                v["amount"] = json!(amt);
            }
            v
        }
        "recurring_rotate" => json!({"op":"recurring_rotate","payer":wallet()?}),
        "clear_pending" => json!({"op":"clear_pending"}),
        "change_policy_password" => json!({"op":"password_set"}),
        "pipeline_allow" | "pipeline_deny" | "clear_session_flag" => json!({"op":m["action"]}),
        "speedup_limit" => {
            let limit = a["limit"]
                .as_str()
                .filter(|v| matches!(*v, "economy" | "normal" | "express"))
                .ok_or("choose economy, normal or express")?;
            json!({"op":"speedup_limit","limit":limit})
        }
        // The rule for unsaved payees (policy engine D206); the engine asks for the password.
        "unsaved_payees" => {
            let rule = a["rule"]
                .as_str()
                .filter(|v| matches!(*v, "allow" | "password" | "block"))
                .ok_or("choose allow, password or block")?;
            json!({"op":"unsaved_payees","rule":rule})
        }
        // The cool-off for new payees in hours (policy engine D207).
        "payee_cooloff" => {
            let hours = a["hours"]
                .as_u64()
                .filter(|h| *h <= 168)
                .ok_or("a cool-off is 0 to 168 hours")?;
            json!({"op":"payee_cooloff","hours":hours})
        }
        action @ ("speed_up" | "cancel") => {
            let hash = a["hash"]
                .as_str()
                .map(str::trim)
                .filter(|v| {
                    v.len() == 66
                        && v.starts_with("0x")
                        && v[2..].bytes().all(|c| c.is_ascii_hexdigit())
                })
                .ok_or("enter a transaction hash")?;
            json!({"op":action,"hash":hash})
        }
        "watchdog" => json!({"op":"watchdog","on":a["on"].as_bool().ok_or("say on or off")?}),
        "tag_remove" => {
            let name = a["name"]
                .as_str()
                .map(str::trim)
                .filter(|x| plain_name(x, true))
                .ok_or("that tag name isn't valid")?;
            json!({"op":"tag_remove","name":name})
        }
        "rpc_remove" => {
            let name = a["name"]
                .as_str()
                .map(str::trim)
                .filter(|x| plain_name(x, false))
                .ok_or("that provider name isn't valid")?;
            let mut v = json!({"op":"rpc_remove","name":name});
            if let Some(n) = a["network"].as_str() {
                if !NETWORKS.contains(&n) {
                    return Err("that network isn't one of the pinned ones");
                }
                v["network"] = json!(n);
            }
            v
        }
        "rpc_add" => {
            let name = a["name"]
                .as_str()
                .map(str::trim)
                .filter(|x| plain_name(x, false))
                .ok_or("that provider name isn't valid")?;
            let network = a["network"]
                .as_str()
                .filter(|n| NETWORKS.contains(n))
                .ok_or("that network isn't one of the pinned ones")?;
            let url = a["url"]
                .as_str()
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 2048
                        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
                })
                .filter(|s| {
                    s.starts_with("https://")
                        || (network == "anvil"
                            && (s.starts_with("http://127.0.0.1:")
                                || s.starts_with("http://localhost:")))
                })
                .filter(|s| {
                    s.split('/')
                        .nth(2)
                        .is_some_and(|host| !host.is_empty() && !host.contains('@'))
                })
                .ok_or("enter an HTTPS provider URL, or an Anvil loopback URL")?;
            json!({"op":"rpc_add","name":name,"network":network,"url":url})
        }
        "batch_mode" => {
            let mode = a["mode"]
                .as_str()
                .filter(|x| matches!(*x, "ask" | "A" | "B" | "B.1" | "B.2"))
                .ok_or("that batching mode isn't valid")?;
            json!({"op":"batch_mode","mode":mode})
        }
        "recurring_method" => {
            let method = a["method"]
                .as_str()
                .filter(|x| matches!(*x, "ask" | "7702" | "batch_payer"))
                .ok_or("that recurring method isn't valid")?;
            json!({"op":"recurring_method","method":method})
        }
        "chain_tor" => {
            json!({"op":"chain_tor","on":a["on"].as_bool().ok_or("say on or off")?})
        }
        "rpc_use" => {
            let name = a["name"]
                .as_str()
                .map(str::trim)
                .filter(|x| plain_name(x, false))
                .ok_or("that provider name isn't valid")?;
            let mut v = json!({"op":"rpc_use","name":name});
            if let Some(n) = a["network"].as_str() {
                if !NETWORKS.contains(&n) {
                    return Err("that network isn't one of the pinned ones");
                }
                v["network"] = json!(n);
            }
            v
        }
        _ => return Ok(None),
    };
    Ok(Some(op))
}

/// The sentence the approval window shows for a tier 2 op, built here from validated fields and
/// never taken from the page. `None`: the engine asks for this op itself, so the host doesn't.
fn confirm_text(op: &Value) -> Option<String> {
    let name = op["name"].as_str().unwrap_or("");
    match op["op"].as_str()? {
        "watchdog" if op["on"] == true => Some("Turn the stuck-payment watchdog on.".into()),
        "watchdog" => Some(
            "Turn the stuck-payment watchdog off. A stuck payment will no longer bring up a question."
                .into(),
        ),
        "tag_remove" => Some(format!(
            "Hide the tag \"{name}\" from new payments. Past payments keep it."
        )),
        _ => None,
    }
}

/// Hold a tier 2 op and ask the user in the approval window. It is the connection's single open
/// request, so nothing else starts meanwhile; the engine hears of it only after a yes.
fn hold_open(s: &mut Shared, re: &str, op: Value, text: String) {
    s.n += 1;
    let id = format!("c:{}", s.n);
    s.busy = Some(id.clone());
    let name = op["op"].as_str().unwrap_or("").to_string();
    log(&format!(
        "holding admin {} for a confirmation",
        clip(&name, 32)
    ));
    to_chrome(
        &json!({"type":"submitted","re":re,"id":id,"intent":format!("admin:{name}"),"show":null}),
    );
    to_chrome(&json!({
        "type":"prompt","id":id,"re":id,
        "prompt":{"kind":"confirm","lines":[{"text":text,"needs_password":false}]}
    }));
    s.prompts.insert(id.clone());
    s.held = Some((id, re.to_string(), op));
}

const MAX_ATTACH_FILES: usize = 8;
/// Base64 characters across all files, so the whole `submit` stays well inside the engine's 1 MiB line.
const MAX_ATTACH_B64: usize = 820_000;

/// ENGINE-SOCKET "Attachments": a name is 1-64 of `a-z A-Z 0-9 space . _ -` and can't start with `.`;
/// the content is base64 and can't be empty. The host checks it here so the engine never gets less.
fn parse_attachments(m: &Value) -> Result<Vec<Value>, &'static str> {
    let Some(list) = m.get("attachments") else {
        return Ok(Vec::new());
    };
    let Some(list) = list.as_array() else {
        return Err("The attachments weren't valid.");
    };
    if list.len() > MAX_ATTACH_FILES {
        return Err("Attach at most 8 files.");
    }
    let mut total = 0usize;
    let mut out = Vec::new();
    for f in list {
        let name = f["filename"].as_str().unwrap_or("");
        let content = f["content"].as_str().unwrap_or("");
        let name_ok = (1..=64).contains(&name.len())
            && !name.starts_with('.')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'_' | b'-'));
        let body_ok = !content.is_empty()
            && content.len() % 4 == 0
            && content
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
        if !name_ok || !body_ok {
            return Err("One of the files has a name or content I can't send.");
        }
        total += content.len();
        if total > MAX_ATTACH_B64 {
            return Err("The files are too large to send together.");
        }
        out.push(json!({"filename": name, "content": content}));
    }
    Ok(out)
}

/// The panel's chosen wallet, as a name under the engine's name rules. The engine still checks it exists.
fn parse_wallet(m: &Value) -> Option<String> {
    m["wallet"]
        .as_str()
        .map(str::trim)
        .filter(|w| plain_name(w, true))
        .map(str::to_string)
}

const MAX_HISTORY: usize = 10;
const MAX_HISTORY_TEXT: usize = 2000;

/// The last few turns of the chat the user opened, so the assistant continues that conversation and
/// not another. Only roles and plain text; the pipeline treats it as it treats its own history.
fn parse_history(m: &Value) -> Result<Vec<Value>, &'static str> {
    let Some(list) = m.get("history") else {
        return Ok(Vec::new());
    };
    let Some(list) = list.as_array() else {
        return Err("The history wasn't valid.");
    };
    if list.len() > MAX_HISTORY {
        return Err("The history was too long.");
    }
    let mut out = Vec::new();
    for h in list {
        let role = h["role"].as_str().unwrap_or("");
        let content = h["content"].as_str().unwrap_or("");
        if !matches!(role, "user" | "assistant") || content.is_empty() {
            return Err("The history wasn't valid.");
        }
        out.push(json!({"role": role, "content": clip(content, MAX_HISTORY_TEXT)}));
    }
    Ok(out)
}

/* ---------- engine side ---------- */

fn send_engine(s: &mut Shared, v: &Value) -> Result<(), String> {
    // The open turn's trace on what it sends (reference/ENGINE-SOCKET.md, "Tracing"); never on an
    // answer, which can hold a password.
    let traced = match (s.camel.traceparent(), v["type"].as_str()) {
        (Some(tp), Some("submit" | "sequence" | "query")) if v.get("trace").is_none() => {
            let mut v = v.clone();
            v["trace"] = Value::String(tp);
            Some(v)
        }
        _ => None,
    };
    let mut line = traced.as_ref().unwrap_or(v).to_string();
    line.push('\n');
    let r = s
        .engine
        .write_all(line.as_bytes())
        .map_err(|e| format!("engine write error: {e}"));
    line.zeroize();
    r
}

/// Send one stamped request to the engine as the connection's single open request.
fn submit_open(s: &mut Shared, re: &str, request: Value, intent: String, show: Option<String>) {
    s.n += 1;
    let id = format!("s:{}", s.n);
    s.busy = Some(id.clone());
    to_chrome(&json!({"type":"submitted","re":re,"id":id,"intent":intent,"show":show}));
    if let Err(e) = send_engine(s, &json!({"type":"submit","id":id,"request":request})) {
        log(&e);
        s.busy = None;
        notice(re, "Could not reach the wallet engine.");
    }
}

fn cond_request(read: &Value) -> Result<Value, &'static str> {
    let field = |k: &str| {
        read[k]
            .as_str()
            .map(str::trim)
            .filter(|x| !x.is_empty() && x.len() <= 4000)
            .ok_or("a condition read is missing a field")
    };
    match read["kind"].as_str().unwrap_or("") {
        "balance" => {
            field("wallet")?;
            Ok(json!({"intent":"status","sections":["wallets"]}))
        }
        "weekly_left" => {
            Ok(json!({"intent":"status","sections":["caps"],"payees":[field("payee")?]}))
        }
        "sql" => Ok(json!({"intent":"insight","sql":field("sql")?})),
        _ => Err("unknown condition read"),
    }
}

/// The one value a condition compares, from the engine's answer; nothing else of it reaches the
/// pipeline. Balances and caps are ETH; an SQL cell in a `*_gwei` column is turned into ETH.
fn cond_value(read: &Value, data: &Value) -> Result<String, String> {
    let s = |v: &Value| match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    match read["kind"].as_str().unwrap_or("") {
        "balance" => {
            let w = read["wallet"].as_str().unwrap_or("").trim();
            (data["wallets"].as_array().into_iter().flatten())
                .find(|x| x["name"] == w)
                .ok_or(format!("no wallet called {w}"))
                .and_then(|x| s(&x["balance_eth"]).ok_or("the balance couldn't be read".into()))
        }
        "weekly_left" => s(&data["caps"]["payees"][0]["weekly_left_eth"])
            .ok_or("that payee has no weekly cap".into()),
        "sql" => {
            let gwei = data["columns"][0]
                .as_str()
                .is_some_and(|c| c.ends_with("_gwei"));
            match &data["rows"][0][0] {
                Value::Number(n) if gwei => n
                    .as_i64()
                    .map(|g| {
                        format!(
                            "{}.{:09}",
                            format_args!(
                                "{}{}",
                                if g < 0 { "-" } else { "" },
                                g.unsigned_abs() / 1_000_000_000
                            ),
                            g.unsigned_abs() % 1_000_000_000
                        )
                    })
                    .ok_or("not a whole number of gwei".into()),
                v => s(v).ok_or("the query gave no value".into()),
            }
        }
        _ => Err("unknown condition read".into()),
    }
}

/// Translate the extension's legacy operations into the engine's current intent protocol.
fn admin_request(op: &Value, active: Option<&str>) -> Result<Value, &'static str> {
    let name = op["op"].as_str().ok_or("missing action")?;
    let payer = || op["payer"].as_str().ok_or("a wallet is required");
    let network = || {
        op["network"]
            .as_str()
            .or(active)
            .filter(|n| NETWORKS.contains(n))
            .ok_or("the active network is not known yet")
    };
    let mut request = match name {
        "mandate_pause" | "mandate_resume" | "mandate_cancel" => {
            let id = op["id"].as_u64().ok_or("a mandate number is required")?;
            let mut r = json!({"intent":"mandate", "action":name.trim_start_matches("mandate_"), "payer":payer()?, "mandates":[format!("#{id}")]});
            if name == "mandate_resume" {
                r["pay_missed"] = json!(op["pay_missed"].as_bool().unwrap_or(false));
            }
            r
        }
        "mandate_revoke" => json!({"intent":"mandate", "action":"revoke", "payer":payer()?}),
        "recurring_fund" => {
            let mut r = json!({"intent":"deposit", "action":"fund", "payer":payer()?});
            for field in ["deposit", "gas"] {
                if let Some(v) = op[field].as_str().filter(|s| !s.is_empty()) {
                    r[field] = json!(v);
                }
            }
            r
        }
        "recurring_withdraw" => {
            let mut r = json!({"intent":"deposit", "action":"withdraw", "payer":payer()?, "sweep_gas":op["sweep_gas"].as_bool().unwrap_or(false)});
            if let Some(v) = op["amount"].as_str().filter(|s| !s.is_empty()) {
                r["amount"] = json!(v);
            }
            r
        }
        "recurring_rotate" => json!({"intent":"deposit", "action":"rotate", "payer":payer()?}),
        "clear_pending" => json!({"intent":"tx_control", "action":"clear_pending"}),
        "speed_up" | "cancel" => {
            json!({"intent":"tx_control", "action":name, "target":op["hash"].as_str().ok_or("a transaction hash is required")?})
        }
        "watchdog" => {
            json!({"intent":"preferences", "watchdog":op["on"].as_bool().ok_or("say on or off")?})
        }
        "speedup_limit" => json!({"intent":"preferences", "speedup_limit":op["limit"]}),
        "unsaved_payees" => json!({"intent":"preferences", "unsaved_payees":op["rule"]}),
        "payee_cooloff" => json!({"intent":"preferences", "payee_cooloff_hours":op["hours"]}),
        "batch_mode" => {
            json!({"intent":"preferences", "batch_mode":op["mode"].as_str().ok_or("a mode is required")?})
        }
        "recurring_method" => {
            json!({"intent":"preferences", "recurring_method":op["method"].as_str().ok_or("a method is required")?})
        }
        "chain_tor" => {
            json!({"intent":"preferences", "tor":op["on"].as_bool().ok_or("say on or off")?})
        }
        "tag_remove" => {
            json!({"intent":"directory", "changes":[{"change":"tag_remove", "name":op["name"].as_str().ok_or("a tag is required")?}]})
        }
        "rpc_use" | "rpc_remove" => {
            json!({"intent":"network", "action":if name == "rpc_use" {"use"} else {"remove_rpc"}, "network":network()?, "rpc":op["name"].as_str().ok_or("a provider is required")?})
        }
        "rpc_add" => json!({"intent":"network", "action":"add_rpc", "network":network()?,
            "rpc":op["name"].as_str().ok_or("a provider is required")?,
            "url":op["url"].as_str().ok_or("a provider URL is required")?}),
        "calibrate" => json!({"intent":"network", "action":"calibrate", "network":network()?}),
        "password_set" | "pipeline_allow" | "pipeline_deny" | "clear_session_flag" => {
            json!({"intent":"settings", "action":match name {"password_set" => "change_password", "pipeline_allow" => "allow_reads", "pipeline_deny" => "deny_reads", _ => "unflag"}})
        }
        _ => return Err("this action is no longer supported by the engine"),
    };
    request["requested_at"] = json!(now());
    Ok(request)
}

/// Forward one admin op as the connection's single open request, so its prompts reach the page.
fn admin_open(s: &mut Shared, re: &str, op: Value) {
    let request = match admin_request(&op, s.network.as_deref()) {
        Ok(request) => request,
        Err(why) => {
            notice(re, why);
            return;
        }
    };
    s.n += 1;
    let id = format!("s{}", s.n);
    s.busy = Some(id.clone());
    let name = op["op"].as_str().unwrap_or("").to_string();
    to_chrome(
        &json!({"type":"submitted","re":re,"id":id,"intent":format!("admin:{name}"),"show":null}),
    );
    if let Err(e) = send_engine(s, &json!({"type":"submit","id":id,"request":request})) {
        log(&e);
        s.busy = None;
        notice(re, "Could not reach the wallet engine.");
    }
}

fn handle_engine_line(line: &str, sh: &Sh) {
    let Ok(m) = serde_json::from_str::<Value>(line) else {
        log("dropped an engine line that is not JSON");
        return;
    };
    let ty = m["type"].as_str().unwrap_or("");
    let re = m["re"].as_str().unwrap_or("");
    let mut s = sh.lock().unwrap();
    if ty == "ready" {
        if camel::stale_ready(&s, re) {
            return;
        }
        s.network = m["network"]
            .as_str()
            .filter(|n| NETWORKS.contains(n))
            .map(str::to_string);
        if camel::ready(sh, &mut s, m.clone()) {
            return;
        }
    }
    if camel::engine_private(&mut s, ty, re, &m) {
        return;
    }

    if ty == "prompt" {
        // A question is only ever opened for the request this host submitted. Anything else
        // (a wrong socket, a confused engine) never reaches the password fields.
        if !prompt_allowed(s.busy.as_deref(), re) {
            log(&format!(
                "dropped a prompt for {re:?}, which is not the open request"
            ));
            return;
        }
        if let Some(id) = m["id"].as_str() {
            s.prompts.insert(id.to_string());
        }
    }
    if ty == "done" {
        log(&format!(
            "engine done re={re} code={}",
            m["code"].as_str().unwrap_or("")
        ));
    }
    if ty == "done" && s.zk_setup.as_ref().is_some_and(|(id, _)| id == re) {
        let (_, recovery_menu) = s.zk_setup.take().unwrap();
        let approved = zk::authorized(&m);
        s.prompts.clear();
        if !approved {
            zk_job(sh.clone(), re.to_owned(), "zk_setup", || {
                Err("Setup declined.".into())
            });
            return;
        }
        s.busy = None;
        s.zk_terminal_running = true;
        to_chrome(&json!({"type":"done","re":re,"ok":true,"code":"zk_setup",
            "message":"Opening the zkAPI terminal. Keep it open while using its client from the panel."}));
        let shared = sh.clone();
        let network = s.network.clone();
        std::thread::spawn(move || {
            let result = zk::setup(recovery_menu, network.as_deref());
            let mut state = shared.lock().unwrap();
            state.zk_terminal_running = false;
            let message = match result {
                Ok(()) => {
                    "The zkAPI terminal closed. Check client status before continuing.".to_string()
                }
                Err(e) => format!("The zkAPI terminal could not complete: {e}"),
            };
            notice("", &message);
        });
        return;
    } else if ty == "done" && s.zk_move.as_ref().is_some_and(|(id, _)| id == re) {
        let (_, movement) = s.zk_move.take().unwrap();
        s.prompts.clear();
        let approved = zk::authorized(&m);
        zk_job(sh.clone(), re.to_owned(), "zk_funding", move || {
            if !approved {
                return Err("zkAPI funding was not authorized.".into());
            }
            movement.submit()
        });
        return;
    } else {
        to_chrome(&m);
    }
    if ty == "done" && s.busy.as_deref() == Some(re) {
        s.busy = None;
        s.prompts.clear();
        s.n += 1;
        let hello = json!({"type":"hello","id":format!("h:{}",s.n),"version":2});
        let _ = send_engine(&mut s, &hello);
        camel::engine_done(&mut s, &m);
    }
}

fn zk_job(
    sh: Sh,
    id: String,
    code: &'static str,
    job: impl FnOnce() -> Result<String, String> + Send + 'static,
) {
    std::thread::spawn(move || {
        let result = job();
        let mut s = sh.lock().unwrap();
        if s.busy.as_deref() != Some(&id) {
            return;
        }
        s.busy = None;
        to_chrome(
            &json!({"type":"done","re":id,"ok":result.is_ok(),"code":code,"message":result.unwrap_or_else(|e|e)}),
        );
    });
}

fn handle_chrome(raw: &[u8], sh: &Sh) -> Result<(), String> {
    let mut m: Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(_) => {
            notice("", "That message was not understood.");
            return Ok(());
        }
    };
    let ty = m["type"].as_str().unwrap_or("").to_string();
    let id = m["id"].as_str().unwrap_or("").to_string();
    // The type only: a message's size gives away the length of a password in it.
    log(&format!("from chrome: {:?}", clip(&ty, 32)));
    if !browser_id_ok(&id) {
        wipe(&mut m);
        notice("", "That message had a bad id.");
        return Ok(());
    }
    let mut s = sh.lock().unwrap();
    match ty.as_str() {
        "zk_status" => {
            to_chrome(&json!({"type":"model_settings","re":id,"ok":true,"message":zk::status()}))
        }
        "zk_start" => {
            let result = (|| -> anyhow::Result<()> {
                use server_manager::ReadinessProbe;
                anyhow::ensure!(
                    !s.turn && s.busy.is_none(),
                    "Finish the open request first."
                );
                let (paths, _) = zk::profile()?;
                if server_manager::UdsAdminReadiness.check(&paths).is_ok() {
                    zk::require_stable_readiness(
                        || {
                            server_manager::UdsAdminReadiness
                                .check(&paths)
                                .map_err(Into::into)
                        },
                        || std::thread::sleep(std::time::Duration::from_secs(1)),
                    )?;
                    return Ok(());
                }
                if let Some(mut manager) = s.zk_client.take()
                    && manager.check_child().is_ok()
                {
                    s.zk_client = Some(manager);
                    anyhow::bail!("Client is running but not ready.");
                }
                let (client, walletd) = server_manager::components_ready(&paths)?;
                let mut manager = server_manager::ServerManager::start(
                    &client,
                    &walletd,
                    paths.clone(),
                    std::time::Duration::from_secs(105),
                    &mut server_manager::UdsAdminReadiness,
                )?;
                // The upstream client briefly opens its sockets before rejecting an
                // unfunded or reserved account. Do not report that transient as ready.
                zk::require_stable_readiness(
                    || {
                        manager.check_child()?;
                        server_manager::UdsAdminReadiness.check(&paths)?;
                        Ok(())
                    },
                    || std::thread::sleep(std::time::Duration::from_secs(1)),
                )?;
                s.zk_client = Some(manager);
                Ok(())
            })();
            to_chrome(
                &json!({"type":"model_settings","re":id,"ok":result.is_ok(),"message":if result.is_ok() {"zkAPI client ready."} else {"Could not start zkAPI. Check the components and profile; an unfunded account or reserved withdrawal may need setup or recovery in a terminal."}}),
            );
        }
        "zk_fund" => {
            if s.turn || s.busy.is_some() {
                notice(&id, "Finish the open request first.");
                return Ok(());
            }
            let movement = match zk::Move::prepare(&m) {
                Ok(v) => v,
                Err(e) => {
                    notice(&id, &e.to_string());
                    return Ok(());
                }
            };
            s.n += 1;
            let auth = format!("z:{}", s.n);
            send_engine(
                &mut s,
                &json!({"type":"authorize","id":auth,"reason":"approve a zkAPI funding operation","details":movement.details()}),
            )?;
            s.busy = Some(auth.clone());
            s.zk_move = Some((auth.clone(), movement));
            to_chrome(&json!({"type":"submitted","id":auth,"re":id,"intent":"zk_funding"}));
        }
        "zk_setup" | "zk_manage" => {
            if s.turn || s.busy.is_some() || s.zk_client.is_some() || s.zk_terminal_running {
                notice(
                    &id,
                    "Finish open requests and stop the managed client before setup.",
                );
                return Ok(());
            }
            s.n += 1;
            let auth = format!("z:{}", s.n);
            let recovery_menu = ty == "zk_manage";
            send_engine(
                &mut s,
                &json!({"type":"authorize","id":auth,"reason":if recovery_menu {"open the zkAPI recovery menu in a desktop terminal"} else {"open zkAPI setup in a desktop terminal"},"details":["The upstream terminal can manage zkAPI funds outside wallet caps. Use the configured Sepolia or Anvil profile."]}),
            )?;
            s.busy = Some(auth.clone());
            s.zk_setup = Some((auth.clone(), recovery_menu));
            to_chrome(&json!({"type":"submitted","id":auth,"re":id,"intent":"zk_setup"}));
        }
        "zk_stop" => {
            if s.turn || s.busy.is_some() {
                notice(&id, "Finish the open request first.");
                return Ok(());
            }
            s.zk_client = None;
            s.camel.reset = true;
            to_chrome(
                &json!({"type":"model_settings","re":id,"ok":true,"message":"Released the client managed by the extension."}),
            );
        }
        "model_get" | "model_set" => {
            let result = camel::model_settings(&mut s, &m);
            wipe(&mut m);
            match result {
                Ok(settings) => to_chrome(
                    &json!({"type":"model_settings", "re":id, "ok":true, "settings":settings}),
                ),
                Err(_) => to_chrome(&json!({"type":"model_settings", "re":id, "ok":false,
                    "message": "Could not save or load model settings. Check the provider, model, URL and API key, and finish any open request."})),
            }
        }
        "hello" => {
            send_engine(&mut s, &json!({"type":"hello","id":id,"version":2}))?;
        }
        "query" => {
            let what = m["query"]["what"].as_str().unwrap_or("");
            if matches!(what, "recent" | "responses") {
                let query = if what == "recent" {
                    json!({"what":"recent","limit":20,"results":false})
                } else {
                    json!({"what":"responses","limit":20})
                };
                send_engine(&mut s, &json!({"type":"query","id":id,"query":query}))?;
                return Ok(());
            }
            if !ui_query_allowed(what) {
                notice(&id, "That read isn't available here.");
                return Ok(());
            }
            let q = json!({"type":"query","id":id,"query":m["query"].clone()});
            send_engine(&mut s, &q)?;
        }
        "answer" => {
            let re = m["re"].as_str().unwrap_or("").to_string();
            if camel::answer(&mut s, &re, &m["answer"]) {
                wipe(&mut m);
                return Ok(());
            }
            if s.held.as_ref().is_some_and(|h| h.0 == re) {
                // The host's own confirmation: a yes releases the op, anything else drops it.
                let (hid, browser_re, op) = s.held.take().unwrap_or_default();
                s.prompts.remove(&re);
                s.busy = None;
                if m["answer"]["kind"] == "yes" {
                    admin_open(&mut s, &browser_re, op);
                } else {
                    to_chrome(&json!({
                        "type":"done","re":hid,"ok":false,"code":"declined",
                        "message":"Cancelled. Nothing was changed."
                    }));
                }
                return Ok(());
            }
            if !s.prompts.contains(&re) {
                wipe(&mut m);
                notice(&id, "There is no open question with that id.");
                return Ok(());
            }
            let mut out = json!({"type":"answer","id":id,"re":re,"answer":m["answer"].clone()});
            let r = send_engine(&mut s, &out);
            s.prompts.remove(&re);
            wipe(&mut out);
            wipe(&mut m);
            r?;
        }
        "reset" => match parse_history(&m) {
            Ok(_) => s.camel.reset = true,
            Err(e) => notice(&id, e),
        },
        "action" => {
            if s.busy.is_some() || s.turn {
                notice(&id, "Finish what is open first.");
                return Ok(());
            }
            match admin_action(&m) {
                Ok(Some(op)) if confirm_text(&op).is_some() => {
                    let text = confirm_text(&op).unwrap_or_default();
                    hold_open(&mut s, &id, op, text);
                    return Ok(());
                }
                Ok(Some(op)) => {
                    log(&format!(
                        "admin {} -> engine (button)",
                        clip(op["op"].as_str().unwrap_or(""), 32)
                    ));
                    admin_open(&mut s, &id, op);
                    return Ok(());
                }
                Ok(None) => {}
                Err(e) => {
                    notice(&id, e);
                    return Ok(());
                }
            }
            let req = match action_request(&m) {
                Ok(r) => r,
                Err(e) => {
                    notice(&id, e);
                    return Ok(());
                }
            };
            let Ok((intent, request)) = stamp(&req, "(menu action)", now()) else {
                notice(&id, "That action can't be sent.");
                return Ok(());
            };
            submit_open(&mut s, &id, request, intent, None);
        }
        // The page no longer sends a raw op (closes #74/#75): its buttons send an `action`, and
        // `admin_action` fills the op. Typed admin commands still come from the pipeline.
        "admin" => notice(&id, "Use the menu's buttons or type the command."),
        "read" => {
            let req = match read_request(&m) {
                Ok(r) => r,
                Err(e) => {
                    notice(&id, e);
                    return Ok(());
                }
            };
            let (_, request) = stamp(&req, "(menu)", now()).map_err(str::to_string)?;
            log(&format!("read {id} -> engine"));
            send_engine(&mut s, &json!({"type":"submit","id":id,"request":request}))?;
        }
        "cancel_turn" => {
            let re = m["re"]
                .as_str()
                .filter(|re| browser_id_ok(re))
                .unwrap_or("");
            if !camel::cancel_turn(&mut s, re) {
                to_chrome(&json!({"type":"turn_cancel_rejected","re":re}));
            }
        }
        "user_text" | "zk_turn" => {
            let text = m["text"].as_str().unwrap_or("").trim().to_string();
            if text.is_empty() || text.chars().count() > MAX_TEXT {
                notice(&id, "Write something shorter, but not empty.");
                return Ok(());
            }
            if s.busy.is_some() || s.turn {
                notice(&id, "Finish what is open first.");
                return Ok(());
            }
            let attach = match parse_attachments(&m) {
                Ok(a) => a,
                Err(e) => {
                    notice(&id, e);
                    return Ok(());
                }
            };
            let wallet = parse_wallet(&m);
            let segments = if let Some(parts) = m.get("segments") {
                let Some(parts) = parts.as_array().filter(|p| !p.is_empty() && p.len() <= 64)
                else {
                    notice(&id, "Invalid text segments.");
                    return Ok(());
                };
                let mut joined = String::new();
                for part in parts {
                    if !matches!(part["kind"].as_str(), Some("paste" | "typed"))
                        || part.as_object().map(|o| o.len()) != Some(2)
                        || !part["text"].is_string()
                    {
                        notice(&id, "Invalid text segment.");
                        return Ok(());
                    }
                    joined.push_str(part["text"].as_str().unwrap());
                }
                if joined != text {
                    notice(&id, "Text segments do not match the message.");
                    return Ok(());
                }
                json!(parts)
            } else {
                json!([{"kind":if m["pasted"] == true {"paste"} else {"typed"}, "text":text}])
            };
            let safety = m.get("safety").map_or(Some("medium"), Value::as_str);
            let Some(level @ ("easy" | "medium" | "hard")) = safety else {
                notice(&id, "Unknown document safety level.");
                return Ok(());
            };
            let fallback = m["fallback_model"].as_str().unwrap_or("").trim();
            if fallback.len() > 200 || fallback.chars().any(char::is_control) {
                notice(&id, "Invalid fallback model.");
                return Ok(());
            }
            camel::start_turn(
                sh,
                &mut s,
                &id,
                segments,
                (level, fallback, ty == "zk_turn"),
                wallet,
                attach,
            );
        }
        other => {
            log(&format!("refused a browser message of type {other:?}"));
            notice(&id, "That message type is not allowed.");
        }
    }
    Ok(())
}

fn run() -> anyhow::Result<String> {
    let launch = camel_helper::Launch::new(camel_helper::Mode::detect(), None);
    let socket = std::env::var("WALLET_SOCKET").unwrap_or_else(|_| DEFAULT_SOCKET.into());
    // The group is only for connecting: drop it before anything else, the log included, so no
    // file is ever created with `pe-clients`.
    let engine = UnixStream::connect(&socket);
    drop_group()?;
    log(&format!("start, socket {socket}"));
    let engine = engine.map_err(|e| anyhow::anyhow!("connecting to {socket}: {e}"))?;
    log("connected to the engine");
    let reader = engine.try_clone()?;

    let sh: Sh = Arc::new(Mutex::new(Shared {
        engine,
        prompts: HashSet::new(),
        busy: None,
        n: 0,
        network: None,
        camel: camel::State::new(launch),
        turn: false,
        held: None,
        zk_move: None,
        zk_setup: None,
        zk_terminal_running: false,
        zk_client: None,
    }));

    let sh_engine = sh.clone();
    std::thread::spawn(move || {
        let mut why = "engine closed the socket".to_string();
        for line in BufReader::new(reader).lines() {
            match line {
                Ok(l) => handle_engine_line(&l, &sh_engine),
                Err(e) => {
                    why = format!("engine read error: {e}");
                    break;
                }
            }
        }
        log(&why);
        std::process::exit(0);
    });

    let mut stdin = io::stdin().lock();
    let reason = loop {
        let mut len = [0u8; 4];
        if let Err(e) = stdin.read_exact(&mut len) {
            break format!("stdin ended while reading a length: {e}");
        }
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_FROM_CHROME {
            break format!("message too large: {len} bytes");
        }
        let mut buf = vec![0u8; len];
        if let Err(e) = stdin.read_exact(&mut buf) {
            break format!("stdin ended while reading a message: {e}");
        }
        let res = handle_chrome(&buf, &sh);
        buf.zeroize();
        if let Err(why) = res {
            break why;
        }
    };
    let mut s = sh.lock().unwrap();
    camel::shutdown(&mut s);
    let _ = s.engine.shutdown(std::net::Shutdown::Both);
    Ok(reason)
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--sandbox-exec") {
        camel_helper::sandbox_exec(&args[2..]);
    }
    // Off unless EF_OTEL=1 (reference/OBSERVABILITY.md); never in the trampoline above.
    telemetry::init("wallet-host");
    let ended = run();
    telemetry::flush(std::time::Duration::from_secs(2));
    match ended {
        Ok(why) => log(&format!("exit: {why}")),
        Err(e) => {
            log(&format!("error: {e:#}"));
            eprintln!("wallet-host: {e:#}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_controls_become_current_engine_requests() {
        let pause = admin_request(
            &json!({"op":"mandate_pause","payer":"savings","id":3}),
            Some("sepolia"),
        )
        .unwrap();
        assert_eq!(pause["intent"], "mandate");
        assert_eq!(pause["mandates"], json!(["#3"]));
        assert!(pause["requested_at"].as_u64().is_some());
        let rpc = admin_request(&json!({"op":"rpc_use","name":"local"}), Some("anvil")).unwrap();
        assert_eq!(rpc["network"], "anvil");
        assert_eq!(rpc["action"], "use");
        assert!(admin_request(&json!({"op":"rpc_use","name":"local"}), None).is_err());
        assert!(admin_request(&json!({"op":"unknown"}), Some("anvil")).is_err());
        assert_eq!(
            stamp(&json!({"intent":"config","changes":[]}), "", 1)
                .unwrap()
                .1["intent"],
            "directory"
        );
    }

    #[test]
    fn settings_buttons_submit_validated_engine_preferences() {
        for (action, args, expected) in [
            ("chain_tor", json!({"on":false}), json!({"tor":false})),
            ("chain_tor", json!({"on":true}), json!({"tor":true})),
            (
                "batch_mode",
                json!({"mode":"ask"}),
                json!({"batch_mode":"ask"}),
            ),
            (
                "recurring_method",
                json!({"method":"7702"}),
                json!({"recurring_method":"7702"}),
            ),
            (
                "recurring_method",
                json!({"method":"batch_payer"}),
                json!({"recurring_method":"batch_payer"}),
            ),
            (
                "recurring_method",
                json!({"method":"ask"}),
                json!({"recurring_method":"ask"}),
            ),
        ] {
            let op = admin_action(&json!({"action":action,"args":args}))
                .unwrap()
                .unwrap();
            assert!(confirm_text(&op).is_none());
            let mut request = admin_request(&op, None).unwrap();
            let fields = request.as_object_mut().unwrap();
            assert_eq!(fields.remove("intent"), Some(json!("preferences")));
            assert!(fields.remove("requested_at").unwrap().is_u64());
            assert_eq!(request, expected);
        }
        for (action, args) in [
            ("chain_tor", json!({"on":"false"})),
            ("batch_mode", json!({"mode":"other"})),
            ("recurring_method", json!({"method":"other"})),
        ] {
            assert!(admin_action(&json!({"action":action,"args":args})).is_err());
        }
    }

    #[test]
    fn admin_buttons_are_fixed_templates() {
        let a = |v: Value| admin_action(&v);
        assert_eq!(
            a(json!({"action":"mandate_pause","args":{"payer":"savings","id":3}})).unwrap(),
            Some(json!({"op":"mandate_pause","payer":"savings","id":3}))
        );
        assert_eq!(
            a(json!({"action":"mandate_resume","args":{"payer":"savings","id":3,"pay_missed":true}}))
                .unwrap()
                .unwrap()["pay_missed"],
            json!(true)
        );
        assert!(a(json!({"action":"mandate_pause","args":{"payer":"savings","id":0}})).is_err());
        assert!(a(json!({"action":"mandate_cancel","args":{"payer":"a b","id":1}})).is_err());
        assert_eq!(
            a(json!({"action":"mandate_revoke","args":{"payer":"savings"}})).unwrap(),
            Some(json!({"op":"mandate_revoke","payer":"savings"}))
        );
        let fund = a(json!({"action":"recurring_fund","args":{"payer":"savings","deposit":"0.5"}}))
            .unwrap()
            .unwrap();
        assert_eq!(fund["deposit"], json!("0.5"));
        assert_eq!(fund["gas"], json!(""));
        assert!(a(json!({"action":"recurring_fund","args":{"payer":"savings"}})).is_err());
        assert!(
            a(json!({"action":"recurring_fund","args":{"payer":"savings","gas":"1e3"}})).is_err()
        );
        let all = a(json!({"action":"recurring_withdraw","args":{"payer":"savings"}}))
            .unwrap()
            .unwrap();
        assert!(all.get("amount").is_none());
        assert!(
            a(json!({"action":"recurring_withdraw","args":{"payer":"savings","amount":"-1"}}))
                .is_err()
        );
        assert!(a(json!({"action":"batch_mode","args":{"mode":"B.2"}})).is_ok());
        assert!(a(json!({"action":"batch_mode","args":{"mode":"C"}})).is_err());
        for action in ["pipeline_allow", "pipeline_deny"] {
            let op = a(json!({"action":action,"args":{}})).unwrap().unwrap();
            assert_eq!(op["op"], action);
            assert!(confirm_text(&op).is_none());
        }
        let op = a(json!({"action":"speedup_limit","args":{"limit":"express"}}))
            .unwrap()
            .unwrap();
        assert_eq!(op["limit"], "express");
        assert!(a(json!({"action":"speedup_limit","args":{"limit":"turbo"}})).is_err());
        // regression: policy engine D206 D207
        let op = a(json!({"action":"unsaved_payees","args":{"rule":"block"}}))
            .unwrap()
            .unwrap();
        assert_eq!(
            (op["op"].as_str(), op["rule"].as_str()),
            (Some("unsaved_payees"), Some("block"))
        );
        assert!(a(json!({"action":"unsaved_payees","args":{"rule":"maybe"}})).is_err());
        let op = a(json!({"action":"payee_cooloff","args":{"hours":24}}))
            .unwrap()
            .unwrap();
        assert_eq!(op["hours"], 24);
        assert!(a(json!({"action":"payee_cooloff","args":{"hours":500}})).is_err());
        let hash = format!("0x{}", "ab".repeat(32));
        assert_eq!(
            a(json!({"action":"speed_up","args":{"hash":hash}}))
                .unwrap()
                .unwrap()["hash"],
            hash
        );
        assert!(a(json!({"action":"cancel","args":{"hash":"0x123"}})).is_err());
        assert!(
            a(json!({"action":"rpc_use","args":{"name":"bordel","network":"mainnet"}})).is_err()
        );
        // ops with no engine prompt are held for the host's own confirmation
        for (act, args) in [
            ("watchdog", json!({"on":false})),
            ("tag_remove", json!({"name":"old tag"})),
        ] {
            let op = a(json!({"action":act,"args":args})).unwrap().unwrap();
            assert!(confirm_text(&op).is_some(), "{act}");
        }
        assert!(a(json!({"action":"watchdog","args":{}})).is_err());
        assert!(a(json!({"action":"tag_remove","args":{"name":"a;b"}})).is_err());
        // ops the engine prompts for are not held twice
        let op = a(json!({"action":"mandate_pause","args":{"payer":"savings","id":3}}))
            .unwrap()
            .unwrap();
        assert_eq!(confirm_text(&op), None);
        let op = a(json!({"action":"rpc_remove","args":{"name":"mine","network":"sepolia"}}))
            .unwrap()
            .unwrap();
        assert_eq!(confirm_text(&op), None);
        assert_eq!(admin_request(&op, None).unwrap()["action"], "remove_rpc");
        // not buttons at all
        for op in ["password_set", "calibrate"] {
            assert_eq!(a(json!({"action":op,"args":{}})).unwrap(), None);
        }
        assert_eq!(a(json!({"action":"payee_remove","args":{}})).unwrap(), None);
    }

    #[test]
    fn payee_buttons_are_fixed_templates() {
        let a = |v: Value| action_request(&v);
        let addr = "0x00000000000000000000000000000000000000a1";
        let add = a(json!({"action":"payee_add","args":{"name":"rahul k","address":addr,"weekly_cap":"0.5"}})).unwrap();
        assert_eq!(add["changes"][0]["address"], json!(addr));
        assert_eq!(add["changes"][0]["weekly_cap"], json!("0.5"));
        assert!(add["changes"][0].get("tx_cap").is_none());
        assert!(a(json!({"action":"payee_add","args":{"name":"x","address":"0x12"}})).is_err());
        assert!(
            a(json!({"action":"payee_add","args":{"name":"x","address":addr,"tx_cap":"none"}}))
                .is_err()
        );
        let cap =
            a(json!({"action":"payee_set_cap","args":{"name":"bob","tx_cap":"none"}})).unwrap();
        assert_eq!(cap["changes"][0]["tx_cap"], json!("none"));
        assert!(a(json!({"action":"payee_set_cap","args":{"name":"bob"}})).is_err());
        assert!(
            a(json!({"action":"payee_set_cap","args":{"name":"bob","weekly_cap":"-1"}})).is_err()
        );
    }

    #[test]
    fn ids() {
        use pipeline_protocol::valid_id;
        assert!(valid_id("c1"));
        assert!(valid_id("a.b:c-d_9"));
        assert!(!valid_id(""));
        assert!(!valid_id("has space"));
        assert!(!valid_id(&"x".repeat(65)));
        assert!(!browser_id_ok("p:1"));
        assert!(!browser_id_ok("cq:1"));
        assert!(!browser_id_ok("s:1"));
        assert!(browser_id_ok("q1"));
    }

    #[test]
    fn browser_reads_are_a_short_list() {
        for ok in ["directory", "caps", "log", "tx"] {
            assert!(ui_query_allowed(ok));
        }
        for no in ["sql", "schema", "recent", "responses", ""] {
            assert!(!ui_query_allowed(no));
        }
    }

    // regression: extension RED-TEAM finding 1
    #[test]
    fn prompts_only_for_the_open_submit() {
        assert!(prompt_allowed(Some("s3"), "s3"));
        assert!(!prompt_allowed(None, "s3"));
        assert!(!prompt_allowed(Some("s3"), "s99"));
        assert!(!prompt_allowed(Some("s3"), ""));
        assert!(!prompt_allowed(None, ""));
    }

    #[test]
    fn stamp_overrides_time_and_meta() {
        let req = json!({
            "intent": "pay",
            "payer": "savings",
            "requested_at": 1,
            "meta": {"999": "forged"}
        });
        let (intent, out) = stamp(&req, "pay rahul", 1_800_000_000).unwrap();
        assert_eq!(intent, "pay");
        assert_eq!(out["requested_at"], 1_800_000_000u64);
        assert_eq!(out["meta"]["102"], "extension");
        assert_eq!(out["meta"]["105"], "pay rahul");
        assert!(out["meta"].get("999").is_none());
        assert_eq!(out["payer"], "savings");
    }

    #[test]
    fn stamp_refuses_what_is_not_a_request() {
        assert!(stamp(&json!([1]), "x", 1).is_err());
        assert!(stamp(&json!({"payer": "a"}), "x", 1).is_err());
        assert!(stamp(&json!({"intent": 3}), "x", 1).is_err());
    }

    #[test]
    fn stamp_clips_the_prompt() {
        let long = "a".repeat(5000);
        let (_, out) = stamp(&json!({"intent":"status"}), &long, 1).unwrap();
        assert_eq!(out["meta"]["105"].as_str().unwrap().len(), 2000);
    }

    #[test]
    fn reads_are_built_from_a_fixed_shape() {
        let ok =
            read_request(&json!({"intent":"status","sections":["wallets","caps"],"x":1})).unwrap();
        assert_eq!(ok, json!({"intent":"status","sections":["wallets","caps"]}));
        assert!(read_request(&json!({"intent":"status","sections":["sql"]})).is_err());
        assert!(read_request(&json!({"intent":"status","sections":[]})).is_err());
        assert!(read_request(&json!({"intent":"pay"})).is_err());
        let h = read_request(&json!({"intent":"history","limit":9999,"payee":"x"})).unwrap();
        assert_eq!(h, json!({"intent":"history","limit":100}));
    }

    #[test]
    fn actions_are_fixed_templates() {
        let a = |v: Value| action_request(&v);
        assert_eq!(
            a(json!({"action":"request_mark_paid","args":{"id":3,"x":1}})).unwrap(),
            json!({"intent":"request","action":"mark_paid","id":3})
        );
        assert!(a(json!({"action":"request_cancel","args":{"id":0}})).is_err());
        assert!(a(json!({"action":"request_cancel","args":{"id":"3"}})).is_err());
        assert_eq!(
            a(json!({"action":"network_use","args":{"network":"sepolia"}})).unwrap(),
            json!({"intent":"network","action":"use","network":"sepolia"})
        );
        assert_eq!(
            a(json!({"action":"network_use","args":{"network":"ephemery","rpc":"bordel"}}))
                .unwrap(),
            json!({"intent":"network","action":"use","network":"ephemery","rpc":"bordel"})
        );
        assert!(a(json!({"action":"network_use","args":{"network":"mainnet"}})).is_err());
        assert_eq!(
            a(json!({"action":"wallet_add","args":{"name":"work-2"}})).unwrap(),
            json!({"intent":"wallet","action":"add","name":"work-2"})
        );
        assert!(a(json!({"action":"wallet_add","args":{"name":"has space"}})).is_err());
        assert!(a(json!({"action":"wallet_add","args":{"name":"../x"}})).is_err());
        assert!(a(json!({"action":"payee_remove","args":{"name":"Rahul"}})).is_err());
        assert_eq!(
            a(json!({"action":"payee_remove","args":{"name":"old payee"}})).unwrap()["changes"][0],
            json!({"change":"payee_remove","name":"old payee"})
        );
        assert!(a(json!({"action":"admin"})).is_err());
    }

    #[test]
    fn attachments_follow_the_engine_rules() {
        let a = |v: Value| parse_attachments(&v);
        assert!(a(json!({})).unwrap().is_empty());
        let ok = a(json!({"attachments":[{"filename":"invoice 1.pdf","content":"QUJD","x":1}]}))
            .unwrap();
        assert_eq!(
            ok,
            vec![json!({"filename":"invoice 1.pdf","content":"QUJD"})]
        );
        assert!(a(json!({"attachments":[{"filename":".hidden","content":"QUJD"}]})).is_err());
        assert!(a(json!({"attachments":[{"filename":"a/b.pdf","content":"QUJD"}]})).is_err());
        assert!(a(json!({"attachments":[{"filename":"","content":"QUJD"}]})).is_err());
        assert!(a(json!({"attachments":[{"filename":"a".repeat(65),"content":"QUJD"}]})).is_err());
        assert!(a(json!({"attachments":[{"filename":"a.pdf","content":""}]})).is_err());
        assert!(a(json!({"attachments":[{"filename":"a.pdf","content":"QU JD"}]})).is_err());
        assert!(a(json!({"attachments":[{"filename":"a.pdf","content":"QUJ"}]})).is_err());
        let nine: Vec<Value> = (0..9)
            .map(|i| json!({"filename":format!("f{i}"),"content":"QUJD"}))
            .collect();
        assert!(a(json!({ "attachments": nine })).is_err());
        let big = "A".repeat(500_000);
        let two = json!({"attachments":[{"filename":"a","content":big.clone()},{"filename":"b","content":big}]});
        assert!(a(two).is_err());
        assert!(a(json!({"attachments":"x"})).is_err());
    }

    #[test]
    fn history_is_a_few_plain_turns() {
        let h = |v: Value| parse_history(&v);
        assert!(h(json!({})).unwrap().is_empty());
        let ok = h(json!({"history":[{"role":"user","content":"hi","x":1},{"role":"assistant","content":"hello"}]})).unwrap();
        assert_eq!(ok[0], json!({"role":"user","content":"hi"}));
        assert!(h(json!({"history":[{"role":"system","content":"x"}]})).is_err());
        assert!(h(json!({"history":[{"role":"user","content":""}]})).is_err());
        assert!(h(json!({"history":"x"})).is_err());
        let many: Vec<Value> = (0..11)
            .map(|_| json!({"role":"user","content":"a"}))
            .collect();
        assert!(h(json!({ "history": many })).is_err());
        let long = "a".repeat(5000);
        let c = h(json!({"history":[{"role":"user","content":long}]})).unwrap();
        assert_eq!(c[0]["content"].as_str().unwrap().len(), 2000);
    }

    #[test]
    fn the_chosen_wallet_follows_the_name_rules() {
        let w = |v: Value| parse_wallet(&v);
        assert_eq!(w(json!({"wallet":" savings "})), Some("savings".into()));
        assert_eq!(w(json!({"wallet":"work 2"})), Some("work 2".into()));
        assert_eq!(w(json!({"wallet":"Savings"})), None);
        assert_eq!(w(json!({"wallet":"a.b"})), None);
        assert_eq!(w(json!({"wallet":"../x"})), None);
        assert_eq!(w(json!({"wallet":""})), None);
        assert_eq!(w(json!({"wallet": 7})), None);
        assert_eq!(w(json!({})), None);
    }

    #[test]
    fn condition_reads_are_fixed_shapes() {
        assert_eq!(
            cond_request(&json!({"kind":"balance","wallet":"savings","sql":"x"})).unwrap(),
            json!({"intent":"status","sections":["wallets"]})
        );
        assert_eq!(
            cond_request(&json!({"kind":"weekly_left","payee":"rahul"})).unwrap(),
            json!({"intent":"status","sections":["caps"],"payees":["rahul"]})
        );
        assert_eq!(
            cond_request(&json!({"kind":"sql","sql":"SELECT 1"})).unwrap(),
            json!({"intent":"insight","sql":"SELECT 1"})
        );
        assert!(cond_request(&json!({"kind":"balance"})).is_err());
        assert!(cond_request(&json!({"kind":"history"})).is_err());
    }

    #[test]
    fn a_condition_sees_one_value_only() {
        let wallets = json!({"wallets":[
            {"name":"travel","balance_eth":"0.5","address":"0x1"},
            {"name":"savings","balance_eth":"1.25","address":"0x2"}
        ]});
        let r = json!({"kind":"balance","wallet":"savings"});
        assert_eq!(cond_value(&r, &wallets).unwrap(), "1.25");
        let r = json!({"kind":"balance","wallet":"nope"});
        assert!(cond_value(&r, &wallets).is_err());
        let caps = json!({"caps":{"payees":[{"name":"rahul","weekly_left_eth":"0.3"}]}});
        let r = json!({"kind":"weekly_left","payee":"rahul"});
        assert_eq!(cond_value(&r, &caps).unwrap(), "0.3");
        let r = json!({"kind":"sql","sql":"x"});
        let gwei = json!({"columns":["spent_gwei"],"rows":[[1_500_000_000i64]]});
        assert_eq!(cond_value(&r, &gwei).unwrap(), "1.500000000");
        let count = json!({"columns":["n"],"rows":[[7]]});
        assert_eq!(cond_value(&r, &count).unwrap(), "7");
        assert!(cond_value(&r, &json!({"columns":["n"],"rows":[]})).is_err());
    }

    #[test]
    fn wipe_clears_the_secret() {
        let mut v = json!({"answer": {"kind": "secret", "secret": "hunter2"}});
        wipe(&mut v);
        assert_eq!(v["answer"]["secret"], "");
    }
}
