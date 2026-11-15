//! f020202. The `cast` calls batching needs. Same rules as `cast.rs` (f010202): no shell, the
//! RPC URL only in `ETH_RPC_URL`, never `--private-key`, errors redacted to scheme://host.
//! `cast.rs` keeps its helpers private and is owned by another branch, so the few needed
//! here are repeated rather than shared.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use alloy_primitives::{Address, B256, U256, hex, keccak256};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::types::{Network, Receipt};

/// Where a `cast` call reads its keystore from. `Home(dir)` points HOME at a throwaway
/// directory (calibration); `User` leaves the user's own ~/.foundry.
#[derive(Clone, Copy)]
pub enum Keys<'a> {
    User,
    Throwaway {
        home: &'a Path,
        password_file: &'a Path,
    },
}

pub struct Chain<'a> {
    pub net: &'a Network,
    pub keys: Keys<'a>,
}

pub struct Tx<'a> {
    pub to: Option<Address>,
    pub data: &'a [u8],
    pub value: U256,
    pub from: Address,
    pub account: &'a str,
    pub gas_limit: u64,
    pub max_fee: U256,
    /// EIP-7702 authorization: delegate the sender's account to this address.
    pub auth: Option<Address>,
}

pub struct Sent {
    pub receipt: Receipt,
    pub contract: Option<Address>,
}

