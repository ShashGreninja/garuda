//! Local-development account setup and lifecycle for zkapi-clientd.
//!
//! The Go client owns its walletd child. This module starts and reaps only the Go process.

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const EXPECTED_CLIENT_VERSION: &str = "zkapi-clientd 0.1.6";
/// The private log the Go client writes to, in its config directory: the wallet shows its
/// last line when the client fails (it never holds prompts or responses).
pub const CLIENT_LOG: &str = "clientd.log";
const SETUP_WRAPPER: &str = r#"
bin=$1 dir=$2 status=$3 started=$4
shift 4
: > "$started"
"$bin" --config-dir "$dir" "$@"
result=$?
printf '%s\n' "$result" > "$status"
printf '\nSetup finished (exit %s). Press Enter to close this terminal.\n' "$result"
IFS= read -r _ || :
exit "$result"
"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimePaths {
    pub config_dir: PathBuf,
    pub client_socket: PathBuf,
    pub wallet_socket: PathBuf,
}

#[cfg(target_os = "macos")]
fn default_macos_config_dir(home: &Path) -> io::Result<PathBuf> {
    let native = home.join("Library/Application Support");
    for base in [&native, &home.join(".config")] {
        for name in ["zkapi-clientd", "oa-chat"] {
            let dir = base.join(name);
            match fs::symlink_metadata(&dir) {
                Ok(_) => return Ok(dir),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(native.join("zkapi-clientd"))
}

fn config_dir_in(base: &Path) -> io::Result<PathBuf> {
    let current = base.join("zkapi-clientd");
    let legacy = base.join("oa-chat");
    let exists = |path: &Path| match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    let current_exists = exists(&current)?;
    let legacy_exists = exists(&legacy)?;
    Ok(if current_exists || !legacy_exists {
        current
    } else {
        legacy
    })
}

impl RuntimePaths {
    pub fn resolve() -> io::Result<Self> {
        let config_dir = if let Some(path) =
            env::var_os("ZKAPI_CLIENTD_CONFIG_DIR").filter(|v| !v.is_empty())
        {
            PathBuf::from(path)
        } else if let Some(path) = env::var_os("OA_CHAT_CONFIG_DIR").filter(|v| !v.is_empty()) {
            PathBuf::from(path)
        } else if let Some(base) = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            config_dir_in(&base)?
        } else {
            let home = env::var_os("HOME")
                .ok_or_else(|| io::Error::other("HOME or XDG_CONFIG_HOME is required for zkAPI"))?;
            #[cfg(target_os = "macos")]
            let profile = default_macos_config_dir(Path::new(&home))?;
            #[cfg(not(target_os = "macos"))]
            let profile = config_dir_in(&Path::new(&home).join(".config"))?;
            profile
        };
        let config_dir = if config_dir.is_absolute() {
            config_dir
        } else {
            env::current_dir()?.join(config_dir)
        };
        let paths = Self {
            client_socket: config_dir.join("clientd.sock"),
            wallet_socket: config_dir.join("walletd.sock"),
            config_dir,
        };
        if let Some(override_path) = env::var_os("ZKAPI_CLIENTD_SOCKET") {
            let override_path = PathBuf::from(override_path);
            let override_path = if override_path.is_absolute() {
                override_path
            } else {
                env::current_dir()?.join(override_path)
            };
            if override_path != paths.client_socket {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "ZKAPI_CLIENTD_SOCKET must match the configured zkapi-clientd clientd.sock path",
                ));
            }
        }
        Ok(paths)
    }

    pub fn prepare(&self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        let path_capacity = 104;
        #[cfg(not(target_os = "macos"))]
        let path_capacity = 108;
        if self.client_socket.as_os_str().as_encoded_bytes().len() >= path_capacity
            || self.wallet_socket.as_os_str().as_encoded_bytes().len() >= path_capacity
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zkAPI config directory path is too long for its UDS sockets",
            ));
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.config_dir)?;
        let metadata = fs::symlink_metadata(&self.config_dir)?;
        if !metadata.is_dir()
            || metadata.file_type().is_symlink()
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "zkAPI config/runtime directory must be a private owner-owned directory (0700)",
            ));
        }
        for path in [&self.client_socket, &self.wallet_socket] {
            if let Ok(metadata) = fs::symlink_metadata(path)
                && !metadata.file_type().is_socket()
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "zkAPI socket path collides with a non-socket: {}",
                        path.display()
                    ),
                ));
            }
            // The listeners own stale-socket validation and inode-safe cleanup. Never
            // unlink a socket here; an active/foreign socket must remain untouched.
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountStatus {
    Configured,
    NotConfigured,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetupExit {
    pub status: ExitStatus,
    pub cancelled: bool,
}

/// Injectable boundary for the upstream status command and visible interactive setup.
pub trait AccountSetup {
    fn status(&mut self, binary: &Path, config_dir: &Path) -> io::Result<AccountStatus>;
    fn launch_interactive(&mut self, binary: &Path, config_dir: &Path) -> io::Result<SetupExit>;
}

pub struct UpstreamAccountSetup<'a> {
    pub relay: &'a str,
}

impl AccountSetup for UpstreamAccountSetup<'_> {
    fn status(&mut self, binary: &Path, config_dir: &Path) -> io::Result<AccountStatus> {
        let output = Command::new(binary)
            .arg("--config-dir")
            .arg(config_dir)
            .args(["config", "--status"])
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "zkapi-clientd config --status failed (exit {})",
                output.status
            )));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout
            .lines()
            .any(|line| line.trim() == "Configuration: not configured.")
        {
            return Ok(AccountStatus::NotConfigured);
        }
        if stdout
            .lines()
            .any(|line| line.trim() == "Configuration: saved.")
        {
            return Ok(AccountStatus::Configured);
        }
        Err(io::Error::other(
            "zkapi-clientd returned an unrecognized configuration status",
        ))
    }

    fn launch_interactive(&mut self, binary: &Path, config_dir: &Path) -> io::Result<SetupExit> {
        open_config_terminal(
            binary,
            config_dir,
            &["config", "--network", "sepolia", "--relay-url", self.relay],
        )
    }
}

/// Runs `zkapi-clientd --config-dir <dir> <args>` in a new terminal window and waits for it
/// to finish: first setup (`config --edit`), guided funding and recovery (`config`), the
/// network (`config --edit`) and the wallet menu (`config --menu`). With no desktop session
/// or no known terminal emulator (SSH, a headless box), it runs in the wallet's own
/// terminal instead; the caller has already suspended the TUI.
pub fn open_config_terminal(
    binary: &Path,
    config_dir: &Path,
    args: &[&str],
) -> io::Result<SetupExit> {
    config_terminal(binary, config_dir, args, true)
}

