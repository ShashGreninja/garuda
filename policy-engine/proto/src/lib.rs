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
/// The shortest policy password the engine accepts (D104), shared so the client checks the same.
pub const MIN_POLICY_PASSWORD: usize = 4;

/// Most rows one `log` query answers. The answer is also trimmed to fit one line (`MAX_LINE`).
pub const MAX_LOG_ROWS: u32 = 1000;

/// How a `log` query answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// A JSON array of rows, for showing them (the default).
    #[default]
    Rows,
    /// For saving to a file: `{"format": "csv", "rows": n, "truncated": bool, "csv": "<text>"}`,
    /// a header row and one line per payment.
    Csv,
    /// For saving to a file: `{"format": "json", "rows": n, "truncated": bool, "data": [rows]}`.
    Json,
}

impl LogFormat {
    pub fn is_rows(&self) -> bool {
        *self == LogFormat::Rows
    }
}

/// Client → engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToEngine {
    Hello {
        id: String,
        version: u32,
    },
    /// A pipeline output (docs/PIPELINE-OUTPUT.md): any intent, an action or a read. Tags
    /// are the request's own `tags[]` (D91).
    Submit {
        id: String,
        request: Value,
        /// Files stored with a `pay`'s history rows once the card is approved (D79).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
    },
    /// Several pipeline outputs from one prompt (add a payee, then pay them), run in order
    /// under one lock. Each step asks the user exactly as its own `submit` would; the first
    /// that doesn't succeed stops the rest.
    Sequence {
        id: String,
        steps: Vec<Step>,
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

/// One step of a `Sequence`: what a `submit` carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub request: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

/// A file the user attached. The engine takes the type from the name's extension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub filename: String,
    /// The bytes, base64 on the wire.
    #[serde(with = "b64")]
    pub content: Vec<u8>,
}

mod b64 {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(d)?)
            .map_err(serde::de::Error::custom)
    }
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
    /// History rows matching every filter given, newest first (the filters in `log::LogArgs`:
    /// `since` 7d / 2026-06-01, `until` and `month` 2026-06, `status`, `limit` 0 = 20, at most
    /// `MAX_LOG_ROWS`). `format` picks the answer's shape (`LogFormat`).
    Log {
        #[serde(default)]
        since: Option<String>,
        #[serde(default)]
        until: Option<String>,
        #[serde(default)]
        month: Option<String>,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default)]
        payee: Option<String>,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        limit: u32,
        #[serde(default, skip_serializing_if = "LogFormat::is_rows")]
        format: LogFormat,
    },
    /// One payment by transaction hash, with its attachments' names (never their paths).
    Tx { hash: String },
    /// Every tag, with how many payments carry it.
    Tags,
    /// Payments whose outcome isn't known yet.
    Pending,
    /// Recurring payments (mandates) on this chain, with their state on chain: cycles paid,
    /// collectable now, and the next due date.
    Mandates,
    /// Names only, for the model that writes requests: wallets, payees with their linked
    /// tag, tags, the network, one label per mandate and how many payments are pending.
    Context,
    /// The latest requests with their `user`-trust metadata (the prompt, its group), newest
    /// first. `results: true` (their outcomes) is declared and answers `unsupported`.
    Recent {
        #[serde(default)]
        limit: u32,
        #[serde(default)]
        results: bool,
    },
    /// The latest answers the daemon sent for `submit`, `sequence` and `admin` messages, newest
    /// first: who asked, the code and the message, not `data` (D103). `limit` 0 = 20, at most 200.
    Responses {
        #[serde(default)]
        limit: u32,
    },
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
    /// Hides a tag from new payments; past payments keep it.
    TagRemove {
        name: String,
    },
    /// Settles what the chain can answer, then asks about each payment still pending:
    /// `Yes` marks it not paid (the policy password), `No` leaves it.
    ClearPending,
    /// Sets the saved batching mode for multi-payee payments: `A`, `B`, `B.1` or `B.2`, or
    /// `ask` to clear it (the mode is asked before each card). Needs the policy password (D47).
    BatchMode {
        mode: String,
    },
    /// Sets how a recurring schedule is paid by default: `7702`, `batch_payer`, or `ask` to
    /// clear it. Needs the policy password (D127).
    RecurringMethod {
        method: String,
    },
    /// Re-signs a pending transaction at its nonce with higher fees (keystore password on a
    /// card). `hash` is any hash the payment was sent under.
    SpeedUp {
        hash: String,
    },
    /// Replaces a pending transaction with a 0 ETH send to the payer at its nonce.
    Cancel {
        hash: String,
    },
    /// Turns the watchdog on or off: whether a stuck payment brings up a `Stuck` prompt.
    Watchdog {
        on: bool,
    },
    /// Stops a payee collecting mandate `id` of wallet `payer` until it is resumed (a card,
    /// the keystore password).
    MandatePause {
        payer: String,
        id: u64,
    },
    /// Lets the payee collect again. Cycles that fell due while paused are skipped unless
    /// `pay_missed`.
    MandateResume {
        payer: String,
        id: u64,
        #[serde(default)]
        pay_missed: bool,
    },
    /// Ends mandate `id` for good.
    MandateCancel {
        payer: String,
        id: u64,
    },
    /// Cancels every mandate of `payer` and removes the wallet's EIP-7702 delegation.
    MandateRevoke {
        payer: String,
    },
    /// Adds ETH (decimal strings, empty for none) to `payer`'s RecurringPayer deposit and/or
    /// its executor's gas money (a card, the keystore password).
    RecurringFund {
        payer: String,
        #[serde(default)]
        deposit: String,
        #[serde(default)]
        gas: String,
    },
    /// Takes `amount` ETH of the deposit back (all of it when absent); with `sweep_gas` the
    /// executor also returns its gas money.
    RecurringWithdraw {
        payer: String,
        #[serde(default)]
        amount: Option<String>,
        #[serde(default)]
        sweep_gas: bool,
    },
    /// Replaces `payer`'s executor key with a new one.
    RecurringRotate {
        payer: String,
    },
    /// Measures this chain's gas costs on an anvil fork and saves them for the executor's
    /// run limits. Takes minutes.
    Calibrate,
    /// Switches the daemon to the pinned network `network` (`sepolia`, `ephemery`, `hoodi`,
    /// `anvil`), once its provider's chain ID checks out. No password (D92).
    NetworkUse {
        network: String,
    },
    /// Adds an RPC provider to `network`. `url` is http(s) and may hold an API key; the
    /// engine never shows more than its scheme and host. Needs the policy password, and the
    /// provider's chain ID must be the network's.
    RpcAdd {
        network: String,
        name: String,
        url: String,
    },
    /// Picks the provider `network` (absent: the active one) goes through, once its chain
    /// ID checks out. No password.
    RpcUse {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
        name: String,
    },
    /// Removes a provider the user added; the presets can't be removed.
    RpcRemove {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
        name: String,
    },
}

