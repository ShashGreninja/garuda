//! The Ephemery chain indexer (D112): JSON-RPC 2.0 over HTTPS behind Cloudflare Access.
//! `idx_*` methods are answered from the indexer's database; anything else (`eth_chainId`)
//! is passed through to its Geth node.
//!
//! Credentials: a Cloudflare Access service token in `CF_ID` and `CF_SECRET` (or the
//! manual's `CF_CLIENT_ID` and `CF_CLIENT_SECRET`) in the daemon's environment
//! (`/etc/policy-engine/env` under systemd). They go to `curl` in a config block on stdin, so
//! they never show in `ps`, and no error repeats them. Redirects are never followed: without
//! a valid token Cloudflare answers 302 to its login page, which must surface as an error,
//! not as an HTML "success". On the indexer's own host (`http://127.0.0.1:9301`) no token
//! is needed, and plain HTTP is allowed for a loopback URL only.
//!
//! The API is `docs/policy-engine/INDEXER-API.md` (v2): `[range]` methods take an options object
//! after their positional arguments (`limit` 1-1000, default 100; `cursor` from the last
//! page's `next_cursor`; `order`; `from_time`/`to_time`; ...).

use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use zeroize::Zeroizing;

pub const DEFAULT_URL: &str = "https://rpc.tanishq.fyi/apps/indexer/";
/// Largest answer read; the index is small, and a page of activity is far below this.
const MAX_BODY: u64 = 8 * 1024 * 1024;
const TIMEOUT_SECS: &str = "20";

/// Anything that answers indexer calls: the HTTP client, or a fixture in tests.
pub trait Source {
    fn call(&self, method: &str, params: Value) -> Result<Value>;
}

/// A JSON-RPC error the indexer returned (`-32602`: a missing or bad parameter).
#[derive(Debug)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "indexer error {}: {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

pub struct Indexer {
    url: String,
    /// The access token's ID and secret; `None` on a loopback URL with no token set.
    token: Option<(Zeroizing<String>, Zeroizing<String>)>,
    next: AtomicU64,
}

/// `http(s)://127.0.0.1`, `localhost` or `[::1]`, any port: the indexer's own host. The
/// same check as the wallet's `is_loopback` (PR #43): the host is the whole authority, so a
/// URL with userinfo (`http://127.0.0.1:9301@evil.example/`, whose real host is
/// `evil.example`) or a port that isn't digits is not loopback.
fn loopback(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let (host, port) = match authority.strip_prefix('[') {
        Some(inner) => match inner.split_once(']') {
            Some((h, "")) => (h, None),
            Some((h, tail)) => match tail.strip_prefix(':') {
                Some(p) => (h, Some(p)),
                None => return false,
            },
            None => return false,
        },
        None => match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        },
    };
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    port_ok
        && matches!(
            host.to_ascii_lowercase().as_str(),
            "127.0.0.1" | "localhost" | "::1"
        )
}

/// The first of `names` that is set, checked as a token.
fn token_any(names: &[&str]) -> Result<Option<Zeroizing<String>>> {
    for n in names {
        if std::env::var_os(n).is_some() {
            return token(n).map(Some);
        }
    }
    Ok(None)
}

/// A token value goes inside a quoted curl config line, so only characters that can't end
/// it. Cloudflare's client IDs are `<hex>.access` and its secrets are hex.
fn token(name: &str) -> Result<Zeroizing<String>> {
    let v = Zeroizing::new(
        std::env::var(name)
            .map_err(|_| anyhow!("{name} is not set in the daemon's environment"))?
            .trim()
            .to_string(),
    );
    if v.is_empty()
        || v.len() > 256
        || !v
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        bail!("{name} is not a Cloudflare Access token (letters, digits, . _ -)");
    }
    Ok(v)
}

