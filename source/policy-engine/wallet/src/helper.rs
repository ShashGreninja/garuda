//! The pipeline child (reference/PIPELINE-STDIO.md): how it is started and sandboxed (sections 1
//! and 6, pipeline I41), its session dir, and the lines it sends, parsed strictly (sections 2
//! and 4). The wallet's side of each message is in `main.rs`.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
#[cfg(target_os = "linux")]
use landlock::{
    ABI, Access, AccessFs, AccessNet, NetPort, Ruleset, RulesetAttr, RulesetCreatedAttr,
    RulesetStatus, Scope, path_beneath_rules,
};
use serde_json::{Map, Value, json};

use crate::Ev;

/// The setgid install: root-owned, built by `scripts/setup-engine-user.sh --mode setgid`.
pub const INSTALL: &str = "/opt/ef-pipeline";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    /// The pipeline from the repo's `.venv`.
    Dev,
    /// The wallet was started setgid `pe-clients` (D93): only the root-owned install.
    Setgid,
}

impl Mode {
    /// Setgid when the wallet started with an effective gid other than its real one. Call it
    /// before `drop_group`.
    pub fn detect() -> Mode {
        // SAFETY: plain reads of this process's credentials.
        if unsafe { libc::getegid() != libc::getgid() } {
            Mode::Setgid
        } else {
            Mode::Dev
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Dev => "dev",
            Mode::Setgid => "setgid",
        }
    }

    /// What installs the document checks and the browser, for messages.
    pub fn install_hint(self) -> &'static str {
        match self {
            Mode::Dev => {
                "uv run python -m pipeline.injection.download (documents), \
                 uv run python -m pipeline.injection.web_download (web pages and pastes), \
                 uv run playwright install chromium (web pages)"
            }
            Mode::Setgid => "sudo policy-engine/scripts/setup-engine-user.sh --mode setgid",
        }
    }
}

/// Where the pipeline is and how it starts.
pub struct Launch {
    pub mode: Mode,
    /// The repo (dev mode): `--pipeline`, else `EF_PIPELINE_DIR`, else the checkout this
    /// wallet was built from.
    pub repo: PathBuf,
}

impl Launch {
    pub fn new(mode: Mode, flag: Option<PathBuf>) -> Launch {
        let repo = flag
            .or_else(|| std::env::var_os("EF_PIPELINE_DIR").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")));
        Launch { mode, repo }
    }

    /// The command that starts the child: this binary again as a trampoline that applies
    /// Landlock and then execs `python -I -m pipeline.serve`, with a cleared environment.
    pub fn command(&self, session: &Path, ports: &[u16]) -> Result<Command> {
        // `models`: the document classifier; `web_models`: the web and paste model (pipeline D106).
        let (python, install, browsers, models, web_models) = match self.mode {
            Mode::Dev => (
                self.repo.join(".venv/bin/python"),
                self.repo.clone(),
                std::env::var_os("PLAYWRIGHT_BROWSERS_PATH")
                    .map(PathBuf::from)
                    .or_else(|| {
                        let cache = std::env::var_os("XDG_CACHE_HOME")
                            .map(PathBuf::from)
                            .or_else(|| {
                                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache"))
                            })?;
                        Some(cache.join("ms-playwright"))
                    })
                    .unwrap_or_else(|| self.repo.join(".playwright")),
                std::env::var_os("INJECTION_MODEL_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        self.repo
                            .join("pipeline/injection/models/injection_classifier")
                    }),
                std::env::var_os("WEB_INJECTION_MODEL_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.repo.join("pipeline/injection/models/web_classifier")),
            ),
            Mode::Setgid => {
                let i = Path::new(INSTALL);
                if !sandbox_available() {
                    bail!(
                        "this system has no working pipeline sandbox ({SANDBOX}), and setgid mode runs the pipeline only inside it"
                    );
                }
                let python = i.join("venv/bin/python");
                // The interpreter, the venv, the pipeline's code (an editable install of
                // `app`, which keeps `schemas/` beside it) and the install itself.
                check_owned(
                    &[
                        python.clone(),
                        i.join("venv"),
                        i.join("app/pipeline"),
                        i.to_path_buf(),
                    ],
                    0,
                )?;
                (
                    python,
                    i.to_path_buf(),
                    i.join("browsers"),
                    i.join("models"),
                    i.join("web_models"), // setup-engine-user.sh downloads it there
                )
            }
        };
        if !python.exists() {
            bail!(match self.mode {
                Mode::Dev => format!(
                    "no {}: run `uv sync` in {}",
                    python.display(),
                    self.repo.display()
                ),
                Mode::Setgid => format!(
                    "no {}: run {}",
                    python.display(),
                    Mode::Setgid.install_hint()
                ),
            });
        }
        let mut ro: Vec<PathBuf> = [
            "/usr",
            "/lib",
            "/lib64",
            "/etc",
            "/proc",
            "/sys/devices/system/cpu",
            "/dev/urandom",
            // macOS: the system libraries and frameworks, /etc's real home, time zones and
            // certificates (D195). Paths that don't exist on a system are never reachable.
            "/System",
            "/Library/Frameworks",
            "/private/etc",
            "/private/var/db/timezone",
            "/dev/random",
        ]
        .iter()
        .map(PathBuf::from)
        .chain([
            install,
            browsers.clone(),
            models.clone(),
            web_models.clone(),
        ])
        .collect();
        // A uv-managed interpreter outside /usr: its prefix holds the standard library.
        let real = python.canonicalize()?;
        if let Some(prefix) = real.parent().and_then(Path::parent)
            && !prefix.starts_with("/usr")
        {
            ro.push(prefix.to_path_buf());
        }
        // macOS dev mode: a Homebrew Python loads Homebrew's own libraries (OpenSSL and the
        // rest), read-only. Setgid mode runs Garuda's self-contained Python and never needs them.
        #[cfg(target_os = "macos")]
        if self.mode == Mode::Dev {
            for p in [
                "/opt/homebrew/Cellar",
                "/opt/homebrew/opt",
                "/usr/local/Cellar",
                "/usr/local/opt",
            ] {
                ro.push(PathBuf::from(p));
            }
        }
        // Name resolution: /etc/resolv.conf is often a link into /run.
        if let Ok(r) = Path::new("/etc/resolv.conf").canonicalize() {
            ro.push(r);
        }
        let rw = [session, Path::new("/dev/shm"), Path::new("/dev/null")];

        let mut cmd = Command::new(std::env::current_exe().context("finding the wallet binary")?);
        cmd.arg("--sandbox-exec");
        for p in ports {
            cmd.arg("--port").arg(p.to_string());
        }
        if self.mode == Mode::Setgid {
            cmd.arg("--require");
        }
        for p in &ro {
            cmd.arg("--ro").arg(p);
        }
        for p in rw {
            cmd.arg("--rw").arg(p);
        }
        #[cfg(target_os = "macos")]
        cmd.arg("--proxy-session").arg(session);
        cmd.arg("--")
            .arg(&python)
            .args(["-I", "-m", "pipeline.serve"]);
        cmd.env_clear()
            .env(
                "LANG",
                std::env::var_os("LANG").unwrap_or_else(|| "C.UTF-8".into()),
            )
            // Nothing in the real home is reachable; caches a library writes land here.
            .env("HOME", session)
            .env("TMPDIR", session)
            .env("PLAYWRIGHT_BROWSERS_PATH", browsers)
            .env("INJECTION_MODEL_DIR", models)
            .env("WEB_INJECTION_MODEL_DIR", web_models)
            .env("HF_HUB_OFFLINE", "1")
            .current_dir(session);
        if crate::trace::enabled() {
            cmd.env("FLOWTRACE", "1"); // dev mode only: the wallet turns tracing on only there
        }
        if telemetry::enabled() {
            // The pipeline prints `OT ` lines on stderr; the sandbox is unchanged (no new port).
            cmd.env("EF_OTEL", "1");
        }
        Ok(cmd)
    }
}

/// Pipeline I41(b): every path, and every directory above it up to `/`, both as given and
/// with symlinks resolved, is owned by root (or `owner`, for tests) and, links aside, not
/// writable by group or others.
pub fn check_owned(paths: &[PathBuf], owner: u32) -> Result<()> {
    for p in paths {
        let real = p
            .canonicalize()
            .with_context(|| format!("the pipeline install: {}", p.display()))?;
        for a in p.ancestors().chain(real.ancestors()) {
            if a.as_os_str().is_empty() {
                continue;
            }
            let m = std::fs::symlink_metadata(a).with_context(|| format!("{}", a.display()))?;
            if m.uid() != 0 && m.uid() != owner {
                bail!(
                    "{} is owned by uid {}, not root, so the pipeline won't start (pipeline I41)",
                    a.display(),
                    m.uid()
                );
            }
            if !m.file_type().is_symlink() && m.mode() & 0o022 != 0 {
                bail!(
                    "{} is writable by group or others, so the pipeline won't start (pipeline I41)",
                    a.display()
                );
            }
        }
    }
    Ok(())
}

/// The pipeline's sandbox on this system, for messages.
#[cfg(target_os = "linux")]
pub const SANDBOX: &str = "Landlock";
#[cfg(target_os = "macos")]
pub const SANDBOX: &str = "Seatbelt";

/// Whether the pipeline child can be sandboxed here: Landlock on Linux, Seatbelt on macOS.
pub fn sandbox_available() -> bool {
    #[cfg(target_os = "linux")]
    return landlock_abi() >= 1;
    #[cfg(target_os = "macos")]
    return seatbelt::available();
}

/// The kernel's Landlock ABI version, 0 when it has none.
#[cfg(target_os = "linux")]
pub fn landlock_abi() -> i64 {
    // SAFETY: the version query takes no pointer it reads.
    let v = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u8>(),
            0usize,
            1u32,
        )
    };
    v.max(0)
}

