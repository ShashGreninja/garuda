const GROQ_URL: &str = "https://api.groq.com/openai/v1/chat/completions";
const DEFAULT_MODEL: &str = "qwen/qwen3.8-27b";
const ZKAPI_BASE: &str = "http://127.0.0.1:8787/v1";

#[derive(Clone)]
pub struct Groq {
    url: String,
    key: Option<String>,
    pub model: String,
}

impl Groq {
    /// `LLM_BACKEND=zkapi`: the local zkapi-clientd (no key, needs `ZKAPI_MODEL`).
    /// Otherwise `GROQ_API_KEY`, else `~/.config/wallet/groq.key`. None: the wallet uses the mock.
    pub fn from_env() -> Option<Groq> {
        if std::env::var("LLM_BACKEND").ok().as_deref() == Some("zkapi") {
            return Self::zkapi_from_env();
        }
        let key = std::env::var("GROQ_API_KEY").ok().or_else(|| {
            let home = std::env::var_os("HOME")?;
            std::fs::read_to_string(PathBuf::from(home).join(".config/wallet/groq.key")).ok()
        })?;
        let key = key.trim().to_string();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return None;
        }
        let model = std::env::var("GROQ_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_MODEL.into());
        Some(Groq {
            url: GROQ_URL.into(),
            key: Some(key),
            model,
        })
    }

    fn zkapi_from_env() -> Option<Groq> {
        let base = std::env::var("ZKAPI_BASE_URL").unwrap_or_else(|_| ZKAPI_BASE.into());
        // It goes into a quoted curl config value, so nothing that could end it.
        if base.chars().any(|c| matches!(c, '"' | '\\' | '\n' | '\r')) {
            eprintln!("ZKAPI_BASE_URL has characters that can't go in a curl config");
            return None;
        }
        let Some(model) = std::env::var("ZKAPI_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty())
        else {
            eprintln!("LLM_BACKEND=zkapi needs ZKAPI_MODEL (a model the zkapi-clientd serves)");
            return None;
        };
        Some(Groq {
            url: format!("{}/chat/completions", base.trim_end_matches('/')),
            key: None,
            model,
        })
    }

    pub fn chat(&self, messages: &[Value], json: bool) -> Result<String> {
        let mut body = json!({"model": self.model, "temperature": 0, "messages": messages});
        if json {
            body["response_format"] = json!({"type": "json_object"});
        }
        let body = body.to_string().replace('\\', "\\\\").replace('"', "\\\"");
        let mut config = format!("url = \"{}\"\n", self.url);
        if let Some(k) = &self.key {
            config.push_str(&format!("header = \"Authorization: Bearer {k}\"\n"));
        }
        config.push_str(&format!(
            "header = \"Content-Type: application/json\"\ndata-binary = \"{body}\"\n"
        ));
        let mut tries = 0;
        let text = loop {
            let mut child = Command::new("curl")
                .args([
                    "-sS",
                    "--max-time",
                    "180", // the first zkAPI request includes proof generation
                    "--fail-with-body",
                    "--config",
                    "-",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .context("running curl (is it installed?)")?;
            child
                .stdin
                .take()
                .context("curl stdin")?
                .write_all(config.as_bytes())?;
            let out = child.wait_with_output()?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            if out.status.success() {
                break text;
            }
            let err = String::from_utf8_lossy(&out.stderr);
            tries += 1;
            if err.contains("429") && tries < 4 {
                std::thread::sleep(std::time::Duration::from_secs(10));
                continue;
            }
            let detail: String = text.chars().take(300).collect();
            bail!("LLM call failed: {} {detail}", err.trim());
        };
        let v: Value = serde_json::from_str(&text).context("the model's reply is not JSON")?;
        v["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("the model's reply has no message: {}", v["error"]))
    }
}
