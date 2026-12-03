use crate::{
    Value, json,
    server_manager::{ReadinessProbe, RuntimePaths, UdsAdminReadiness, UdsReadiness},
    zkapi_admin::{self, Admin, Quote},
    zkapi_proxy,
};
use anyhow::{Result, ensure};
use std::{io, os::unix::net::UnixStream, path::Path, sync::Arc};

pub fn profile() -> Result<(RuntimePaths, Admin)> {
    let paths = RuntimePaths::resolve()?;
    let admin = Admin::load(&paths)?;
    ensure!(
        matches!(admin.chain_id, zkapi_admin::ANVIL | zkapi_admin::SEPOLIA),
        "Select a Sepolia or Anvil zkAPI profile."
    );
    Ok((paths, admin))
}

pub fn authorized(m: &Value) -> bool {
    m["ok"] == true && m["code"] == "ok" && m["data"]["authorized"] == true
}

/// Decimal on-chain units as exact ETH, without rounding the reviewed quote.
fn exact_eth(units: &str, decimals: usize) -> String {
    let digits = units.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let padded = format!("{digits:0>width$}", width = decimals + 1);
    let (whole, fraction) = padded.split_at(padded.len() - decimals);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    }
}

pub fn require_stable_readiness(
    mut check: impl FnMut() -> Result<()>,
    wait: impl FnOnce(),
) -> Result<()> {
    check()?;
    wait();
    check()
}

fn saved_withdrawal_destination(state: &Value) -> Result<&str> {
    ensure!(
        matches!(state["phase"].as_str(), Some("quoted" | "waiting_funds")),
        "There is no reserved withdrawal to resume."
    );
    let destination = state["destination"]
        .as_str()
        .filter(|address| zkapi_admin::is_address(&json!(address)))
        .ok_or_else(|| anyhow::anyhow!("The saved withdrawal destination is invalid."))?;
    Ok(destination)
}