impl Indexer {
    /// `POLICY_INDEXER_URL` (default [`DEFAULT_URL`]) and the access token: `CF_ID` or
    /// `CF_CLIENT_ID`, `CF_SECRET` or `CF_CLIENT_SECRET`. Required unless the URL is loopback.
    pub fn from_env() -> Result<Indexer> {
        let url = match std::env::var("POLICY_INDEXER_URL") {
            Ok(u) if !u.trim().is_empty() => {
                crate::cast::rpc_url(&u).map_err(|e| anyhow!("POLICY_INDEXER_URL: {e}"))?
            }
            _ => DEFAULT_URL.to_string(),
        };
        let local = loopback(&url);
        if !url.starts_with("https://") && !local {
            bail!(
                "POLICY_INDEXER_URL must be https (plain http only to 127.0.0.1 or localhost): the request carries the access token"
            );
        }
        let token = match (
            token_any(&["CF_ID", "CF_CLIENT_ID"])?,
            token_any(&["CF_SECRET", "CF_CLIENT_SECRET"])?,
        ) {
            (Some(id), Some(secret)) => Some((id, secret)),
            (None, None) if local => None,
            _ => bail!(
                "the indexer needs a Cloudflare Access token: set CF_ID and CF_SECRET in the daemon's environment"
            ),
        };
        Ok(Indexer {
            url,
            token,
            next: AtomicU64::new(1),
        })
    }

    /// The curl config: URL, the two access headers and the body. Inside a quoted value
    /// only `\` and `"` need escaping.
    fn config(&self, body: &str) -> Zeroizing<String> {
        let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let auth = self.token.as_ref().map_or(String::new(), |(id, secret)| {
            format!(
                "header = \"CF-Access-Client-Id: {}\"\nheader = \"CF-Access-Client-Secret: {}\"\n",
                id.as_str(),
                secret.as_str()
            )
        });
        Zeroizing::new(format!(
            "url = \"{}\"\nrequest = \"POST\"\n{auth}\
             header = \"Content-Type: application/json\"\ndata-binary = \"{}\"\n",
            q(&self.url),
            q(body)
        ))
    }
}

