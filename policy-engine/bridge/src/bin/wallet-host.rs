use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use zeroize::Zeroize;

const DEFAULT_SOCKET: &str = "/run/policy-engine/engine.sock";
const GROQ_URL: &str = "https://api.groq.com/openai/v1/chat/completions";
const MAX_TO_CHROME: usize = 1_000_000;
const MAX_FROM_CHROME: usize = 1 << 20;
const MAX_LLM_BODY: usize = 256 * 1024;
const LLM_PREFIX: &[u8] = br#"{"_llm":"#;

fn log(msg: &str) {
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/wallet-host.log")
    {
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
            return json!({"type":"llm_result","re":"","ok":false,"error":format!("bad llm message: {e}")})
        }
    };
    let id = v["id"].as_str().unwrap_or("").to_string();
    let fail = |msg: String| json!({"type":"llm_result","re":id,"ok":false,"error":msg});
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
        "re": id,
        "ok": (200..300).contains(&status),
        "status": status,
        "body": parsed
    })
}

fn run() -> anyhow::Result<String> {
    let socket = std::env::var("WALLET_SOCKET").unwrap_or_else(|_| DEFAULT_SOCKET.into());
    log(&format!("start, socket {socket}"));
    let engine =
        UnixStream::connect(&socket).map_err(|e| anyhow::anyhow!("connecting to {socket}: {e}"))?;
    drop_group()?;
    log("connected to the engine");
    let reader = engine.try_clone()?;

    std::thread::spawn(move || {
        let mut why = "engine closed the socket".to_string();
        for line in BufReader::new(reader).lines() {
            let line = match line {
                Ok(l) => l,
                Err(e) => {
                    why = format!("engine read error: {e}");
                    break;
                }
            };
            let b = line.as_bytes();
            if b.len() > MAX_TO_CHROME {
                log(&format!(
                    "dropped an oversized engine line ({} bytes)",
                    b.len()
                ));
                continue;
            }
            if let Err(e) = frame(b) {
                why = format!("stdout write error: {e}");
                break;
            }
            log(&format!("to chrome: {} bytes", b.len()));
        }
        log(&why);
        std::process::exit(0);
    });

    let mut engine_w = engine;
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
        if buf.starts_with(LLM_PREFIX) {
            log(&format!("llm request: {len} bytes"));
            std::thread::spawn(move || {
                let reply = llm(&buf);
                let _ = frame(reply.to_string().as_bytes());
            });
            continue;
        }
        log(&format!("from chrome: {len} bytes"));
        let res = if buf.contains(&b'\n') {
            Err("message contains a newline".to_string())
        } else {
            engine_w
                .write_all(&buf)
                .and_then(|_| engine_w.write_all(b"\n"))
                .map_err(|e| format!("engine write error: {e}"))
        };
        buf.zeroize();
        if let Err(why) = res {
            break why;
        }
    };
    let _ = engine_w.shutdown(std::net::Shutdown::Both);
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
