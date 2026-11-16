//! The user's model settings: `models.json` in the wallet's config dir (`0600`, dir `0700`),
//! the PIPELINE-STDIO section 5 `pllm`, `qllm`, `local` and `remote` objects plus `remote_ok`,
//! the roles the user allowed to go to a remote model (ENGINE-SOCKET section 4). Checked with
//! the same rules as the pipeline's `Settings.from_config`. Keys are never shown or logged.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

pub const ROLES: [&str; 2] = ["pllm", "qllm"];
pub const ON_FAIL: [&str; 3] = ["auto", "ask", "off"];
pub const OPENROUTER: &str = "https://openrouter.ai/api/v1";
pub const LOCAL_MODEL: &str = "qwen2.5:7b-instruct";
pub const REMOTE_MODEL: &str = "meta-llama/llama-3.3-70b-instruct";
const OLLAMA: &str = "http://127.0.0.1:11434";

pub const USAGE: &str = "model commands:
  model                                  show the settings
  model pllm|qllm local:<model> | remote[:<endpoint>]:<model>
  model pllm|qllm fallback none | local:<model> | remote[:<endpoint>]:<model>
  model pllm|qllm on_fail auto|ask|off
  model remote <name> url <https-url>    model remote <name> key   (typed hidden)
  model local host http://127.0.0.1:<port>
  model ping [pllm|qllm] [fallback]      setup models   (the wizard again)";

/// One model: local (Ollama at `local.host`) when `endpoint` is None, else that remote one.
#[derive(Clone, Debug, PartialEq)]
pub struct Ref {
    pub model: String,
    pub endpoint: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Role {
    pub primary: Ref,
    pub fallback: Option<Ref>,
    pub on_fail: String,
}

/// An OpenAI-compatible endpoint. Its Debug shows the key only as set or unset.
#[derive(Clone, PartialEq)]
pub struct Endpoint {
    pub base_url: String,
    pub key: Zeroizing<String>,
    pub timeout: f64,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("base_url", &self.base_url)
            .field("key", &key_state(&self.key))
            .field("timeout", &self.timeout)
            .finish()
    }
}

fn key_state(k: &str) -> &'static str {
    if k.is_empty() { "unset" } else { "set" }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub pllm: Role,
    pub qllm: Role,
    pub local_host: String,
    pub local_timeout: f64,
    pub remote: BTreeMap<String, Endpoint>,
    pub remote_ok: Vec<String>,
}

impl Default for Settings {
    /// Both roles local, no fallback.
    fn default() -> Settings {
        let role = || Role {
            primary: Ref {
                model: LOCAL_MODEL.into(),
                endpoint: None,
            },
            fallback: None,
            on_fail: "off".into(),
        };
        Settings {
            pllm: role(),
            qllm: role(),
            local_host: OLLAMA.into(),
            local_timeout: 60.0,
            remote: BTreeMap::new(),
            remote_ok: Vec::new(),
        }
    }
}

fn env(k: &str) -> Option<String> {
    std::env::var(k)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The model offered by default for a role on a backend: the environment's, else ours.
pub fn default_model(role: &str, remote: bool) -> String {
    if remote {
        return env("OPENROUTER_MODEL").unwrap_or_else(|| REMOTE_MODEL.into());
    }
    let p = env("PLLM_MODEL").unwrap_or_else(|| LOCAL_MODEL.into());
    if role == "qllm" {
        env("QLLM_MODEL").unwrap_or(p)
    } else {
        p
    }
}

/// `pllm` → `P-LLM`.
pub fn label(role: &str) -> &'static str {
    if role == "qllm" { "Q-LLM" } else { "P-LLM" }
}

impl Settings {
    /// The wizard's starting point when there is no file: `PLLM_MODEL`, `QLLM_MODEL`,
    /// `OLLAMA_HOST` (only on this machine) and `OPENROUTER_API_KEY` as defaults. Both roles
    /// stay local.
    pub fn from_env() -> Settings {
        let mut s = Settings::default();
        s.pllm.primary.model = default_model("pllm", false);
        s.qllm.primary.model = default_model("qllm", false);
        if let Some(h) = env("OLLAMA_HOST") {
            let h = if h.contains("://") {
                h
            } else {
                format!("http://{h}")
            };
            if let Ok(h) = url(&h, "", true) {
                s.local_host = h;
            }
        }
        if let Some(k) = env("OPENROUTER_API_KEY") {
            s.remote.insert(
                "openrouter".into(),
                Endpoint {
                    base_url: OPENROUTER.into(),
                    key: Zeroizing::new(k),
                    timeout: 90.0,
                },
            );
        }
        s
    }