/// Native messaging owns stdin and stdout. An interactive client must have a separate terminal.
pub fn config_terminal(
    binary: &Path,
    config_dir: &Path,
    args: &[&str],
    allow_current: bool,
) -> io::Result<SetupExit> {
    let desktop = ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|v| env::var_os(v).is_some_and(|v| !v.is_empty()));
    let terminal = match find_terminal_emulator() {
        Ok(terminal) if desktop => terminal,
        _ if allow_current => return run_config_here(binary, config_dir, args),
        _ => {
            return Err(io::Error::other(
                "A desktop terminal is required for zkAPI setup.",
            ));
        }
    };
    {
        let (state_dir, status_path, started_path) = setup_status_files()?;

        let mut command = Command::new(&terminal.program);
        command.args(&terminal.args);
        // Terminals such as gnome-terminal start the window from their own server, so it
        // doesn't inherit this process's environment. Pass the anvil test build's deployment
        // file explicitly (a path, never a secret); without it that client can't start.
        if let Some(manifest) = env::var_os("ZKAPI_ANVIL_MANIFEST") {
            let mut pair = std::ffi::OsString::from("ZKAPI_ANVIL_MANIFEST=");
            pair.push(manifest);
            command.arg("env").arg(pair);
        }
        command
            .arg("/bin/sh")
            .arg("-c")
            .arg(SETUP_WRAPPER)
            .arg("zkapi-setup")
            .arg(binary)
            .arg(config_dir)
            .arg(&status_path)
            .arg(&started_path)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut launcher = command.spawn().map_err(|error| {
            let _ = fs::remove_dir_all(&state_dir);
            io::Error::new(
                error.kind(),
                format!("could not open zkAPI setup in a new terminal: {error}"),
            )
        })?;

        // Terminal applications commonly return after asking their desktop
        // session to open a window. Wait for the command's private status file,
        // not for the terminal launcher process, to know setup has finished.
        let result = wait_for_setup_status(&status_path, &started_path, &mut launcher);
        let _ = fs::remove_dir_all(&state_dir);
        let status = result?;
        Ok(SetupExit {
            status: ExitStatus::from_raw(i32::from(status) << 8),
            cancelled: false,
        })
    }
}

/// The same command in this terminal, with the user's own stdin and stdout.
fn run_config_here(binary: &Path, config_dir: &Path, args: &[&str]) -> io::Result<SetupExit> {
    println!(
        "\nzkAPI: running `zkapi-clientd {}` here (no desktop terminal available).\n",
        args.join(" ")
    );
    let status = Command::new(binary)
        .arg("--config-dir")
        .arg(config_dir)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()?;
    println!("\nSetup finished ({status}). Press Enter to return to the wallet.");
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    Ok(SetupExit {
        status,
        cancelled: false,
    })
}

