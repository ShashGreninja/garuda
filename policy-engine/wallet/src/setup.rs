//! The model settings the wallet holds (D136): loaded at startup, edited only in the
//! Preferences card (`prefs.rs`), sent to the pipeline child as its `config`.

use std::path::PathBuf;

use ratatui::style::{Color, Style};
use ratatui::text::Span;

use crate::models::Models;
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
    /// Tests: the local model, as if saved.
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
        if !self.saved {
            return Err("not picked yet".into());
        }
        for r in 0..2 {
            self.models.runnable(r, self.dir.as_deref())?;
        }
        Ok(())
    }
}

impl App {
    /// At startup: the saved settings (an MVP04 file is converted), else nothing until the
    /// user picks models in Preferences; the Getting started list on Home says so.
    pub(crate) fn models_start(&mut self, dir: Option<PathBuf>) {
        let Some(d) = dir else {
            return self.say(
                Who::Error,
                "Neither XDG_CONFIG_HOME nor HOME is set: model settings won't be saved.",
            );
        };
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
        self.models.saved = true;
        if let Some(d) = self.models.dir.clone() {
            let f = d.join("models.json");
            if self.models.bad {
                let _ = std::fs::rename(&f, f.with_extension("json.bad"));
                self.models.bad = false;
            }
            self.models.models.save(&d).map_err(|e| format!("{e:#}"))?;
        }
        self.send_models();
        Ok(())
    }

    /// The settings as `config`, to the child (started now if it can, restarted if it needs
    /// another port).
    pub(crate) fn send_models(&mut self) {
        let safety = self.config["safety"]
            .as_str()
            .unwrap_or("medium")
            .to_string();
        let payer = self.config["default_payer"].clone();
        let c = (self.models.models).to_config(self.models.dir.as_deref(), &safety, &payer);
        self.set_config(c);
        if self.models.ready().is_ok() && self.pipe_ready() {
            self.maybe_start_onboarding();
        }
    }

    /// The status line's model part: red where a role goes remote.
    pub(crate) fn model_badge(&self) -> Vec<Span<'static>> {
        if self.models.ready().is_err() {
            return vec![Span::raw(" · models: not set (F6)")];
        }
        (self.models.models.badge().into_iter())
            .map(|(text, remote)| {
                let style = if remote {
                    Style::new().fg(Color::White).bg(Color::Red)
                } else {
                    Style::new()
                };
                Span::styled(format!(" · {text}"), style)
            })
            .collect()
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