/// `wallet --sandbox-exec [--require] [--port N]... [--ro PATH]... [--rw PATH]... -- PROG
/// ARGS...`: drops the group again, restricts itself (Landlock on Linux, Seatbelt on macOS;
/// best effort, `--require` refuses when nothing is enforced) to reading and executing the
/// `--ro` trees, writing the `--rw` ones and TCP connections to the `--port`s, then becomes
/// PROG. Errors go to stderr, the pipeline log.
pub fn sandbox_exec(args: &[String]) -> ! {
    let Err(e) = sandboxed(args);
    eprintln!("wallet --sandbox-exec: {e:#}");
    std::process::exit(126)
}

fn sandboxed(args: &[String]) -> Result<Infallible> {
    crate::drop_group()?;
    let mut it = args.iter();
    let (mut require, mut ports, mut ro, mut rw) = (false, Vec::new(), Vec::new(), Vec::new());
    #[cfg(target_os = "macos")]
    let mut proxy_session = None;
    let prog = loop {
        match it.next().map(String::as_str) {
            Some("--require") => require = true,
            Some("--port") => ports.push(
                it.next()
                    .context("--port needs a number")?
                    .parse::<u16>()
                    .context("bad port")?,
            ),
            Some("--ro") => ro.push(it.next().context("--ro needs a path")?),
            Some("--rw") => rw.push(it.next().context("--rw needs a path")?),
            #[cfg(target_os = "macos")]
            Some("--proxy-session") => {
                proxy_session = Some(it.next().context("--proxy-session needs a path")?);
            }
            Some("--") => break it.next().context("nothing to run")?,
            other => bail!("unexpected {other:?}"),
        }
    };
    #[cfg(target_os = "linux")]
    restrict(require, &ports, &ro, &rw)?;
    #[cfg(target_os = "macos")]
    restrict(require, &ports, &ro, &rw, proxy_session.map(Path::new))?;
    Err(Command::new(prog).args(it).exec()).with_context(|| format!("running {prog}"))
}

/// The first Landlock ABI with network rules (Linux 6.7): setgid mode needs it, since without it
/// the pipeline could connect anywhere (D203).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const MIN_REQUIRED_ABI: i64 = 4;

/// How much of the ruleset the kernel enforced (Landlock's `RulesetStatus`, without the crate,
/// so this decision is built and tested on every platform).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enforced {
    Fully,
    Partially,
    Not,
}