fn wait_for_setup_status(
    status_path: &Path,
    started_path: &Path,
    launcher: &mut Child,
) -> io::Result<u8> {
    let mut dispatcher_exited_at = None;
    loop {
        match fs::symlink_metadata(status_path) {
            Ok(metadata) if metadata.len() > 0 => {
                if !metadata.is_file()
                    || metadata.file_type().is_symlink()
                    || metadata.permissions().mode() & 0o077 != 0
                    || metadata.uid() != unsafe { libc::geteuid() }
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "zkAPI setup status file is not private and owner-owned",
                    ));
                }
                return fs::read_to_string(status_path)?
                    .trim()
                    .parse::<u8>()
                    .map_err(|_| io::Error::other("zkAPI setup returned an invalid exit status"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if let Some(status) = launcher.try_wait()? {
            // Desktop terminal launchers may return after dispatching a window.
            // A failed dispatch is fatal; successful dispatches are followed by
            // the setup status file written after the command exits.
            if !status.success() {
                return Err(io::Error::other(format!(
                    "terminal launcher exited before zkAPI setup started ({status})"
                )));
            }
            let exited_at = *dispatcher_exited_at.get_or_insert_with(Instant::now);
            if fs::symlink_metadata(started_path).is_err()
                && exited_at.elapsed() > Duration::from_secs(10)
            {
                return Err(io::Error::other(
                    "terminal launcher did not open the zkAPI setup command",
                ));
            }
        }
        thread::sleep(POLL_INTERVAL);
    }
}

struct TerminalEmulator {
    program: PathBuf,
    args: Vec<&'static str>,
}

fn find_terminal_emulator() -> io::Result<TerminalEmulator> {
    let path = env::var_os("PATH").unwrap_or_default();
    for name in [
        "ptyxis",
        "gnome-terminal",
        "konsole",
        "xfce4-terminal",
        "x-terminal-emulator",
    ] {
        let Some(args) = terminal_args(name) else {
            continue;
        };
        if let Some(program) = env::split_paths(&path)
            .map(|directory| directory.join(name))
            .find(|candidate| {
                fs::metadata(candidate).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
        {
            return Ok(TerminalEmulator { program, args });
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no supported terminal emulator found (install Ptyxis, GNOME Terminal, Konsole, or Xfce Terminal)",
    ))
}

fn terminal_args(name: &str) -> Option<Vec<&'static str>> {
    match name {
        // Ptyxis' --execute takes one command-line string; -- is its documented
        // argv-preserving form and matches the arguments appended by the caller.
        "ptyxis" => Some(vec!["--new-window", "--"]),
        "gnome-terminal" => Some(vec!["--wait", "--"]),
        "konsole" => Some(vec!["--separate", "--wait", "-e"]),
        "xfce4-terminal" => Some(vec!["--disable-server", "--wait", "--execute"]),
        "x-terminal-emulator" => Some(vec!["-e"]),
        _ => None,
    }
}

fn setup_status_files() -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let base = env::temp_dir();
    for attempt in 0..32u32 {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let directory = base.join(format!(
            "zkapi-setup-{}-{stamp}-{attempt}",
            std::process::id()
        ));
        match fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {
                let status = directory.join("exit-status");
                let started = directory.join("started");
                for path in [&status, &started] {
                    if let Err(error) = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(path)
                    {
                        let _ = fs::remove_dir_all(&directory);
                        return Err(error);
                    }
                }
                return Ok((directory, status, started));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a private zkAPI setup status directory",
    ))
}

/// Runs setup only for the upstream's explicit not-configured result, then verifies again.
pub fn ensure_account(
    binary: &Path,
    config_dir: &Path,
    setup: &mut impl AccountSetup,
    open_setup: bool,
) -> io::Result<()> {
    match setup.status(binary, config_dir)? {
        AccountStatus::Configured => Ok(()),
        // At launch the wallet doesn't set zkAPI up: Garuda does, at install (D230).
        AccountStatus::NotConfigured if !open_setup => Err(io::Error::other(
            "zkAPI isn't set up: run garuda again and choose enhanced privacy, or zkapi-clientd config",
        )),
        AccountStatus::NotConfigured => {
            let exit = setup.launch_interactive(binary, config_dir)?;
            if exit.cancelled {
                return Err(io::Error::other("zkAPI setup was cancelled"));
            }
            if !exit.status.success() {
                return Err(io::Error::other(format!(
                    "zkAPI setup did not complete successfully ({})",
                    exit.status
                )));
            }
            if setup.status(binary, config_dir)? != AccountStatus::Configured {
                return Err(io::Error::other(
                    "zkAPI setup exited successfully, but the account is still not configured",
                ));
            }
            Ok(())
        }
    }
}

pub trait ReadinessProbe {
    fn check(&mut self, paths: &RuntimePaths) -> io::Result<()>;
}

pub struct UdsReadiness;
/// Authenticated service readiness for funding and recovery, including unfunded accounts.
#[allow(dead_code)] // Used by the native host, which includes this module by path.
pub struct UdsAdminReadiness;

impl ReadinessProbe for UdsReadiness {
    fn check(&mut self, paths: &RuntimePaths) -> io::Result<()> {
        check_uds_readiness(paths, true)
    }
}

impl ReadinessProbe for UdsAdminReadiness {
    fn check(&mut self, paths: &RuntimePaths) -> io::Result<()> {
        check_uds_readiness(paths, false)
    }
}

fn check_uds_readiness(paths: &RuntimePaths, inference: bool) -> io::Result<()> {
    verify_socket(&paths.client_socket).map_err(|error| {
        io::Error::other(format!("zkapi-clientd API socket is not ready: {error}"))
    })?;
    verify_socket(&paths.wallet_socket).map_err(|error| {
        io::Error::other(format!(
            "zkapi-walletd companion socket is not ready: {error}"
        ))
    })?;
    let health = request(&paths.client_socket, "GET", "/healthz", None).map_err(|error| {
        io::Error::other(format!("zkapi-clientd API readiness check failed: {error}"))
    })?;
    if health.0 != 200 || !health.1.contains("\"status\":\"ok\"") {
        return Err(io::Error::other("zkapi-clientd health check was not ready"));
    }

    let config_path = paths.config_dir.join("config.json");
    let config_meta = fs::symlink_metadata(&config_path)?;
    if !config_meta.is_file()
        || config_meta.file_type().is_symlink()
        || config_meta.permissions().mode() & 0o077 != 0
        || config_meta.uid() != unsafe { libc::geteuid() }
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "zkapi-clientd config.json must be a private owner-owned regular file",
        ));
    }
    let profile = fs::read(config_path)?;
    let profile: serde_json::Value = serde_json::from_slice(&profile)
        .map_err(|_| io::Error::other("zkapi-clientd config.json is invalid"))?;
    let token = profile["zkapi"]["bridge_token"]
        .as_str()
        .filter(|token| token.len() >= 32 && !token.contains(['\r', '\n']))
        .ok_or_else(|| io::Error::other("zkapi bridge token is missing or invalid"))?;
    let status =
        request(&paths.wallet_socket, "GET", "/oa/v1/status", Some(token)).map_err(|error| {
            io::Error::other(format!(
                "zkapi-walletd companion readiness check failed: {error}"
            ))
        })?;
    if status.0 != 200 {
        return Err(io::Error::other(format!(
            "zkapi-walletd status check returned HTTP {}",
            status.0
        )));
    }
    let status: serde_json::Value = serde_json::from_str(&status.1)
        .map_err(|_| io::Error::other("zkapi-walletd returned invalid status JSON"))?;
    let expected_chain = match profile["zkapi"]["network"].as_str() {
        Some("mainnet") | None => 1,
        Some("sepolia") => 11155111,
        // The local anvil test client (~/zkapi-anvil-test): no OA verifier exists
        // there, so it is the one network whose walletd may run without one.
        Some("anvil") => crate::zkapi_admin::ANVIL,
        Some(_) => return Err(io::Error::other("zkapi network setting is unsupported")),
    };
    let verifier_required = expected_chain != crate::zkapi_admin::ANVIL;
    if status["bridge_version"] != 4
        || status["mode"] != "direct_openrouter"
        || status["require_oa_org_key_source"] != verifier_required
        || status["chain_id"] != expected_chain
    {
        return Err(io::Error::other(
            "zkapi-walletd policy readiness check failed",
        ));
    }
    let wallet =
        request(&paths.wallet_socket, "GET", "/wallet/status", Some(token)).map_err(|error| {
            io::Error::other(format!(
                "zkapi-walletd account readiness check failed: {error}"
            ))
        })?;
    if wallet.0 != 200 {
        return Err(io::Error::other(format!(
            "zkapi-walletd account readiness returned HTTP {}",
            wallet.0
        )));
    }
    let wallet: serde_json::Value = serde_json::from_str(&wallet.1)
        .map_err(|_| io::Error::other("zkapi-walletd returned invalid account status"))?;
    let has_note = wallet["has_note"]
        .as_bool()
        .ok_or_else(|| io::Error::other("zkapi-walletd account status is incomplete"))?;
    let pending_request = wallet["pending_request"]
        .as_bool()
        .ok_or_else(|| io::Error::other("zkapi-walletd account status is incomplete"))?;
    let note = if has_note {
        let note = wallet["note"]
            .as_object()
            .ok_or_else(|| io::Error::other("zkapi-walletd active account note is missing"))?;
        let id = note
            .get("note_id")
            .and_then(serde_json::Value::as_u64)
            .filter(|id| *id <= u32::MAX as u64)
            .ok_or_else(|| io::Error::other("zkapi-walletd active account note is invalid"))?;
        let balance = note
            .get("current_balance")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| io::Error::other("zkapi-walletd account balance is invalid"))?;
        Some((id, balance))
    } else {
        if !wallet.get("note").is_none_or(serde_json::Value::is_null) {
            return Err(io::Error::other(
                "zkapi-walletd account status contradicts its active note",
            ));
        }
        None
    };
    let withdrawal = request(
        &paths.wallet_socket,
        "GET",
        "/oa/v1/withdraw/status",
        Some(token),
    )
    .map_err(|error| {
        io::Error::other(format!(
            "zkapi-walletd recovery readiness check failed: {error}"
        ))
    })?;
    if withdrawal.0 != 200 {
        return Err(io::Error::other(format!(
            "zkapi-walletd recovery readiness returned HTTP {}",
            withdrawal.0
        )));
    }
    let withdrawal: serde_json::Value = serde_json::from_str(&withdrawal.1)
        .map_err(|_| io::Error::other("zkapi-walletd returned invalid recovery status"))?;
    let withdrawal_phase = withdrawal["phase"]
        .as_str()
        .ok_or_else(|| io::Error::other("zkapi-walletd recovery status is incomplete"))?;
    let withdrawal_id = withdrawal
        .get("note_id")
        .and_then(serde_json::Value::as_u64);
    let withdrawal_balance = withdrawal
        .get("final_balance")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let withdrawal_pending = match withdrawal_phase {
        "none" => {
            if withdrawal_id.is_some() || !withdrawal_balance.is_empty() {
                return Err(io::Error::other(
                    "zkapi-walletd recovery status contradicts an empty reservation",
                ));
            }
            false
        }
        "reserved" | "complete" => {
            let id = withdrawal_id
                .filter(|id| *id <= u32::MAX as u64)
                .ok_or_else(|| io::Error::other("zkapi-walletd recovery note is invalid"))?;
            let balance = withdrawal_balance
                .parse::<u64>()
                .ok()
                .filter(|balance| balance.to_string() == withdrawal_balance)
                .ok_or_else(|| io::Error::other("zkapi-walletd recovery balance is invalid"))?;
            match withdrawal_phase {
                "reserved" => {
                    if note.is_some_and(|(note_id, note_balance)| {
                        note_id != id || note_balance != balance
                    }) {
                        return Err(io::Error::other(
                            "zkapi-walletd recovery reservation does not match the active note",
                        ));
                    }
                    true
                }
                _ => {
                    if note.is_some_and(|(note_id, _)| note_id == id) {
                        return Err(io::Error::other(
                            "zkapi-walletd account still contains a completed withdrawal note",
                        ));
                    }
                    false
                }
            }
        }
        _ => {
            return Err(io::Error::other(
                "zkapi-walletd recovery phase is unsupported",
            ));
        }
    };
    if inference
        && (withdrawal_pending || !has_note || note.is_none_or(|(_, balance)| balance == 0))
    {
        return Err(io::Error::other(if withdrawal_pending {
            "zkAPI account has a pending withdrawal and needs recovery"
        } else if !has_note {
            "zkAPI account has no private balance; complete account setup"
        } else {
            "zkAPI account private balance is empty"
        }));
    }
    // A pending inference settlement is a supported ready state in upstream's readiness
    // checker; new requests queue until that settlement clears.
    let _ = pending_request;
    Ok(())
}

