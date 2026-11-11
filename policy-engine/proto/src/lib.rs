//! The `engine.sock` protocol between a client (the wallet, the pipeline) and the policy
//! engine daemon: one JSON object per line, each way. See docs/ENGINE-SOCKET.md.
//!
//! Every message has an `id`. A reply names the message it answers in `re`. The engine
//! handles one request at a time; while it waits on a prompt, other requests are refused
//! with `busy`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: u32 = 1;
/// Longest line either side accepts, newline excluded.
pub const MAX_LINE: usize = 1 << 20;
pub const DEFAULT_SOCKET: &str = "/run/policy-engine/engine.sock";

/// Client → engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToEngine {
    Hello {
        id: String,
        version: u32,
    },
    /// A pipeline output (docs/PIPELINE-OUTPUT.md): `pay` or `config`.
    Submit {
        id: String,
        request: Value,
    },
    /// Read-only; answered only while the user has allowed pipeline reads.
    Query {
        id: String,
        query: Query,
    },
    Admin {
        id: String,
        op: Admin,
    },
    /// Answers the prompt whose `id` is `re`.
    Answer {
        id: String,
        re: String,
        answer: Answer,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    /// One read-only SELECT on the history tables, run in the engine's sandbox.
    Sql { sql: String },
    /// The history tables' schema and notes, for the model that writes `Sql`.
    Schema,
    /// Saved payees with their caps and what is left of each weekly cap.
    Caps,
    /// Wallet and payee names with their addresses.
    Directory,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Admin {
    /// Adds a wallet from a Foundry keystore file's JSON (still encrypted).
    PayerAdd {
        name: String,
        keystore: Value,
    },
    /// Sets the policy password, or changes it (the old one is asked first).
    PasswordSet,
    /// Lets `Query` answer. Needs the policy password.
    PipelineAllow,
    PipelineDeny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    Yes,
    No,
    /// A password: the keystore password for `Approve`, the policy password otherwise.
    Secret {
        secret: String,
    },
    Cancel,
}

/// Engine → client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FromEngine {
    Ready {
        re: String,
        version: u32,
        network: String,
        chain_id: u64,
        payers: Vec<String>,
        password_set: bool,
        pipeline_reads: bool,
    },
    /// A question for the user about the request `re`. Answer with `ToEngine::Answer`.
    Prompt {
        id: String,
        re: String,
        prompt: Prompt,
    },
    /// The end of the request `re`. `code` is `ok` or a stable error code.
    Done {
        re: String,
        ok: bool,
        code: String,
        message: String,
        #[serde(default)]
        data: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Prompt {
    /// The approval card. `Secret` with the payer's keystore password approves and signs;
    /// `Cancel` declines. `wrong_tries` counts wrong keystore passwords so far.
    Approve { card: Card, wrong_tries: u32 },
    /// The policy password, for `reason` (an over-cap payment, a loosening change).
    Password {
        reason: String,
        details: Vec<String>,
        wrong_tries: u32,
    },
    /// The keystore password for a wallet being added; it proves which address it holds.
    KeystorePassword { wallet: String, wrong_tries: u32 },
    /// No policy password is set yet: choose one (`Secret`, at least 8 characters).
    NewPassword,
    /// A proposed config change: `Yes` applies it, `No` drops it.
    Confirm { lines: Vec<ConfigLine> },
}

/// Built by the engine from resolved data only; no pipeline or model text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub network: String,
    pub chain_id: u64,
    pub payer_name: String,
    pub payer_address: String,
    pub balance_eth: String,
    pub payments: Vec<CardPayment>,
    pub total_eth: String,
    /// Most the gas can cost, all payments together.
    pub max_fee_eth: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardPayment {
    pub payee_name: Option<String>,
    pub payee_address: String,
    /// In the saved payee list.
    pub saved: bool,
    pub amount_eth: String,
    pub tx_cap_eth: Option<String>,
    pub weekly_cap_eth: Option<String>,
    /// Paid to this payee in the last 7 days, this payment included.
    pub week_total_eth: String,
    /// Over a cap, allowed by the policy password.
    pub over_cap: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigLine {
    pub text: String,
    pub needs_password: bool,
}

/// One message as a line, newline included.
pub fn line<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut v = serde_json::to_vec(msg).expect("protocol messages always serialise");
    v.push(b'\n');
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_shapes() {
        let m: ToEngine = serde_json::from_value(json!({
            "type": "answer", "id": "c2", "re": "p1",
            "answer": {"kind": "secret", "secret": "pw"}
        }))
        .unwrap();
        assert_eq!(
            m,
            ToEngine::Answer {
                id: "c2".into(),
                re: "p1".into(),
                answer: Answer::Secret {
                    secret: "pw".into()
                }
            }
        );
        let q: ToEngine = serde_json::from_value(json!({
            "type": "query", "id": "c3", "query": {"what": "sql", "sql": "SELECT 1"}
        }))
        .unwrap();
        assert!(matches!(
            q,
            ToEngine::Query {
                query: Query::Sql { .. },
                ..
            }
        ));
        // Unknown fields are refused, like the engine's other inputs.
        assert!(
            serde_json::from_value::<ToEngine>(json!({
                "type": "hello", "id": "c1", "version": 1, "extra": true
            }))
            .is_err()
        );
        let line = String::from_utf8(line(&FromEngine::Done {
            re: "c1".into(),
            ok: true,
            code: "ok".into(),
            message: String::new(),
            data: Value::Null,
        }))
        .unwrap();
        assert!(line.ends_with('\n') && line.contains(r#""type":"done""#));
    }
}