/// Whether the sandbox is good enough to run the pipeline (D203): `Ok(None)` to go on, `Ok(Some)`
/// to go on with a warning, `Err` to refuse. `require` (setgid mode) refuses a kernel without
/// network rules or without Landlock; dev mode warns about both.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn sandbox_verdict(abi: i64, enforced: Enforced, require: bool) -> Result<Option<String>> {
    if enforced == Enforced::Not {
        if require {
            bail!("Landlock is not enforced on this kernel; setgid mode refuses to run without it");
        }
        return Ok(Some(
            "warning: no Landlock on this kernel; the pipeline runs without its sandbox".into(),
        ));
    }
    if abi < MIN_REQUIRED_ABI {
        if require {
            bail!(
                "Landlock ABI {abi} has no network rules (ABI {MIN_REQUIRED_ABI}, Linux 6.7, is the first); \
                 setgid mode refuses to run with a partial sandbox"
            );
        }
        return Ok(Some(format!(
            "warning: Landlock ABI {abi} has no network rules; the pipeline may connect to any port"
        )));
    }
    if enforced == Enforced::Partially && !require {
        return Ok(Some(format!(
            "warning: Landlock ABI {abi} enforces only part of the sandbox's rules"
        )));
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
fn restrict(require: bool, ports: &[u16], ro: &[&String], rw: &[&String]) -> Result<()> {
    let kernel = landlock_abi();
    // Refused before anything is restricted, so the error reaches the pipeline log as is.
    if require && kernel < MIN_REQUIRED_ABI {
        sandbox_verdict(kernel, Enforced::Partially, true)?;
    }
    let abi = ABI::V9;
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))?
        .handle_access(AccessNet::from_all(abi))?
        .scope(Scope::from_all(abi))?
        .create()?
        .add_rules(path_beneath_rules(ro, AccessFs::from_read(abi)))?
        .add_rules(path_beneath_rules(rw, AccessFs::from_all(abi)))?
        .add_rules(
            ports
                .iter()
                .map(|p| Ok::<_, landlock::RulesetError>(NetPort::new(*p, AccessNet::ConnectTcp))),
        )?
        .restrict_self()?;
    let enforced = match status.ruleset {
        RulesetStatus::FullyEnforced => Enforced::Fully,
        RulesetStatus::PartiallyEnforced => Enforced::Partially,
        RulesetStatus::NotEnforced => Enforced::Not,
    };
    if let Some(warning) = sandbox_verdict(kernel, enforced, require)? {
        eprintln!("{warning}");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn restrict(
    require: bool,
    ports: &[u16],
    ro: &[&String],
    rw: &[&String],
    proxy_session: Option<&Path>,
) -> Result<()> {
    match seatbelt::apply(&seatbelt::profile(ports, ro, rw, proxy_session)) {
        Ok(()) => Ok(()),
        Err(e) if require => {
            Err(e.context("Seatbelt refused the profile; setgid mode refuses to run without it"))
        }
        Err(e) => {
            eprintln!("warning: {e:#}; the pipeline runs without its sandbox");
            Ok(())
        }
    }
}

/// The macOS sandbox for the pipeline child (policy-engine D195): Seatbelt, the kernel sandbox
/// behind `sandbox-exec`, given a profile that denies everything but what the Linux Landlock
/// rules allow: read and run the `--ro` trees, read and write the `--rw` ones, TCP out to the
/// `--port`s (any host, as Landlock: by port, not host, INADEQUACIES 66), plus what any macOS
/// process needs to start (the system profile, name lookups through mDNSResponder).
#[cfg(target_os = "macos")]
pub(crate) mod seatbelt {
    use std::ffi::{CStr, CString, c_char, c_int};
    use std::path::Path;

    use anyhow::{Result, bail};

    unsafe extern "C" {
        // libsystem_sandbox, part of libSystem: what sandbox-exec calls. Deprecated in the
        // headers but kept by Apple for its own tools; there is no public replacement for a
        // command-line process.
        fn sandbox_init(profile: *const c_char, flags: u64, errorbuf: *mut *mut c_char) -> c_int;
        fn sandbox_free_error(errorbuf: *mut c_char);
    }

    /// A path as an SBPL string literal, resolved first: Seatbelt matches the real path, and on
    /// macOS /var, /tmp and /etc are links into /private (Landlock, holding the opened folder,
    /// never needed this).
    fn lit(p: &str) -> String {
        let real = std::fs::canonicalize(p)
            .map_or_else(|_| p.to_string(), |r| r.to_string_lossy().into_owned());
        quote(&real)
    }

    fn quote(p: &str) -> String {
        format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""))
    }

    pub fn profile(
        ports: &[u16],
        ro: &[&String],
        rw: &[&String],
        proxy_session: Option<&Path>,
    ) -> String {
        let sub = |ps: &[&String]| {
            ps.iter()
                .map(|p| format!("(subpath {})", lit(p)))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut s = String::from(
            "(version 1)\n(deny default)\n(import \"system.sb\")\n\
             (allow process-fork)\n(allow signal (target same-sandbox))\n(allow sysctl-read)\n\
             (allow file-read-metadata)\n(allow ipc-posix-shm)\n\
             (allow mach-lookup (global-name \"com.apple.dnssd.service\"))\n\
             (allow network-outbound (literal \"/private/var/run/mDNSResponder\"))\n",
        );
        if !ro.is_empty() {
            s += &format!(
                "(allow file-read* {})\n(allow process-exec {})\n",
                sub(ro),
                sub(ro)
            );
        }
        if !rw.is_empty() {
            s += &format!("(allow file-read* file-write* {})\n", sub(rw));
        }
        for p in ports {
            s += &format!("(allow network-outbound (remote tcp \"*:{p}\"))\n");
        }
        // Resolve the directory, never a socket symlink. Only the front ends' fixed proxy
        // names in this session may be connected to, even when another local listener exists.
        if let Some(session) = proxy_session.and_then(|p| p.canonicalize().ok()) {
            for name in ["zkapi-proxy.sock", "zkapi.sock"] {
                let path = quote(&session.join(name).to_string_lossy());
                s += &format!("(allow network-outbound (remote unix-socket (path {path})))\n");
            }
        }
        s
    }

    /// Restricts this process, and everything it runs, to `profile`. There is no way back.
    pub fn apply(profile: &str) -> Result<()> {
        let c = CString::new(profile)?;
        let mut err: *mut c_char = std::ptr::null_mut();
        // SAFETY: a NUL-terminated profile and an out-pointer the library fills or leaves null.
        if unsafe { sandbox_init(c.as_ptr(), 0, &mut err) } == 0 {
            return Ok(());
        }
        let why = if err.is_null() {
            "no reason given".to_string()
        } else {
            // SAFETY: on failure the library sets a C string it allocated; freed right after.
            let w = unsafe { CStr::from_ptr(err) }
                .to_string_lossy()
                .into_owned();
            unsafe { sandbox_free_error(err) };
            w
        };
        bail!("Seatbelt: {why}")
    }

    /// Whether Seatbelt works here: a child under a deny-by-default profile runs `true`. A child,
    /// so the wallet itself is never sandboxed by the check.
    pub fn available() -> bool {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", "(version 1)(deny default)(import \"system.sb\")(allow process-exec)(allow file-read*)", "/usr/bin/true"])
            .status()
            .is_ok_and(|s| s.success())
    }
}

