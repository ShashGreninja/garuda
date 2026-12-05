//! The `engine.sock` protocol between a client (the wallet, the pipeline) and the policy
//! engine daemon: one JSON object per line, each way. See docs/ENGINE-SOCKET.md.
//!
//! Every message has an `id`. A reply names the message it answers in `re`. The engine
//! handles one request at a time; while it waits on a prompt, other requests are refused
//! with `busy`.

pub mod sql;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 2 since D135: no `admin` message; every change is a `submit` intent.
pub const VERSION: u32 = 2;
/// Longest line either side accepts, newline excluded.
pub const MAX_LINE: usize = 1 << 20;
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_SOCKET: &str = "/run/policy-engine/engine.sock";
/// macOS clears /var/run at boot and launchd makes no runtime folder, so the socket lives in a
/// folder Garuda creates once (policy-engine D195).
#[cfg(target_os = "macos")]
pub const DEFAULT_SOCKET: &str = "/usr/local/var/policy-engine/engine.sock";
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

/// `http(s)://127.0.0.1`, `localhost` or `[::1]`, any port: this machine. The one check both
/// the engine (the indexer URL) and the wallet (a local model's URL) use before plain HTTP:
/// the host is the whole authority, so a URL with userinfo (`http://127.0.0.1:9301@evil.example/`,
/// whose real host is `evil.example`), a longer host (`127.0.0.1.evil.example`) or a port that
/// isn't digits is not loopback.
pub fn loopback(url: &str) -> bool {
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

/// Client → engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToEngine {
    Hello {
        id: String,
        version: u32,
    },
    /// A pipeline output (reference/PIPELINE-OUTPUT.md): any intent, an action or a read. Tags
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
    /// There is no `admin` message (D135): every change is a `submit` intent.
    Query {
        id: String,
        query: Query,
    },
    /// Answers the prompt whose `id` is `re`.
    Answer {
        id: String,
        re: String,
        answer: Answer,
    },
    /// The client's prompt guard refused a prompt, or the model called it an attempt on the
    /// rules (D141). Not a change the user asks for, so not an intent: the pipeline can never
    /// send one. No password: a strike only adds warnings. Three in ten minutes flag the
    /// session for 24 hours (`Ready::flagged`); `settings` `unflag` clears it early. `why` is
    /// cut to 200 characters. Answered with `done`, `data: {"flagged": <newly flagged>}`.
    Strike {
        id: String,
        why: String,
    },
    /// Asks the user for the policy password on behalf of a wallet action the engine doesn't
    /// run itself (a zkAPI deposit, withdrawal or return). The engine sends its usual
    /// `password` prompt with `reason` (prefixed `zkAPI: `) and `details` (the client's own
    /// lines, built from resolved data), counts wrong tries as any policy password (D90), and
    /// answers `done` with `data: {"authorized": true}`, or `declined`, `wrong_password`,
    /// `locked`, `no_password`. Changes nothing else. `reason` is cut to 120 characters,
    /// `details` to 16 lines of 200.
    Authorize {
        id: String,
        reason: String,
        #[serde(default)]
        details: Vec<String>,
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
    /// `direction`: `in` (money received, chain rows only), `out` (payments) or `all`
    /// (absent).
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
        #[serde(default)]
        direction: Option<String>,
    },
    /// One payment by transaction hash, with its attachments' names (never their paths).
    Tx { hash: String },
    /// Every tag, with how many payments carry it.
    Tags,
    /// The Cedar policy and schema the engine enforces, as compiled in, and their SHA-256
    /// (D204): `{"sha256", "policy", "schema"}`. Nothing in it is the user's.
    Policy,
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
    /// The latest answers the daemon sent for `submit` and `sequence` messages (and, in rows
    /// from before D135, `admin`), newest first: who asked, the code and the message, not
    /// `data` (D103). `limit` 0 = 20, at most 200.
    Responses {
        #[serde(default)]
        limit: u32,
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
        /// The speed the user picked on a card that offers one (`Card::speed`), one of
        /// `SPEEDS`. Absent: the card's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed: Option<String>,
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

// One message is built, written and dropped at a time, so the prompt variant's size (it holds a
// card) costs nothing; boxing it would change every match on a prompt (D201).
#[allow(clippy::large_enum_variant)]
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
        /// Whether chain traffic (RPC, indexer) goes through Tor (D185); off needs the policy
        /// password.
        #[serde(default = "on")]
        tor: bool,
        /// The provider the active network goes through (D92).
        #[serde(default)]
        rpc: String,
        /// Every pinned network with its providers.
        #[serde(default)]
        networks: Vec<NetworkRpcs>,
        /// Mandates of retired payees on this network the user still has to cancel (D140):
        /// the client offers each one's cancel card.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        cancel_due: Vec<DueCancel>,
        /// Three strikes in ten minutes flagged the session within the last 24 hours (D141).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        flagged: bool,
    },
    /// A question for the user about the request `re`. Answer with `ToEngine::Answer`.
    Prompt {
        id: String,
        re: String,
        prompt: Prompt,
        /// Set when the request came from an external agent, not typed in the client (D201):
        /// who asked, e.g. "your agent claude-code (key 1a2b3c4d)". The client shows it on the
        /// prompt; it is written by the engine from the request's meta, never by the pipeline.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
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
    /// A proposed change (a `directory` request, `preferences`, ...; or, for `tx_control`
    /// `clear_pending`, one stuck payment): `Yes` applies it, `No` drops it.
    Confirm { lines: Vec<ConfigLine> },
    /// The watchdog: a sent payment isn't mined. Answer `Choice` with one of `choices`
    /// (`wait`, `speed_up`, `cancel`, `stop`); speed up and cancel then show a card.
    Stuck {
        lines: Vec<String>,
        choices: Vec<String>,
    },
    /// Before the card, how to send it (D123): the batching mode for several payees, or how
    /// a schedule is paid. Every option shows, the saved default marked; none is assumed.
    /// Also a pick, `remember` ignored (D135): which mandates a reference means, or which
    /// stuck payment to speed up or cancel. Answer `Choice` with an option's `code`, or `Cancel`.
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
    /// The ETH payments only; tokens are in `tokens`.
    pub total_eth: String,
    /// Per token paid on this card (D187): its total and the wallet's balance of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<CardToken>,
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
    /// What the card's transactions did when simulated on the network's node just before it
    /// (D223): engine-written lines from the node's answer, never from the pipeline. Empty
    /// when nothing was simulated (a card that signs no payment, or a mismatch, which stops first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub simulation: Vec<String>,
    /// `ledger` when a Ledger signs this card (D227): the client asks for no keystore password
    /// (an empty `secret` approves) and says to confirm on the device. Absent for a keystore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<String>,
    /// A recurring setup paid by the engine's executor: how hard it pushes a run that isn't
    /// mined (one of `SPEEDS`, D139). The user picks it on the card; never the pipeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
}

/// One token on a card (D187), as exact decimals in the token's units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardToken {
    pub asset: String,
    pub total: String,
    pub balance: String,
}