    pub fn role(&self, r: &str) -> Option<&Role> {
        match r {
            "pllm" => Some(&self.pllm),
            "qllm" => Some(&self.qllm),
            _ => None,
        }
    }

    pub fn role_mut(&mut self, r: &str) -> Option<&mut Role> {
        match r {
            "pllm" => Some(&mut self.pllm),
            "qllm" => Some(&mut self.qllm),
            _ => None,
        }
    }

    fn refs(&self, r: &str) -> impl Iterator<Item = &Ref> {
        self.role(r)
            .into_iter()
            .flat_map(|x| std::iter::once(&x.primary).chain(&x.fallback))
    }

    /// Whether the role's primary or fallback is remote.
    pub fn is_remote(&self, r: &str) -> bool {
        self.refs(r).any(|x| x.endpoint.is_some())
    }

    /// The hosts the role's prompts may go to, for the confirmation.
    pub fn remote_hosts(&self, r: &str) -> String {
        let hosts: BTreeSet<&str> = self
            .refs(r)
            .filter_map(|x| self.remote.get(x.endpoint.as_ref()?))
            .map(|e| crate::helper::host_of(&e.base_url))
            .collect();
        hosts.into_iter().collect::<Vec<_>>().join(" and ")
    }

    /// Remote roles the user hasn't allowed yet.
    pub fn unconfirmed(&self) -> Vec<&'static str> {
        ROLES
            .into_iter()
            .filter(|r| self.is_remote(r) && !self.remote_ok.iter().any(|x| x == r))
            .collect()
    }

    /// The pipeline's rules (`Settings.from_config`), and `remote_ok` names roles.
    pub fn check(&self) -> Result<(), String> {
        for r in ROLES {
            let role = self.role(r).expect("a role");
            if !ON_FAIL.contains(&role.on_fail.as_str()) {
                return Err(format!("{r}.on_fail must be auto, ask or off"));
            }
            for x in self.refs(r) {
                model_ok(&x.model)?;
                if let Some(e) = &x.endpoint
                    && !self.remote.contains_key(e)
                {
                    return Err(format!(
                        "the remote endpoint {e:?} isn't set: model remote {e} url <https-url>"
                    ));
                }
            }
        }
        url(&self.local_host, "local.host", true)?;
        timeout(self.local_timeout, "local.timeout")?;
        for (name, e) in &self.remote {
            name_ok(name)?;
            url(&e.base_url, &format!("remote.{name}.base_url"), false)?;
            timeout(e.timeout, &format!("remote.{name}.timeout"))?;
        }
        if let Some(r) = self.remote_ok.iter().find(|r| !ROLES.contains(&r.as_str())) {
            return Err(format!("remote_ok: unknown role {r:?}"));
        }
        Ok(())
    }

    /// `check`, and every remote role was allowed: what may be saved or sent.
    pub fn validate(&self) -> Result<(), String> {
        self.check()?;
        match self.unconfirmed().first() {
            Some(r) => Err(format!(
                "the {} is remote but not in remote_ok (not confirmed)",
                label(r)
            )),
            None => Ok(()),
        }
    }

    /// The roles and `local`, then `remote`: every endpoint (the file) or only those a role
    /// uses (the pipeline, which needs no other key).
    fn body(&self, all: bool) -> Map<String, Value> {
        let r = |x: &Ref| match &x.endpoint {
            None => json!({"backend": "local", "model": x.model}),
            Some(e) => json!({"backend": "remote", "endpoint": e, "model": x.model}),
        };
        let role = |x: &Role| {
            json!({"primary": r(&x.primary), "fallback": x.fallback.as_ref().map(r),
                   "on_fail": x.on_fail})
        };
        let used: BTreeSet<&String> = ROLES
            .into_iter()
            .flat_map(|x| self.refs(x))
            .filter_map(|x| x.endpoint.as_ref())
            .collect();
        let remote: Map<String, Value> = (self.remote.iter())
            .filter(|(n, _)| all || used.contains(n))
            .map(|(n, e)| {
                let v = json!({"base_url": e.base_url, "key": e.key.as_str(),
                               "timeout": e.timeout});
                (n.clone(), v)
            })
            .collect();
        let mut m = Map::new();
        m.insert("pllm".into(), role(&self.pllm));
        m.insert("qllm".into(), role(&self.qllm));
        m.insert(
            "local".into(),
            json!({"host": self.local_host, "timeout": self.local_timeout}),
        );
        m.insert("remote".into(), Value::Object(remote));
        m
    }

    /// The `config` object of PIPELINE-STDIO section 5.
    pub fn to_config(&self, safety: &str, default_payer: &Value) -> Value {
        let mut m = self.body(false);
        m.insert("safety".into(), json!(safety));
        m.insert("default_payer".into(), default_payer.clone());
        Value::Object(m)
    }

    fn to_json(&self) -> Value {
        let mut m = self.body(true);
        m.insert("remote_ok".into(), json!(self.remote_ok));
        Value::Object(m)
    }

    /// The file's object, read strictly (unknown keys refused) and validated.
    pub fn from_json(v: &Value) -> Result<Settings, String> {
        let o = obj(
            v,
            "models.json",
            &["pllm", "qllm"],
            &["local", "remote", "remote_ok"],
        )?;
        let d = Settings::default();
        let empty = json!({});
        let local = obj(
            o.get("local").unwrap_or(&empty),
            "local",
            &[],
            &["host", "timeout"],
        )?;
        let mut remote = BTreeMap::new();
        let raw = o.get("remote").unwrap_or(&empty);
        for (name, e) in raw.as_object().ok_or("remote must be an object")? {
            let at = format!("remote.{name}");
            let e = obj(e, &at, &["base_url"], &["key", "timeout"])?;
            remote.insert(
                name.clone(),
                Endpoint {
                    base_url: text(&e["base_url"], &at)?,
                    key: Zeroizing::new(match e.get("key") {
                        None => String::new(),
                        Some(k) => text(k, &format!("{at}.key"))?.trim().to_string(),
                    }),
                    timeout: num(e.get("timeout"), 90.0, &at)?,
                },
            );
        }
        let remote_ok = match o.get("remote_ok") {
            None => Vec::new(),
            Some(v) => (v.as_array().ok_or("remote_ok must be a list")?.iter())
                .map(|r| text(r, "remote_ok"))
                .collect::<Result<_, _>>()?,
        };
        let s = Settings {
            pllm: role_json(&o["pllm"], "pllm")?,
            qllm: role_json(&o["qllm"], "qllm")?,
            local_host: match local.get("host") {
                None => d.local_host,
                Some(h) => text(h, "local.host")?,
            },
            local_timeout: num(local.get("timeout"), 60.0, "local")?,
            remote,
            remote_ok,
        };
        s.validate()?;
        Ok(s)
    }

    /// Validated, then written atomically: a `0600` temp file in a `0700` dir, renamed over.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate().map_err(|e| anyhow!("not saved: {e}"))?;
        let dir = path
            .parent()
            .context("the settings file has no directory")?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        let tmp = path.with_extension("json.tmp");
        let _ = std::fs::remove_file(&tmp);
        let bytes = Zeroizing::new(serde_json::to_vec_pretty(&self.to_json())?);
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    }

    /// Applies one change command. Returns what changed, for the user.
    pub fn apply(&mut self, cmd: Cmd) -> Result<String, String> {
        Ok(match cmd {
            Cmd::Primary(r, spec) => {
                let x = self.resolve(&spec)?;
                let said = format!("{} primary: {}", label(r), self.show_ref(&x));
                self.role_mut(r).expect("a role").primary = x;
                said
            }
            Cmd::Fallback(r, None) => {
                self.role_mut(r).expect("a role").fallback = None;
                format!("{} fallback: none", label(r))
            }
            Cmd::Fallback(r, Some(spec)) => {
                let x = self.resolve(&spec)?;
                let mut said = format!("{} fallback: {}", label(r), self.show_ref(&x));
                let role = self.role_mut(r).expect("a role");
                role.fallback = Some(x);
                if role.on_fail == "off" {
                    role.on_fail = "ask".into();
                    said += " (on_fail is now ask)";
                }
                said
            }
            Cmd::OnFail(r, v) => {
                if !ON_FAIL.contains(&v.as_str()) {
                    return Err("on_fail is auto, ask or off".into());
                }
                self.role_mut(r).expect("a role").on_fail = v.clone();
                format!("{} on_fail: {v}", label(r))
            }
            Cmd::Url(name, u) => {
                name_ok(&name)?;
                let u = url(&u, "the URL", false)?;
                let e = self.remote.entry(name.clone()).or_insert_with(|| Endpoint {
                    base_url: String::new(),
                    key: Zeroizing::new(String::new()),
                    timeout: 90.0,
                });
                if e.base_url != u {
                    e.base_url = u;
                    // A new host: roles using it are asked again.
                    let users: Vec<&str> = ROLES
                        .into_iter()
                        .filter(|r| self.refs(r).any(|x| x.endpoint.as_ref() == Some(&name)))
                        .collect();
                    self.remote_ok.retain(|r| !users.contains(&r.as_str()));
                }
                format!(
                    "remote {name}: {}",
                    crate::hide_urls(&self.remote[&name].base_url)
                )
            }
            Cmd::Host(u) => {
                self.local_host = url(&u, "the local host", true)?;
                format!("local models at {}", self.local_host)
            }
            _ => return Err("not a settings change".into()),
        })
    }

    /// `local:<model>` or `remote[:<endpoint>]:<model>`. The endpoint part counts only when
    /// it names one already set (model names have colons too); otherwise the only endpoint,
    /// or `openrouter`.
    pub fn resolve(&self, spec: &str) -> Result<Ref, String> {
        let (model, endpoint) = if let Some(m) = spec.strip_prefix("local:") {
            (m, None)
        } else if let Some(rest) = spec.strip_prefix("remote:") {
            match rest.split_once(':') {
                Some((e, m)) if self.remote.contains_key(e) => (m, Some(e.to_string())),
                _ => {
                    let only = (self.remote.len() == 1).then(|| self.remote.keys().next());
                    let e = only.flatten().map_or("openrouter", |k| k.as_str());
                    (rest, Some(e.to_string()))
                }
            }
        } else {
            return Err(format!(
                "{spec:?}: write local:<model> or remote[:<endpoint>]:<model>"
            ));
        };
        model_ok(model)?;
        if let Some(e) = &endpoint
            && !self.remote.contains_key(e)
        {
            return Err(format!(
                "the remote endpoint {e:?} isn't set: model remote {e} url <https-url>"
            ));
        }
        Ok(Ref {
            model: model.trim().to_string(),
            endpoint,
        })
    }

    fn show_ref(&self, x: &Ref) -> String {
        match &x.endpoint {
            None => format!("local {}", x.model),
            Some(e) => format!("remote {e} {}", x.model),
        }
    }

    /// The `model` command's answer. Keys only as set or unset.
    pub fn describe(&self) -> String {
        let mut out = Vec::new();
        for r in ROLES {
            let role = self.role(r).expect("a role");
            out.push(format!(
                "{}: primary {} · fallback {} · on_fail {}{}",
                label(r),
                self.show_ref(&role.primary),
                role.fallback
                    .as_ref()
                    .map_or("none".into(), |x| self.show_ref(x)),
                role.on_fail,
                if self.is_remote(r) { " · REMOTE" } else { "" }
            ));
        }
        out.push(format!(
            "local: {} (timeout {} s)",
            self.local_host, self.local_timeout
        ));
        for (n, e) in &self.remote {
            out.push(format!(
                "remote {n}: {} · key {} · timeout {} s",
                crate::hide_urls(&e.base_url),
                key_state(&e.key),
                e.timeout
            ));
        }
        out.push(format!(
            "allowed to go remote: {}",
            if self.remote_ok.is_empty() {
                "none".into()
            } else {
                self.remote_ok.join(", ")
            }
        ));
        out.join("\n")
    }

    /// The status line's part for a role, and whether any of its models is remote.
    pub fn badge(&self, r: &str) -> (String, bool) {
        let role = self.role(r).expect("a role");
        let short = if r == "qllm" { "qLLM" } else { "pLLM" };
        let mut text = match &role.primary.endpoint {
            None => format!("{short}: local {}", role.primary.model),
            Some(e) => format!("{short}: remote {e}"),
        };
        if role.primary.endpoint.is_none()
            && let Some(Ref {
                endpoint: Some(e), ..
            }) = &role.fallback
        {
            text += &format!(" (fallback remote {e})");
        }
        (text, self.is_remote(r))
    }
}

