//! Wallet-side zkAPI selection, independent of provider settings and inference routing.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::{App, Who};

const MODE_FILE: &str = "zkapi-mode.json";

/// The mode file for the zkAPI profile in use. The default profile keeps
/// `zkapi-mode.json`; one chosen with `ZKAPI_CLIENTD_CONFIG_DIR` (the anvil test client, a
/// second account) gets its own file, so turning zkAPI on or off there never changes the
/// main wallet's setting.
pub fn mode_file_name() -> String {
    mode_file_for(std::env::var_os("ZKAPI_CLIENTD_CONFIG_DIR").filter(|v| !v.is_empty()))
}

fn mode_file_for(profile: Option<std::ffi::OsString>) -> String {
    match profile {
        None => MODE_FILE.to_string(),
        some => profile_file_for("zkapi-mode", some),
    }
}

/// `<stem>.json` for the default zkAPI profile, `<stem>-<hash>.json` for one chosen with
/// `ZKAPI_CLIENTD_CONFIG_DIR`, so each profile keeps its own wallet-side files.
pub fn profile_file_name(stem: &str) -> String {
    profile_file_for(
        stem,
        std::env::var_os("ZKAPI_CLIENTD_CONFIG_DIR").filter(|v| !v.is_empty()),
    )
}

fn profile_file_for(stem: &str, profile: Option<std::ffi::OsString>) -> String {
    match profile {
        None => format!("{stem}.json"),
        Some(dir) => {
            use std::os::unix::ffi::OsStrExt;
            // FNV-1a: stable across builds, unlike std's hasher.
            let hash = (dir.as_bytes().iter()).fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
                (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
            });
            format!("{stem}-{hash:016x}.json")
        }
    }
}

/// Reads a private (0600, not a symlink) JSON file of the wallet config dir. `Ok(None)` when
/// it doesn't exist.
pub fn read_private_json(dir: &Path, file: &str) -> Result<Option<Value>, String> {
    let path = dir.join(file);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("could not inspect {file}: {error}")),
        Ok(meta) if !meta.is_file() || meta.mode() & 0o077 != 0 => {
            Err(format!("{file} must be a private regular file"))
        }
        Ok(_) => fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .map(Some)
            .ok_or_else(|| format!("{file} is invalid")),
    }
}

