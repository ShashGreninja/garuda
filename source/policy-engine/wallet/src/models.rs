//! The user's model settings, picked in the Preferences card (D136): `models.json` holds the
//! Planner (P-LLM) and the Extractor (Q-LLM, None: the same as the Planner), each a provider
//! and a model; a key lives in `<provider>.key` beside it, or in the provider's env var, which
//! wins. Files are `0600` in a `0700` dir. `to_config` turns them into PIPELINE-STDIO
//! section 5's `config`. Keys are never shown or logged.

use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use zeroize::Zeroizing;

/// An OpenAI-compatible endpoint, or `ollama` (the pipeline's local backend).
pub struct Provider {
    pub name: &'static str,
    /// The base URL (`…/v1`); empty for `custom`, whose URL the user types.
    pub url: &'static str,
    pub model: &'static str,
    /// The env var that holds its key (it wins over the key file); None: no key (local).
    pub env: Option<&'static str>,
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        name: "groq",
        url: "https://api.groq.com/openai/v1",
        model: "qwen/qwen3.8-27b",
        env: Some("GROQ_API_KEY"),
    },
    Provider {
        name: "openai",
        url: "https://api.openai.com/v1",
        model: "gpt-4.1-mini",
        env: Some("OPENAI_API_KEY"),
    },
    Provider {
        name: "openrouter",
        url: "https://openrouter.ai/api/v1",
        model: "meta-llama/llama-3.3-70b-instruct",
        env: Some("OPENROUTER_API_KEY"),
    },
    Provider {
        name: "ollama",
        url: OLLAMA,
        model: "qwen2.5:7b-instruct",
        env: None,
    },
    Provider {
        name: "custom",
        url: "",
        model: "",
        env: Some("CUSTOM_API_KEY"),
    },
];

pub const OLLAMA: &str = "http://127.0.0.1:11434";

/// Garuda's Ollama (policy-engine D194): its own binary and models, on its own port, so it
/// never meets an Ollama the user runs on 11434. The front ends start it while they run.
#[cfg(not(target_os = "macos"))]
pub const GARUDA_OLLAMA_BIN: &str = "/opt/garuda/ollama/bin/ollama";
/// Garuda for macOS installs Ollama.app; its command-line binary is inside the bundle (D222).
#[cfg(target_os = "macos")]
pub const GARUDA_OLLAMA_BIN: &str = "/opt/garuda/ollama/Ollama.app/Contents/Resources/ollama";
pub const GARUDA_OLLAMA_MODELS: &str = "/opt/garuda/ollama/models";
const GARUDA_OLLAMA: &str = "http://127.0.0.1:11435";

/// Where the local backend is: Garuda's Ollama when Garuda installed one, else 11434.
pub fn local_host() -> &'static str {
    local_host_for(Path::new(GARUDA_OLLAMA_BIN))
}

fn local_host_for(bin: &Path) -> &'static str {
    if bin.is_file() { GARUDA_OLLAMA } else { OLLAMA }
}
pub const ROLE_NAMES: [&str; 2] = ["Planner", "Extractor"];

pub fn provider(name: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.name == name)
}

/// What one role uses. `url` only for `custom`.
#[derive(Clone, PartialEq, Debug)]
pub struct Role {
    pub provider: String,
    pub model: String,
    pub url: String,
}

impl Role {
    /// A provider with its default model.
    pub fn of(p: &Provider) -> Role {
        Role {
            provider: p.name.into(),
            model: p.model.into(),
            url: String::new(),
        }
    }

    pub fn is_remote(&self) -> bool {
        self.provider != "ollama"
    }

    fn json(&self) -> Value {
        json!({"provider": self.provider, "model": self.model, "url": self.url})
    }

    fn from_json(v: &Value) -> Option<Role> {
        let s = |k: &str| v[k].as_str().map(str::to_string);
        Some(Role {
            provider: s("provider").filter(|p| provider(p).is_some())?,
            model: s("model")?,
            url: s("url").unwrap_or_default(),
        })
    }

