//! The model settings the wallet holds (D136): loaded at startup, edited only in the
//! Preferences card (`prefs.rs`), sent to the pipeline child as its `config`.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::models::Models;
use crate::prefs::{DOCUMENT_FILTERING_FILE, DocumentFiltering};
use crate::{App, Who};

pub struct ModelState {
    pub models: Models,
    /// `~/.config/wallet`; None (tests, or no HOME): changes are kept in memory only.
    pub dir: Option<PathBuf>,
    /// The user saved settings (or a file was there): until then only `/` commands run.
    pub saved: bool,
    /// The file couldn't be read: it is moved to `models.json.bad` before the next save.
    pub bad: bool,
}

impl ModelState {
    /// Initial model choices. Startup checks whether the user has saved them.
    pub fn new() -> ModelState {
        ModelState {
            models: Models::default(),
            dir: None,
            saved: true,
            bad: false,
        }
    }

    /// Why the models can't run yet; Ok once both roles can.
    pub fn ready(&self) -> Result<(), String> {
        self.ready_for_mode(false)
    }

    pub fn ready_for_mode(&self, zkapi: bool) -> Result<(), String> {
        if !self.saved {
            return Err("not picked yet".into());
        }
        if zkapi {
            for role in 0..2 {
                let model = self.models.role(role).unwrap_or(&self.models.planner);
                if model.model.trim().is_empty() || model.model.chars().count() > 200 {
                    return Err(format!(
                        "{} model name is invalid",
                        crate::models::ROLE_NAMES[role]
                    ));
                }
            }
            return Ok(());
        }
        for r in 0..2 {
            self.models.runnable(r, self.dir.as_deref())?;
        }
        Ok(())
    }
}

impl App {
    pub(crate) fn models_ready(&self) -> Result<(), String> {
        if self.zkapi_mode.load_error().is_some() {
            return Err("choose a privacy mode in Preferences to repair its settings".into());
        }
        self.models.ready_for_mode(self.zkapi_mode.enabled())
    }

    pub(crate) fn pipeline_config(&self) -> Value {
        let safety = self.document_filtering().level();
        let payer = if self.assistant_reads {
            json!(self.payer)
        } else {
            Value::Null
        };
        let mut models = self.models.models.clone();
        models.tor = self.privacy().tor();
        let mut config = models.to_config(self.models.dir.as_deref(), safety, &payer);
        if self.zkapi_mode.enabled() {
            // Keep role backends, but leave the direct-provider credentials out of the child.
            config["remote"] = json!({});
            if let Some(object) = config.as_object_mut() {
                object.remove("proxy");
            }
        }
        let proxy_socket = self
            .zkapi_proxy
            .as_ref()
            .map(|server| server.path().to_string_lossy().into_owned())
            .or_else(|| {
                self.session.as_ref().map(|session| {
                    session
                        .0
                        .join("zkapi-proxy.sock")
                        .to_string_lossy()
                        .into_owned()
                })
            });
        config["inference"] = json!({
            "mode": if self.zkapi_mode.enabled() { "zkapi" } else { "normal" },
            "proxy_socket": if self.zkapi_mode.enabled() { proxy_socket } else { None },
        });
        config
    }

    /// At startup: the saved settings (an MVP04 file is converted), else nothing until the
    /// user picks models in Preferences; the Getting started list on Home says so.
    pub(crate) fn models_start(&mut self, dir: Option<PathBuf>) {
        let Some(d) = dir else {
            return self.say(
                Who::Error,
                "Neither XDG_CONFIG_HOME nor HOME is set: model settings won't be saved.",
            );
        };
        self.assistant_reads = match crate::zkapi::read_private_json(&d, "assistant-reads.json") {
            Ok(None) => true,
            Ok(Some(value)) if value.is_boolean() => value == true,
            _ => {
                self.say(
                    Who::Error,
                    "Repair the assistant reads setting in Preferences. Assistant reads are off.",
                );
                false
            }
        };
        match crate::zkapi::read_private_json(&d, DOCUMENT_FILTERING_FILE) {
            Ok(None) => {}
            Ok(Some(value))
                if value
                    .as_str()
                    .and_then(DocumentFiltering::from_level)
                    .is_some() =>
            {
                self.config["safety"] = value;
            }
            _ => {
                self.config["safety"] = json!(DocumentFiltering::default().level());
                self.say(
                    Who::Error,
                    "Could not load document filtering. Enhanced is active.",
                );
            }
        }
        self.models.dir = Some(d.clone());
        self.models.saved = false;
        match Models::load(&d) {
            Ok(Some(m)) => {
                self.models.models = m;
                self.models.saved = true;
                self.send_models();
            }
            Ok(None) => {}
            Err(e) => {
                self.say(
                    Who::Error,
                    format!("{e:#}. It is kept as models.json.bad when new settings are saved."),
                );
                self.models.bad = true;
            }
        }
    }

    /// Saves the settings (setting a bad file aside first) and sends them to the pipeline.
    pub(crate) fn save_models(&mut self) -> Result<(), String> {
        if let Some(d) = self.models.dir.clone() {
            let f = d.join("models.json");
            if self.models.bad {
                let _ = std::fs::rename(&f, f.with_extension("json.bad"));
                self.models.bad = false;
            }
            self.models.models.save(&d).map_err(|e| format!("{e:#}"))?;
        }
        self.models.saved = true;
        self.send_models();
        Ok(())
    }