/// The private `0700` directory of one wallet run: the child's `TMPDIR`, attached files and
/// `pipeline.log`. Removed when the wallet exits.
pub struct Session(pub PathBuf);

impl Session {
    pub fn new() -> Result<Session> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        // A counter as well: macOS clocks tick in microseconds, so two sessions started in the
        // same microsecond (parallel tests) would otherwise get the same name.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Keep the proxy inside the sandbox's private session directory while leaving
        // room for its socket path on macOS, even when TMPDIR is long.
        #[cfg(target_os = "macos")]
        let base = PathBuf::from("/private/tmp");
        #[cfg(not(target_os = "macos"))]
        let base = std::env::temp_dir();
        let p = base.join(format!("wallet-{}-{nanos}-{n}", std::process::id()));
        // `create` fails if anything is already there, so nobody can plant it first.
        DirBuilder::new()
            .mode(0o700)
            .create(&p)
            .with_context(|| format!("creating {}", p.display()))?;
        Ok(Session(p))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const OLLAMA: &str = "http://127.0.0.1:11434";

/// The host of a URL, without user info or port.
pub(crate) fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = auth.rsplit('@').next().unwrap_or(auth);
    if host.starts_with('[') {
        return host
            .split(']')
            .next()
            .map_or(host, |h| &host[..h.len() + 1]);
    }
    host.split(':').next().unwrap_or(host)
}

/// Whether a URL points at this machine (`127.0.0.1`, `localhost`, `[::1]`).
pub fn loopback(url: &str) -> bool {
    matches!(host_of(url), "127.0.0.1" | "localhost" | "[::1]")
}

/// Whether either role's primary or fallback runs on Ollama.
fn any_local(config: &Value) -> bool {
    ["pllm", "qllm"].iter().any(|r| {
        ["primary", "fallback"]
            .iter()
            .any(|k| config[r][k]["backend"] == "local")
    })
}

/// The TCP ports the child may connect to under `config`: 443, the local model's port, the
/// port of every remote endpoint on this machine (a local OpenAI-compatible server), and the
/// Tor proxy's while model calls go through Tor (D185). zkAPI uses its Unix socket
/// for inference, but a local role still runs on Ollama, so its port stays (D227).
pub fn ports(config: &Value) -> Vec<u16> {
    if config["inference"]["mode"] == "zkapi" {
        let mut ports = vec![443];
        if any_local(config) {
            ports.push(port_of(config["local"]["host"].as_str().unwrap_or(OLLAMA)));
        }
        return ports;
    }
    let mut ports = vec![
        443,
        port_of(config["local"]["host"].as_str().unwrap_or(OLLAMA)),
    ];
    for e in config["remote"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
    {
        if let Some(url) = e["base_url"].as_str().filter(|u| loopback(u)) {
            ports.push(port_of(url));
        }
    }
    if let Some(p) = config["proxy"].as_str() {
        ports.push(port_of(p));
    }
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// The TCP port of a URL like `http://127.0.0.1:11434`.
pub fn port_of(url: &str) -> u16 {
    let (scheme, rest) = url.split_once("://").unwrap_or(("http", url));
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = auth.rsplit('@').next().unwrap_or(auth);
    host.rsplit_once(':')
        .filter(|(h, _)| !h.is_empty() && !host.ends_with(']'))
        .and_then(|(_, p)| p.parse().ok())
        .unwrap_or(if scheme == "https" { 443 } else { 80 })
}

/// A line from the pipeline (section 4).
#[derive(Debug, PartialEq)]
pub enum FromPipe {
    Hello {
        re: String,
        documents: bool,
        web: bool,
    },
    Say(String),
    Show {
        title: String,
        text: String,
    },
    Confirm {
        id: String,
        question: String,
        lines: Vec<String>,
    },
    Choose {
        id: String,
        question: String,
        options: Vec<String>,
    },
    Fallback {
        id: String,
        role: String,
        failed: String,
        error: String,
        fallback: String,
    },
    Query {
        id: String,
        query: Value,
    },
    /// `attach`: request index → the `$docN` handles it carries.
    Reply {
        re: String,
        reply: Value,
        attach: Vec<(usize, Vec<String>)>,
    },
    Attached {
        re: String,
        handle: String,
        band: String,
    },
    Pong {
        re: String,
        ok: bool,
        backend: String,
        model: String,
        message: String,
    },
    Ok {
        re: String,
    },
    Error {
        re: String,
        code: String,
        message: String,
    },
}

/// Fields of one message, read strictly.
struct F<'a>(&'a Map<String, Value>);

impl F<'_> {
    /// Refuses any field not in `keys`.
    fn only(&self, keys: &[&str]) -> Result<(), String> {
        match self.0.keys().find(|k| !keys.contains(&k.as_str())) {
            Some(k) => Err(format!("unknown field {k:?}")),
            None => Ok(()),
        }
    }
    fn get(&self, k: &str) -> Result<&Value, String> {
        self.0.get(k).ok_or_else(|| format!("no {k:?}"))
    }
    fn str(&self, k: &str) -> Result<String, String> {
        let v = self.get(k)?;
        v.as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("{k:?} is not text"))
    }
    fn id(&self, k: &str) -> Result<String, String> {
        let s = self.str(k)?;
        let ok = (1..=64).contains(&s.len())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c));
        if ok {
            Ok(s)
        } else {
            Err(format!("{k:?} is not a valid id"))
        }
    }
    fn bool(&self, k: &str) -> Result<bool, String> {
        self.get(k)?
            .as_bool()
            .ok_or_else(|| format!("{k:?} is not true or false"))
    }
    fn strs(&self, k: &str) -> Result<Vec<String>, String> {
        strs(self.get(k)?).ok_or_else(|| format!("{k:?} is not a list of text"))
    }
    /// A `{backend, model}` object, as one line.
    fn model(&self, k: &str) -> Result<String, String> {
        let o = self
            .get(k)?
            .as_object()
            .ok_or(format!("{k:?} is not an object"))?;
        let f = F(o);
        f.only(&["backend", "model", "endpoint"])?;
        Ok(format!("{} {}", f.str("backend")?, f.str("model")?))
    }
}

