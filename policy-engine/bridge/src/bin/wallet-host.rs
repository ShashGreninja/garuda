//! Native-messaging host between the Chrome extension and the policy engine's socket.
//!
//! This is the trust boundary of the extension (policy-engine D94, pipeline D6):
//!
//! - The browser side may send `hello`, `user_text`, a short list of read `query`s, `answer`s to
//!   prompts the engine has actually opened, and `admin` ops, which go to the engine as they are
//!   (D123): the engine asks for the policy password or an approval card where it does for the CLI.
//!   It can never send `submit` or `sequence`; requests come from the pipeline, stamped here.
//! - The pipeline (a child process: JSON lines on stdin and stdout, no socket, no network, no key)
//!   turns `user_text` into requests. The host stamps `requested_at` and the channel meta itself
//!   and submits them; nothing the page or the child wrote can set either.
//! - The model call (`llm`) is made here, so the key never reaches the child or the browser.
//! - Engine messages are relayed to the browser unchanged; the pipeline only ever sees the
//!   answers to its own whitelisted queries.

use std::collections::HashSet;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use zeroize::Zeroize;

const DEFAULT_SOCKET: &str = "/run/policy-engine/engine.sock";
const DEFAULT_PIPELINE: &str = "/usr/local/lib/ef-wallet/mock_pipeline.py";
const GROQ_URL: &str = "https://api.groq.com/openai/v1/chat/completions";
const MAX_TO_CHROME: usize = 1_000_000;
const MAX_FROM_CHROME: usize = 1 << 20;
const MAX_FROM_CHILD: usize = 256 * 1024;
const MAX_LLM_BODY: usize = 256 * 1024;
const MAX_TEXT: usize = 4000;
const MAX_REPLY: usize = 4000;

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
/// What the pipeline may ask the engine for while planning: names only (PIPELINE-OUTPUT section 8).
const CHILD_QUERIES: &[&str] = &["directory", "tags", "context", "schema", "recent"];
/// How the browser should present a read's answer.
const SHOWS: &[&str] = &["status", "history", "activity"];

type Sh = Arc<Mutex<Shared>>;

struct Shared {
    engine: UnixStream,
    child: Option<ChildStdin>,
    /// Prompt ids the engine has sent and nobody has answered yet.
    prompts: HashSet<String>,
    /// The engine id of the `submit` in flight; at most one at a time.
    busy: Option<String>,
    n: u64,
    /// The browser's id of the latest `user_text`, and its text (meta 105).
    uid: String,
    text: String,
    /// The files the user attached to this turn; only a `pay` request takes them (ENGINE-SOCKET).
    attach: Vec<Value>,
    /// Conversation context for the pipeline child, sent with the next `user_text` (a chat was opened).
    reset: Option<Vec<Value>>,
    /// The wallet the user picked in the panel: the default payer when a request names none.
    wallet: Option<String>,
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
    if real != effective && unsafe { libc::setresgid(real, real, real) } != 0 {
        anyhow::bail!(
            "could not drop the pe-clients group: {}",
            io::Error::last_os_error()
        );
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

/// ENGINE-SOCKET: 1 to 64 of `A-Z a-z 0-9 _ . : -`.
fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

/// `p:` is the host's namespace for the pipeline's own queries.
fn browser_id_ok(id: &str) -> bool {
    valid_id(id) && !id.starts_with("p:")
}

fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn wipe(v: &mut Value) {
    if let Some(Value::String(x)) = v.pointer_mut("/answer/secret") {
        x.zeroize();
    }
}

fn groq_key() -> Option<String> {
    if let Ok(k) = std::env::var("GROQ_API_KEY") {
        let k = k.trim().to_string();
        if !k.is_empty() {
            return Some(k);
        }
    }
    let home = std::env::var("HOME").ok()?;
    let s = std::fs::read_to_string(format!("{home}/.config/ef-wallet/groq_key")).ok()?;
    let k = s.trim().to_string();
    if k.is_empty() {
        None
    } else {
        Some(k)
    }
}

fn llm(raw: &[u8]) -> Value {
    let v: Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(e) => {
            return json!({"type":"llm_result","id":"","ok":false,"error":format!("bad llm message: {e}")})
        }
    };
    let id = v["id"].as_str().unwrap_or("").to_string();
    let fail = |msg: String| json!({"type":"llm_result","id":id,"ok":false,"error":msg});
    let Some(body) = v.get("body").filter(|b| b.is_object()) else {
        return fail("missing body".into());
    };
    let body = body.to_string();
    if body.len() > MAX_LLM_BODY {
        return fail("body too large".into());
    }
    let Some(key) = groq_key() else {
        return fail(
            "no Groq key: put it in ~/.config/ef-wallet/groq_key (or set GROQ_API_KEY)".into(),
        );
    };
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(40))
        .build();
    let res = agent
        .post(GROQ_URL)
        .set("Authorization", &format!("Bearer {key}"))
        .set("Content-Type", "application/json")
        .send_string(&body);
    let (status, text) = match res {
        Ok(r) => {
            let s = r.status();
            (s, r.into_string().unwrap_or_default())
        }
        Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
        Err(e) => return fail(format!("request failed: {e}")),
    };
    let parsed = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
    json!({
        "type": "llm_result",
        "id": id,
        "ok": (200..300).contains(&status),
        "status": status,
        "body": parsed
    })
}

