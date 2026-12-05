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
                format!("Repair the wallet's privacy settings: {error}"),
            );
        }
        self.refresh_inference_config();
        self.start_zk_in_background();
    }

    pub(crate) fn start_zk_in_background(&mut self) {
        if !self.zkapi_mode.enabled() || self.zk_starting || self.zkapi_server.is_some() {
            return;
        }
        self.zk_starting = true;
        let tx = self.tx.clone();
        let generation = self.zk_start_generation;
        std::thread::spawn(move || match start_protected_zkapi() {
            Ok(mut manager) => {
                let (alive, stopped) = std::sync::mpsc::channel();
                manager.keep_parent_thread(alive);
                if tx.send(crate::Ev::ZkStart(generation, Ok(manager))).is_ok() {
                    let _ = stopped.recv();
                }
            }
            Err(error) => {
                let _ = tx.send(crate::Ev::ZkStart(generation, Err(error.to_string())));
            }
        });
    }

    pub(crate) fn zk_start_result(
        &mut self,
        generation: u64,
        result: Result<crate::server_manager::ServerManager, String>,
    ) {
        self.zk_starting = false;
        if generation != self.zk_start_generation || !self.zkapi_mode.enabled() {
            drop(result);
            self.start_zk_in_background();
            return;
        }
        let result = result.and_then(|manager| {
            self.zkapi_server = Some(manager);
            self.start_zkapi_proxy().map_err(|e| e.to_string())
        });
        match result {
            Ok(()) => self.say(Who::Note, "zkAPI over Tor is ready."),
            Err(error) => {
                self.zkapi_server = None;
                self.say(
                    Who::Note,
                    format!("Maximum privacy is pending: {error}. Open F7 for setup or retry."),
                );
            }
        }
        self.refresh_inference_config();
    }

    pub(crate) fn finish_zkapi_setup(&mut self) {
        self.zkapi_setup_pending = false;
        if let Some(args) = self.zkapi_terminal.take() {
            self.zkapi_proxy = None;
            self.zkapi_server = None;
            if let Err(error) = run_config_terminal(&args, self.zkapi_mode.enabled()) {
                self.say(Who::Error, format!("zkAPI setup: {error}"));
            }
        }
        self.start_zk_in_background();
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
        #[cfg(target_os = "macos")]
        let client_socket = crate::server_manager::RuntimePaths::resolve()?.client_socket;
        #[cfg(not(target_os = "macos"))]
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

fn loopback_relay(value: &str) -> bool {
    value
        .strip_prefix("socks5://")
        .and_then(|address| address.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|address| address.ip().is_loopback() && address.port() != 0)
}

fn tor_relay() -> std::io::Result<String> {
    let proxy = crate::models::tor_proxy();
    let address = proxy.trim_start_matches("socks5h://");
    let address = address
        .strip_prefix("localhost:")
        .map_or_else(|| address.to_string(), |port| format!("127.0.0.1:{port}"));
    let relay = format!("socks5://{address}");
    if !loopback_relay(&relay) {
        return Err(std::io::Error::other(
            "Configure a numeric loopback address for the Tor proxy",
        ));
    }
    Ok(relay)
}

fn profile_uses_tor(dir: &Path) -> bool {
    fs::read(dir.join("config.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .is_some_and(|value| value["relay_url"].as_str().is_some_and(loopback_relay))
}

fn start_protected_zkapi() -> std::io::Result<crate::server_manager::ServerManager> {
    use crate::server_manager::{RuntimePaths, ServerManager, UdsReadiness, components_ready};
    let paths = RuntimePaths::resolve()?;
    paths.prepare()?;
    let (client, walletd) = components_ready(&paths)?;
    if !profile_uses_tor(&paths.config_dir) {
        return Err(std::io::Error::other(
            "zkAPI needs a Tor relay in its setup",
        ));
    }
    ServerManager::start(
        &client,
        &walletd,
        paths,
        std::time::Duration::from_secs(105),
        &mut UdsReadiness,
    )
}

fn run_config_terminal(args: &[&str], maximum: bool) -> std::io::Result<()> {
    let paths = crate::server_manager::RuntimePaths::resolve()?;
    paths.prepare()?;
    let client = crate::server_manager::client_binary()?;
    let relay = tor_relay()?;
    if maximum && !paths.config_dir.join("config.json").exists() {
        return crate::server_manager::ensure_account(
            &client,
            &paths.config_dir,
            &mut crate::server_manager::UpstreamAccountSetup { relay: &relay },
            true,
        );
    }
    let protected = ["config", "--relay-url", relay.as_str()];
    let args = if maximum && !profile_uses_tor(&paths.config_dir) {
        &protected[..]
    } else {
        args
    };
    let exit = crate::server_manager::open_config_terminal(&client, &paths.config_dir, args)?;
    if !exit.status.success() {
        return Err(std::io::Error::other(format!(
            "zkapi-clientd setup ended with {}",
            exit.status
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximum_requires_a_loopback_socks_relay() {
        assert!(loopback_relay("socks5://127.0.0.1:9050"));
        assert!(loopback_relay("socks5://[::1]:9150"));
        for route in [
            "",
            "https://example.com",
            "socks5://192.0.2.1:9050",
            "socks5://127.0.0.1:0",
            "socks5://127.0.0.1:9050/path",
        ] {
            assert!(!loopback_relay(route), "{route}");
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