/// `$XDG_CONFIG_HOME/wallet/models.json`, else `~/.config/wallet/models.json`.
pub fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("wallet/models.json"))
}

/// None: no file yet (the first run). A file that can't be read or isn't valid is an error,
/// and is left where it is.
pub fn load(path: &Path) -> Result<Option<Settings>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => Zeroizing::new(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let v: Value = serde_json::from_slice(&bytes)
        .map_err(|e| anyhow!("{} is not JSON: {e}", path.display()))?;
    Settings::from_json(&v)
        .map(Some)
        .map_err(|e| anyhow!("{} is not valid: {e}", path.display()))
}

/// A `model …` or `setup models` command.
#[derive(Debug, PartialEq)]
pub enum Cmd {
    Show,
    Setup,
    Primary(&'static str, String),
    Fallback(&'static str, Option<String>),
    OnFail(&'static str, String),
    Url(String, String),
    Key(String),
    Host(String),
    /// Which role (both when None), and the fallback instead of the primary.
    Ping(Option<&'static str>, bool),
}

/// None when `text` isn't a model command; Err(usage) when it is one, mistyped.
pub fn parse(text: &str) -> Option<Result<Cmd, String>> {
    let w: Vec<&str> = text.split_whitespace().collect();
    let lw: Vec<String> = w.iter().map(|x| x.to_lowercase()).collect();
    let l: Vec<&str> = lw.iter().map(String::as_str).collect();
    let role = |x: &str| ROLES.into_iter().find(|r| *r == x);
    let cmd = match l.as_slice() {
        ["setup", "models"] => Cmd::Setup,
        ["model"] => Cmd::Show,
        ["model", ..] => match (&l[1..], &w[1..]) {
            (["ping", rest @ ..], _) => match rest {
                [] => Cmd::Ping(None, false),
                ["fallback"] => Cmd::Ping(None, true),
                [r] if role(r).is_some() => Cmd::Ping(role(r), false),
                [r, "fallback"] if role(r).is_some() => Cmd::Ping(role(r), true),
                _ => return Some(Err(USAGE.into())),
            },
            (["remote", _, "url", _], [_, n, _, u]) => Cmd::Url(n.to_string(), u.to_string()),
            (["remote", _, "key"], [_, n, _]) => Cmd::Key(n.to_string()),
            (["remote", _, "key", ..], _) => {
                return Some(Err(
                    "type `model remote <name> key` alone: the key is asked for hidden".into(),
                ));
            }
            (["local", "host", _], [_, _, u]) => Cmd::Host(u.to_string()),
            ([r, "fallback", "none"], _) if role(r).is_some() => {
                Cmd::Fallback(role(r).expect("a role"), None)
            }
            ([r, "fallback", _], [_, _, s]) if role(r).is_some() => {
                Cmd::Fallback(role(r).expect("a role"), Some(s.to_string()))
            }
            ([r, "on_fail", v], _) if role(r).is_some() => {
                Cmd::OnFail(role(r).expect("a role"), v.to_string())
            }
            ([r, _], [_, s]) if role(r).is_some() => {
                Cmd::Primary(role(r).expect("a role"), s.to_string())
            }
            _ => return Some(Err(USAGE.into())),
        },
        _ => return None,
    };
    Some(Ok(cmd))
}

pub fn model_ok(m: &str) -> Result<(), String> {
    let m = m.trim();
    if m.is_empty() || m.chars().count() > 200 {
        return Err("a model name is 1-200 characters".into());
    }
    Ok(())
}

pub fn name_ok(n: &str) -> Result<(), String> {
    let ok = (1..=64).contains(&n.len())
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if ok {
        Ok(())
    } else {
        Err("an endpoint name is 1-64 letters, digits, '_', '.' or '-'".into())
    }
}

/// The pipeline's `_url`, a little stricter: `https://` anywhere (unless `loopback_only`),
/// `http://` only to 127.0.0.1 or localhost; no user, query or fragment. The value is never
/// echoed. Returns it without a trailing `/`.
pub fn url(v: &str, at: &str, loopback_only: bool) -> Result<String, String> {
    let ok = (|| {
        let (scheme, rest) = v.split_once("://")?;
        if v.contains(['?', '#', '@']) || v.chars().any(char::is_whitespace) {
            return None;
        }
        let auth = rest.split('/').next()?;
        let host = match auth.rsplit_once(':') {
            Some((h, p)) => {
                p.parse::<u16>().ok()?;
                h
            }
            None => auth,
        }
        .to_ascii_lowercase();
        let local = host == "127.0.0.1" || host == "localhost";
        match scheme {
            "https" => (!host.is_empty() && (local || !loopback_only)).then_some(()),
            "http" => local.then_some(()),
            _ => None,
        }
    })();
    match ok {
        Some(()) => Ok(v.trim_end_matches('/').to_string()),
        None if loopback_only => Err(format!(
            "{at} must be http://127.0.0.1:<port> or http://localhost:<port>"
        )),
        None => Err(format!(
            "{at} must be https://, or http:// to 127.0.0.1 or localhost, with no user, query or fragment"
        )),
    }
}

fn timeout(t: f64, at: &str) -> Result<(), String> {
    if t > 0.0 && t <= 600.0 {
        Ok(())
    } else {
        Err(format!(
            "{at} must be a number of seconds between 0 and 600"
        ))
    }
}

fn obj<'a>(
    v: &'a Value,
    at: &str,
    req: &[&str],
    opt: &[&str],
) -> Result<&'a Map<String, Value>, String> {
    let o = v.as_object().ok_or(format!("{at} must be an object"))?;
    if let Some(k) = o
        .keys()
        .find(|k| !req.contains(&k.as_str()) && !opt.contains(&k.as_str()))
    {
        return Err(format!("unknown key {k:.40?} in {at}"));
    }
    if let Some(k) = req.iter().find(|k| !o.contains_key(**k)) {
        return Err(format!("{at} is missing {k}"));
    }
    Ok(o)
}

fn text(v: &Value, at: &str) -> Result<String, String> {
    v.as_str()
        .map(str::to_string)
        .ok_or(format!("{at} must be text"))
}

fn num(v: Option<&Value>, default: f64, at: &str) -> Result<f64, String> {
    match v {
        None => Ok(default),
        Some(v) => v.as_f64().ok_or(format!("{at}.timeout must be a number")),
    }
}

fn ref_json(v: &Value, at: &str) -> Result<Ref, String> {
    let o = obj(v, at, &["backend", "model"], &["endpoint"])?;
    let model = text(&o["model"], &format!("{at}.model"))?;
    let endpoint = match (o["backend"].as_str(), o.get("endpoint")) {
        (Some("local"), None) => None,
        (Some("remote"), Some(e)) => Some(text(e, &format!("{at}.endpoint"))?),
        (Some("local"), Some(_)) => return Err(format!("{at}.endpoint is only for remote models")),
        (Some("remote"), None) => {
            return Err(format!("{at}.endpoint must name an entry of remote"));
        }
        _ => return Err(format!("{at}.backend must be local or remote")),
    };
    Ok(Ref {
        model: model.trim().to_string(),
        endpoint,
    })
}

fn role_json(v: &Value, r: &str) -> Result<Role, String> {
    let o = obj(v, r, &["primary"], &["fallback", "on_fail"])?;
    Ok(Role {
        primary: ref_json(&o["primary"], &format!("{r}.primary"))?,
        fallback: match o.get("fallback") {
            None | Some(Value::Null) => None,
            Some(f) => Some(ref_json(f, &format!("{r}.fallback"))?),
        },
        on_fail: match o.get("on_fail") {
            None => "off".into(),
            Some(x) => text(x, &format!("{r}.on_fail"))?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn remote_pllm() -> Settings {
        let mut s = Settings::default();
        s.remote.insert(
            "openrouter".into(),
            Endpoint {
                base_url: OPENROUTER.into(),
                key: Zeroizing::new("sk-or-SECRET1234".into()),
                timeout: 90.0,
            },
        );
        s.pllm.fallback = Some(Ref {
            model: REMOTE_MODEL.into(),
            endpoint: Some("openrouter".into()),
        });
        s.pllm.on_fail = "ask".into();
        s.remote_ok = vec!["pllm".into()];
        s
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("wallet-models-{}-{name}", std::process::id()))
    }

    #[test]
    fn the_file_round_trips_private() {
        let dir = tmp("rt");
        let path = dir.join("wallet/models.json");
        assert!(load(&path).unwrap().is_none(), "no file: first run");
        let s = remote_pllm();
        s.save(&path).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(load(&path).unwrap(), Some(s));
        // A bad file is an error, and stays.
        std::fs::write(&path, r#"{"pllm": 1}"#).unwrap();
        assert!(load(&path).is_err());
        assert!(path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_rules_match_the_pipeline() {
        let ok = remote_pllm();
        ok.validate().unwrap();
        let bad = |f: &dyn Fn(&mut Settings)| {
            let mut s = ok.clone();
            f(&mut s);
            s.validate().is_err()
        };
        assert!(bad(&|s| s.local_host = "http://10.0.0.5:11434".into()));
        assert!(bad(&|s| s.local_host = "https://ollama.example".into()));
        assert!(bad(
            &|s| s.local_host = "http://127.0.0.1@evil.example".into()
        ));
        assert!(bad(&|s| s.remote.get_mut("openrouter").unwrap().base_url =
            "http://openrouter.ai/api/v1".into()));
        assert!(bad(&|s| s.remote.get_mut("openrouter").unwrap().base_url =
            "https://openrouter.ai/v1?key=x".into()));
        assert!(bad(
            &|s| s.pllm.fallback.as_mut().unwrap().endpoint = Some("gone".into())
        ));
        assert!(bad(&|s| s.pllm.on_fail = "maybe".into()));
        assert!(bad(&|s| s.remote_ok.clear()), "remote without consent");
        assert!(bad(&|s| s.pllm.primary.model = " ".into()));
        assert!(!bad(&|s| s
            .remote
            .get_mut("openrouter")
            .unwrap()
            .base_url = "http://localhost:8787/v1".into()));
        // Strict parsing: an unknown key, a local ref with an endpoint.
        let mut v = ok.to_json();
        v["extra"] = json!(1);
        assert!(Settings::from_json(&v).is_err());
        let mut v = ok.to_json();
        v["qllm"]["primary"]["endpoint"] = json!("openrouter");
        assert!(Settings::from_json(&v).is_err());
    }

    #[test]
    fn keys_are_never_shown() {
        let s = remote_pllm();
        for shown in [format!("{s:?}"), s.describe(), s.badge("pllm").0] {
            assert!(!shown.contains("SECRET"), "{shown}");
        }
        assert!(s.describe().contains("key set"));
        assert_eq!(
            s.badge("pllm"),
            (
                "pLLM: local qwen2.5:7b-instruct (fallback remote openrouter)".into(),
                true
            )
        );
        assert!(!s.badge("qllm").1);
    }

    #[test]
    fn the_config_is_section_5() {
        let mut s = remote_pllm();
        s.remote.insert(
            "unused".into(),
            Endpoint {
                base_url: "https://x.example/v1".into(),
                key: Zeroizing::new("k2".into()),
                timeout: 30.0,
            },
        );
        let c = s.to_config("medium", &json!("savings"));
        assert_eq!(
            c,
            json!({
                "pllm": {"primary": {"backend": "local", "model": LOCAL_MODEL},
                         "fallback": {"backend": "remote", "endpoint": "openrouter", "model": REMOTE_MODEL},
                         "on_fail": "ask"},
                "qllm": {"primary": {"backend": "local", "model": LOCAL_MODEL},
                         "fallback": null, "on_fail": "off"},
                "local": {"host": OLLAMA, "timeout": 60.0},
                "remote": {"openrouter": {"base_url": OPENROUTER, "key": "sk-or-SECRET1234", "timeout": 90.0}},
                "safety": "medium",
                "default_payer": "savings"
            }),
            "only the endpoints a role uses are sent"
        );
        // The pipeline's own validator accepts it, when the repo's venv is there.
        let repo = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        let python = repo.join(".venv/bin/python");
        if !python.exists() {
            eprintln!("skipped: no {}", python.display());
            return;
        }
        let mut child = std::process::Command::new(python)
            .current_dir(repo)
            .args([
                "-c",
                "import json,sys; from pipeline.core.config import Settings; \
                 s = Settings.from_config(json.load(sys.stdin)); \
                 assert s.pllm.fallback.endpoint == 'openrouter'",
            ])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(c.to_string().as_bytes())
            .unwrap();
        assert!(
            child.wait().unwrap().success(),
            "Settings.from_config refused it"
        );
    }

    #[test]
    fn commands_parse_and_apply() {
        assert_eq!(parse("pay vinay 0.01"), None);
        assert_eq!(parse("model"), Some(Ok(Cmd::Show)));
        assert_eq!(parse("setup models"), Some(Ok(Cmd::Setup)));
        assert_eq!(
            parse("model PLLM remote:openrouter:meta/x:free"),
            Some(Ok(Cmd::Primary(
                "pllm",
                "remote:openrouter:meta/x:free".into()
            )))
        );
        assert_eq!(
            parse("model qllm fallback none"),
            Some(Ok(Cmd::Fallback("qllm", None)))
        );
        assert_eq!(
            parse("model qllm on_fail auto"),
            Some(Ok(Cmd::OnFail("qllm", "auto".into())))
        );
        assert_eq!(
            parse("model remote Groq url https://api.groq.com/openai/v1"),
            Some(Ok(Cmd::Url(
                "Groq".into(),
                "https://api.groq.com/openai/v1".into()
            )))
        );
        assert_eq!(
            parse("model remote groq key"),
            Some(Ok(Cmd::Key("groq".into())))
        );
        assert!(matches!(
            parse("model remote groq key sk-123"),
            Some(Err(_))
        ));
        assert_eq!(
            parse("model local host http://localhost:11500"),
            Some(Ok(Cmd::Host("http://localhost:11500".into())))
        );
        assert_eq!(parse("model ping"), Some(Ok(Cmd::Ping(None, false))));
        assert_eq!(
            parse("model ping qllm fallback"),
            Some(Ok(Cmd::Ping(Some("qllm"), true)))
        );
        assert!(matches!(parse("model nonsense here"), Some(Err(_))));

        let mut s = Settings::default();
        assert!(
            s.apply(Cmd::Primary("pllm", "remote:m".into())).is_err(),
            "no endpoint set yet"
        );
        s.apply(Cmd::Url("openrouter".into(), OPENROUTER.into()))
            .unwrap();
        s.apply(Cmd::Primary("pllm", "remote:meta/x:free".into()))
            .unwrap();
        assert_eq!(
            s.pllm.primary,
            Ref {
                model: "meta/x:free".into(),
                endpoint: Some("openrouter".into())
            }
        );
        s.apply(Cmd::Url("zk".into(), "http://localhost:8787/v1".into()))
            .unwrap();
        s.apply(Cmd::Fallback("qllm", Some("remote:zk:qwen2.5:7b".into())))
            .unwrap();
        assert_eq!(s.qllm.fallback.as_ref().unwrap().model, "qwen2.5:7b");
        assert_eq!(s.qllm.on_fail, "ask", "a fallback turns off into ask");
        assert_eq!(s.unconfirmed(), ["pllm", "qllm"]);
        assert!(s.validate().is_err(), "remote roles need consent");
        s.remote_ok = vec!["pllm".into(), "qllm".into()];
        s.validate().unwrap();
        // A new URL for an endpoint in use asks again.
        s.apply(Cmd::Url("zk".into(), "http://localhost:9999/v1".into()))
            .unwrap();
        assert_eq!(s.unconfirmed(), ["qllm"]);
        assert!(s.apply(Cmd::Host("http://10.1.1.1:11434".into())).is_err());
        assert!(s.apply(Cmd::OnFail("pllm", "never".into())).is_err());
    }
}