    /// The base URL calls go to.
    fn base_url(&self) -> &str {
        match provider(&self.provider) {
            Some(p) if !p.url.is_empty() => p.url,
            _ => &self.url,
        }
    }
}

/// `models.json`: the Planner, and the Extractor (None: the same as the Planner).
#[derive(Clone, PartialEq, Debug)]
pub struct Models {
    pub planner: Role,
    pub extractor: Option<Role>,
    /// Remote model calls through the local Tor proxy (D185). Off by default; a local model
    /// never goes through it.
    pub tor: bool,
}

/// The Tor SOCKS proxy the pipeline's remote model calls use: `WALLET_TOR_SOCKS`
/// (`host:port`), else the system `tor` service's `127.0.0.1:9050` (Tor Browser: 9150). The
/// pipeline refuses anything but a loopback address, so a bad value fails the calls instead
/// of sending them direct.
pub fn tor_proxy() -> String {
    let addr = std::env::var("WALLET_TOR_SOCKS")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| TOR_DEFAULT.into());
    format!("socks5h://{addr}")
}

const TOR_DEFAULT: &str = "127.0.0.1:9050";

/// Turns a config into zkAPI's (D230): each role keeps its backend, a remote role only the
/// provider's name as `endpoint` (no URL or key), and inference goes through the wallet's
/// socket. A local role still runs on Ollama (D227).
pub fn zkapi_config(config: &mut Value, proxy_socket: Option<String>) {
    config["remote"] = json!({});
    if let Some(object) = config.as_object_mut() {
        object.remove("proxy");
    }
    for role in ["pllm", "qllm"] {
        let primary = &config[role]["primary"];
        let mut p = json!({"backend": primary["backend"], "model": primary["model"]});
        if primary["backend"] == "remote" {
            p["endpoint"] = primary["endpoint"].clone();
        }
        config[role] = json!({"primary": p, "fallback": null, "on_fail": "off"});
    }
    config["inference"] = json!({"mode": "zkapi", "proxy_socket": proxy_socket});
}

/// Puts the engine's one Tor preference into a pipeline config (D231): a `proxy` while it
/// is on, some remote endpoint exists and inference isn't zkAPI's, and none otherwise.
pub fn configure_tor(config: &mut Value, enabled: bool) {
    let has_remote = config["remote"].as_object().is_some_and(|endpoints| {
        endpoints
            .values()
            .filter_map(|ep| ep["base_url"].as_str())
            .any(|url| !engine_proto::loopback(url))
    });
    if let Some(config) = config.as_object_mut() {
        if enabled && has_remote && config.get("inference").is_none_or(|v| v["mode"] != "zkapi") {
            config.insert("proxy".into(), json!(tor_proxy()));
        } else {
            config.remove("proxy");
        }
    }
}

impl Default for Models {
    /// Before anything is saved: OpenRouter plans and Ollama reads untrusted content.
    fn default() -> Models {
        Models {
            planner: Role::of(provider("openrouter").expect("openrouter")),
            extractor: Some(Role::of(provider("ollama").expect("ollama"))),
            tor: false,
        }
    }
}

#[cfg(test)]
// regression: policy engine D182
#[test]
fn fresh_model_config_uses_remote_planner_and_local_extractor() {
    let config = Models::default().to_config(None, "medium", &Value::Null);
    assert_eq!(config["pllm"]["primary"]["backend"], "remote");
    assert_eq!(config["pllm"]["primary"]["endpoint"], "openrouter");
    assert_eq!(config["qllm"]["primary"]["backend"], "local");
    assert_eq!(config["qllm"]["primary"]["model"], "qwen2.5:7b-instruct");
    assert!(config["qllm"]["fallback"].is_null());
}

/// `$XDG_CONFIG_HOME/wallet`, else `~/.config/wallet`: `models.json` and the key files.
pub fn config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("wallet"))
}

