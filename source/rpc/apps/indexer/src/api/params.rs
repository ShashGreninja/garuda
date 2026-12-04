//! Parameter parsing: positional args plus a trailing options object; ranges; cursors.

use alloy_primitives::U256;
use serde_json::{Map, Value};

use crate::db::Conn;
use crate::state::Heads;
use crate::util::{now, parse_addr, parse_h256, parse_u256, Addr, H256};

#[derive(Debug)]
pub enum ApiErr {
    Params(String),
    Range(String),
    NotReady,
    Unknown(String),
    Internal(String),
}

impl ApiErr {
    pub fn code(&self) -> i64 {
        match self {
            ApiErr::Params(_) => -32602,
            ApiErr::Range(_) => -32001,
            ApiErr::NotReady => -32002,
            ApiErr::Unknown(_) => -32601,
            ApiErr::Internal(_) => -32000,
        }
    }
    pub fn message(&self) -> String {
        match self {
            ApiErr::Params(m) | ApiErr::Range(m) | ApiErr::Internal(m) => m.clone(),
            ApiErr::NotReady => "indexer not ready: no chain indexed yet".into(),
            ApiErr::Unknown(m) => format!("method not found: {m}"),
        }
    }
}

impl From<postgres::Error> for ApiErr {
    fn from(e: postgres::Error) -> Self {
        // `Display` of a server error is only "db error"; the detail is in `as_db_error`.
        match e.as_db_error() {
            Some(d) => ApiErr::Internal(format!("db: {}", d.message())),
            None => ApiErr::Internal(format!("db: {e}")),
        }
    }
}

impl From<anyhow::Error> for ApiErr {
    fn from(e: anyhow::Error) -> Self {
        ApiErr::Internal(format!("{e:#}"))
    }
}

pub fn bad(msg: impl Into<String>) -> ApiErr {
    ApiErr::Params(msg.into())
}

pub struct P {
    args: Vec<Value>,
    opts: Map<String, Value>,
}

impl P {
    pub fn new(params: Value) -> Result<Self, ApiErr> {
        let mut args = match params {
            Value::Array(a) => a,
            Value::Null => vec![],
            Value::Object(o) => return Ok(P { args: vec![], opts: o }),
            _ => return Err(bad("params must be an array")),
        };
        let opts = match args.last() {
            Some(Value::Object(_)) => match args.pop() {
                Some(Value::Object(o)) => o,
                _ => Map::new(),
            },
            _ => Map::new(),
        };
        Ok(P { args, opts })
    }

    fn arg(&self, i: usize, name: &str) -> Result<&Value, ApiErr> {
        self.args.get(i).filter(|v| !v.is_null()).ok_or_else(|| bad(format!("missing param #{i} ({name})")))
    }

    fn str_of<'a>(v: &'a Value, name: &str) -> Result<&'a str, ApiErr> {
        v.as_str().ok_or_else(|| bad(format!("{name} must be a string")))
    }

    pub fn addr(&self, i: usize, name: &str) -> Result<Addr, ApiErr> {
        parse_addr(Self::str_of(self.arg(i, name)?, name)?).map_err(|e| bad(format!("{name}: {e}")))
    }

    pub fn hash(&self, i: usize, name: &str) -> Result<H256, ApiErr> {
        parse_h256(Self::str_of(self.arg(i, name)?, name)?).map_err(|e| bad(format!("{name}: {e}")))
    }

    pub fn u256(&self, i: usize, name: &str) -> Result<U256, ApiErr> {
        to_u256(self.arg(i, name)?, name)
    }

    pub fn int(&self, i: usize, name: &str) -> Result<i64, ApiErr> {
        to_int(self.arg(i, name)?, name)
    }

    pub fn has(&self, k: &str) -> bool {
        self.opts.get(k).is_some_and(|v| !v.is_null())
    }

    pub fn o_str(&self, k: &str) -> Result<Option<&str>, ApiErr> {
        match self.opts.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => Self::str_of(v, k).map(Some),
        }
    }

    pub fn o_int(&self, k: &str) -> Result<Option<i64>, ApiErr> {
        match self.opts.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => to_int(v, k).map(Some),
        }
    }

    pub fn o_bool(&self, k: &str) -> Result<Option<bool>, ApiErr> {
        match self.opts.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(bad(format!("{k} must be a boolean"))),
        }
    }

    pub fn o_addr(&self, k: &str) -> Result<Option<Addr>, ApiErr> {
        self.o_str(k)?.map(|s| parse_addr(s).map_err(|e| bad(format!("{k}: {e}")))).transpose()
    }

    pub fn o_u256(&self, k: &str) -> Result<Option<U256>, ApiErr> {
        match self.opts.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => to_u256(v, k).map(Some),
        }
    }

    pub fn o_list(&self, k: &str) -> Result<Option<Vec<Value>>, ApiErr> {
        match self.opts.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(a)) => Ok(Some(a.clone())),
            Some(_) => Err(bad(format!("{k} must be an array"))),
        }
    }

    /// One of the allowed string values, or the default.
    pub fn o_enum(&self, k: &str, allowed: &[&str], default: &'static str) -> Result<String, ApiErr> {
        match self.o_str(k)? {
            None => Ok(default.to_string()),
            Some(s) if allowed.contains(&s) => Ok(s.to_string()),
            Some(s) => Err(bad(format!("{k} must be one of {allowed:?}, got {s:?}"))),
        }
    }
}

