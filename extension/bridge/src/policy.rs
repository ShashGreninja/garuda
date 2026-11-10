//! Which messages may travel where, and how big they may be (docs/extension/PROTOCOL.md).
//!
//! The bridge checks the envelope, the `type` allowlist per channel and direction, the `id`
//! and `re` formats, and sizes. It doesn't check every field: the extension does that with
//! strict schemas. Checking types here means a compromised pipeline can't even deliver an
//! engine message to the extension.

use serde_json::{Map, Value};

pub const VERSION: u64 = 1;

/// Extension → bridge frame limit: an 8 MiB attachment as base64 plus the envelope.
pub const MAX_FROM_EXTENSION: usize = 12 * 1024 * 1024;
/// Bridge → extension: 10 MiB allows large approval requests with many payments.
pub const MAX_TO_EXTENSION: usize = 10 * 1024 * 1024;
/// Per-line limits for what clients send.
pub const MAX_FROM_PIPELINE: usize = 256 * 1024;
/// Engine → bridge: 10 MiB allows large approval requests with many payments.
pub const MAX_FROM_ENGINE: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    Pipeline,
    Engine,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Channel::Pipeline => "pipeline",
            Channel::Engine => "engine",
        }
    }

    pub fn parse(s: &str) -> Option<Channel> {
        match s {
            "pipeline" => Some(Channel::Pipeline),
            "engine" => Some(Channel::Engine),
            _ => None,
        }
    }

    pub fn max_from_client(self) -> usize {
        match self {
            Channel::Pipeline => MAX_FROM_PIPELINE,
            Channel::Engine => MAX_FROM_ENGINE,
        }
    }

    pub const ALL: [Channel; 2] = [Channel::Pipeline, Channel::Engine];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// Extension → client
    ToClient,
    /// Client → extension
    FromClient,
}

pub fn allowed_types(ch: Channel, dir: Dir) -> &'static [&'static str] {
    match (ch, dir) {
        (Channel::Pipeline, Dir::ToClient) => &[
            "chat.send",
            "chat.attach",
            "chat.url",
            "chat.answer",
            "chat.cancel",
        ],
        (Channel::Pipeline, Dir::FromClient) => &[
            "chat.reply",
            "chat.question",
            "request.submitted",
            "chat.error",
            "pipeline.status",
        ],
        (Channel::Engine, Dir::ToClient) => &[
            "review",
            "choice.result",
            "password.result",
            "approval.result",
            "directory.get",
            "account.register",
        ],
        (Channel::Engine, Dir::FromClient) => &[
            "choice.request",
            "password.request",
            "approval.request",
            "tx.result",
            "request.error",
            "directory",
            "engine.status",
        ],
    }
}

/// `[A-Za-z0-9_-]{1,64}`
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Checks one message for a channel and direction. Returns the error code from PROTOCOL.md 4.
pub fn check_message(ch: Channel, dir: Dir, v: &Value) -> Result<(), &'static str> {
    let obj = v.as_object().ok_or("invalid_message")?;
    let ty = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or("invalid_message")?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or("invalid_message")?;
    if !valid_id(id) {
        return Err("invalid_message");
    }
    if let Some(re) = obj.get("re") {
        match re.as_str() {
            Some(s) if valid_id(s) => {}
            _ => return Err("invalid_message"),
        }
    }
    if !allowed_types(ch, dir).contains(&ty) {
        return Err("type_not_allowed");
    }
    Ok(())
}

/// What an extension frame asked for.
#[derive(Debug, PartialEq)]
pub enum FromExtension {
    StatusGet { id: String },
    Forward { ch: Channel, msg: Value },
}