fn verify_socket(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_socket()
        || metadata.permissions().mode() & 0o777 != 0o600
        || metadata.uid() != unsafe { libc::geteuid() }
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "zkAPI socket is not an owner-owned mode 0600 socket: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

pub(crate) fn request(
    socket: &Path,
    method: &str,
    route: &str,
    token: Option<&str>,
) -> io::Result<(u16, String)> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    write!(
        stream,
        "{method} {route} HTTP/1.1\r\nHost: zkapi-local\r\nConnection: close\r\n"
    )?;
    if let Some(token) = token {
        write!(stream, "Authorization: Bearer {token}\r\n")?;
    }
    stream.write_all(b"\r\n")?;
    let mut response = String::new();
    stream.take(128 * 1024).read_to_string(&mut response)?;
    let (head, body) = response
        .split_once("\r\n\r\n")
        .ok_or_else(|| io::Error::other("invalid zkAPI readiness response"))?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| io::Error::other("invalid zkAPI readiness status"))?;
    Ok((status, body.to_owned()))
}

#[derive(Debug)]
pub struct ServerManager {
    child: Child,
    config_dir: PathBuf,
    parent_thread: Option<std::sync::mpsc::Sender<()>>,
}

/// The last non-empty line of the client's log (its newest error), without the Go logger's
/// date prefix, at most 300 characters. None without a private, owner-owned log.
pub fn last_log_line(config_dir: &Path) -> Option<String> {
    let path = config_dir.join(CLIENT_LOG);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file()
        || meta.permissions().mode() & 0o077 != 0
        || meta.uid() != unsafe { libc::geteuid() }
    {
        return None;
    }
    let text = fs::read(&path).ok()?;
    let text = String::from_utf8_lossy(&text[text.len().saturating_sub(16 * 1024)..]).into_owned();
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    // Go's log prefix: "2026/11/30 12:00:00 message".
    let bytes = line.as_bytes();
    let line = if bytes.len() > 20 && bytes[4] == b'/' && bytes[7] == b'/' && bytes[13] == b':' {
        &line[20..]
    } else {
        line
    };
    Some(line.chars().filter(|c| !c.is_control()).take(300).collect())
}

impl ServerManager {
    pub fn start(
        binary: &Path,
        walletd_binary: &Path,
        paths: RuntimePaths,
        timeout: Duration,
        probe: &mut impl ReadinessProbe,
    ) -> io::Result<Self> {
        let config_dir = paths.config_dir.clone();
        let binary = binary.to_path_buf();
        let walletd_dir = walletd_binary.parent().map(Path::to_path_buf);
        let wallet_pid = unsafe { libc::getpid() };
        let log_path = paths.config_dir.join(CLIENT_LOG);
        Self::start_with(paths, timeout, probe, move || {
            let log = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&log_path)?;
            let mut command = Command::new(binary);
            command
                .arg("--config-dir")
                .arg(&config_dir)
                .arg("serve")
                .env("ZKAPI_CLIENTD_CONFIG_DIR", &config_dir)
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::from(log.try_clone()?))
                .stderr(Stdio::from(log));
            // A wallet crash must not leave the Go client and its supervised companion
            // running as orphans. The Go process handles SIGTERM and shuts down walletd.
            unsafe {
                command.pre_exec(move || {
                    // macOS has no parent-death signal: there the wallet stops the client on
                    // exit (Drop) and a crash can leave it running (INADEQUACIES 97).
                    #[cfg(target_os = "linux")]
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() != wallet_pid {
                        return Err(io::Error::other(
                            "wallet exited while zkapi-clientd was starting",
                        ));
                    }
                    Ok(())
                });
            }
            if let Some(walletd_dir) = walletd_dir {
                let mut paths = vec![walletd_dir];
                if let Some(existing) = env::var_os("PATH") {
                    paths.extend(env::split_paths(&existing));
                }
                command.env("PATH", env::join_paths(paths).map_err(io::Error::other)?);
            }
            command.spawn()
        })
    }

    fn start_with(
        paths: RuntimePaths,
        timeout: Duration,
        probe: &mut impl ReadinessProbe,
        launch: impl FnOnce() -> io::Result<Child>,
    ) -> io::Result<Self> {
        paths.prepare()?;
        for socket in [&paths.client_socket, &paths.wallet_socket] {
            if fs::symlink_metadata(socket).is_ok() && UnixStream::connect(socket).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("zkAPI service is already active: {}", socket.display()),
                ));
            }
        }
        let mut child = launch()?;
        let started = Instant::now();
        let result = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    break Err(io::Error::other(format!(
                        "zkapi-clientd exited during startup ({status}){}",
                        last_log_line(&paths.config_dir)
                            .map(|line| format!(": {line}"))
                            .unwrap_or_default()
                    )));
                }
                Ok(None) => {}
                Err(error) => {
                    stop_child(&mut child);
                    return Err(io::Error::other(format!(
                        "could not monitor zkapi-clientd during startup: {error}"
                    )));
                }
            }
            match probe.check(&paths) {
                Ok(()) => break Ok(()),
                Err(error) if started.elapsed() < timeout => {
                    let _ = error;
                    thread::sleep(POLL_INTERVAL);
                }
                Err(error) => {
                    break Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("zkAPI services did not become ready: {error}"),
                    ));
                }
            }
        };
        if let Err(error) = result {
            stop_child(&mut child);
            return Err(error);
        }
        Ok(Self {
            child,
            config_dir: paths.config_dir.clone(),
            parent_thread: None,
        })
    }

    /// On Linux the parent's death signal is tied to the thread that spawned the process.
    /// Keep a background starter alive until this manager has stopped its child.
    pub fn keep_parent_thread(&mut self, parent: std::sync::mpsc::Sender<()>) {
        self.parent_thread = Some(parent);
    }

    pub fn check_child(&mut self) -> io::Result<()> {
        if let Some(status) = self.child.try_wait()? {
            Err(io::Error::other(format!(
                "zkapi-clientd exited unexpectedly ({status}){}",
                last_log_line(&self.config_dir)
                    .map(|line| format!(": {line}"))
                    .unwrap_or_default()
            )))
        } else {
            Ok(())
        }
    }
}