fn to_u256(v: &Value, name: &str) -> Result<U256, ApiErr> {
    match v {
        Value::String(s) => parse_u256(s).map_err(|e| bad(format!("{name}: {e}"))),
        Value::Number(n) => n.as_u64().map(U256::from).ok_or_else(|| bad(format!("{name}: use a string for large values"))),
        _ => Err(bad(format!("{name} must be a string or integer"))),
    }
}

fn to_int(v: &Value, name: &str) -> Result<i64, ApiErr> {
    match v {
        Value::Number(n) => n.as_i64().ok_or_else(|| bad(format!("{name} must be an integer"))),
        Value::String(s) => match s.strip_prefix("0x") {
            Some(h) => i64::from_str_radix(h, 16),
            None => s.parse(),
        }
        .map_err(|_| bad(format!("{name} must be an integer"))),
        _ => Err(bad(format!("{name} must be an integer"))),
    }
}

// ---------- ranges ----------

#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub lo: i64,
    pub hi: i64,
}

impl Range {
    pub fn is_empty(&self) -> bool {
        self.lo > self.hi
    }
}

pub fn last_block(c: &mut Conn) -> Result<i64, postgres::Error> {
    Ok(c.query_one("SELECT MAX(number) FROM blocks", &[])?.get::<_, Option<i64>>(0).unwrap_or(-1))
}

pub fn block_at_or_after(c: &mut Conn, ts: i64) -> Result<Option<i64>, postgres::Error> {
    Ok(c.query_opt("SELECT number FROM blocks WHERE ts >= $1 ORDER BY ts, number LIMIT 1", &[&ts])?.map(|r| r.get(0)))
}

pub fn block_at_or_before(c: &mut Conn, ts: i64) -> Result<Option<i64>, postgres::Error> {
    Ok(c.query_opt("SELECT number FROM blocks WHERE ts <= $1 ORDER BY ts DESC, number DESC LIMIT 1", &[&ts])?.map(|r| r.get(0)))
}

/// Resolve the shared range options. `default_window` applies when no bound is given.
pub fn range(c: &mut Conn, p: &P, heads: Heads, default_window: Option<i64>) -> Result<Range, ApiErr> {
    let last = last_block(c)?;
    let finality = p.o_enum("finality", &["latest", "safe", "finalized"], "latest")?;
    let ceiling = match finality.as_str() {
        "safe" => last.min(heads.safe as i64),
        "finalized" => last.min(heads.finalized as i64),
        _ => last,
    };
    let has_block = p.has("from_block") || p.has("to_block");
    let has_time = p.has("from_time") || p.has("to_time") || p.has("window_secs");
    if has_block && has_time {
        return Err(bad("use either block bounds or time bounds, not both"));
    }
    let mut lo = 0;
    let mut hi = ceiling;
    if let Some(b) = p.o_int("from_block")? {
        lo = b;
    }
    if let Some(b) = p.o_int("to_block")? {
        if b > last {
            return Err(ApiErr::Range(format!("to_block {b} is beyond the indexed head {last}")));
        }
        hi = hi.min(b);
    }
    let window = p.o_int("window_secs")?.or(if has_block || has_time { None } else { default_window });
    let from_time = match (p.o_int("from_time")?, window) {
        (Some(t), _) => Some(t),
        (None, Some(w)) => Some(now() - w),
        _ => None,
    };
    if let Some(t) = from_time {
        lo = block_at_or_after(c, t)?.unwrap_or(i64::MAX);
    }
    if let Some(t) = p.o_int("to_time")? {
        hi = hi.min(block_at_or_before(c, t)?.unwrap_or(-1));
    }
    Ok(Range { lo, hi })
}

// ---------- pagination ----------

pub struct Page {
    pub limit: i64,
    pub cursor: Option<(i64, i64)>,
    pub desc: bool,
}

pub fn page(p: &P) -> Result<Page, ApiErr> {
    let limit = p.o_int("limit")?.unwrap_or(100);
    if !(1..=1000).contains(&limit) {
        return Err(bad("limit must be between 1 and 1000"));
    }
    let cursor = match p.o_str("cursor")? {
        None => None,
        Some(s) => {
            let (a, b) = s.split_once(':').ok_or_else(|| bad("bad cursor"))?;
            Some((a.parse().map_err(|_| bad("bad cursor"))?, b.parse().map_err(|_| bad("bad cursor"))?))
        }
    };
    let desc = p.o_enum("order", &["desc", "asc"], "desc")? == "desc";
    Ok(Page { limit, cursor, desc })
}

impl Page {
    /// SQL fragment comparing (`a`, `b`) with the cursor, and the ORDER BY direction.
    pub fn keyset(&self, a: &str, b: &str) -> (String, &'static str) {
        let dir = if self.desc { "DESC" } else { "ASC" };
        let cond = match self.cursor {
            Some((x, y)) => format!(" AND ({a}, {b}) {} ({x}, {y})", if self.desc { "<" } else { ">" }),
            None => String::new(),
        };
        (cond, dir)
    }

    pub fn offset(&self) -> i64 {
        self.cursor.map(|(_, o)| o).unwrap_or(0)
    }
}

pub fn cursor_str(a: i64, b: i64) -> String {
    format!("{a}:{b}")
}