fn ensure_setup_socket_free(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    zkapi_proxy::verify_peer_socket(path)?;
    match UnixStream::connect(path) {
        Ok(_) => anyhow::bail!("Stop the running client before setup."),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub fn setup(recovery_menu: bool, engine_network: Option<&str>) -> Result<()> {
    let paths = RuntimePaths::resolve()?;
    paths.prepare()?;
    let (binary, _) = crate::server_manager::components_ready(&paths)?;
    ensure_setup_socket_free(&paths.client_socket)?;
    ensure_setup_socket_free(&paths.wallet_socket)?;
    let args = match std::fs::read(paths.config_dir.join("config.json")) {
        Ok(bytes) => {
            let config: Value = serde_json::from_slice(&bytes)?;
            ensure!(
                matches!(
                    config["zkapi"]["network"].as_str(),
                    Some("sepolia" | "anvil")
                ),
                "Select a Sepolia or Anvil zkAPI profile."
            );
            if recovery_menu {
                profile()?;
                vec!["config", "--menu"]
            } else {
                vec!["config"]
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound && !recovery_menu => {
            let network = engine_network
                .filter(|network| matches!(*network, "sepolia" | "anvil"))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Switch the wallet to Sepolia or Anvil before setting up zkAPI."
                    )
                })?;
            vec!["config", "--network", network]
        }
        Err(e) => return Err(e.into()),
    };
    let exit = crate::server_manager::config_terminal(&binary, &paths.config_dir, &args, false)?;
    ensure!(
        exit.status.success(),
        "zkAPI setup closed without completing. Reopen setup to continue, then check components in the zkAPI tab."
    );
    profile()?;
    Ok(())
}

pub fn proxy(dir: &Path) -> Result<zkapi_proxy::Server> {
    let (paths, _) = profile()?;
    UdsReadiness.check(&paths)?;
    let key = zkapi_proxy::configured_client_api_key(&paths.client_socket);
    Ok(zkapi_proxy::Server::bind(
        &dir.join("zkapi.sock"),
        Arc::new(zkapi_proxy::GoClientBackend::new(paths.client_socket, key)),
    )?)
}

pub fn configure(config: &mut Value, path: &Path) {
    config["remote"] = json!({});
    if let Some(object) = config.as_object_mut() {
        object.remove("proxy");
    }
    for role in ["pllm", "qllm"] {
        config[role] = json!({"primary":{"backend":"local","model":config[role]["primary"]["model"]},"fallback":null,"on_fail":"off"});
    }
    config["inference"] = json!({"mode":"zkapi","proxy_socket":path});
}

pub fn status() -> String {
    let components = crate::server_manager::component_status().display();
    let info = (|| -> Result<String> {
        let (paths, a) = profile()?;
        UdsAdminReadiness.check(&paths)?;
        let state = a
            .get("/admin/funding/address")
            .and_then(|v| a.state(v))
            .map_err(anyhow::Error::msg)?;
        let withdrawal = a
            .get("/admin/withdrawal")
            .and_then(|v| a.state(v))
            .map_err(anyhow::Error::msg)?;
        let returned = a.get("/admin/return").and_then(|v| a.state(v)).ok();
        let address = state["address"].as_str().unwrap_or("");
        ensure!(
            withdrawal["address"]
                .as_str()
                .is_some_and(|x| x.eq_ignore_ascii_case(address)),
            "Funding account changed."
        );
        let public_balance = state["eth_balance"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_digit()))
            .map(|s| exact_eth(s, 18))
            .unwrap_or_else(|| "unknown".into());
        let private_balance = withdrawal["private_balance"]
            .as_u64()
            .map(|n| exact_eth(&n.to_string(), 9))
            .unwrap_or_else(|| "unknown".into());
        let phase = |v: &Value| {
            v["phase"]
                .as_str()
                .filter(|s| s.len() <= 32 && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
                .unwrap_or("unknown")
                .to_string()
        };
        let mut text = format!(
            "{} · deposit {} · withdrawal {} · return {} · funding address {} · public {} ETH · private {} ETH",
            a.network,
            phase(&state),
            phase(&withdrawal),
            returned
                .as_ref()
                .map(phase)
                .unwrap_or_else(|| "unknown".into()),
            address,
            public_balance,
            private_balance
        );
        if zkapi_admin::is_address(&withdrawal["destination"]) {
            text.push_str(&format!(
                " · withdrawal destination {}",
                withdrawal["destination"].as_str().unwrap()
            ));
        }
        Ok(text)
    })();
    format!(
        "{components}\n{}",
        info.unwrap_or_else(|e| format!(
            "Unavailable: {}",
            hint(
                e,
                "Open setup for a new profile or start the configured client, then check again."
            )
        ))
    )
}

pub struct Move {
    admin: Admin,
    quote: Quote,
    endpoint: &'static str,
    topup_total: Option<u64>,
}

impl Move {
    pub fn prepare(m: &Value) -> Result<Self> {
        let (paths, admin) = profile()?;
        UdsAdminReadiness.check(&paths).map_err(|err| {
            anyhow::anyhow!(hint(err, "Start the configured client or keep the setup terminal open, then request a new quote."))
        })?;
        let amount = m["amount"].as_str().unwrap_or("").trim();
        let mut topup = None;
        let topup_address;
        let destination = if m["operation"] == "topup" {
            topup = Some(
                zkapi_admin::parse_gwei(amount)
                    .filter(|n| *n > 0)
                    .ok_or_else(|| anyhow::anyhow!("Enter the extra ETH to add."))?,
            );
            let funding = admin
                .get("/admin/funding/address")
                .and_then(|v| admin.state(v))
                .map_err(anyhow::Error::msg)?;
            topup_address = funding["address"].clone();
            &topup_address
        } else if m["operation"] == "resume_withdrawal" {
            let state = admin
                .get("/admin/withdrawal")
                .and_then(|v| admin.state(v))
                .map_err(anyhow::Error::msg)?;
            topup_address = json!(saved_withdrawal_destination(&state)?);
            &topup_address
        } else {
            &m["destination"]
        };
        let (kind, route, endpoint, body) = match m["operation"].as_str() {
            Some("deposit") => {
                let gwei = zkapi_admin::parse_gwei(amount)
                    .filter(|n| *n > 0)
                    .ok_or_else(|| anyhow::anyhow!("Enter a positive ETH amount in whole gwei."))?;
                (
                    "deposit",
                    "/admin/funding/quote",
                    "/admin/funding/approve",
                    json!({"amount":gwei}),
                )
            }
            Some("withdrawal" | "topup" | "resume_withdrawal")
                if zkapi_admin::is_address(destination) =>
            {
                let state = admin
                    .get("/admin/withdrawal")
                    .and_then(|v| admin.state(v))
                    .map_err(anyhow::Error::msg)?;
                if m["operation"] == "resume_withdrawal" {
                    ensure!(
                        saved_withdrawal_destination(&state)?
                            .eq_ignore_ascii_case(destination.as_str().unwrap_or("")),
                        "Saved withdrawal destination changed. Review it again."
                    );
                } else if matches!(state["phase"].as_str(), Some("quoted" | "waiting_funds")) {
                    ensure!(
                        saved_withdrawal_destination(&state)?
                            .eq_ignore_ascii_case(destination.as_str().unwrap_or("")),
                        "A withdrawal to another destination is already reserved. Resume it first."
                    );
                }
                ensure!(
                    matches!(
                        state["phase"].as_str(),
                        Some("ready" | "quoted" | "waiting_funds")
                    ),
                    "No private note is ready for withdrawal."
                );
                (
                    "withdrawal",
                    "/admin/withdrawal/quote",
                    "/admin/withdrawal/approve",
                    json!({"destination":destination,"note_id":state["note_id"].as_u64().unwrap_or(0)}),
                )
            }
            Some("return" | "return_all") if zkapi_admin::is_address(destination) => {
                let wei = if m["operation"] == "return_all" {
                    String::new()
                } else {
                    zkapi_admin::parse_wei(amount)
                        .filter(|n| n != "0")
                        .ok_or_else(|| anyhow::anyhow!("Enter a positive return amount."))?
                };
                (
                    "return",
                    "/admin/return/quote",
                    "/admin/return/approve",
                    json!({"destination":destination,"amount_wei":wei}),
                )
            }
            _ => anyhow::bail!(
                "Choose a funding operation and enter a valid destination when required."
            ),
        };
        let quote = admin
            .post(route, &body)
            .and_then(|v| admin.quote(v, kind))
            .map_err(anyhow::Error::msg)?;
        ensure!(
            !quote.shortfall_wei.bytes().any(|digit| digit != b'0'),
            "Insufficient funds at {}. Add {} ETH on the profile's network, then request a new quote.",
            quote.address,
            exact_eth(&quote.shortfall_wei, 18)
        );
        if kind == "deposit" {
            ensure!(
                Some(quote.amount) == body["amount"].as_u64(),
                "Quote amount changed."
            );
        } else {
            ensure!(
                quote
                    .destination
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(destination.as_str().unwrap_or(""))),
                "Quote destination changed."
            );
            if kind == "return" {
                let requested = body["amount_wei"].as_str().unwrap_or("");
                ensure!(
                    quote.principal_wei.bytes().any(|digit| digit != b'0')
                        && (requested.is_empty() || quote.principal_wei == requested),
                    "Quote amount changed."
                );
            } else {
                ensure!(
                    Some(quote.note_id) == body["note_id"].as_u64(),
                    "Quote note changed."
                );
            }
        }
        let topup_total = topup
            .map(|add| {
                quote
                    .amount
                    .checked_add(add)
                    .ok_or_else(|| anyhow::anyhow!("Top-up amount is too large."))
            })
            .transpose()?;
        Ok(Self {
            admin,
            quote,
            endpoint,
            topup_total,
        })
    }
    pub fn details(&self) -> Vec<String> {
        let q = &self.quote;
        let mut lines = vec![
            format!(
                "zkAPI {} on {} outside wallet payment caps",
                q.kind, self.admin.network
            ),
            format!(
                "Amount: {} ETH",
                if q.kind == "return" {
                    exact_eth(&q.principal_wei, 18)
                } else {
                    exact_eth(&q.amount.to_string(), 9)
                }
            ),
            format!("From: {}", q.address),
            format!(
                "To: {}",
                q.destination.as_deref().unwrap_or(&q.contract_address)
            ),
            format!("Estimated fee: {} ETH", exact_eth(&q.expected_fee_wei, 18)),
        ];
        if let Some(total) = self.topup_total {
            lines.push(format!(
                "Top-up step 1. After withdrawal, separately approve a deposit of {} ETH.",
                exact_eth(&total.to_string(), 9)
            ));
        }
        lines
    }
    pub fn submit(self) -> Result<String, String> {
        let mut state = self
            .admin
            .post(self.endpoint, &json!({"quote_id":self.quote.id}))
            .and_then(|v| self.admin.state(v))
            .map_err(|error| approval_error(&error))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
        let phase = loop {
            let phase = state["phase"].as_str().unwrap_or("unknown");
            if state["address"]
                .as_str()
                .is_none_or(|addr| !addr.eq_ignore_ascii_case(&self.quote.address))
            {
                return Err("Funding account changed. Check status.".into());
            }
            let (route, body) = match (self.quote.kind.as_str(), phase) {
                ("deposit", "active") | ("withdrawal" | "return", "complete") => break phase,
                ("deposit", "deposit_pending" | "approval_pending" | "confirming")
                    if state["amount"].as_u64() == Some(self.quote.amount) =>
                {
                    (
                        "/admin/funding/deposit",
                        json!({"amount":self.quote.amount}),
                    )
                }
                ("withdrawal", "withdrawal_pending" | "confirming")
                    if state["destination"]
                        .as_str()
                        .zip(self.quote.destination.as_deref())
                        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                        && state["note_id"].as_u64().unwrap_or(0) == self.quote.note_id =>
                {
                    (
                        "/admin/withdrawal",
                        json!({"destination":self.quote.destination,"note_id":self.quote.note_id}),
                    )
                }
                ("return", "return_pending" | "confirming") => ("/admin/return", json!({})),
                _ => {
                    return Err(format!(
                        "zkAPI reported {phase}. Check status before starting another operation."
                    ));
                }
            };
            if std::time::Instant::now() >= deadline {
                return Err(format!("Still {phase}. Check status before retrying."));
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
            state = self
                .admin
                .post(route, &body)
                .and_then(|v| self.admin.state(v))
                .map_err(|error| hint(
                    error,
                    "Check zkAPI status before retrying. If the operation is still pending after reconnecting, open the recovery menu.",
                ))?;
        };
        if let Some(total) = self.topup_total {
            Ok(format!(
                "Top-up withdrawal: {phase}. Check status. Once complete, add the extra ETH to {} and use Deposit for {} ETH.",
                self.quote.address,
                exact_eth(&total.to_string(), 9)
            ))
        } else {
            Ok(format!("zkAPI {}: {phase}", self.quote.kind))
        }
    }
}

fn approval_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("quote") && (lower.contains("expired") || lower.contains("changed")) {
        hint(
            error,
            "Request a fresh quote in the zkAPI tab and approve it again.",
        )
    } else {
        hint(
            error,
            "Check zkAPI status before retrying. If an operation was recorded, use the recovery menu to resume it.",
        )
    }
}

