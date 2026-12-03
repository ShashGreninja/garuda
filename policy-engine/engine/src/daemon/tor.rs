//! MVP-pr48. Tor for chain traffic (D185): every `cast` and `curl` the engine runs against a
//! remote RPC or the indexer goes through a local Tor SOCKS proxy while the
//! `Tor for chain traffic` preference is on (the default). A loopback URL (anvil, a local
//! indexer) always stays direct. Tor being down fails the call; nothing falls back to a
//! direct connection.
//!
//! The proxy is `POLICY_TOR_SOCKS` (`host:port`, loopback only), else `127.0.0.1:9050`, the
//! system `tor` service (Tor Browser listens on 9150).

use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};

pub const DEFAULT_ADDR: &str = "127.0.0.1:9050";
const VAR: &str = "POLICY_TOR_SOCKS";

/// On until the daemon reads the store: a process that never calls [`set`] still uses Tor.
static ON: AtomicBool = AtomicBool::new(true);
static ADDR: OnceLock<String> = OnceLock::new();

/// Turns Tor on or off for every later call in this process.
pub fn set(on: bool) {
    ON.store(on, Ordering::SeqCst);
}

pub fn on() -> bool {
    ON.load(Ordering::SeqCst)
}

/// Checks `POLICY_TOR_SOCKS` once, at daemon start, so a bad value stops the daemon instead
/// of failing every call later.
pub fn init(on: bool) -> Result<()> {
    let addr = match std::env::var(VAR) {
        Ok(v) if !v.trim().is_empty() => check_addr(v.trim())?,
        _ => DEFAULT_ADDR.to_string(),
    };
    let _ = ADDR.set(addr);
    set(on);
    Ok(())
}

/// A loopback `host:port`: `127.0.0.1`, `localhost` or `[::1]`, and a port above 0.
pub fn check_addr(v: &str) -> Result<String> {
    let ok = v.rsplit_once(':').is_some_and(|(host, port)| {
        matches!(host, "127.0.0.1" | "localhost" | "[::1]")
            && port.parse::<u16>().is_ok_and(|p| p > 0)
    });
    if !ok {
        bail!("{VAR} must be a loopback host:port such as 127.0.0.1:9050, not {v:?}");
    }
    Ok(v.to_string())
}

pub fn addr() -> &'static str {
    ADDR.get().map_or(DEFAULT_ADDR, String::as_str)
}

/// The proxy URL a call to `url` goes through, or `None` to go direct.
pub fn proxy_for(url: &str) -> Option<String> {
    (on() && !engine_proto::loopback(url)).then(|| format!("socks5h://{}", addr()))
}

/// Sends `cmd`'s traffic to `url` through Tor when it should. Every proxy variable is set, so
/// one in the daemon's environment can't route around it; `socks5h` resolves names over Tor.
pub fn apply(cmd: &mut Command, url: &str) {
    let proxy = proxy_for(url);
    for key in [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ] {
        if let Some(proxy) = &proxy {
            cmd.env(key, proxy);
        } else {
            cmd.env_remove(key);
        }
    }
    cmd.env_remove("NO_PROXY").env_remove("no_proxy");
}

/// A clearer message for a call that failed because the proxy didn't answer.
pub fn explain(detail: &str) -> Option<String> {
    let d = detail.to_ascii_lowercase();
    let proxy = d.contains("socks")
        || d.contains("proxy")
        || d.contains(&format!("port {}", addr().rsplit(':').next().unwrap_or("")));
    (on() && proxy).then(|| {
        format!(
            "Tor isn't reachable at {}: start tor, or turn \"Tor · chain and models\" off in Preferences (F6)",
            addr()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envs(c: &Command) -> Vec<(String, Option<String>)> {
        c.get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into(),
                    v.map(|v| v.to_string_lossy().into()),
                )
            })
            .collect()
    }

    #[test]
    fn remote_urls_go_through_tor_and_loopback_stays_direct() {
        set(true);
        let mut c = Command::new("cast");
        apply(&mut c, "https://ethereum-sepolia-rpc.publicnode.com");
        let e = envs(&c);
        let want = Some(format!("socks5h://{}", addr()));
        assert!(e.contains(&("ALL_PROXY".into(), want.clone())), "{e:?}");
        assert!(e.contains(&("HTTPS_PROXY".into(), want)), "{e:?}");
        assert!(e.contains(&("NO_PROXY".into(), None)), "{e:?}");
        for local in ["http://127.0.0.1:8545", "http://localhost:8545/"] {
            let mut c = Command::new("cast");
            apply(&mut c, local);
            assert!(envs(&c).iter().all(|(_, value)| value.is_none()), "{local}");
            assert!(envs(&c).contains(&("ALL_PROXY".into(), None)), "{local}");
        }
    }

    #[test]
    fn the_proxy_address_is_loopback_only() {
        for good in ["127.0.0.1:9050", "localhost:9150", "[::1]:9050"] {
            assert!(check_addr(good).is_ok(), "{good}");
        }
        for bad in [
            "10.0.0.2:9050",
            "tor.example:9050",
            "127.0.0.1",
            "127.0.0.1:0",
            "",
        ] {
            assert!(check_addr(bad).is_err(), "{bad}");
        }
    }

    /// A real Sepolia read through the running Tor service, then through a dead proxy, which
    /// must fail with the Tor message instead of going direct. Needs tor on 127.0.0.1:9050:
    /// `cargo test -p policy-engine tor -- --ignored`.
    #[test]
    #[ignore]
    fn live_sepolia_read_goes_through_tor_and_fails_closed() {
        let _ = init(true);
        let net = crate::cast::network("sepolia").unwrap();
        let (block, _) = crate::cast::head(&net).unwrap();
        assert!(block > 0);
        // The same call with the proxy unreachable: cast must not fall back to direct.
        let mut cmd = Command::new("cast");
        cmd.args(["block-number"]).env("ETH_RPC_URL", &net.rpc_url);
        apply(&mut cmd, &net.rpc_url);
        cmd.env("ALL_PROXY", "socks5h://127.0.0.1:1")
            .env("HTTPS_PROXY", "socks5h://127.0.0.1:1")
            .env("https_proxy", "socks5h://127.0.0.1:1");
        let out = cmd.output().unwrap();
        assert!(!out.status.success(), "a dead proxy must fail the read");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(explain(&err).is_some(), "{err}");
    }

    #[test]
    fn a_dead_proxy_is_explained() {
        set(true);
        let cast =
            "error connecting to socks proxy: SOCKS error: failed to create underlying connection";
        assert!(explain(cast).unwrap().contains("Tor isn't reachable"));
        assert!(explain("execution reverted").is_none());
    }
}