fn eth_symbol() -> String {
    "ETH".into()
}

/// A mandate to cancel, from `Ready::cancel_due` (D140).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DueCancel {
    /// The wallet's name, as the `mandate` intent's `payer` takes it.
    pub payer: String,
    pub id: u64,
    pub payee: String,
}

/// The speeds a card can offer, slowest first (D139).
pub const SPEEDS: [&str; 3] = ["economy", "normal", "express"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardPayment {
    pub payee_name: Option<String>,
    pub payee_address: String,
    /// In the saved payee list.
    pub saved: bool,
    /// What the payment moves (D187): `ETH` or a token's symbol. `amount_eth`, the caps and
    /// `week_total_eth` are in this asset, despite their names; gas is always ETH.
    #[serde(default = "eth_symbol")]
    pub asset: String,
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

/// The client messages that may carry a `trace` (reference/ENGINE-SOCKET.md, "Tracing"). Never
/// `answer`, which can hold a password, so an answer is always parsed straight from its bytes.
const TRACED: &[&str] = &["submit", "sequence", "query"];

/// A W3C `traceparent` of version `00`: `00-<32 hex>-<16 hex>-<2 hex>`, lower case.
pub fn traceparent_ok(t: &str) -> bool {
    let p: Vec<&str> = t.split('-').collect();
    let hex = |s: &str, n: usize| {
        s.len() == n
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    p.len() == 4
        && p[0] == "00"
        && hex(p[1], 32)
        && hex(p[2], 16)
        && hex(p[3], 2)
        && p[1].bytes().any(|b| b != b'0')
        && p[2].bytes().any(|b| b != b'0')
}

/// `msg` as a line, with `trace` as its top-level `trace` field when it is a valid
/// `traceparent` and `msg` is a `submit`, `sequence` or `query`; otherwise exactly [`line`].
/// Only sent while telemetry is on, so a client without it writes what it always wrote.
pub fn line_traced(msg: &ToEngine, trace: Option<&str>) -> Vec<u8> {
    let Some(tp) = trace.filter(|t| traceparent_ok(t)) else {
        return line(msg);
    };
    let mut v = serde_json::to_value(msg).expect("protocol messages always serialise");
    if !v["type"].as_str().is_some_and(|t| TRACED.contains(&t)) {
        return line(msg);
    }
    v["trace"] = Value::String(tp.into());
    line(&v)
}

/// A client's line: the message, and its `trace` if it carried a valid one. A line with no
/// `"trace":` key is parsed straight from its bytes, exactly as [`ToEngine`] always was; one
/// with it goes through a `Value` so the key can come off first. `trace` on any message but
/// `submit`, `sequence` or `query` is an unknown field, as before; an invalid value is
/// ignored, never a reason to refuse the request.
pub fn parse_client(bytes: &[u8]) -> Result<(ToEngine, Option<String>), serde_json::Error> {
    let has_key = |k: &[u8]| bytes.windows(k.len()).any(|w| w == k);
    if !has_key(b"\"trace\":") && !has_key(b"\"trace\" :") {
        return serde_json::from_slice(bytes).map(|m| (m, None));
    }
    let mut v: Value = serde_json::from_slice(bytes)?;
    let trace = v.as_object_mut().and_then(|o| o.remove("trace"));
    if trace.is_some() && !v["type"].as_str().is_some_and(|t| TRACED.contains(&t)) {
        return Err(<serde_json::Error as serde::de::Error>::custom(
            "unknown field `trace`",
        ));
    }
    let m: ToEngine = serde_json::from_value(v)?;
    let trace = trace
        .and_then(|t| t.as_str().map(str::to_string))
        .filter(|t| traceparent_ok(t));
    Ok((m, trace))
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
        // `admin` is gone (D135): it is an unknown message now.
        assert!(
            serde_json::from_value::<ToEngine>(json!({
                "type": "admin", "id": "c5", "op": {"op": "pipeline_allow"}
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

    const TP: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    #[test]
    fn a_traced_submit_carries_its_traceparent_and_parses_back() {
        let m = ToEngine::Submit {
            id: "w1".into(),
            request: json!({"intent": "status"}),
            attachments: vec![],
        };
        let l = line_traced(&m, Some(TP));
        let v: Value = serde_json::from_slice(&l).unwrap();
        assert_eq!(v["trace"], TP);
        let (back, trace) = parse_client(&l[..l.len() - 1]).unwrap();
        assert_eq!((back, trace.as_deref()), (m, Some(TP)));
    }

    #[test]
    fn without_a_valid_trace_or_on_an_answer_the_line_is_unchanged() {
        let q = ToEngine::Query {
            id: "w2".into(),
            query: Query::Context,
        };
        assert_eq!(line_traced(&q, None), line(&q));
        assert_eq!(line_traced(&q, Some("00-bad")), line(&q));
        let a = ToEngine::Answer {
            id: "w3".into(),
            re: "p1".into(),
            answer: Answer::Secret {
                secret: "pw".into(),
            },
        };
        assert_eq!(line_traced(&a, Some(TP)), line(&a));
        assert_eq!(
            parse_client(br#"{"type":"query","id":"w2","query":{"what":"context"}}"#).unwrap(),
            (q, None)
        );
    }

    #[test]
    fn trace_on_another_message_is_refused_and_a_bad_value_is_ignored() {
        let answer = format!(
            r#"{{"type":"answer","id":"c2","re":"p1","answer":{{"kind":"secret","secret":"pw"}},"trace":"{TP}"}}"#
        );
        assert!(parse_client(answer.as_bytes()).is_err());
        let (m, trace) = parse_client(
            br#"{"type":"submit","id":"c4","request":{},"trace":"not-a-traceparent"}"#,
        )
        .unwrap();
        assert!(matches!(m, ToEngine::Submit { .. }) && trace.is_none());
        // A password that merely contains the word is a string value, never the key.
        let (m, trace) = parse_client(
            br#"{"type":"answer","id":"c2","re":"p1","answer":{"kind":"secret","secret":"\"trace\":x"}}"#,
        )
        .unwrap();
        assert!(matches!(m, ToEngine::Answer { .. }) && trace.is_none());
        for bad in [
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        ] {
            assert!(!traceparent_ok(bad), "{bad}");
        }
    }
}