/* ---------- vetting (pure, unit-tested) ---------- */

fn ui_query_allowed(what: &str) -> bool {
    UI_QUERIES.contains(&what)
}

fn child_query_allowed(what: &str) -> bool {
    CHILD_QUERIES.contains(&what)
}

/// The engine may ask the user something only about the one `submit` this host has open.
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
    let intent = intent.to_string();
    let mut out: Map<String, Value> = obj.clone();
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
            Ok(json!({"intent":"network","action":"use","network":n}))
        }
        "wallet_add" => Ok(json!({"intent":"wallet","action":"add","name":name("name", false)?})),
        "payee_remove" => Ok(json!({
            "intent":"config",
            "changes":[{"change":"payee_remove","name":name("name", true)?}]
        })),
        _ => Err("unknown action"),
    }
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
    let mut line = v.to_string();
    line.push('\n');
    let r = s
        .engine
        .write_all(line.as_bytes())
        .map_err(|e| format!("engine write error: {e}"));
    line.zeroize();
    r
}

fn write_child(s: &mut Shared, v: &Value) {
    if let Some(c) = s.child.as_mut() {
        let mut line = v.to_string();
        line.push('\n');
        if c.write_all(line.as_bytes())
            .and_then(|_| c.flush())
            .is_err()
        {
            s.child = None;
        }
    }
}

/// Send one stamped request to the engine as the connection's single open request.
fn submit_open(s: &mut Shared, re: &str, request: Value, intent: String, show: Option<String>) {
    s.n += 1;
    let id = format!("s{}", s.n);
    s.busy = Some(id.clone());
    to_chrome(&json!({"type":"submitted","re":re,"id":id,"intent":intent,"show":show}));
    if let Err(e) = send_engine(s, &json!({"type":"submit","id":id,"request":request})) {
        log(&e);
        s.busy = None;
        notice(re, "Could not reach the wallet engine.");
    }
}

/// The page's `admin` op, checked only for shape: an object whose `op` is a plain name. The engine
/// validates the op and its fields and asks for the policy password or an approval card where it
/// does for the CLI (D123).
fn admin_op(m: &Value) -> Result<Value, &'static str> {
    let op = m
        .get("op")
        .filter(|o| o.is_object())
        .ok_or("an admin message needs an op object")?;
    let name = op["op"].as_str().unwrap_or("");
    if !(1..=32).contains(&name.len()) || !name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    {
        return Err("that admin op isn't valid");
    }
    Ok(op.clone())
}