impl Drop for ServerManager {
    fn drop(&mut self) {
        stop_child(&mut self.child);
        self.parent_thread.take();
    }
}

fn stop_child(child: &mut Child) {
    let pid = child.id() as i32;
    let exited = child.try_wait().ok().flatten().is_some();
    #[cfg(unix)]
    unsafe {
        let _ = libc::kill(-pid, libc::SIGTERM);
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    while Instant::now() < deadline {
        let parent_done = child.try_wait().ok().flatten().is_some() || exited;
        if parent_done && !process_group_exists(pid) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    #[cfg(unix)]
    unsafe {
        let _ = libc::kill(-pid, libc::SIGKILL);
    }
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn process_group_exists(pid: i32) -> bool {
    #[cfg(unix)]
    unsafe {
        if libc::kill(-pid, 0) == 0 {
            return true;
        }
        return std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    }
    #[allow(unreachable_code)]
    false
}

pub fn component_status() -> ComponentStatus {
    let home = env::var_os("HOME").map(PathBuf::from);
    let mut status = component_status_in(env::var_os("PATH").as_deref(), home.as_deref());
    if let Ok(path) = find_binary("ZKAPI_CLIENTD_BIN", "zkapi-clientd") {
        status.client = Some(path);
    }
    if let Ok(paths) = RuntimePaths::resolve()
        && let Ok(bytes) = fs::read(paths.config_dir.join("config.json"))
        && let Ok(profile) = serde_json::from_slice::<serde_json::Value>(&bytes)
    {
        if let Some(binary) = profile["zkapi"]["binary"]
            .as_str()
            .filter(|v| !v.is_empty())
        {
            status.walletd = resolve_command(binary, "zkapi-walletd").ok();
        }
        if let Some(walletd) = status.walletd.clone() {
            status.proof_setup = profile["zkapi"]["proof_setup_dir"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .map(|dir| proof_files_present(&dir))
                .unwrap_or_else(|| proof_assets_present(&walletd));
        }
    } else if let Some(path) = status.walletd.clone() {
        status.proof_setup = proof_assets_present(&path);
    }
    status
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentStatus {
    pub client: Option<PathBuf>,
    pub walletd: Option<PathBuf>,
    pub proof_setup: bool,
}

impl ComponentStatus {
    pub fn display(&self) -> String {
        format!(
            "client {} · walletd {} · proofs {}",
            if self.client.is_some() {
                "found"
            } else {
                "missing"
            },
            if self.walletd.is_some() {
                "found"
            } else {
                "missing"
            },
            if self.proof_setup { "found" } else { "missing" }
        )
    }
}

pub fn components_ready(paths: &RuntimePaths) -> io::Result<(PathBuf, PathBuf)> {
    let client = find_binary("ZKAPI_CLIENTD_BIN", "zkapi-clientd")?;
    verify_client_version(&client)?;
    let profile_path = paths.config_dir.join("config.json");
    let profile = match fs::symlink_metadata(&profile_path) {
        Ok(metadata)
            if metadata.is_file()
                && !metadata.file_type().is_symlink()
                && metadata.permissions().mode() & 0o077 == 0
                && metadata.uid() == unsafe { libc::geteuid() } =>
        {
            let bytes = fs::read(profile_path)?;
            Some(
                serde_json::from_slice::<serde_json::Value>(&bytes)
                    .map_err(|_| io::Error::other("zkapi-clientd config.json is malformed"))?,
            )
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "zkapi-clientd config.json must be a private owner-owned regular file",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if profile
        .as_ref()
        .is_some_and(|v| v["zkapi"]["external_companion"] == true)
    {
        return Err(io::Error::other(
            "zkAPI profile uses an external companion; this wallet requires the Go-managed companion",
        ));
    }
    let configured_binary = profile
        .as_ref()
        .and_then(|v| v["zkapi"]["binary"].as_str())
        .filter(|value| !value.is_empty());
    let walletd = if let Some(binary) = configured_binary {
        resolve_command(binary, "zkapi-walletd")?
    } else {
        resolve_command("zkapi-walletd", "zkapi-walletd")?
    };
    let proof_dir = profile
        .as_ref()
        .and_then(|v| v["zkapi"]["proof_setup_dir"].as_str())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            fs::canonicalize(&walletd)
                .ok()
                .and_then(|p| p.parent().and_then(Path::parent).map(Path::to_path_buf))
                .map(|bundle| bundle.join("share/zkapi-clientd/proof-setup"))
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "zkAPI proof assets are missing"))?;
    if !proof_files_present(&proof_dir) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("zkAPI proof assets are incomplete: {}", proof_dir.display()),
        ));
    }
    Ok((client, walletd))
}

/// The installed `zkapi-clientd`, version-checked, for running its `config` command.
pub fn client_binary() -> io::Result<PathBuf> {
    let client = find_binary("ZKAPI_CLIENTD_BIN", "zkapi-clientd")?;
    verify_client_version(&client)?;
    Ok(client)
}

fn verify_client_version(binary: &Path) -> io::Result<()> {
    let output = Command::new(binary).arg("--version").output()?;
    let reported = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || !client_version_compatible(&reported) {
        return Err(io::Error::other(format!(
            "incompatible zkapi-clientd: expected {EXPECTED_CLIENT_VERSION}, got {}",
            reported.trim()
        )));
    }
    Ok(())
}

fn client_version_compatible(reported: &str) -> bool {
    reported.trim() == EXPECTED_CLIENT_VERSION
}

fn resolve_command(value: &str, default_name: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(value);
    if path.components().count() > 1 || path.is_absolute() {
        return if executable(&path) {
            fs::canonicalize(path)
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("configured {default_name} binary is missing or not executable"),
            ))
        };
    }
    let path = env::var_os("PATH");
    let home = env::var_os("HOME");
    component_search_dirs(path.as_deref(), home.as_deref().map(Path::new))
        .into_iter()
        .map(|dir| dir.join(value))
        .find(|path| executable(path))
        .and_then(|path| fs::canonicalize(path).ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("configured {default_name} binary is missing"),
            )
        })
}

