use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{SystemTime, UNIX_EPOCH};

use zeroize::Zeroize;

const DEFAULT_SOCKET: &str = "/run/policy-engine/engine.sock";
const MAX_TO_CHROME: usize = 1_000_000;
const MAX_FROM_CHROME: usize = 1 << 20;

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

fn frame(out: &mut impl Write, b: &[u8]) -> io::Result<()> {
    out.write_all(&(b.len() as u32).to_le_bytes())?;
    out.write_all(b)?;
    out.flush()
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
        let mut out = io::stdout().lock();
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
            if let Err(e) = frame(&mut out, b) {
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