/// Forward one admin op as the connection's single open request, so its prompts reach the page.
fn admin_open(s: &mut Shared, re: &str, op: Value) {
    s.n += 1;
    let id = format!("s{}", s.n);
    s.busy = Some(id.clone());
    let name = op["op"].as_str().unwrap_or("").to_string();
    to_chrome(
        &json!({"type":"submitted","re":re,"id":id,"intent":format!("admin:{name}"),"show":null}),
    );
    if let Err(e) = send_engine(s, &json!({"type":"admin","id":id,"op":op})) {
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

    // Answers to the pipeline's own queries go back to the pipeline, never to the page.
    if let Some(id) = re.strip_prefix("p:") {
        if ty == "done" {
            let out = json!({
                "type": "query_result",
                "id": id,
                "ok": m["ok"],
                "code": m["code"],
                "data": m["data"],
            });
            write_child(&mut s, &out);
        }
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
    to_chrome(&m);
    if ty == "done" && s.busy.as_deref() == Some(re) {
        s.busy = None;
        s.prompts.clear();
        s.n += 1;
        let hello = json!({"type":"hello","id":format!("h{}",s.n),"version":1});
        let _ = send_engine(&mut s, &hello);
    }
}

/* ---------- pipeline child ---------- */

fn ensure_child(sh: &Sh, s: &mut Shared) -> Result<(), String> {
    if s.child.is_some() {
        return Ok(());
    }
    let path = std::env::var("WALLET_PIPELINE").unwrap_or_else(|_| DEFAULT_PIPELINE.into());
    let mut c = Command::new("python3")
        .arg("-I")
        .arg(&path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start the assistant ({path}): {e}"))?;
    let stdin = c.stdin.take().ok_or("no stdin for the assistant")?;
    let stdout = c.stdout.take().ok_or("no stdout for the assistant")?;
    s.child = Some(stdin);
    log(&format!("started the pipeline child {path}"));
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(l) if l.len() <= MAX_FROM_CHILD => handle_child_line(&l, &sh2),
                Ok(_) => log("dropped an oversized line from the pipeline"),
                Err(_) => break,
            }
        }
        let _ = c.wait();
        let mut s = sh2.lock().unwrap();
        s.child = None;
        log("the pipeline child ended");
    });
    Ok(())
}

fn handle_child_line(line: &str, sh: &Sh) {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        log("dropped a pipeline line that is not JSON");
        return;
    };
    match v["type"].as_str().unwrap_or("") {
        "reply" | "error" => {
            let s = sh.lock().unwrap();
            let text = clip(v["text"].as_str().unwrap_or(""), MAX_REPLY);
            to_chrome(&json!({
                "type": "assistant",
                "re": s.uid,
                "text": text,
                "error": v["type"] == "error",
            }));
        }
        "query" => {
            let id = v["id"].as_str().unwrap_or("");
            let what = v["query"]["what"].as_str().unwrap_or("");
            let mut s = sh.lock().unwrap();
            if !valid_id(id) || !child_query_allowed(what) {
                log(&format!("refused a pipeline query ({what})"));
                let out =
                    json!({"type":"query_result","id":id,"ok":false,"code":"refused","data":null});
                write_child(&mut s, &out);
                return;
            }
            to_chrome(&json!({"type":"stage","re":s.uid,"stage":"context"}));
            let q = json!({"type":"query","id":format!("p:{id}"),"query":v["query"].clone()});
            if let Err(e) = send_engine(&mut s, &q) {
                log(&e);
            }
        }
        "llm" => {
            {
                let s = sh.lock().unwrap();
                to_chrome(&json!({"type":"stage","re":s.uid,"stage":"model"}));
            }
            let sh2 = sh.clone();
            let raw = line.as_bytes().to_vec();
            std::thread::spawn(move || {
                let reply = llm(&raw);
                let mut s = sh2.lock().unwrap();
                write_child(&mut s, &reply);
            });
        }
        "request" => {
            let mut s = sh.lock().unwrap();
            let uid = s.uid.clone();
            if s.busy.is_some() {
                notice(&uid, "Finish what is open first.");
                return;
            }
            let (intent, request) = match stamp(&v["request"], &s.text, now()) {
                Ok(x) => x,
                Err(e) => {
                    log(&format!("refused a pipeline request: {e}"));
                    notice(&uid, "The assistant produced something I can't send.");
                    return;
                }
            };
            let show = v["show"]
                .as_str()
                .filter(|x| SHOWS.contains(x))
                .map(str::to_string);
            s.n += 1;
            let id = format!("s{}", s.n);
            s.busy = Some(id.clone());
            to_chrome(&json!({
                "type": "submitted",
                "re": uid,
                "id": id,
                "intent": intent,
                "show": show,
            }));
            let files = std::mem::take(&mut s.attach);
            let mut submit = json!({"type":"submit","id":id,"request":request});
            if !files.is_empty() {
                if intent == "pay" {
                    submit["attachments"] = Value::Array(files);
                } else {
                    notice(
                        &uid,
                        "Your files weren't attached: only a payment takes them.",
                    );
                }
            }
            if let Err(e) = send_engine(&mut s, &submit) {
                log(&e);
                s.busy = None;
                notice(&uid, "Could not reach the wallet engine.");
            }
        }
        "end" => {
            let mut s = sh.lock().unwrap();
            s.attach.clear();
            to_chrome(&json!({"type":"idle","re":s.uid}));
        }
        other => log(&format!("ignored a pipeline message of type {other:?}")),
    }
}