fn strs(v: &Value) -> Option<Vec<String>> {
    v.as_array()?
        .iter()
        .map(|x| x.as_str().map(str::to_string))
        .collect()
}

/// One line from the pipeline. Unknown types, kinds and fields are refused (section 2).
pub fn parse(line: &str) -> Result<FromPipe, String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("not JSON: {e}"))?;
    let o = v.as_object().ok_or("not a JSON object")?;
    let f = F(o);
    let ty = f.str("type")?;
    let kind = if ty == "ui" {
        f.str("kind")?
    } else {
        String::new()
    };
    Ok(match (ty.as_str(), kind.as_str()) {
        ("hello", _) => {
            f.only(&["type", "re", "version", "documents", "web"])?;
            if f.get("version")? != &json!(1) {
                return Err("version is not 1".into());
            }
            FromPipe::Hello {
                re: f.id("re")?,
                documents: f.bool("documents")?,
                web: f.bool("web")?,
            }
        }
        ("ui", "say") => {
            f.only(&["type", "kind", "text"])?;
            FromPipe::Say(f.str("text")?)
        }
        ("ui", "show") => {
            f.only(&["type", "kind", "title", "text"])?;
            FromPipe::Show {
                title: f.str("title")?,
                text: f.str("text")?,
            }
        }
        ("ui", "confirm") => {
            f.only(&["type", "kind", "id", "question", "lines"])?;
            FromPipe::Confirm {
                id: f.id("id")?,
                question: f.str("question")?,
                lines: f.strs("lines")?,
            }
        }
        ("ui", "choose") => {
            f.only(&["type", "kind", "id", "question", "options"])?;
            FromPipe::Choose {
                id: f.id("id")?,
                question: f.str("question")?,
                options: f.strs("options")?,
            }
        }
        ("ui", "fallback") => {
            f.only(&["type", "kind", "id", "role", "failed", "error", "fallback"])?;
            FromPipe::Fallback {
                id: f.id("id")?,
                role: f.str("role")?,
                failed: f.model("failed")?,
                error: f.str("error")?,
                fallback: f.model("fallback")?,
            }
        }
        ("query", _) => {
            f.only(&["type", "id", "query"])?;
            let query = f.get("query")?.clone();
            if !query.is_object() {
                return Err("\"query\" is not an object".into());
            }
            FromPipe::Query {
                id: f.id("id")?,
                query,
            }
        }
        ("reply", _) => {
            f.only(&["type", "re", "reply", "attach"])?;
            let mut attach = Vec::new();
            if let Some(m) = o.get("attach") {
                let m = m.as_object().ok_or("\"attach\" is not an object")?;
                for (k, v) in m {
                    let i = k.parse().map_err(|_| format!("attach index {k:?}"))?;
                    attach.push((i, strs(v).ok_or("attach handles are not text")?));
                }
            }
            FromPipe::Reply {
                re: f.id("re")?,
                reply: f.get("reply")?.clone(),
                attach,
            }
        }
        ("attached", _) => {
            f.only(&["type", "re", "handle", "band"])?;
            FromPipe::Attached {
                re: f.id("re")?,
                handle: f.str("handle")?,
                band: f.str("band")?,
            }
        }
        ("pong", _) => {
            f.only(&["type", "re", "ok", "backend", "model", "message"])?;
            FromPipe::Pong {
                re: f.id("re")?,
                ok: f.bool("ok")?,
                backend: f.str("backend")?,
                model: f.str("model")?,
                message: f.str("message")?,
            }
        }
        ("ok", _) => {
            f.only(&["type", "re"])?;
            FromPipe::Ok { re: f.id("re")? }
        }
        ("error", _) => {
            f.only(&["type", "re", "code", "message"])?;
            FromPipe::Error {
                re: f.id("re")?,
                code: f.str("code")?,
                message: f.str("message")?,
            }
        }
        (t, k) => return Err(format!("unknown message {t:?} {k:?}")),
    })
}

/// The running child: its stdin, and the one message with an `id` it is answering.
pub struct Helper {
    /// Which child this is: events from an earlier one are ignored.
    pub epoch: u64,
    child: Child,
    stdin: Option<ChildStdin>,
    busy: Option<String>,
    outbox: VecDeque<Value>,
    /// From its `hello`: (document checks installed, Playwright installed).
    pub caps: Option<(bool, bool)>,
    /// The TCP ports its sandbox allows (`ports`); a config needing more restarts it.
    pub ports: Vec<u16>,
}

impl Helper {
    /// Starts `cmd` with piped stdin and stdout and stderr appended to `log`. A thread reads
    /// its lines into `tx` as `Ev::Pipe`, then `Ev::PipeExit`.
    pub fn spawn(mut cmd: Command, log: &Path, epoch: u64, tx: Sender<Ev>) -> Result<Helper> {
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log)
            .with_context(|| format!("opening {}", log.display()))?;
        // Tracing: the pipeline's stderr is read here, so its `FT ` lines go to the trace file and
        // the rest to `pipeline.log` as before.
        // Telemetry: its `OT ` lines are relayed to the collector (telemetry::relay).
        let tee = if crate::trace::enabled() || telemetry::enabled() {
            Some(log.try_clone()?)
        } else {
            None
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if tee.is_some() {
                Stdio::piped()
            } else {
                Stdio::from(log)
            })
            // Its own process group: the terminal's signals are the wallet's.
            .process_group(0);
        // SAFETY: one async-signal-safe syscall, no allocation. With no_new_privs the
        // setgid bit of the re-executed wallet is ignored, so the child never gets the group.
        // macOS has no no_new_privs: there the trampoline drops the group it gets back before it
        // runs anything (drop_group, which then checks the group can't be taken again).
        #[cfg(target_os = "linux")]
        unsafe {
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().context("starting the pipeline")?;
        let out = child.stdout.take().context("the pipeline's stdout")?;
        if let (Some(err), Some(log)) = (child.stderr.take(), tee) {
            std::thread::spawn(move || tee_stderr(err, log));
        }
        std::thread::spawn(move || read_lines(out, epoch, tx));
        Ok(Helper {
            epoch,
            stdin: child.stdin.take(),
            child,
            busy: None,
            outbox: VecDeque::new(),
            caps: None,
            ports: Vec::new(),
        })
    }

