//! Validation of messages received from the CaMeL pipeline child.
//!
//! These checks are independent of the browser: no pipeline message can answer an engine
//! prompt, and engine reads relayed to the child are limited to the grounding queries.

use serde_json::Value;

pub(crate) fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}

pub(crate) fn allowed_query(query: &Value, active_chain: Option<u64>) -> bool {
    let Some(obj) = query.as_object() else {
        return false;
    };
    match obj.get("what").and_then(Value::as_str) {
        Some("context" | "schema") => obj.len() == 1,
        Some("sql") => {
            obj.len() == 2
                && obj.get("sql").and_then(Value::as_str).is_some_and(|sql| {
                    active_chain
                        .is_some_and(|chain| engine_proto::sql::is_payment_history(sql, chain))
                })
        }
        Some("recent") => {
            obj.keys()
                .all(|k| matches!(k.as_str(), "what" | "limit" | "results"))
                && obj.get("results").is_none_or(|v| v == &Value::Bool(false))
                && obj
                    .get("limit")
                    .is_none_or(|v| v.as_u64().is_some_and(|n| n <= 100))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_grounding_reads_are_forwarded() {
        let allowed_query = |query: &Value| super::allowed_query(query, Some(31337));
        assert!(allowed_query(&json!({"what": "context"})));
        assert!(allowed_query(&json!({"what": "schema"})));
        assert!(allowed_query(
            &json!({"what": "recent", "limit": 5, "results": false})
        ));
        assert!(!allowed_query(&json!({"what": "recent", "results": true})));
        assert!(!allowed_query(&json!({"what": "sql", "sql": "SELECT 1"})));
        let template =
            include_str!("../../../pipeline/engine/payment_history.sql").replace("\r\n", "\n");
        let sql = template
            .trim_end()
            .replace("@chain@", "31337")
            .replace("@offset@", "1");
        let payment = json!({"what": "sql", "sql": sql});
        assert!(allowed_query(&payment));
        assert!(!super::allowed_query(&payment, Some(11155111)));
        assert!(!allowed_query(&json!({"what": "context", "extra": 1})));
    }

    #[test]
    fn pipeline_ids_are_bounded_and_unambiguous() {
        assert!(valid_id("p1"));
        assert!(!valid_id(""));
        assert!(!valid_id("p/1"));
        assert!(!valid_id(&"a".repeat(65)));
    }
}