/// A pinned network in `ready`: the provider it goes through and all of its providers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkRpcs {
    pub name: String,
    pub rpc: String,
    pub rpcs: Vec<String>,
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
    /// Approves a card with the keystore password and the user's tag changes, if any.
    Approve {
        secret: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<TagEdit>,
    },
    Cancel,
    /// One of a `Stuck` prompt's `choices`, or a `Mode` option's `code`. `remember` (a `Mode`
    /// answer only) saves it as the default, behind the policy password.
    Choice {
        choice: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remember: bool,
    },
    /// The keystore file the user picked for a `KeystoreFile` prompt, still encrypted.
    Keystore {
        keystore: serde_json::Value,
    },
}

/// Engine → client.
/// The user's tag for `payments[payment]` on the card: an existing tag, a new name (created
/// once the card is approved) or `uncategorized`. `link` makes it the payee's default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagEdit {
    pub payment: usize,
    pub tag: String,
    #[serde(default)]
    pub link: bool,
}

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
        /// Whether the daemon asks about stuck payments (D83); off needs the policy password.
        #[serde(default = "on")]
        watchdog: bool,
        /// The provider the active network goes through (D92).
        #[serde(default)]
        rpc: String,
        /// Every pinned network with its providers.
        #[serde(default)]
        networks: Vec<NetworkRpcs>,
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