    /// Sends `msg`. A message with an `id` waits until the one before it is answered.
    pub fn send(&mut self, msg: Value) -> io::Result<()> {
        if let Some(id) = msg.get("id").and_then(Value::as_str) {
            if self.busy.is_some() {
                self.outbox.push_back(msg);
                return Ok(());
            }
            self.busy = Some(id.to_string());
        }
        let mut line = serde_json::to_vec(&msg)?;
        line.push(b'\n');
        let stdin = self.stdin.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        stdin.write_all(&line)?;
        crate::trace::pipe_out(&msg);
        stdin.flush()
    }

    /// The message in flight was answered by `re`; the next one waiting goes out. False if
    /// `re` doesn't name it.
    pub fn answered(&mut self, re: &str) -> io::Result<bool> {
        if self.busy.as_deref() != Some(re) {
            return Ok(false);
        }
        self.busy = None;
        if let Some(m) = self.outbox.pop_front() {
            self.send(m)?;
        }
        Ok(true)
    }

    /// How it ended, if it has.
    pub fn exit(&mut self) -> String {
        for _ in 0..25 {
            if let Ok(Some(s)) = self.child.try_wait() {
                return s.to_string();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        "still running".into()
    }
}

impl Drop for Helper {
    /// Stdin EOF asks it to exit; after a second it is killed.
    fn drop(&mut self) {
        self.stdin = None;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The pipeline's stderr when tracing or with telemetry on: `FT ` lines to the trace file, `OT `
/// lines to the telemetry relay (checked there against the allow-list), everything else to its log.
fn tee_stderr(err: impl Read, mut log: std::fs::File) {
    let mut r = BufReader::new(err);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.starts_with(b"FT ") {
            crate::trace::raw_ft(&String::from_utf8_lossy(&buf));
        } else if buf.starts_with(b"OT ") {
            telemetry::relay(&String::from_utf8_lossy(&buf));
        } else {
            let _ = log.write_all(&buf);
        }
    }
}

fn read_lines(out: impl Read, epoch: u64, tx: Sender<Ev>) {
    let mut r = BufReader::new(out);
    let max = engine_proto::MAX_LINE;
    loop {
        let mut buf = Vec::new();
        match (&mut r).take(max as u64 + 1).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        let msg = if buf.len() > max {
            Err("a line over 1 MiB".to_string())
        } else {
            std::str::from_utf8(&buf)
                .map_err(|_| "a line that is not UTF-8".to_string())
                .and_then(parse)
        };
        crate::trace::pipe_in(&buf);
        let bad = msg.is_err();
        if tx.send(Ev::Pipe(epoch, msg)).is_err() || bad {
            return;
        }
    }
    let _ = tx.send(Ev::PipeExit(epoch));
}

/// Garuda's Ollama (policy-engine D194), owned by the front end that started it: started when
/// the pipeline's `config` sends a role to the local backend at `host` and nothing answers
/// there, stopped when this owner is dropped. Another front end that finds it running uses it
/// without owning it, and starts its own if the owner has gone.
pub struct Ollama {
    bin: PathBuf,
    models: PathBuf,
    host: String,
    child: Option<Child>,
}

impl Ollama {
    pub fn new(bin: impl Into<PathBuf>, models: impl Into<PathBuf>, host: &str) -> Ollama {
        Ollama {
            bin: bin.into(),
            models: models.into(),
            host: host.into(),
            child: None,
        }
    }

    /// Whether `config` sends anything to this Ollama.
    pub fn wanted(&self, config: &Value) -> bool {
        config["local"]["host"] == self.host.as_str() && any_local(config)
    }

    fn up(host: &str) -> bool {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port_of(host)));
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
    }

    /// The managed listener to wait for, without borrowing the Ollama process owner.
    pub fn wait_host(&self, config: &Value) -> Option<String> {
        (self.wanted(config) && self.bin.is_file()).then(|| self.host.clone())
    }

    pub fn wait_until_ready(host: &str) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(20);
        while !Self::up(host) {
            if Instant::now() > until {
                bail!("Ollama didn't answer on {host} within 20 s");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Starts Ollama if `config` wants it and none answers; with `wait`, until it answers
    /// (at most 20 s), so the turn that follows finds it. Never with the `pe-clients` group:
    /// the child gets only the real gid, so it can't reach the engine's socket.
    pub fn ensure(&mut self, config: &Value, wait: bool) -> Result<()> {
        let Some(host) = self.wait_host(config) else {
            return Ok(());
        };
        if Self::up(&host) {
            return Ok(());
        }
        let exited = match &mut self.child {
            Some(c) => c.try_wait()?.is_some(),
            None => true,
        };
        if exited {
            // SAFETY: a plain read of this process's credentials.
            let gid = unsafe { libc::getgid() };
            let child = Command::new(&self.bin)
                .arg("serve")
                .env("OLLAMA_HOST", format!("127.0.0.1:{}", port_of(&self.host)))
                .env("OLLAMA_MODELS", &self.models)
                // The models are root-owned (Garuda pulled them): never prune or rewrite them.
                .env("OLLAMA_NOPRUNE", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .gid(gid)
                .process_group(0)
                .spawn()
                .with_context(|| format!("starting {}", self.bin.display()))?;
            self.child = Some(child);
        }
        if wait {
            Self::wait_until_ready(&host)?;
        }
        Ok(())
    }
}

impl Drop for Ollama {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {

    // regression: D203 DR-SBX-2
    #[test]
    fn setgid_mode_refuses_a_landlock_without_network_rules() {
        use super::{Enforced, sandbox_verdict};
        // setgid: ABI 1-3 enforce files but not connections, so they are refused.
        for abi in 1..4 {
            let e = sandbox_verdict(abi, Enforced::Partially, true).unwrap_err();
            assert!(e.to_string().contains("no network rules"), "{e}");
        }
        assert!(sandbox_verdict(0, Enforced::Not, true).is_err());
        // ABI 4 and later run; a partial ruleset there misses only newer rights.
        assert_eq!(sandbox_verdict(4, Enforced::Partially, true).unwrap(), None);
        assert_eq!(sandbox_verdict(9, Enforced::Fully, true).unwrap(), None);
        // Dev mode runs on every kernel, and says what is missing.
        assert!(
            sandbox_verdict(3, Enforced::Partially, false)
                .unwrap()
                .unwrap()
                .contains("no network rules")
        );
        assert!(
            sandbox_verdict(0, Enforced::Not, false)
                .unwrap()
                .unwrap()
                .contains("no Landlock")
        );
        assert!(
            sandbox_verdict(6, Enforced::Partially, false)
                .unwrap()
                .unwrap()
                .contains("only part")
        );
        assert_eq!(sandbox_verdict(9, Enforced::Fully, false).unwrap(), None);
    }
    use super::*;

    // regression: policy-engine D194, D227, PR #124
    #[test]
    fn garudas_ollama_starts_only_when_wanted_and_stops_with_its_owner() {
        if Command::new("python3").arg("-V").output().is_err() {
            assert!(
                std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
                "python3 serves the fake Ollama"
            );
            eprintln!("skipped: no python3 for the fake Ollama");
            return;
        }
        let session = Session::new().unwrap();
        let dir = &session.0;
        let fake = dir.join("ollama");
        // Readiness probes only connect. Leave them in the listen queue so the fake
        // can release the port as soon as the owning process exits.
        std::fs::write(
            &fake,
            r#"#!/bin/sh
set -e
printf '%s\n' "$1 $OLLAMA_MODELS $OLLAMA_NOPRUNE" > "${0%/*}/ran"
exec python3 - "${OLLAMA_HOST##*:}" 2>"${0%/*}/stderr" <<'PY'
import signal
import socket
import sys

with socket.socket() as listener:
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", int(sys.argv[1])))
    listener.listen()
    signal.pause()
PY
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let host = format!("http://127.0.0.1:{port}");
        let config = |backend: &str, mode: &str| {
            json!({
                "pllm": {"primary": {"backend": "remote"}, "fallback": null},
                "qllm": {"primary": {"backend": backend}, "fallback": null},
                "local": {"host": host}, "inference": {"mode": mode}
            })
        };

        let mut owner = Ollama::new(&fake, dir.join("models"), &host);
        owner.ensure(&config("remote", "normal"), true).unwrap();
        owner.ensure(&config("remote", "zkapi"), true).unwrap();
        assert!(
            !Ollama::up(&owner.host) && owner.child.is_none(),
            "nothing local: not started"
        );
        // regression: policy-engine D227
        // zkAPI carries only remote inference, so a local role still needs Ollama.
        assert!(owner.wanted(&config("local", "zkapi")));
        let mut other = Ollama::new(&fake, dir.join("models"), "http://127.0.0.1:11434");
        assert!(
            !other.wanted(&config("local", "normal")),
            "another host is not ours"
        );

        let start = |ollama: &mut Ollama| {
            ollama
                .ensure(&config("local", "normal"), true)
                .unwrap_or_else(|err| {
                    let stderr = std::fs::read_to_string(dir.join("stderr")).unwrap_or_default();
                    panic!("{err:#}\nFake Ollama stderr: {stderr}");
                });
        };
        start(&mut owner);
        assert!(Ollama::up(&owner.host));
        let ran = std::fs::read_to_string(dir.join("ran")).unwrap();
        assert_eq!(
            ran.trim(),
            format!("serve {} 1", dir.join("models").display())
        );
        // A second front end finds it running and uses it without owning it.
        other = Ollama::new(&fake, dir.join("models"), &host);
        start(&mut other);
        assert!(other.child.is_none());
        drop(owner);
        let until = Instant::now() + Duration::from_secs(5);
        while Ollama::up(&other.host) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!Ollama::up(&other.host), "stopped with its owner");
        // ...and starts its own when it next needs one.
        start(&mut other);
        assert!(Ollama::up(&other.host) && other.child.is_some());
        drop(other);
    }

    #[test]
    fn lines_are_parsed_strictly() {
        assert_eq!(
            parse(r#"{"type":"hello","re":"w1","version":1,"documents":true,"web":false}"#),
            Ok(FromPipe::Hello {
                re: "w1".into(),
                documents: true,
                web: false
            })
        );
        assert_eq!(
            parse(r#"{"type":"reply","re":"w2","reply":{"chat":"hi"},"attach":{"0":["$doc1"]}}"#),
            Ok(FromPipe::Reply {
                re: "w2".into(),
                reply: json!({"chat": "hi"}),
                attach: vec![(0, vec!["$doc1".into()])]
            })
        );
        assert!(matches!(
            parse(r#"{"type":"ui","kind":"fallback","id":"p1","role":"pllm","failed":{"backend":"local","model":"q"},"error":"timeout","fallback":{"backend":"remote","endpoint":"openrouter","model":"m"}}"#),
            Ok(FromPipe::Fallback { failed, fallback, .. }) if failed == "local q" && fallback == "remote m"
        ));
        for bad in [
            "not json",
            "[1]",
            r#"{"type":"ok"}"#,
            r#"{"type":"ok","re":"w1","extra":1}"#,
            r#"{"type":"ok","re":"bad id!"}"#,
            r#"{"type":"submit","id":"p1"}"#,
            r#"{"type":"ui","kind":"secret","id":"p1"}"#,
            r#"{"type":"ui","kind":"say","text":"x","id":"p1"}"#,
            r#"{"type":"hello","re":"w1","version":2,"documents":true,"web":true}"#,
            r#"{"type":"query","id":"p1","query":"context"}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    // regression: policy-engine D227
    // zkAPI carries only remote inference, so a local extractor still reaches Ollama.
    #[test]
    fn zkapi_mode_keeps_a_local_roles_ollama_port() {
        let c = |qllm: &str| {
            json!({
                "inference": {"mode": "zkapi", "proxy_socket": "/tmp/zkapi.sock"},
                "pllm": {"primary": {"backend": "remote"}},
                "qllm": {"primary": {"backend": qllm}},
                "local": {"host": "http://127.0.0.1:11435"}
            })
        };
        assert_eq!(ports(&c("local")), [443, 11435]);
        assert_eq!(ports(&c("remote")), [443]);
    }

    #[test]
    fn config_and_ports() {
        assert_eq!(port_of("http://127.0.0.1:11434"), 11434);
        assert_eq!(port_of("https://ollama.example/v1"), 443);
        assert_eq!(port_of("http://localhost"), 80);
        assert_eq!(port_of("http://u:p@[::1]:8787/v1"), 8787);
        assert_eq!(
            ports(&serde_json::json!({
                "inference": {"mode": "zkapi", "proxy_socket": "/tmp/zkapi.sock"},
                "proxy": "socks5h://127.0.0.1:9050",
                "local": {"host": "http://127.0.0.1:11434"}
            })),
            [443]
        );
        for (url, yes) in [
            ("http://127.0.0.1:11434", true),
            ("http://localhost:8787/v1", true),
            ("http://[::1]:8787", true),
            ("http://localhost.evil.example:80", false),
            ("http://127.0.0.1@evil.example", false),
            ("https://openrouter.ai/api/v1", false),
        ] {
            assert_eq!(loopback(url), yes, "{url}");
        }
        let c = json!({"local": {"host": "http://127.0.0.1:11434"}, "remote": {
            "openrouter": {"base_url": "https://openrouter.ai/api/v1"},
            "zk": {"base_url": "http://localhost:8787/v1"}}});
        assert_eq!(ports(&c), [443, 8787, 11434]);
        let mut c = c.clone();
        c["proxy"] = serde_json::json!("socks5h://127.0.0.1:9050");
        assert_eq!(
            ports(&c),
            [443, 8787, 9050, 11434],
            "the Tor proxy's port (D185)"
        );
    }

    /// Pipeline I41(b) with the owner injected, so it runs unprivileged: a tree under the build dir
    /// passes; a group-writable directory, a file of another owner or one under a
    /// world-writable directory fails.
    // regression: pipeline I63
    #[test]
    fn the_child_gets_both_model_folders_readable_and_named() {
        let repo = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../target"))
            .join(format!("i62-{}", std::process::id()));
        std::fs::create_dir_all(repo.join(".venv/bin")).unwrap();
        std::fs::write(repo.join(".venv/bin/python"), "").unwrap();
        let session = repo.join("session");
        std::fs::create_dir_all(&session).unwrap();
        let launch = Launch {
            mode: Mode::Dev,
            repo: repo.clone(),
        };
        let cmd = launch.command(&session, &[443]).unwrap();
        let env = |k: &str| {
            cmd.get_envs()
                .find(|(n, _)| *n == k)
                .and_then(|(_, v)| v)
                .map(PathBuf::from)
        };
        let web = std::env::var_os("WEB_INJECTION_MODEL_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| repo.join("pipeline/injection/models/web_classifier"));
        assert_eq!(env("WEB_INJECTION_MODEL_DIR"), Some(web.clone()));
        assert!(env("INJECTION_MODEL_DIR").is_some());
        let args: Vec<_> = cmd.get_args().collect();
        let ro: Vec<PathBuf> = args
            .windows(2)
            .filter(|w| w[0] == "--ro")
            .map(|w| PathBuf::from(w[1]))
            .collect();
        assert!(ro.contains(&web), "{ro:?}");
        assert!(
            Mode::Dev
                .install_hint()
                .contains("pipeline.injection.web_download")
        );
        std::fs::remove_dir_all(&repo).unwrap();
    }

    #[test]
    fn the_install_must_be_owned_and_not_writable() {
        use std::os::unix::fs::PermissionsExt;
        let me = unsafe { libc::getuid() };
        let base = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../target"))
            .join(format!("i41-{}", std::process::id()));
        let venv = base.join("venv/bin");
        std::fs::create_dir_all(&venv).unwrap();
        let python = venv.join("python3");
        std::fs::write(&python, "").unwrap();
        std::os::unix::fs::symlink("python3", venv.join("python")).unwrap();
        let paths = [venv.join("python"), base.join("venv"), base.clone()];
        let set = |p: &Path, mode| std::fs::set_permissions(p, PermissionsExt::from_mode(mode));
        for p in [&base, &base.join("venv"), &venv] {
            set(p, 0o755).unwrap();
        }
        set(&python, 0o755).unwrap();
        check_owned(&paths, me).unwrap();
        // Root (0) is always trusted; another uid isn't.
        assert!(check_owned(&paths, me + 1).is_err() || me == 0);
        set(&venv, 0o775).unwrap();
        let e = check_owned(&paths, me).unwrap_err().to_string();
        assert!(e.contains("writable by group"), "{e}");
        set(&venv, 0o755).unwrap();
        set(&python, 0o757).unwrap();
        assert!(
            check_owned(&paths, me).is_err(),
            "the resolved interpreter is checked"
        );
        set(&python, 0o755).unwrap();
        // /tmp is world-writable (sticky or not): nothing under it passes.
        let tmp = std::env::temp_dir();
        if std::fs::metadata(&tmp).unwrap().mode() & 0o002 != 0 {
            assert!(check_owned(&[tmp], me).is_err());
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_session_dir_is_private_and_removed() {
        let s = Session::new().unwrap();
        let p = s.0.clone();
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o700);
        std::fs::write(p.join("x"), "y").unwrap();
        drop(s);
        assert!(!p.exists());
    }

    #[cfg(target_os = "macos")]
    // regression: policy-engine D212
    #[test]
    fn macos_wallet_session_fits_the_proxy_socket() {
        use std::os::unix::net::{UnixListener, UnixStream};

        let session = Session::new().unwrap();
        assert_eq!(session.0.parent(), Some(Path::new("/private/tmp")));
        assert_eq!(std::fs::metadata(&session.0).unwrap().mode() & 0o777, 0o700);
        let path = session.0.join("zkapi-proxy.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let _client = UnixStream::connect(&path).unwrap();
        listener.accept().unwrap();
        drop(session);
        assert!(!path.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_seatbelt_allows_only_the_session_proxy_sockets() {
        use std::os::unix::net::UnixListener;

        let session = Session::new().unwrap();
        let other_session = Session::new().unwrap();
        let wallet = session.0.join("zkapi-proxy.sock");
        let native_host = session.0.join("zkapi.sock");
        let unrelated = other_session.0.join("zkapi-proxy.sock");
        let _listeners =
            [&wallet, &native_host, &unrelated].map(|path| UnixListener::bind(path).unwrap());
        let system = "/System".to_owned();
        let usr = "/usr".to_owned();
        let session_path = session.0.to_str().unwrap().to_owned();
        let profile = seatbelt::profile(&[], &[&system, &usr], &[&session_path], Some(&session.0));
        let connect = |path: &Path| {
            Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &profile, "/usr/bin/perl", "-MSocket", "-e"])
                .arg("socket(S,AF_UNIX,SOCK_STREAM,0) or die $!; exit(connect(S,sockaddr_un($ARGV[0])) ? 0 : 42);")
                .arg(path)
                .output()
                .unwrap()
        };
        for path in [&wallet, &native_host] {
            let output = connect(path);
            assert!(
                output.status.success(),
                "{}: {}",
                path.display(),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert_eq!(connect(&unrelated).status.code(), Some(42));
    }

    // regression: PR #112
    #[test]
    fn sessions_started_together_get_their_own_dirs() {
        let a = Session::new().unwrap();
        let b = Session::new().unwrap();
        assert_ne!(a.0, b.0);
    }
}