impl Chain<'_> {
    fn command(&self) -> Command {
        let mut c = Command::new("cast");
        c.env("ETH_RPC_URL", &self.net.rpc_url);
        if let Keys::Throwaway {
            home,
            password_file,
        } = self.keys
        {
            c.env("HOME", home).env("ETH_PASSWORD", password_file);
        }
        c
    }

    pub fn read(&self, args: &[&str]) -> Result<String> {
        let out = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .context("running `cast` (is Foundry installed and on PATH?)")?;
        if !out.status.success() {
            return Err(self.failed(args.first().copied().unwrap_or("cast"), &out));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn failed(&self, what: &str, out: &Output) -> anyhow::Error {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = error_detail(&stdout)
            .or_else(|| {
                let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
                (!e.is_empty()).then_some(e)
            })
            .unwrap_or_else(|| "no details from cast".to_string());
        let detail = crate::cast::scrub(&detail, &self.net.rpc_url);
        anyhow!("cast {what} failed ({}): {detail}", out.status)
    }

    pub fn chain_id(&self) -> Result<u64> {
        parse_u64(&self.read(&["chain-id"])?)
    }

    /// Refuses to go on unless the RPC is the chain we expect.
    pub fn check_chain(&self) -> Result<()> {
        let got = self.chain_id().context("checking the RPC's chain id")?;
        if got != self.net.chain_id {
            bail!(
                "refusing: {} reports chain id {got}, but {} expects {}",
                redact(&self.net.rpc_url),
                self.net.name,
                self.net.chain_id
            );
        }
        Ok(())
    }

    pub fn code(&self, who: Address) -> Result<Vec<u8>> {
        let text = self.read(&["code", &who.to_string()])?;
        hex::decode(text.trim()).with_context(|| format!("cast code returned {text:?}"))
    }

    pub fn code_hash(&self, who: Address) -> Result<B256> {
        Ok(keccak256(self.code(who)?))
    }

    pub fn balance(&self, who: Address) -> Result<U256> {
        let text = self.read(&["balance", &who.to_string()])?;
        U256::from_str_radix(&text, 10).with_context(|| format!("cast balance returned {text:?}"))
    }

    pub fn nonce(&self, who: Address) -> Result<u64> {
        parse_u64(&self.read(&["nonce", &who.to_string()])?)
    }

    /// Exists in the sense that matters for gas: any balance, nonce or code.
    pub fn exists(&self, who: Address) -> Result<bool> {
        Ok(!self.balance(who)?.is_zero() || self.nonce(who)? > 0 || !self.code(who)?.is_empty())
    }

    pub fn gas_price(&self) -> Result<U256> {
        let text = self.read(&["gas-price"])?;
        U256::from_str_radix(&text, 10).with_context(|| format!("cast gas-price returned {text:?}"))
    }

    pub fn block_gas_limit(&self) -> Result<u64> {
        parse_u64(&self.read(&["block", "latest", "--field", "gasLimit"])?)
    }

    pub fn block_number(&self) -> Result<u64> {
        parse_u64(&self.read(&["block-number"])?)
    }

    pub fn call(&self, to: Address, data: &[u8]) -> Result<Vec<u8>> {
        let text = self.read(&["call", &to.to_string(), &format!("0x{}", hex::encode(data))])?;
        hex::decode(text.trim()).with_context(|| format!("cast call returned {text:?}"))
    }

    pub fn estimate(&self, to: Address, data: &[u8], value: U256, from: Address) -> Result<u64> {
        let text = self.read(&[
            "estimate",
            &to.to_string(),
            &format!("0x{}", hex::encode(data)),
            "--value",
            &value.to_string(),
            "--from",
            &from.to_string(),
        ])?;
        parse_u64(&text)
    }

    pub fn estimate_create(&self, code: &[u8], from: Address) -> Result<u64> {
        let text = self.read(&[
            "estimate",
            "--from",
            &from.to_string(),
            "--create",
            &format!("0x{}", hex::encode(code)),
        ])?;
        parse_u64(&text)
    }

    /// `cast send` signed by the keystore account. With `Keys::User`, stdin and stderr are
    /// the terminal so cast can ask for the keystore password.
    pub fn send(&self, tx: &Tx) -> Result<Sent> {
        let mut c = self.command();
        c.arg("send");
        c.args(["--from", &tx.from.to_string()])
            .args(["--account", tx.account])
            .args(["--chain", &self.net.chain_id.to_string()])
            .args(["--gas-limit", &tx.gas_limit.to_string()])
            .args(["--gas-price", &tx.max_fee.to_string()])
            .args(["--value", &tx.value.to_string()])
            .arg("--json");
        if let Some(target) = tx.auth {
            // The engine's own approval screen already explained the delegation, so cast's
            // second prompt is skipped. `--auth <address>` makes cast sign the authorization
            // with the same keystore, for the next nonce after this transaction's.
            c.args(["--auth", &target.to_string(), "--force"]);
        }
        let data = format!("0x{}", hex::encode(tx.data));
        match tx.to {
            Some(to) => {
                c.arg(to.to_string());
                if !tx.data.is_empty() {
                    c.arg(&data);
                }
            }
            None => {
                c.args(["--create", &data]);
            }
        }
        let interactive = matches!(self.keys, Keys::User);
        let out = c
            .stdin(if interactive {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            // Piped even when interactive: cast prompts on /dev/tty, and stderr may carry the
            // RPC URL (see `cast::send`).
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .output()
            .context("running `cast send` (is Foundry installed and on PATH?)")?;
        if interactive {
            crate::cast::pass_stderr(&out, &self.net.rpc_url);
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() {
            if let Ok(s) = parse_sent(&stdout) {
                bail!(
                    "`cast send` failed ({}) after printing a receipt for {}; check it on a block explorer",
                    out.status,
                    s.receipt.tx_hash
                );
            }
            return Err(self.failed("send", &out));
        }
        parse_sent(&stdout)
    }

    /// For `clear-pending`: the receipt of a known hash, if mined.
    pub fn receipt(&self, tx_hash: &str) -> Result<Option<Receipt>> {
        Ok(self.receipt_with_logs(tx_hash)?.map(|(r, _)| r))
    }

    /// f020203. The receipt of a known hash with its logs, if mined.
    pub fn receipt_with_logs(&self, tx_hash: &str) -> Result<Option<(Receipt, Vec<Log>)>> {
        if !(tx_hash.starts_with("0x") && tx_hash.len() == 66 && hex::decode(tx_hash).is_ok()) {
            bail!("{tx_hash:?} is not a transaction hash");
        }
        match self.read(&["receipt", tx_hash, "--json", "--async"]) {
            Ok(text) if text.trim() == "null" || text.trim().is_empty() => Ok(None),
            Ok(text) => Ok(Some((parse_sent(&text)?.receipt, parse_logs(&text)?))),
            Err(e) if e.to_string().contains("not found") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// f020203. The next nonce counting transactions still in the pool.
    pub fn pending_nonce(&self, who: Address) -> Result<u64> {
        parse_u64(&self.read(&["nonce", &who.to_string(), "--block", "pending"])?)
    }

    /// f020203. Base fee of the latest block.
    pub fn base_fee(&self) -> Result<U256> {
        let text = self.read(&["base-fee"])?;
        U256::from_str_radix(text.trim(), 10)
            .with_context(|| format!("cast base-fee returned {text:?}"))
    }

    /// f020203. The node's suggested priority fee (`eth_maxPriorityFeePerGas`).
    pub fn priority_fee(&self) -> Result<U256> {
        let text = self.read(&["rpc", "eth_maxPriorityFeePerGas"])?;
        let t = text.trim().trim_matches('"');
        let h = t
            .strip_prefix("0x")
            .ok_or_else(|| anyhow!("eth_maxPriorityFeePerGas returned {text:?}"))?;
        U256::from_str_radix(h, 16).with_context(|| format!("bad priority fee {text:?}"))
    }

    /// f020203. Broadcasts without waiting for the receipt, with an explicit nonce and
    /// priority fee so the transaction can later be replaced (sped up or cancelled) at the
    /// same nonce. Returns the transaction hash. Same signing rules as `send`.
    pub fn send_async(&self, tx: &Tx, nonce: u64, tip: U256) -> Result<String> {
        let mut c = self.command();
        c.arg("send")
            .arg("--async")
            .args(["--from", &tx.from.to_string()])
            .args(["--account", tx.account])
            .args(["--chain", &self.net.chain_id.to_string()])
            .args(["--nonce", &nonce.to_string()])
            .args(["--gas-limit", &tx.gas_limit.to_string()])
            .args(["--gas-price", &tx.max_fee.to_string()])
            .args(["--priority-gas-price", &tip.to_string()])
            .args(["--value", &tx.value.to_string()]);
        if tx.auth.is_some() {
            bail!("send_async does not sign EIP-7702 authorizations");
        }
        let to = tx
            .to
            .ok_or_else(|| anyhow!("send_async does not deploy contracts"))?;
        c.arg(to.to_string());
        if !tx.data.is_empty() {
            c.arg(format!("0x{}", hex::encode(tx.data)));
        }
        let interactive = matches!(self.keys, Keys::User);
        let out = c
            .stdin(if interactive {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            // Piped even when interactive: cast prompts on /dev/tty, and stderr may carry the
            // RPC URL (see `cast::send`).
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .output()
            .context("running `cast send` (is Foundry installed and on PATH?)")?;
        if interactive {
            crate::cast::pass_stderr(&out, &self.net.rpc_url);
        }
        if !out.status.success() {
            return Err(self.failed("send", &out));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let hash = text
            .split_whitespace()
            .find(|w| w.starts_with("0x") && w.len() == 66 && hex::decode(w).is_ok())
            .ok_or_else(|| anyhow!("cast send --async printed no transaction hash"))?;
        Ok(hash.to_string())
    }
}

/// f020203. One log from a receipt.
#[derive(Debug, Clone, PartialEq)]
pub struct Log {
    pub address: Address,
    pub topics: Vec<B256>,
    pub data: Vec<u8>,
}

fn parse_logs(text: &str) -> Result<Vec<Log>> {
    let v: Value = serde_json::from_str(text).context("cast did not print a JSON receipt")?;
    let Some(logs) = v.get("logs").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    logs.iter()
        .map(|l| {
            let s = |k: &str| {
                l.get(k)
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("log has no {k}"))
            };
            let topics = l
                .get("topics")
                .and_then(Value::as_array)
                .ok_or_else(|| anyhow!("log has no topics"))?
                .iter()
                .map(|t| {
                    t.as_str()
                        .ok_or_else(|| anyhow!("topic is not a string"))?
                        .parse::<B256>()
                        .context("topic")
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(Log {
                address: s("address")?.parse().context("log address")?,
                topics,
                data: hex::decode(s("data")?).context("log data")?,
            })
        })
        .collect()
}

pub use crate::cast::redact;

fn error_detail(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout).ok()?;
    let msg = v
        .get("errors")?
        .as_array()?
        .first()?
        .get("message")?
        .as_str()?;
    Some(msg.trim().to_string())
}

pub fn parse_u64(s: &str) -> Result<u64> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix("0x") {
        u64::from_str_radix(h, 16).with_context(|| format!("bad hex quantity {s:?}"))
    } else {
        s.parse().with_context(|| format!("bad quantity {s:?}"))
    }
}

fn json_u64(v: &Value) -> Result<u64> {
    match v {
        Value::String(s) => parse_u64(s),
        Value::Number(n) => n.as_u64().ok_or_else(|| anyhow!("bad number {n}")),
        other => bail!("expected a quantity, got {other}"),
    }
}

fn parse_sent(text: &str) -> Result<Sent> {
    let v: Value = serde_json::from_str(text).context("cast did not print a JSON receipt")?;
    let tx_hash = v
        .get("transactionHash")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("cast printed no transactionHash, so nothing was broadcast"))?;
    let get = |k: &str| v.get(k).ok_or_else(|| anyhow!("cast receipt has no {k}"));
    let contract = match v.get("contractAddress") {
        Some(Value::String(s)) => Some(s.parse::<Address>().context("contractAddress")?),
        _ => None,
    };
    Ok(Sent {
        receipt: Receipt {
            tx_hash: tx_hash.to_string(),
            block: json_u64(get("blockNumber")?)?,
            gas_used: json_u64(get("gasUsed")?)?,
            gas_price_wei: None,
            success: json_u64(get("status")?)? != 0,
            raw: Some(text.trim().to_string()),
        },
        contract,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_with_and_without_a_contract() {
        let s = parse_sent(
            r#"{"transactionHash":"0xab","blockNumber":"0x2","gasUsed":"0x5208","status":"0x1","contractAddress":"0x00000000000000000000000000000000000000aa"}"#,
        )
        .unwrap();
        assert!(s.receipt.success);
        assert_eq!(s.contract, Some(Address::with_last_byte(0xaa)));
        let s = parse_sent(
            r#"{"transactionHash":"0xab","blockNumber":2,"gasUsed":21000,"status":"0x0","contractAddress":null}"#,
        )
        .unwrap();
        assert!(!s.receipt.success);
        assert_eq!(s.contract, None);
        assert!(parse_sent(r#"{"errors":[{"message":"x"}]}"#).is_err());
    }

    #[test]
    fn logs_are_parsed_from_the_receipt() {
        let text = r#"{"transactionHash":"0xab","blockNumber":"0x2","gasUsed":"0x5208","status":"0x1",
            "logs":[{"address":"0x00000000000000000000000000000000000000aa",
                     "topics":["0x0000000000000000000000000000000000000000000000000000000000000001"],
                     "data":"0x0102"}]}"#;
        let logs = parse_logs(text).unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].address, Address::with_last_byte(0xaa));
        assert_eq!(logs[0].topics[0], B256::with_last_byte(1));
        assert_eq!(logs[0].data, vec![1, 2]);
        assert!(parse_logs(r#"{"status":"0x1"}"#).unwrap().is_empty());
    }

    #[test]
    fn redaction_drops_keys() {
        assert_eq!(redact("https://a.example/v3/KEY?x=1"), "https://a.example");
        assert_eq!(redact("http://u:p@127.0.0.1:8545"), "http://127.0.0.1:8545");
    }
}