/// Written atomically: a `0600` temp file in a `0700` dir, renamed over.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("no directory")?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let base = path.file_name().context("no file name")?.to_string_lossy();
    let tmp = dir.join(format!(".{base}.{}.{stamp}.tmp", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("writing {}", tmp.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

impl Models {
    /// The Planner (0) or the Extractor (1); the Extractor is None while it is the same.
    pub fn role(&self, r: usize) -> Option<&Role> {
        match r {
            0 => Some(&self.planner),
            _ => self.extractor.as_ref(),
        }
    }

    /// None: no file yet. A file in the legacy format (`pllm`, `qllm`, keys inside) is
    /// converted, its keys moved to key files, and saved in this format. Anything else that
    /// can't be read is an error, and the file is left where it is.
    pub fn load(dir: &Path) -> Result<Option<Models>> {
        let path = dir.join("models.json");
        let bytes = match std::fs::read(&path) {
            Ok(b) => Zeroizing::new(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let v: Value = serde_json::from_slice(&bytes)
            .map_err(|e| anyhow!("{} is not JSON: {e}", path.display()))?;
        if let Some(planner) = Role::from_json(&v["planner"]) {
            return Ok(Some(Models {
                planner,
                extractor: Role::from_json(&v["extractor"]),
                tor: v["tor"].as_bool().unwrap_or(false),
            }));
        }
        let m = from_mvp(&v, dir).ok_or_else(|| anyhow!("{} is not valid", path.display()))?;
        m.save(dir)?;
        Ok(Some(m))
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        let v = json!({
            "planner": self.planner.json(),
            "extractor": self.extractor.as_ref().map(Role::json),
            "tor": self.tor,
        });
        write_private(&dir.join("models.json"), &serde_json::to_vec_pretty(&v)?)
    }

    /// Why the Planner (0) or the Extractor (1) can't run: no key where one is needed, or a
    /// custom provider without a valid URL.
    pub fn runnable(&self, r: usize, dir: Option<&Path>) -> Result<(), String> {
        let role = self.role(r).unwrap_or(&self.planner);
        let p = provider(&role.provider).ok_or("unknown provider")?;
        if p.name == "custom" {
            url(&role.url, "the URL", false)?;
        } else if p.env.is_some() && dir.and_then(|d| key(d, p.name)).is_none() {
            return Err(format!("no {} API key", p.name));
        }
        if role.model.trim().is_empty() {
            return Err("no model name".into());
        }
        Ok(())
    }

    /// The `config` object of PIPELINE-STDIO section 5. No fallbacks: the card has none.
    pub fn to_config(&self, dir: Option<&Path>, safety: &str, default_payer: &Value) -> Value {
        let mut remote = serde_json::Map::new();
        let mut side = |i: usize, r: &Role| {
            if !r.is_remote() {
                return json!({"backend": "local", "model": r.model});
            }
            // Two custom roles may have two URLs, so each gets its own endpoint.
            let name = if r.provider == "custom" {
                format!("custom-{}", ROLE_NAMES[i].to_lowercase())
            } else {
                r.provider.clone()
            };
            let k = dir.and_then(|d| key(d, &r.provider)).unwrap_or_default();
            remote.insert(
                name.clone(),
                json!({"base_url": r.base_url(), "key": k.as_str(), "timeout": 90}),
            );
            json!({"backend": "remote", "endpoint": name, "model": r.model})
        };
        let role = |primary: Value| json!({"primary": primary, "fallback": null, "on_fail": "off"});
        let p = role(side(0, &self.planner));
        let q = role(side(1, self.extractor.as_ref().unwrap_or(&self.planner)));
        let any_remote = !remote.is_empty();
        let mut c = json!({
            "pllm": p,
            "qllm": q,
            "local": {"host": local_host(), "timeout": 60},
            "remote": remote,
            "safety": safety,
            "default_payer": default_payer,
        });
        // Only when something goes remote: a local model never needs it (D154).
        if self.tor && any_remote {
            c["proxy"] = json!(tor_proxy());
        }
        c
    }
}

/// An legacy `models.json` (D111), read leniently: each role's primary model becomes its
/// provider and model (fallbacks are dropped), and each endpoint key goes to its key file
/// unless one is there already.
fn from_mvp(v: &Value, dir: &Path) -> Option<Models> {
    let role = |r: &str| -> Option<Role> {
        let p = &v[r]["primary"];
        let model = p["model"].as_str()?.to_string();
        if p["backend"] == "local" {
            return Some(Role {
                model,
                ..Role::of(provider("ollama")?)
            });
        }
        let e = &v["remote"][p["endpoint"].as_str()?];
        let base = e["base_url"].as_str()?.trim_end_matches('/');
        let known = PROVIDERS
            .iter()
            .find(|x| x.env.is_some() && !x.url.is_empty() && x.url == base);
        let role = Role {
            provider: known.map_or("custom", |x| x.name).into(),
            model,
            url: if known.is_some() {
                String::new()
            } else {
                base.into()
            },
        };
        let k = e["key"].as_str().unwrap_or_default();
        if !k.trim().is_empty() && !dir.join(format!("{}.key", role.provider)).exists() {
            save_key(dir, &role.provider, k).ok()?;
        }
        Some(role)
    };
    let planner = role("pllm")?;
    let q = role("qllm")?;
    Some(Models {
        extractor: (q != planner).then_some(q),
        planner,
        tor: false,
    })
}

/// Letters, digits, `_`, `-` and `.`: what API keys are made of.
pub fn key_ok(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 512
        && (key.chars()).all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
}

/// A provider's key: its env var, else `<dir>/<provider>.key`.
pub fn key(dir: &Path, provider: &str) -> Option<Zeroizing<String>> {
    let env = self::provider(provider)?.env?;
    let key = std::env::var(env)
        .ok()
        .or_else(|| std::fs::read_to_string(dir.join(format!("{provider}.key"))).ok())?;
    Some(Zeroizing::new(key.trim().to_string())).filter(|k| key_ok(k))
}

/// Saves a key the user typed in the Preferences card (`0600`).
pub fn save_key(dir: &Path, provider: &str, key: &str) -> Result<()> {
    if self::provider(provider).is_none_or(|p| p.env.is_none()) || !key_ok(key.trim()) {
        bail!("that key has characters an API key doesn't (letters, digits, _ - . only)");
    }
    write_private(&dir.join(format!("{provider}.key")), key.trim().as_bytes())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("wallet-models-{}-{name}", std::process::id()))
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_file_and_keys_round_trip_private() {
        let dir = tmp("rt");
        assert!(Models::load(&dir).unwrap().is_none(), "no file: not set");
        let m = Models {
            planner: Role::of(provider("openrouter").unwrap()),
            extractor: Some(Role::of(provider("ollama").unwrap())),
            tor: true,
        };
        m.save(&dir).unwrap();
        assert_eq!(mode(&dir.join("models.json")), 0o600);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(Models::load(&dir).unwrap(), Some(m.clone()));
        if std::env::var("OPENROUTER_API_KEY").is_err() {
            assert!(m.runnable(0, Some(&dir)).is_err(), "no key yet");
        }
        assert!(save_key(&dir, "openrouter", "bad key\"").is_err());
        assert!(
            save_key(&dir, "ollama", "x").is_err(),
            "ollama takes no key"
        );
        save_key(&dir, "openrouter", "sk-or-SECRET1234").unwrap();
        assert_eq!(mode(&dir.join("openrouter.key")), 0o600);
        m.runnable(0, Some(&dir)).unwrap();
        m.runnable(1, Some(&dir)).unwrap();
        std::fs::write(dir.join("models.json"), r#"{"pllm": 1}"#).unwrap();
        assert!(Models::load(&dir).is_err(), "a bad file is an error");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // regression: policy-engine D194
    #[test]
    fn a_garuda_install_uses_its_own_ollama_port() {
        let dir = tmp("garuda-ollama");
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("ollama");
        assert_eq!(local_host_for(&bin), OLLAMA, "no Garuda: the usual Ollama");
        std::fs::write(&bin, "").unwrap();
        assert_eq!(local_host_for(&bin), "http://127.0.0.1:11435");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_config_is_section_5() {
        let dir = tmp("cfg");
        save_key(&dir, "openrouter", "sk-or-SECRET1234").unwrap();
        let mut m = Models {
            planner: Role::of(provider("openrouter").unwrap()),
            extractor: None,
            tor: false,
        };
        let c = m.to_config(Some(&dir), "medium", &json!("savings"));
        assert_eq!(
            c["proxy"],
            Value::Null,
            "Tor for model calls is off by default"
        );
        m.tor = true;
        let c = m.to_config(Some(&dir), "medium", &json!("savings"));
        assert_eq!(c["proxy"], "socks5h://127.0.0.1:9050");
        let local = Models {
            planner: Role::of(provider("ollama").unwrap()),
            extractor: None,
            tor: true,
        };
        let lc = local.to_config(Some(&dir), "medium", &json!("savings"));
        assert_eq!(
            lc["proxy"],
            Value::Null,
            "a local model never goes through Tor"
        );
        m.tor = false;
        let c = m.to_config(Some(&dir), "medium", &json!("savings"));
        assert_eq!(c["pllm"], c["qllm"], "the Extractor is the Planner");
        assert_eq!(c["pllm"]["primary"]["backend"], "remote");
        assert_eq!(c["pllm"]["fallback"], Value::Null);
        assert_eq!(
            c["remote"]["openrouter"]["base_url"],
            "https://openrouter.ai/api/v1"
        );
        let k = key(&dir, "openrouter").unwrap();
        assert_eq!(
            c["remote"]["openrouter"]["key"],
            k.as_str(),
            "env var, else the file"
        );
        assert_eq!(c["default_payer"], "savings");
        m.extractor = Some(Role::of(provider("ollama").unwrap()));
        let c = m.to_config(Some(&dir), "medium", &Value::Null);
        assert_eq!(
            c["qllm"]["primary"],
            json!({"backend": "local", "model": "qwen2.5:7b-instruct"})
        );
        assert_eq!(c["local"]["host"], OLLAMA);
        // Two custom URLs are two endpoints.
        let custom = |u: &str| Role {
            url: u.into(),
            model: "m".into(),
            ..Role::of(provider("custom").unwrap())
        };
        m.planner = custom("https://a.example/v1");
        m.extractor = Some(custom("https://b.example/v1"));
        let c = m.to_config(Some(&dir), "medium", &Value::Null);
        assert_eq!(
            c["remote"]["custom-planner"]["base_url"],
            "https://a.example/v1"
        );
        assert_eq!(c["remote"]["custom-extractor"]["key"], "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_mvp04_file_is_converted() {
        let dir = tmp("legacy-models");
        std::fs::create_dir_all(&dir).unwrap();
        let old = json!({
            "pllm": {"primary": {"backend": "remote", "endpoint": "or", "model": "a/b:free"},
                     "fallback": {"backend": "local", "model": "x"}, "on_fail": "ask"},
            "qllm": {"primary": {"backend": "local", "model": "qwen2.5:7b-instruct"},
                     "fallback": null, "on_fail": "off"},
            "local": {"host": OLLAMA, "timeout": 60.0},
            "remote": {"or": {"base_url": "https://openrouter.ai/api/v1/", "key": "sk-or-OLD1",
                              "timeout": 90.0}},
            "remote_ok": ["pllm"]
        });
        std::fs::write(dir.join("models.json"), old.to_string()).unwrap();
        let m = Models::load(&dir).unwrap().unwrap();
        assert_eq!(m.planner.provider, "openrouter");
        assert_eq!(m.planner.model, "a/b:free");
        assert_eq!(m.extractor.as_ref().unwrap().provider, "ollama");
        let k = std::fs::read_to_string(dir.join("openrouter.key")).unwrap();
        assert_eq!(k, "sk-or-OLD1");
        assert_eq!(mode(&dir.join("openrouter.key")), 0o600);
        let saved = std::fs::read_to_string(dir.join("models.json")).unwrap();
        assert!(saved.contains("\"planner\"") && !saved.contains("sk-or"));
        assert_eq!(Models::load(&dir).unwrap(), Some(m), "loads as saved");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