fn find_binary(override_name: &str, name: &str) -> io::Result<PathBuf> {
    if let Some(path) = env::var_os(override_name) {
        let path = PathBuf::from(path);
        if executable(&path) {
            return fs::canonicalize(path);
        }
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{override_name} does not name an executable"),
        ));
    }
    let path = env::var_os("PATH");
    let home = env::var_os("HOME");
    component_search_dirs(path.as_deref(), home.as_deref().map(Path::new))
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|path| executable(path))
        .and_then(|path| fs::canonicalize(path).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{name} is missing")))
}

fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn component_search_dirs(path: Option<&std::ffi::OsStr>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // GUI-launched native hosts may lack the installer's directory on PATH.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    dirs.push(PathBuf::from("/opt/garuda/zkapi/bin"));
    dirs.extend(path.map(env::split_paths).into_iter().flatten());
    if let Some(home) = home {
        dirs.push(home.join(".local/bin"));
    }
    dirs
}

fn component_status_in(path: Option<&std::ffi::OsStr>, home: Option<&Path>) -> ComponentStatus {
    let search = component_search_dirs(path, home);
    let client = search
        .iter()
        .map(|dir| dir.join("zkapi-clientd"))
        .find(|p| executable(p));
    let walletd = search
        .iter()
        .map(|dir| dir.join("zkapi-walletd"))
        .find(|p| executable(p));
    let proof_setup = walletd.as_deref().is_some_and(proof_assets_present);
    ComponentStatus {
        client,
        walletd,
        proof_setup,
    }
}

fn proof_assets_present(walletd: &Path) -> bool {
    let Ok(binary) = fs::canonicalize(walletd) else {
        return false;
    };
    let Some(bundle) = binary.parent().and_then(Path::parent) else {
        return false;
    };
    proof_files_present(&bundle.join("share/zkapi-clientd/proof-setup"))
}