/* ---------- browser side ---------- */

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
        "hello" => {
            send_engine(&mut s, &json!({"type":"hello","id":id,"version":1}))?;
        }
        "query" => {
            let what = m["query"]["what"].as_str().unwrap_or("");
            if !ui_query_allowed(what) {
                notice(&id, "That read isn't available here.");
                return Ok(());
            }
            let q = json!({"type":"query","id":id,"query":m["query"].clone()});
            send_engine(&mut s, &q)?;
        }
        "answer" => {
            let re = m["re"].as_str().unwrap_or("").to_string();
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
            Ok(h) => s.reset = Some(h),
            Err(e) => notice(&id, e),
        },
        "action" => {
            if s.busy.is_some() {
                notice(&id, "Finish what is open first.");
                return Ok(());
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
        // Admin ops from the page go to the engine as they are (D123, superseding D119's ban).
        "admin" => {
            if s.busy.is_some() {
                notice(&id, "Finish what is open first.");
                return Ok(());
            }
            match admin_op(&m) {
                Ok(op) => {
                    log(&format!(
                        "admin {} -> engine",
                        clip(op["op"].as_str().unwrap_or(""), 32)
                    ));
                    admin_open(&mut s, &id, op);
                }
                Err(e) => notice(&id, e),
            }
        }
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
        "user_text" => {
            let text = m["text"].as_str().unwrap_or("").trim().to_string();
            if text.is_empty() || text.chars().count() > MAX_TEXT {
                notice(&id, "Write something shorter, but not empty.");
                return Ok(());
            }
            if s.busy.is_some() {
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
            if let Err(e) = ensure_child(sh, &mut s) {
                log(&e);
                notice(&id, "The assistant is not available.");
                return Ok(());
            }
            s.uid = id.clone();
            s.text = text.clone();
            s.attach = attach;
            s.wallet = wallet;
            if let Some(h) = s.reset.take() {
                write_child(&mut s, &json!({"type":"reset","history":h}));
            }
            let mut turn = json!({"type":"user_text","id":id,"text":text});
            if let Some(w) = s.wallet.clone() {
                turn["wallet"] = json!(w);
            }
            write_child(&mut s, &turn);
        }
        other => {
            log(&format!("refused a browser message of type {other:?}"));
            notice(&id, "That message type is not allowed.");
        }
    }
    Ok(())
}

fn run() -> anyhow::Result<String> {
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
        child: None,
        prompts: HashSet::new(),
        busy: None,
        n: 0,
        uid: String::new(),
        text: String::new(),
        attach: Vec::new(),
        reset: None,
        wallet: None,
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
    let _ = sh.lock().unwrap().engine.shutdown(std::net::Shutdown::Both);
    Ok(reason)
}

fn main() {
    match run() {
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
    fn admin_ops_are_checked_for_shape_only() {
        let ok = admin_op(&json!({"type":"admin","op":{"op":"batch_mode","mode":"B"}})).unwrap();
        assert_eq!(ok, json!({"op":"batch_mode","mode":"B"}));
        assert!(admin_op(&json!({"op":{"op":"mandate_pause","payer":"savings","id":3}})).is_ok());
        assert!(admin_op(&json!({"type":"admin"})).is_err());
        assert!(admin_op(&json!({"op":"batch_mode"})).is_err());
        assert!(admin_op(&json!({"op":{"op":""}})).is_err());
        assert!(admin_op(&json!({"op":{"op":"Batch-Mode"}})).is_err());
        assert!(admin_op(&json!({"op":{"op":"a".repeat(33)}})).is_err());
    }

    #[test]
    fn ids() {
        assert!(valid_id("c1"));
        assert!(valid_id("a.b:c-d_9"));
        assert!(!valid_id(""));
        assert!(!valid_id("has space"));
        assert!(!valid_id(&"x".repeat(65)));
        assert!(!browser_id_ok("p:1"));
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

    #[test]
    fn child_reads_are_names_only() {
        assert!(child_query_allowed("directory"));
        assert!(!child_query_allowed("sql"));
        assert!(!child_query_allowed("caps"));
        assert!(!child_query_allowed("log"));
    }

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
    fn wipe_clears_the_secret() {
        let mut v = json!({"answer": {"kind": "secret", "secret": "hunter2"}});
        wipe(&mut v);
        assert_eq!(v["answer"]["secret"], "");
    }
}
