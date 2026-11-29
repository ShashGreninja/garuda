//! Wallet-side zkAPI selection, independent of provider settings and inference routing.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::{App, Who};

const MODE_FILE: &str = "zkapi-mode.json";

#[derive(Clone, Debug, Default)]
pub struct ModeState {
    dir: Option<PathBuf>,
    enabled: bool,
    load_error: Option<String>,
}

impl ModeState {
    pub fn load(dir: Option<PathBuf>) -> ModeState {
        let Some(dir) = dir else {
            return ModeState {
                load_error: Some("wallet config directory is unavailable".into()),
                ..ModeState::default()
            };
        };
        let path = dir.join(MODE_FILE);
        let mut state = ModeState {
            dir: Some(dir),
            ..ModeState::default()
        };
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => state.load_error = Some(format!("could not inspect zkAPI mode: {error}")),
            Ok(meta) if !meta.is_file() || meta.mode() & 0o077 != 0 => {
                state.load_error = Some("zkAPI mode file must be a private regular file".into())
            }
            Ok(_) => match fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            {
                Some(value) if value["enabled"].is_boolean() => {
                    state.enabled = value["enabled"].as_bool().unwrap_or(false);
                }
                _ => state.load_error = Some("zkAPI mode file is invalid".into()),
            },
        }
        state
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn set_enabled(&mut self, enabled: bool) -> Result<(), String> {
        let dir = self
            .dir
            .as_ref()
            .ok_or_else(|| "wallet config directory is unavailable".to_string())?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|error| format!("could not create wallet config directory: {error}"))?;
        let metadata = fs::symlink_metadata(dir)
            .map_err(|error| format!("could not inspect wallet config directory: {error}"))?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() || metadata.mode() & 0o077 != 0 {
            return Err("wallet config directory must be a private real directory".into());
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp = dir.join(format!(".{MODE_FILE}.{}.{}.tmp", std::process::id(), stamp));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)
                .map_err(|error| format!("could not create zkAPI mode file: {error}"))?;
            let encoded = serde_json::to_string(&json!({"enabled": enabled}))
                .map_err(|error| format!("could not encode zkAPI mode: {error}"))?;
            file.write_all(encoded.as_bytes())
                .map_err(|error| format!("could not write zkAPI mode file: {error}"))?;
            file.sync_all()
                .map_err(|error| format!("could not sync zkAPI mode file: {error}"))?;
            fs::rename(&temp, dir.join(MODE_FILE))
                .map_err(|error| format!("could not save zkAPI mode: {error}"))?;
            Ok::<(), String>(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
        self.enabled = enabled;
        self.load_error = None;
        Ok(())
    }
}

impl App {
    pub(crate) fn zkapi_start(&mut self) {
        self.zkapi_mode = ModeState::load(self.models.dir.clone());
        if let Some(error) = self.zkapi_mode.load_error() {
            self.say(
                Who::Error,
                format!("{error}; zkAPI mode is off until repaired."),
            );
        }
        if self.zkapi_mode.enabled()
            && let Err(error) = self.start_zkapi_proxy()
        {
            self.say(
                Who::Error,
                format!("zkAPI mode is enabled, but its wallet proxy could not start: {error}"),
            );
        }
        self.refresh_inference_config();
    }

    pub(crate) fn set_zkapi_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.zkapi_mode.set_enabled(enabled)?;
        if enabled && let Err(error) = self.start_zkapi_proxy() {
            let _ = self.zkapi_mode.set_enabled(false);
            return Err(error.to_string());
        }
        self.refresh_inference_config();
        let status = if enabled { "enabled" } else { "disabled" };
        self.flash(format!(
            "zkAPI mode {status}. Inference uses the wallet proxy; zkapi-clientd must be running separately."
        ));
        Ok(())
    }

    fn start_zkapi_proxy(&mut self) -> std::io::Result<()> {
        if self.zkapi_proxy.is_some() {
            return Ok(());
        }
        if self.session.is_none() {
            self.session = Some(crate::helper::Session::new().map_err(|error| {
                std::io::Error::other(format!("creating wallet session: {error}"))
            })?);
        }
        let path = self
            .session
            .as_ref()
            .expect("session initialized")
            .0
            .join("zkapi-proxy.sock");
        let client_socket = crate::zkapi_proxy::client_socket_path();
        let api_key = crate::zkapi_proxy::configured_client_api_key(&client_socket);
        self.zkapi_proxy = Some(crate::zkapi_proxy::Server::bind(
            &path,
            Arc::new(crate::zkapi_proxy::GoClientBackend::new(
                client_socket,
                api_key,
            )),
        )?);
        Ok(())
    }

    fn refresh_inference_config(&mut self) {
        let previous_mode = self.config["inference"]["mode"]
            .as_str()
            .unwrap_or("normal")
            .to_string();
        let next_mode = if self.zkapi_mode.enabled() {
            "zkapi"
        } else {
            "normal"
        };
        let config = self.pipeline_config();
        self.config = config.clone();
        if previous_mode != next_mode && self.pipe.is_some() {
            if self.thinking {
                self.restart = true;
            } else {
                self.restart_pipe();
            }
            if next_mode == "normal" && !self.thinking {
                self.zkapi_proxy = None;
            }
        } else {
            self.set_config(config);
            if next_mode == "normal" && !self.thinking {
                self.zkapi_proxy = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn mode_defaults_off_and_persists_explicit_changes_privately() {
        let dir = std::env::temp_dir().join(format!("wallet-zkapi-mode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut state = ModeState::load(Some(dir.clone()));
        assert!(!state.enabled());
        assert!(state.load_error().is_none());
        state.set_enabled(true).unwrap();
        let file = dir.join(MODE_FILE);
        assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"enabled":true}"#);
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(ModeState::load(Some(dir.clone())).enabled());
        state.set_enabled(false).unwrap();
        assert!(!ModeState::load(Some(dir.clone())).enabled());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn invalid_mode_state_is_not_silently_enabled() {
        let dir =
            std::env::temp_dir().join(format!("wallet-zkapi-mode-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(MODE_FILE), b"not json").unwrap();
        fs::set_permissions(dir.join(MODE_FILE), fs::Permissions::from_mode(0o600)).unwrap();
        let state = ModeState::load(Some(dir.clone()));
        assert!(!state.enabled());
        assert!(state.load_error().is_some());
        let _ = fs::remove_dir_all(dir);
    }
}