    /// The settings as `config`, to the child (started now if it can, restarted if it needs
    /// another port).
    pub(crate) fn send_models(&mut self) {
        let c = self.pipeline_config();
        self.set_config(c);
        if self.models_ready().is_ok() && self.pipe_ready() {
            self.maybe_start_onboarding();
        }
    }

    pub(crate) fn request_privacy(&mut self, mode: crate::prefs::Privacy) {
        if self.thinking || self.privacy_change.is_some() {
            return self.flash("Finish the current request before changing privacy mode.");
        }
        if self.models.dir.is_none() {
            return self.flash("Wallet config directory is unavailable.");
        }
        let Some(ready) = &self.ready else {
            return self.flash("Wait for the engine to connect.");
        };
        if ready.tor == mode.tor() {
            return self.apply_privacy(mode);
        }
        let id = self.send(crate::Kind::Submit, |id| engine_proto::ToEngine::Submit {
            id,
            request: json!({"intent": "preferences", "tor": mode.tor(), "requested_at": crate::now()}),
            attachments: Vec::new(),
        });
        self.privacy_change = Some((id, mode));
    }

    pub(crate) fn apply_privacy(&mut self, mode: crate::prefs::Privacy) {
        let enabled = mode == crate::prefs::Privacy::Maximum;
        let old_tor = self.models.models.tor;
        self.models.models.tor = mode.tor();
        let result = (|| {
            if self.models.saved {
                let dir = self
                    .models
                    .dir
                    .as_deref()
                    .ok_or("Wallet config directory is unavailable")?;
                self.models.models.save(dir).map_err(|e| e.to_string())?;
            }
            self.zkapi_mode.set_enabled(enabled)?;
            Ok::<_, String>(())
        })();
        if let Err(error) = result {
            self.models.models.tor = old_tor;
            if self.models.saved
                && let Some(dir) = &self.models.dir
            {
                let _ = self.models.models.save(dir);
            }
            self.pipe = None;
            self.set_config(self.pipeline_config());
            return self.flash(format!("Could not save the privacy mode: {error}"));
        }
        self.zk_start_generation = self.zk_start_generation.wrapping_add(1);
        self.zkapi_setup_pending = false;
        self.zkapi_proxy = None;
        self.zkapi_server = None;
        self.pipe = None;
        self.pipe_tried = false;
        self.set_config(self.pipeline_config());
        if enabled {
            self.start_zk_in_background();
            self.flash("Maximum selected. Open zkAPI setup and status if setup is needed.");
        } else {
            self.flash("Privacy mode saved.");
        }
    }

    pub(crate) fn change_assistant_reads(&mut self, on: bool) {
        if self.thinking
            || !self.queue.is_empty()
            || self
                .pending
                .values()
                .any(|request| matches!(request, crate::Kind::Cond(_) | crate::Kind::Relay(_, _)))
        {
            return self.flash("Finish the current request before changing assistant reads.");
        }
        if self.assistant_reads == on {
            return;
        }
        let Some(dir) = self.models.dir.as_deref() else {
            return self.flash("Wallet config directory is unavailable.");
        };
        if let Err(error) =
            crate::zkapi::write_private_json(dir, "assistant-reads.json", &json!(on))
        {
            return self.flash(format!("Could not save assistant reads: {error}"));
        }
        self.assistant_reads = on;
        self.pipe = None;
        self.pipe_tried = false;
        self.results.clear();
        self.set_config(self.pipeline_config());
        self.flash(if on {
            "The assistant may now read wallet data."
        } else {
            "The assistant's wallet reads are off."
        });
    }

    pub(crate) fn assistant_ready(&self) -> Option<Value> {
        let mut ready = self.last_ready.clone()?;
        if !self.assistant_reads {
            ready["payers"] = json!([]);
            ready["cancel_due"] = json!([]);
            ready["pipeline_reads"] = json!(false);
        }
        Some(ready)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn a_bad_file_is_set_aside_and_nothing_runs_until_models_are_saved() {
        let (w, _engine) = UnixStream::pair().unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(w, tx, None);
        app.models_start(None);
        assert!(app.models.dir.is_none());
        assert!(
            app.log
                .iter()
                .any(|(w, t)| *w == Who::Error && t.contains("won't be saved"))
        );

        let dir = std::env::temp_dir().join(format!("wallet-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("models.json"), "{not json").unwrap();
        app.models_start(Some(dir.clone()));
        assert!(app.models.bad);
        assert_eq!(app.models.ready(), Err("not picked yet".into()));
        assert!(
            app.log
                .iter()
                .any(|(w, t)| *w == Who::Error && t.contains("models.json.bad"))
        );

        crate::models::save_key(&dir, "openrouter", "test-key").unwrap();
        app.save_models().unwrap();
        assert!(!app.models.bad && app.models.ready().is_ok());
        assert_eq!(
            std::fs::read_to_string(dir.join("models.json.bad")).unwrap(),
            "{not json"
        );
        // What was saved loads at the next start.
        app.models_start(Some(dir.clone()));
        assert!(app.models.saved && !app.models.bad);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