// One prompt is in flight at a time, so the card's size costs nothing worth a Box.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Prompt {
    /// The approval card. `Secret` (or `Approve`, with tag changes) with the payer's keystore
    /// password approves and signs; `Cancel` declines. `wrong_tries` counts wrong keystore
    /// passwords so far.
    Approve { card: Card, wrong_tries: u32 },
    /// The policy password, for `reason` (an over-cap payment, a loosening change).
    Password {
        reason: String,
        details: Vec<String>,
        wrong_tries: u32,
        /// For a payment over its cap: the payment as its card will show it (resolved data
        /// only), the over-cap ones marked, so the user sees what they unlock (D117). The
        /// fee is the preflight estimate, before any batching. Absent for everything else.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<Box<Card>>,
    },
    /// The keystore password for a wallet being added; it proves which address it holds.
    KeystorePassword { wallet: String, wrong_tries: u32 },
    /// The `wallet` intent's `add` (D105): the user picks the Foundry keystore file for
    /// `wallet` in the client. Answer `Keystore` with the file's JSON, still encrypted.
    KeystoreFile { wallet: String },
    /// No policy password is set yet: choose one (`Secret`, at least `MIN_POLICY_PASSWORD` characters).
    NewPassword,
    /// A proposed config change (or, for `ClearPending`, one stuck payment): `Yes` applies it,
    /// `No` drops it.
    Confirm { lines: Vec<ConfigLine> },
    /// The watchdog: a sent payment isn't mined. Answer `Choice` with one of `choices`
    /// (`wait`, `speed_up`, `cancel`, `stop`); speed up and cancel then show a card.
    Stuck {
        lines: Vec<String>,
        choices: Vec<String>,
    },
    /// Before the card, how to send it (D123): the batching mode for several payees, or how
    /// a schedule is paid. Every option shows, the saved default marked; none is assumed.
    /// Answer `Choice` with an option's `code`, or `Cancel`.
    Mode {
        title: String,
        options: Vec<ModeOption>,
        /// The saved default's `code`; absent until the user saves one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        saved: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeOption {
    pub code: String,
    pub label: String,
    /// One worked example, so the choice is about outcomes.
    pub example: String,
    /// What this option would cost these payments (D133). Only on the batching-mode prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<ModeEstimate>,
}

/// The gas one batching mode would use for the payments in hand, worked out before the card
/// from the same estimates the card uses. Engine-written; nothing comes from a model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeEstimate {
    /// Transactions this mode sends, the one-time setup included.
    pub transactions: u32,
    /// Gas for all of them, setup included. Absent when the batch can't be estimated yet
    /// (no BatchPayer and no gas profile): it is estimated on the card after the setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas: Option<u64>,
    /// The most that gas can cost, in ETH: `gas` x the max fee, as on the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fee_eth: Option<String>,
    /// Gas of the one-time BatchPayer deploy a first batch needs, if this mode batches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_gas: Option<u64>,
    /// False when part of `gas` comes from the saved gas profile, not a live estimate.
    pub live: bool,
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
    /// Every active tag, for the user to pick from when changing a payment's tag (D91;
    /// before D91, the tags the payments got).
    pub tags: Vec<String>,
    /// Attached files: `name, size, sha256 prefix`, stored if the card is approved.
    pub files: Vec<String>,
    /// Lines the engine writes about how this is sent: the batching mode with its example,
    /// which payments share a transaction, a one-time setup. Never from the pipeline.
    #[serde(default)]
    pub notes: Vec<String>,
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
    /// The tag this payment gets unless the user changes it.
    #[serde(default)]
    pub tag: String,
    /// Where `tag` came from: `linked` (the payee's default), `suggested` (the pipeline's),
    /// or `none` (`uncategorized`).
    #[serde(default)]
    pub tag_source: String,
    /// The pipeline's suggestion when it differs from `tag`. A suggestion, never a fact.
    #[serde(default)]
    pub suggested_tag: Option<String>,
    /// `tag` doesn't exist yet: approving creates it.
    #[serde(default)]
    pub tag_is_new: bool,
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

fn on() -> bool {
    true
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
        let s: ToEngine = serde_json::from_value(json!({
            "type": "submit", "id": "c4", "request": {}
        }))
        .unwrap();
        assert!(matches!(s, ToEngine::Submit { .. }));
        // Tags travel inside the request now (D91), not beside it.
        assert!(
            serde_json::from_value::<ToEngine>(json!({
                "type": "submit", "id": "c4", "request": {}, "tags": ["rent"]
            }))
            .is_err()
        );
        let a: Answer = serde_json::from_value(json!({
            "kind": "approve", "secret": "pw", "tags": [{"payment": 0, "tag": "loan", "link": true}]
        }))
        .unwrap();
        assert!(matches!(a, Answer::Approve { ref tags, .. } if tags[0].link));
        let a: Attachment =
            serde_json::from_value(json!({"filename": "a.txt", "content": "aGk="})).unwrap();
        assert_eq!(a.content, b"hi");
        assert_eq!(serde_json::to_value(&a).unwrap()["content"], "aGk=");
        let l: Query = serde_json::from_value(json!({"what": "log", "since": "7d"})).unwrap();
        assert!(matches!(
            l,
            Query::Log {
                since: Some(_),
                limit: 0,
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