/// An error followed by what to do next, without a doubled period when the error ends in one.
fn hint(error: impl std::fmt::Display, next: &str) -> String {
    format!(
        "{}. {next}",
        error.to_string().trim_end().trim_end_matches('.')
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    // regression: PR #112
    #[test]
    fn hint_never_doubles_the_period() {
        assert_eq!(
            hint("client disconnected.", "Retry."),
            "client disconnected. Retry."
        );
        assert_eq!(
            hint("client disconnected", "Retry."),
            "client disconnected. Retry."
        );
    }

    #[test]
    fn quote_and_disconnect_failures_give_distinct_recovery_steps() {
        assert!(approval_error("fee quote changed or expired").contains("approve it again"));
        assert!(
            approval_error("client disconnected").contains("Check zkAPI status before retrying")
        );
    }

    #[test]
    fn zk_config_removes_provider_secrets_and_fallbacks_for_both_roles() {
        let mut config = json!({
            "remote": {"custom": {"key": "secret", "base_url": "private-url"}},
            "proxy": "socks5h://127.0.0.1:9050",
            "pllm": {"primary": {"model": "p"}, "fallback": {"model": "backup"}},
            "qllm": {"primary": {"model": "q"}}
        });
        configure(&mut config, Path::new("/test/proxy.sock"));
        assert_eq!(
            config["inference"],
            json!({"mode":"zkapi","proxy_socket":"/test/proxy.sock"})
        );
        assert_eq!(config["remote"], json!({}));
        assert!(config.get("proxy").is_none());
        for (role, name) in [("pllm", "p"), ("qllm", "q")] {
            assert_eq!(
                config[role],
                json!({"primary":{"backend":"local","model":name},"fallback":null,"on_fail":"off"})
            );
        }
    }
    #[test]
    fn only_explicit_engine_authorization_releases_a_quote() {
        let mut m = json!({"ok":true,"code":"ok","data":{"authorized":true}});
        assert!(authorized(&m));
        m["ok"] = json!(false);
        assert!(!authorized(&m));
        m["ok"] = json!(true);
        m["data"] = Value::Null;
        assert!(!authorized(&m));
    }
    // regression: D166
    #[test]
    fn resume_requires_a_valid_reserved_destination() {
        let address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        assert_eq!(
            saved_withdrawal_destination(&json!({"phase":"quoted","destination":address})).unwrap(),
            address
        );
        assert!(
            saved_withdrawal_destination(&json!({"phase":"ready","destination":address})).is_err()
        );
        assert!(
            saved_withdrawal_destination(&json!({"phase":"waiting_funds","destination":"bad"}))
                .is_err()
        );
    }

    // regression: D168
    #[test]
    fn setup_allows_only_a_verified_stale_socket() {
        use std::os::unix::{fs::PermissionsExt, net::UnixListener};
        // /tmp on macOS: its temp folder is long, and a socket path must fit 104 bytes (D195).
        let base = if cfg!(target_os = "macos") {
            std::path::PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        // A counter too: macOS clocks tick in microseconds, so parallel tests could share it.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = base.join(format!(
            "zk-setup-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.join("client.sock");
        ensure_setup_socket_free(&socket).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(ensure_setup_socket_free(&socket).is_err());
        drop(listener);
        ensure_setup_socket_free(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(ensure_setup_socket_free(&socket).is_err());
        assert!(socket.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    // regression: D169
    #[test]
    fn startup_rejects_a_client_that_disappears_after_initial_readiness() {
        let mut checks = 0;
        let result = require_stable_readiness(
            || {
                checks += 1;
                if checks == 1 {
                    Ok(())
                } else {
                    anyhow::bail!("client exited")
                }
            },
            || {},
        );
        assert!(result.is_err());
        assert_eq!(checks, 2);
    }
}