fn proof_files_present(setup: &Path) -> bool {
    [
        "request.pk",
        "request.vk",
        "withdrawal.pk",
        "withdrawal.vk",
        "manifest.json",
    ]
    .iter()
    .all(|name| fs::metadata(setup.join(name)).is_ok_and(|meta| meta.is_file() && meta.len() > 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    struct FakeSetup {
        statuses: Vec<io::Result<AccountStatus>>,
        launched: usize,
        success: bool,
        cancelled: bool,
    }

    impl AccountSetup for FakeSetup {
        fn status(&mut self, _: &Path, _: &Path) -> io::Result<AccountStatus> {
            self.statuses.remove(0)
        }
        fn launch_interactive(&mut self, _: &Path, _: &Path) -> io::Result<SetupExit> {
            self.launched += 1;
            let status = Command::new("sh")
                .args(["-c", if self.success { "exit 0" } else { "exit 1" }])
                .status()?;
            Ok(SetupExit {
                status,
                cancelled: self.cancelled,
            })
        }
    }

    fn fake(statuses: Vec<io::Result<AccountStatus>>, success: bool) -> FakeSetup {
        FakeSetup {
            statuses,
            launched: 0,
            success,
            cancelled: false,
        }
    }

    #[test]
    fn configured_account_skips_setup_and_only_explicit_missing_launches_it() {
        let mut configured = fake(vec![Ok(AccountStatus::Configured)], true);
        ensure_account(Path::new("client"), Path::new("cfg"), &mut configured, true).unwrap();
        assert_eq!(configured.launched, 0);

        let mut missing = fake(
            vec![
                Ok(AccountStatus::NotConfigured),
                Ok(AccountStatus::Configured),
            ],
            true,
        );
        ensure_account(Path::new("client"), Path::new("cfg"), &mut missing, true).unwrap();
        assert_eq!(missing.launched, 1);
    }

    #[test]
    fn setup_failure_cancel_and_failed_reverification_are_errors() {
        let mut failed = fake(vec![Ok(AccountStatus::NotConfigured)], false);
        assert!(ensure_account(Path::new("client"), Path::new("cfg"), &mut failed, true).is_err());
        assert_eq!(failed.launched, 1);

        let mut incomplete = fake(
            vec![
                Ok(AccountStatus::NotConfigured),
                Ok(AccountStatus::NotConfigured),
            ],
            true,
        );
        assert!(
            ensure_account(Path::new("client"), Path::new("cfg"), &mut incomplete, true).is_err()
        );

        let mut cancelled = fake(vec![Ok(AccountStatus::NotConfigured)], true);
        cancelled.cancelled = true;
        assert!(
            ensure_account(Path::new("client"), Path::new("cfg"), &mut cancelled, true).is_err()
        );
        assert_eq!(cancelled.launched, 1);
    }

    // tier: unit
    // At launch a missing profile is an error, not a setup terminal: Garuda sets zkAPI up.
    // regression: policy-engine D230
    #[test]
    fn launch_never_opens_zkapi_setup() {
        let mut missing = fake(vec![Ok(AccountStatus::NotConfigured)], true);
        let error =
            ensure_account(Path::new("client"), Path::new("cfg"), &mut missing, false).unwrap_err();
        assert!(error.to_string().contains("garuda"), "{error}");
        assert_eq!(missing.launched, 0);
    }

    #[test]
    fn status_errors_do_not_trigger_setup() {
        let mut network = fake(
            vec![Err(io::Error::other("temporary service failure"))],
            true,
        );
        assert!(ensure_account(Path::new("client"), Path::new("cfg"), &mut network, true).is_err());
        assert_eq!(network.launched, 0);
    }

    #[test]
    fn the_wrapper_runs_the_client_with_the_config_dir_and_given_arguments() {
        let dir = env::temp_dir().join(format!("zk-wrapper-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("fake-client");
        fs::write(
            &bin,
            "#!/bin/sh\nprintf '%s|' \"$@\" > \"$(dirname \"$0\")/args\"\nexit 3\n",
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let (status, started) = (dir.join("status"), dir.join("started"));
        let out = Command::new("/bin/sh")
            .args(["-c", SETUP_WRAPPER, "zkapi-setup"])
            .arg(&bin)
            .arg("/cfg dir")
            .arg(&status)
            .arg(&started)
            .args(["config", "--edit"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(3),
            "the client's exit status comes back"
        );
        assert_eq!(
            fs::read_to_string(dir.join("args")).unwrap(),
            "--config-dir|/cfg dir|config|--edit|"
        );
        assert_eq!(fs::read_to_string(&status).unwrap().trim(), "3");
        assert!(started.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_last_log_line_is_the_newest_message_without_the_date() {
        let dir = env::temp_dir().join(format!("zk-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(last_log_line(&dir), None);
        let log = dir.join(CLIENT_LOG);
        fs::write(
            &log,
            "Starting\nzkapi-clientd 2026/11/30 12:17:12 Local API service stopped\n\n",
        )
        .unwrap();
        fs::set_permissions(&log, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            last_log_line(&dir),
            None,
            "a log others can read is not trusted"
        );
        fs::set_permissions(&log, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            last_log_line(&dir).unwrap(),
            "zkapi-clientd 2026/11/30 12:17:12 Local API service stopped"
        );
        fs::write(
            &log,
            "2026/11/30 12:17:12 the zkAPI wallet has no private balance\u{1b}[0m\n",
        )
        .unwrap();
        assert_eq!(
            last_log_line(&dir).unwrap(),
            "the zkAPI wallet has no private balance[0m"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_time_setup_opens_the_upstream_editor_in_a_new_terminal() {
        assert_eq!(terminal_args("ptyxis"), Some(vec!["--new-window", "--"]));
        assert_eq!(terminal_args("gnome-terminal"), Some(vec!["--wait", "--"]));
        // The `config` arguments (`--edit` for first setup) follow the four fixed ones.
        assert!(SETUP_WRAPPER.contains("shift 4"));
        assert!(SETUP_WRAPPER.contains(r#""$bin" --config-dir "$dir" "$@""#));
        assert!(SETUP_WRAPPER.contains("started=$4"));
        assert!(SETUP_WRAPPER.contains("Press Enter to close this terminal"));

        let (directory, status, started) = setup_status_files().unwrap();
        assert!(status.is_file());
        assert!(started.is_file());
        assert_eq!(
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&status).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&started).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn missing_companion_and_proof_assets_have_specific_errors() {
        let root = env::temp_dir().join(format!("zkapi-manager-assets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let binary = root.join("zkapi-walletd");
        fs::write(&binary, b"fixture").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            resolve_command(root.join("missing").to_str().unwrap(), "zkapi-walletd")
                .unwrap_err()
                .to_string()
                .contains("missing or not executable")
        );
        let proofs = root.join("proof-setup");
        fs::create_dir_all(&proofs).unwrap();
        for name in [
            "request.pk",
            "request.vk",
            "withdrawal.pk",
            "withdrawal.vk",
            "manifest.json",
        ] {
            fs::write(proofs.join(name), b"asset").unwrap();
        }
        assert!(proof_files_present(&proofs));
        fs::remove_file(proofs.join("withdrawal.vk")).unwrap();
        assert!(!proof_files_present(&proofs));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn client_version_must_match_the_pinned_release() {
        assert!(client_version_compatible("zkapi-clientd 0.1.6\n"));
        assert!(!client_version_compatible("zkapi-clientd dev\n"));
    }

    #[cfg(target_os = "macos")]
    // regression: policy-engine D212
    #[test]
    fn macos_uses_native_zkapi_profiles_and_keeps_existing_dot_config_profiles() {
        let home = env::temp_dir().join(format!("zkapi-profile-home-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let native = home.join("Library/Application Support/zkapi-clientd");
        let legacy = home.join(".config/zkapi-clientd");
        let old_native = home.join("Library/Application Support/oa-chat");
        assert_eq!(default_macos_config_dir(&home).unwrap(), native);
        fs::create_dir_all(&legacy).unwrap();
        assert_eq!(default_macos_config_dir(&home).unwrap(), legacy);
        fs::create_dir_all(&old_native).unwrap();
        assert_eq!(default_macos_config_dir(&home).unwrap(), old_native);
        fs::create_dir(&native).unwrap();
        assert_eq!(default_macos_config_dir(&home).unwrap(), native);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn runtime_directory_is_private_and_socket_collisions_are_preserved() {
        let dir = env::temp_dir().join(format!("zkapi-manager-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = RuntimePaths {
            client_socket: dir.join("clientd.sock"),
            wallet_socket: dir.join("walletd.sock"),
            config_dir: dir.clone(),
        };
        paths.prepare().unwrap();
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::write(&paths.client_socket, b"keep").unwrap();
        assert!(paths.prepare().is_err());
        assert_eq!(fs::read(&paths.client_socket).unwrap(), b"keep");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn stale_socket_is_left_for_its_listener_to_validate_and_clean() {
        let root = env::temp_dir().join(format!("zkapi-manager-stale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let paths = RuntimePaths {
            client_socket: root.join("clientd.sock"),
            wallet_socket: root.join("walletd.sock"),
            config_dir: root.clone(),
        };
        let listener = UnixListener::bind(&paths.client_socket).unwrap();
        drop(listener);
        let before = fs::symlink_metadata(&paths.client_socket).unwrap();
        paths.prepare().unwrap();
        let after = fs::symlink_metadata(&paths.client_socket).unwrap();
        assert_eq!(before.ino(), after.ino());
        assert!(after.file_type().is_socket());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn active_socket_prevents_duplicate_launch() {
        let root = env::temp_dir().join(format!("zkapi-manager-active-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let paths = RuntimePaths {
            client_socket: root.join("clientd.sock"),
            wallet_socket: root.join("walletd.sock"),
            config_dir: root.clone(),
        };
        let listener = UnixListener::bind(&paths.client_socket).unwrap();
        let mut probe = NeverReady;
        let result =
            ServerManager::start_with(paths, Duration::from_millis(20), &mut probe, || {
                panic!("must not launch a duplicate client")
            });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AddrInUse);
        drop(listener);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn readiness_waits_for_both_authenticated_uds_services() {
        fn read_request(stream: &mut UnixStream) -> String {
            let mut request = String::new();
            let mut reader = io::BufReader::new(stream);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                request.push_str(&line);
                if line == "\r\n" {
                    return request;
                }
            }
        }

        fn respond(stream: &mut UnixStream, body: &str) {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }

        fn mock_health(path: &Path) -> thread::JoinHandle<()> {
            let listener = UnixListener::bind(path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                assert!(read_request(&mut stream).contains("GET /healthz"));
                respond(&mut stream, r#"{"status":"ok"}"#);
            })
        }

        fn mock_companion(
            path: &Path,
            wallet_status: &'static str,
            withdrawal_status: &'static str,
        ) -> thread::JoinHandle<()> {
            let listener = UnixListener::bind(path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            thread::spawn(move || {
                for (route, body) in [
                    (
                        "/oa/v1/status",
                        r#"{"bridge_version":4,"mode":"direct_openrouter","require_oa_org_key_source":true,"chain_id":11155111}"#,
                    ),
                    ("/wallet/status", wallet_status),
                    ("/oa/v1/withdraw/status", withdrawal_status),
                ] {
                    let (mut stream, _) = listener.accept().unwrap();
                    let request = read_request(&mut stream);
                    assert!(request.contains(&format!("GET {route}")));
                    assert!(request.contains(&format!("Authorization: Bearer {}", "b".repeat(32))));
                    respond(&mut stream, body);
                }
            })
        }

        let root = env::temp_dir().join(format!("zkapi-manager-ready-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            root.join("config.json"),
            format!(
                r#"{{"zkapi":{{"bridge_token":"{}","network":"sepolia"}}}}"#,
                "b".repeat(32)
            ),
        )
        .unwrap();
        fs::set_permissions(root.join("config.json"), fs::Permissions::from_mode(0o600)).unwrap();
        let paths = RuntimePaths {
            client_socket: root.join("clientd.sock"),
            wallet_socket: root.join("walletd.sock"),
            config_dir: root.clone(),
        };
        let health = mock_health(&paths.client_socket);
        let companion = mock_companion(
            &paths.wallet_socket,
            r#"{"has_note":true,"pending_request":false,"note":{"note_id":8,"current_balance":123}}"#,
            r#"{"phase":"none"}"#,
        );
        UdsReadiness.check(&paths).unwrap();
        health.join().unwrap();
        companion.join().unwrap();
        let _ = fs::remove_dir_all(root);
    }

    // regression: D165
    #[test]
    fn readiness_rejects_an_unfunded_account() {
        fn mock_companion(path: &Path) -> thread::JoinHandle<()> {
            let listener = UnixListener::bind(path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            thread::spawn(move || {
                for (route, body) in [
                    (
                        "/oa/v1/status",
                        r#"{"bridge_version":4,"mode":"direct_openrouter","require_oa_org_key_source":true,"chain_id":1}"#,
                    ),
                    (
                        "/wallet/status",
                        r#"{"has_note":false,"pending_request":false}"#,
                    ),
                    ("/oa/v1/withdraw/status", r#"{"phase":"none"}"#),
                ] {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut reader = io::BufReader::new(&mut stream);
                    let mut request = String::new();
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        request.push_str(&line);
                        if line == "\r\n" {
                            break;
                        }
                    }
                    drop(reader);
                    assert!(request.contains(&format!("GET {route}")));
                    assert!(request.contains(&format!("Authorization: Bearer {}", "b".repeat(32))));
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .unwrap();
                }
            })
        }

        let root = env::temp_dir().join(format!("zkapi-manager-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            root.join("config.json"),
            format!(
                r#"{{"zkapi":{{"bridge_token":"{}","network":"mainnet"}}}}"#,
                "b".repeat(32)
            ),
        )
        .unwrap();
        fs::set_permissions(root.join("config.json"), fs::Permissions::from_mode(0o600)).unwrap();
        let paths = RuntimePaths {
            client_socket: root.join("clientd.sock"),
            wallet_socket: root.join("walletd.sock"),
            config_dir: root.clone(),
        };
        for inference in [true, false] {
            let health = {
                let listener = UnixListener::bind(&paths.client_socket).unwrap();
                fs::set_permissions(&paths.client_socket, fs::Permissions::from_mode(0o600))
                    .unwrap();
                thread::spawn(move || {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut reader = io::BufReader::new(&mut stream);
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" {
                            break;
                        }
                    }
                    drop(reader);
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{{\"status\":\"ok\"}}").unwrap();
                })
            };
            let companion = mock_companion(&paths.wallet_socket);
            if inference {
                assert!(UdsReadiness.check(&paths).is_err());
            } else {
                UdsAdminReadiness.check(&paths).unwrap();
            }
            health.join().unwrap();
            companion.join().unwrap();
            fs::remove_file(&paths.client_socket).unwrap();
            fs::remove_file(&paths.wallet_socket).unwrap();
        }
        let _ = fs::remove_dir_all(root);
    }

    struct NeverReady;
    impl ReadinessProbe for NeverReady {
        fn check(&mut self, _: &RuntimePaths) -> io::Result<()> {
            Err(io::Error::other("not ready"))
        }
    }

    struct ReadyAfter(usize);
    impl ReadinessProbe for ReadyAfter {
        fn check(&mut self, _: &RuntimePaths) -> io::Result<()> {
            if self.0 > 0 {
                self.0 -= 1;
                Err(io::Error::other("service still starting"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn manager_waits_for_readiness_and_reaps_its_owned_process_on_drop() {
        let root = env::temp_dir().join(format!("zkapi-manager-shutdown-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = RuntimePaths {
            client_socket: root.join("clientd.sock"),
            wallet_socket: root.join("walletd.sock"),
            config_dir: root.join("config"),
        };
        let mut probe = ReadyAfter(3);
        let mut manager =
            ServerManager::start_with(paths, Duration::from_secs(2), &mut probe, || {
                let mut command = Command::new("sh");
                command.args(["-c", "sleep 30"]).process_group(0);
                command.spawn()
            })
            .unwrap();
        assert_eq!(probe.0, 0);
        let pid = manager.child.id() as i32;
        let (parent, stopped) = std::sync::mpsc::channel();
        manager.keep_parent_thread(parent);
        assert_eq!(
            stopped.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        );
        drop(manager);
        assert_eq!(
            stopped.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        );
        // `stop_child` waits for and reaps the Go-process analogue.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn manager_detects_an_unexpected_client_exit() {
        let root = env::temp_dir().join(format!("zkapi-manager-exit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = RuntimePaths {
            client_socket: root.join("clientd.sock"),
            wallet_socket: root.join("walletd.sock"),
            config_dir: root.join("config"),
        };
        let mut probe = ReadyAfter(0);
        let mut manager =
            ServerManager::start_with(paths, Duration::from_secs(1), &mut probe, || {
                let mut command = Command::new("sh");
                command.args(["-c", "sleep 0.1"]).process_group(0);
                command.spawn()
            })
            .unwrap();
        // Poll rather than sleep a fixed 150 ms: a busy CI runner can take longer to reap the child.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let err = loop {
            match manager.check_child() {
                Err(e) => break e,
                Ok(()) if std::time::Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20))
                }
                Ok(()) => panic!("the client never exited"),
            }
        };
        assert!(err.to_string().contains("unexpectedly"));
        drop(manager);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn startup_timeout_stops_and_reaps_the_owned_child() {
        let root = env::temp_dir().join(format!("zkapi-manager-child-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = RuntimePaths {
            client_socket: root.join("clientd.sock"),
            wallet_socket: root.join("walletd.sock"),
            config_dir: root.join("config"),
        };
        let error =
            ServerManager::start_with(paths, Duration::from_millis(30), &mut NeverReady, || {
                let mut command = Command::new("sh");
                command.args(["-c", "sleep 30"]).process_group(0);
                command.spawn()
            })
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let _ = fs::remove_dir_all(root);
    }
}