impl Source for Indexer {
    fn call(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let config = self.config(&body.to_string());
        // No -L: a Cloudflare redirect must stay a 302. The status and content type follow
        // the body on the last line.
        let mut child = Command::new("curl")
            .args([
                "-sS",
                "--max-time",
                TIMEOUT_SECS,
                "--max-filesize",
                &MAX_BODY.to_string(),
                "--proto",
                if loopback(&self.url) {
                    "=http,https"
                } else {
                    "=https"
                },
                "-w",
                "\n%{http_code} %{content_type}",
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("running curl (is it installed?)")?;
        child
            .stdin
            .take()
            .context("curl stdin")?
            .write_all(config.as_bytes())
            .context("writing to curl")?;
        let mut out = Vec::new();
        (child.stdout.take().context("curl stdout")?)
            .take(MAX_BODY + 1024)
            .read_to_end(&mut out)
            .context("reading curl")?;
        let done = child.wait_with_output().context("waiting for curl")?;
        if !done.status.success() {
            // curl's own message names the host or the timeout, never the headers.
            let err = String::from_utf8_lossy(&done.stderr);
            bail!(
                "indexer unreachable: {}",
                err.lines().next().unwrap_or("curl failed").trim()
            );
        }
        let text = String::from_utf8(out).context("the indexer's answer is not UTF-8")?;
        parse_http(&text, method)
    }
}

/// The body and `<status> <content type>` curl printed, as a JSON-RPC result.
fn parse_http(text: &str, method: &str) -> Result<Value> {
    let (body, tail) = text.rsplit_once('\n').unwrap_or(("", text));
    let (status, ctype) = tail.split_once(' ').unwrap_or((tail, ""));
    match status {
        "200" if ctype.contains("json") => {}
        "302" | "401" | "403" => {
            bail!("the indexer refused the access token (HTTP {status}); check CF_ID and CF_SECRET")
        }
        "200" => bail!("the indexer answered with {ctype:?}, not JSON (an access page?)"),
        s => bail!("the indexer answered HTTP {s}"),
    }
    let v: Value = serde_json::from_str(body).context("the indexer's answer is not JSON")?;
    if let Some(e) = v.get("error") {
        return Err(RpcError {
            code: e["code"].as_i64().unwrap_or(0),
            message: e["message"].as_str().unwrap_or("no message").to_string(),
        })
        .with_context(|| method.to_string());
    }
    v.get("result")
        .cloned()
        .with_context(|| format!("{method}: the answer has no result"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_returned() {
        let v = parse_http(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"blocks_behind\":0}}\n200 application/json",
            "idx_syncStatus",
        )
        .unwrap();
        assert_eq!(v["blocks_behind"], 0);
    }

    #[test]
    fn a_redirect_or_html_is_an_auth_failure_not_a_result() {
        let e = parse_http("\n302 text/html", "idx_syncStatus").unwrap_err();
        assert!(format!("{e:#}").contains("refused the access token"));
        let e = parse_http("<html>login</html>\n200 text/html", "x").unwrap_err();
        assert!(format!("{e:#}").contains("not JSON"));
        assert!(parse_http("oops\n502 text/plain", "x").is_err());
    }

    #[test]
    fn an_rpc_error_keeps_its_code() {
        let e = parse_http(
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"missing param #0 (address)"}}
200 application/json"#,
            "idx_addressActivity",
        )
        .unwrap_err();
        let rpc = e.downcast_ref::<RpcError>().unwrap();
        assert_eq!(rpc.code, -32602);
        assert!(format!("{e:#}").contains("missing param #0"));
    }

    #[test]
    fn only_a_loopback_url_may_be_plain_http() {
        assert!(loopback("http://127.0.0.1:9301"));
        assert!(loopback("http://localhost/"));
        assert!(loopback("http://[::1]:9301/x"));
        assert!(!loopback("http://127.0.0.1.evil.example/"));
        assert!(!loopback("http://localhost.evil.example:9301"));
        assert!(!loopback(DEFAULT_URL));
        // Userinfo: the host is evil.example, and the access headers would go there in clear.
        assert!(!loopback("http://127.0.0.1:9301@evil.example/"));
        assert!(!loopback("http://localhost@evil.example"));
        assert!(!loopback("http://127.0.0.1:x@evil.example:80/"));
        assert!(!loopback("http://127.0.0.1:/"));
        assert!(!loopback("http://[::1]x/"));
        assert!(loopback("http://LOCALHOST:9301/?q=1"));
    }

    #[test]
    fn tokens_that_could_break_the_config_are_refused() {
        // SAFETY of the test: env vars are process-wide; these names are used only here.
        unsafe { std::env::set_var("PE_TEST_TOKEN_BAD", "abc\"\nurl = \"http://evil") };
        assert!(token("PE_TEST_TOKEN_BAD").is_err());
        unsafe { std::env::set_var("PE_TEST_TOKEN_OK", "0123abcd.access") };
        assert_eq!(
            token("PE_TEST_TOKEN_OK").unwrap().as_str(),
            "0123abcd.access"
        );
    }

    /// A wrong token against the real host is a clean auth error, never HTML taken as data.
    /// `cargo test -p policy-engine wrong_token -- --ignored` (needs the network).
    #[test]
    #[ignore]
    fn wrong_token_is_refused_by_the_real_host() {
        let ix = Indexer {
            url: DEFAULT_URL.into(),
            token: Some((
                Zeroizing::new("0000.access".into()),
                Zeroizing::new("0000".into()),
            )),
            next: AtomicU64::new(1),
        };
        let e = ix.call("idx_syncStatus", json!([])).unwrap_err();
        let msg = format!("{e:#}");
        eprintln!("{msg}");
        assert!(msg.contains("refused the access token") || msg.contains("unreachable"));
        assert!(!msg.contains("0000.access"));
    }

    /// Runs against the real indexer when `CF_ID` and `CF_SECRET` are exported:
    /// `cargo test -p policy-engine live_indexer -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_indexer() {
        let ix = match Indexer::from_env() {
            Ok(ix) => ix,
            Err(e) => {
                eprintln!("skipped: {e:#}");
                return;
            }
        };
        let sync = ix.call("idx_syncStatus", json!([])).unwrap();
        eprintln!("idx_syncStatus: {sync}");
        let chain = ix.call("eth_chainId", json!([])).unwrap();
        eprintln!("eth_chainId: {chain}");
        let top = ix.call("idx_topAddresses", json!([])).unwrap();
        let addr = top
            .to_string()
            .split('"')
            .find(|s| s.len() == 42 && s.starts_with("0x"))
            .map(str::to_string);
        if let Some(a) = std::env::var("ADDR").ok().or(addr) {
            let act = ix
                .call(
                    "idx_addressActivity",
                    json!([a, {"kinds": ["tx", "token"], "limit": 5}]),
                )
                .unwrap();
            eprintln!(
                "idx_addressActivity({a}): {}",
                serde_json::to_string_pretty(&act).unwrap()
            );
        }
    }
}