/// Parses and checks an extension → bridge frame.
pub fn parse_from_extension(
    body: &[u8],
) -> Result<FromExtension, (&'static str, Option<Channel>, Option<String>)> {
    let v: Value = serde_json::from_slice(body).map_err(|_| ("invalid_json", None, None))?;
    let obj = v.as_object().ok_or(("invalid_envelope", None, None))?;
    if obj.len() != 3 || obj.get("v").and_then(Value::as_u64) != Some(VERSION) {
        return Err(("invalid_envelope", None, None));
    }
    let ch = obj
        .get("ch")
        .and_then(Value::as_str)
        .ok_or(("invalid_envelope", None, None))?;
    let msg = obj.get("msg").ok_or(("invalid_envelope", None, None))?;
    let re = msg
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))
        .map(String::from);
    if ch == "bridge" {
        let ty = msg.get("type").and_then(Value::as_str);
        return match (ty, &re) {
            (Some("bridge.status.get"), Some(id)) => {
                Ok(FromExtension::StatusGet { id: id.clone() })
            }
            _ => Err(("type_not_allowed", None, re)),
        };
    }
    let channel = Channel::parse(ch).ok_or(("invalid_envelope", None, re.clone()))?;
    check_message(channel, Dir::ToClient, msg).map_err(|c| (c, Some(channel), re.clone()))?;
    Ok(FromExtension::Forward {
        ch: channel,
        msg: msg.clone(),
    })
}

/// Wraps a client message in the envelope for the extension.
pub fn envelope(ch: &str, msg: Value) -> Value {
    let mut m = Map::new();
    m.insert("v".into(), Value::from(VERSION));
    m.insert("ch".into(), Value::from(ch));
    m.insert("msg".into(), msg);
    Value::Object(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids() {
        assert!(valid_id("m-01_A"));
        assert!(!valid_id(""));
        assert!(!valid_id("a b"));
        assert!(!valid_id(&"a".repeat(65)));
    }

    #[test]
    fn pipeline_cannot_send_engine_messages() {
        let m = json!({"type": "approval.request", "id": "x"});
        assert_eq!(
            check_message(Channel::Pipeline, Dir::FromClient, &m),
            Err("type_not_allowed")
        );
        assert_eq!(check_message(Channel::Engine, Dir::FromClient, &m), Ok(()));
    }

    #[test]
    fn direction_matters() {
        let m = json!({"type": "chat.send", "id": "x"});
        assert_eq!(
            check_message(Channel::Pipeline, Dir::FromClient, &m),
            Err("type_not_allowed")
        );
        assert_eq!(check_message(Channel::Pipeline, Dir::ToClient, &m), Ok(()));
    }

    #[test]
    fn bad_shapes() {
        assert_eq!(
            check_message(Channel::Engine, Dir::FromClient, &json!([1])),
            Err("invalid_message")
        );
        assert_eq!(
            check_message(
                Channel::Engine,
                Dir::FromClient,
                &json!({"type": "directory", "id": "x", "re": "bad id"})
            ),
            Err("invalid_message")
        );
    }

    #[test]
    fn envelope_parsing() {
        let ok = br#"{"v":1,"ch":"engine","msg":{"type":"review","id":"m1","request":"r1"}}"#;
        assert!(matches!(
            parse_from_extension(ok),
            Ok(FromExtension::Forward {
                ch: Channel::Engine,
                ..
            })
        ));
        let status = br#"{"v":1,"ch":"bridge","msg":{"type":"bridge.status.get","id":"s1"}}"#;
        assert_eq!(
            parse_from_extension(status),
            Ok(FromExtension::StatusGet { id: "s1".into() })
        );
        let wrong_dir = br#"{"v":1,"ch":"engine","msg":{"type":"approval.request","id":"m1"}}"#;
        assert_eq!(
            parse_from_extension(wrong_dir).unwrap_err().0,
            "type_not_allowed"
        );
        let v2 = br#"{"v":2,"ch":"engine","msg":{"type":"review","id":"m1"}}"#;
        assert_eq!(parse_from_extension(v2).unwrap_err().0, "invalid_envelope");
        let extra = br#"{"v":1,"ch":"engine","msg":{"type":"review","id":"m1"},"x":1}"#;
        assert_eq!(
            parse_from_extension(extra).unwrap_err().0,
            "invalid_envelope"
        );
        assert_eq!(parse_from_extension(b"nope").unwrap_err().0, "invalid_json");
    }
}