/// Writes `value` to `dir/file` atomically with mode 0600, in a private (0700) directory.
pub fn write_private_json(dir: &Path, file: &str, value: &Value) -> Result<(), String> {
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
    let temp = dir.join(format!(".{file}.{}.{stamp}.tmp", std::process::id()));
    let result = (|| {
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|error| format!("could not create {file}: {error}"))?;
        let encoded = serde_json::to_string(value)
            .map_err(|error| format!("could not encode {file}: {error}"))?;
        out.write_all(encoded.as_bytes())
            .map_err(|error| format!("could not write {file}: {error}"))?;
        out.sync_all()
            .map_err(|error| format!("could not sync {file}: {error}"))?;
        fs::rename(&temp, dir.join(file)).map_err(|error| format!("could not save {file}: {error}"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[derive(Clone, Debug, Default)]
pub struct ModeState {
    dir: Option<PathBuf>,
    file: String,
    enabled: bool,
    load_error: Option<String>,
}

impl ModeState {
    #[cfg(test)]
    pub fn load(dir: Option<PathBuf>) -> ModeState {
        Self::load_file(dir, MODE_FILE.to_string())
    }

    pub fn load_file(dir: Option<PathBuf>, file: String) -> ModeState {
        let Some(dir) = dir else {
            return ModeState {
                load_error: Some("wallet config directory is unavailable".into()),
                ..ModeState::default()
            };
        };
        let path = dir.join(&file);
        let mut state = ModeState {
            dir: Some(dir),
            file,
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
        let temp = dir.join(format!(
            ".{}.{}.{}.tmp",
            self.file,
            std::process::id(),
            stamp
        ));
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
            fs::rename(&temp, dir.join(&self.file))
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
        self.zkapi_mode = ModeState::load_file(self.models.dir.clone(), mode_file_name());
        if let Some(error) = self.zkapi_mode.load_error() {
            self.say(
                Who::Error,
                format!("{error}; zkAPI mode is off until repaired."),
            );
        }
        if self.zkapi_mode.enabled()
            && let Err(error) = self.activate_zkapi(false)
        {
            self.zkapi_start_failed(&error);
        }
        self.refresh_inference_config();
    }

    /// Unfunded (Garuda's "fund later", D203), zkAPI stays on and its proxy still starts: the
    /// pipeline needs the socket to run at all, and remote calls get "backend unavailable"
    /// until the account is funded. Any other failure turns the mode off.
    fn zkapi_start_failed(&mut self, error: &std::io::Error) {
        if needs_funding(error) && self.start_zkapi_proxy().is_ok() {
            self.say(
                Who::Note,
                "zkAPI has no private balance yet: fund it in the zkAPI panel (F7). \
                 Remote models wait until then.",
            );
        } else {
            let _ = self.zkapi_mode.set_enabled(false);
            self.say(
                Who::Error,
                format!("zkAPI could not start; mode was turned off: {error}"),
            );
        }
    }

    pub(crate) fn set_zkapi_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.zkapi_mode.set_enabled(enabled)?;
        if enabled {
            self.zkapi_setup_pending = true;
            self.flash("Starting zkAPI setup and local services…");
            return Ok(());
        }
        self.zkapi_setup_pending = false;
        self.refresh_inference_config();
        self.flash("zkAPI mode disabled.");
        Ok(())
    }

    pub(crate) fn finish_zkapi_setup(&mut self) {
        self.zkapi_setup_pending = false;
        if let Some(args) = self.zkapi_terminal.take() {
            // Upstream's config must not change the wallet state under a running client.
            self.zkapi_proxy = None;
            self.zkapi_server = None;
            if let Err(error) = run_config_terminal(&args) {
                self.say(Who::Error, format!("zkAPI setup: {error}"));
            }
            if !self.zkapi_mode.enabled() {
                self.refresh_inference_config();
                return;
            }
        }
        if !self.zkapi_mode.enabled() {
            return;
        }
        match self.activate_zkapi(true) {
            Ok(()) => {
                self.refresh_inference_config();
                self.say(
                    Who::Note,
                    "zkAPI is ready. The Go client and its companion are running.",
                );
            }
            Err(error) => {
                let _ = self.zkapi_mode.set_enabled(false);
                self.refresh_inference_config();
                self.say(
                    Who::Error,
                    format!("zkAPI setup or startup failed; mode was turned off: {error}"),
                );
            }
        }
    }

    /// Starts the client. With `fund_if_needed` (the user just asked for zkAPI), an account
    /// with no private balance opens upstream's guided funding in a terminal, then the start
    /// is tried once more.
    fn activate_zkapi(&mut self, fund_if_needed: bool) -> std::io::Result<()> {
        if self.zkapi_server.is_none() {
            let paths = crate::server_manager::RuntimePaths::resolve()?;
            paths.prepare()?;
            let (client, walletd) = crate::server_manager::components_ready(&paths)?;
            crate::server_manager::ensure_account(
                &client,
                &paths.config_dir,
                &mut crate::server_manager::UpstreamAccountSetup,
                fund_if_needed,
            )?;
            let start = || {
                crate::server_manager::ServerManager::start(
                    &client,
                    &walletd,
                    paths.clone(),
                    std::time::Duration::from_secs(105),
                    &mut crate::server_manager::UdsReadiness,
                )
            };
            let manager = match start() {
                Err(error) if fund_if_needed && needs_funding(&error) => {
                    let exit = crate::server_manager::open_config_terminal(
                        &client,
                        &paths.config_dir,
                        &["config"],
                    )?;
                    if !exit.status.success() {
                        return Err(std::io::Error::other(format!(
                            "zkAPI funding did not finish ({}); fund it later with F7",
                            exit.status
                        )));
                    }
                    start()?
                }
                other => other?,
            };
            self.zkapi_server = Some(manager);
        }
        if let Err(error) = self.start_zkapi_proxy() {
            self.zkapi_server = None;
            return Err(error);
        }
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
                self.zkapi_server = None;
            }
        } else {
            self.set_config(config);
            if next_mode == "normal" && !self.thinking {
                self.zkapi_proxy = None;
                self.zkapi_server = None;
            }
        }
    }
}

/// The client refused to start for want of a private balance (its log or readiness says so).
fn needs_funding(error: &std::io::Error) -> bool {
    let text = error.to_string();
    text.contains("no private balance") || text.contains("private balance is empty")
}

/// `zkapi-clientd --config-dir <dir> <args>` in a new terminal, waited for.
fn run_config_terminal(args: &[&str]) -> std::io::Result<()> {
    let paths = crate::server_manager::RuntimePaths::resolve()?;
    paths.prepare()?;
    let client = crate::server_manager::client_binary()?;
    let exit = crate::server_manager::open_config_terminal(&client, &paths.config_dir, args)?;
    if exit.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "zkapi-clientd {} ended with {}",
            args.join(" "),
            exit.status
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // tier: unit
    // Garuda's "fund later" leaves zkAPI on with no balance: the pipeline still gets a proxy
    // socket (it refuses to start without one); any other failure turns the mode off.
    // regression: policy-engine I58
    #[test]
    fn an_unfunded_zkapi_still_gives_the_pipeline_a_proxy() {
        let (w, _engine) = std::os::unix::net::UnixStream::pair().unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(w, tx, None);
        let dir = std::env::temp_dir().join(format!("wallet-unfunded-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        app.models.dir = Some(dir.clone());
        app.zkapi_start();
        app.zkapi_mode.set_enabled(true).unwrap();

        app.zkapi_start_failed(&std::io::Error::other("zkapi-clientd: no private balance"));
        assert!(app.zkapi_mode.enabled());
        assert!(app.pipeline_config()["inference"]["proxy_socket"].is_string());

        app.zkapi_start_failed(&std::io::Error::other("companion did not start"));
        assert!(!app.zkapi_mode.enabled());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_an_empty_balance_opens_guided_funding() {
        for (text, yes) in [
            (
                "zkapi-clientd exited during startup (exit status: 1): zkapi-clientd: the zkAPI wallet has no private balance; configure funding.",
                true,
            ),
            (
                "zkAPI services did not become ready: zkAPI account private balance is empty",
                true,
            ),
            (
                "zkAPI account has a pending withdrawal and needs recovery",
                false,
            ),
            (
                "incompatible zkapi-clientd: expected zkapi-clientd 0.1.6, got 0.1.5",
                false,
            ),
        ] {
            assert_eq!(needs_funding(&std::io::Error::other(text)), yes, "{text}");
        }
    }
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
    fn a_test_profile_keeps_its_own_mode_file() {
        let anvil = mode_file_for(Some("/home/u/.config/zkapi-clientd-anvil".into()));
        assert_eq!(mode_file_for(None), MODE_FILE);
        assert_ne!(anvil, MODE_FILE);
        assert_eq!(
            anvil,
            mode_file_for(Some("/home/u/.config/zkapi-clientd-anvil".into()))
        );
        let dir =
            std::env::temp_dir().join(format!("wallet-zkapi-mode-two-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut test = ModeState::load_file(Some(dir.clone()), anvil.clone());
        test.set_enabled(true).unwrap();
        assert!(
            !ModeState::load(Some(dir.clone())).enabled(),
            "the main setting is untouched"
        );
        assert!(ModeState::load_file(Some(dir.clone()), anvil).enabled());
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
