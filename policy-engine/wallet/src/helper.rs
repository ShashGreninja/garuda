//! The pipeline child (docs/PIPELINE-STDIO.md): how it is started and sandboxed (sections 1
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
                "uv run python -m pipeline.injection.download (documents), uv run playwright install chromium (web pages)"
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
        let (python, install, browsers, models) = match self.mode {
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
            ),
            Mode::Setgid => {
                let i = Path::new(INSTALL);
                if landlock_abi() < MIN_REQUIRED_ABI {
                    bail!(
                        "this kernel's Landlock (ABI {}) can't limit the network, and setgid mode runs the pipeline only inside it (ABI {MIN_REQUIRED_ABI}, Linux 6.7, or later)",
                        landlock_abi()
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
        // Without Landlock the child could read every file the user can (keystores included)
        // and reach any port: refuse unless the user says so (security audit, low: no sandbox).
        if self.mode == Mode::Dev
            && landlock_abi() < 1
            && std::env::var("WALLET_ALLOW_UNSANDBOXED").as_deref() != Ok("1")
        {
            bail!(
                "this kernel has no Landlock, so the pipeline would run without its sandbox; set WALLET_ALLOW_UNSANDBOXED=1 to run it anyway"
            );
        }
        let mut ro: Vec<PathBuf> = [
            "/usr",
            "/lib",
            "/lib64",
            "/etc",
            "/proc",
            "/sys/devices/system/cpu",
            "/dev/urandom",
        ]
        .iter()
        .map(PathBuf::from)
        .chain([install, browsers.clone(), models.clone()])
        .collect();
        // A uv-managed interpreter outside /usr: its prefix holds the standard library.
        let real = python.canonicalize()?;
        if let Some(prefix) = real.parent().and_then(Path::parent)
            && !prefix.starts_with("/usr")
        {
            ro.push(prefix.to_path_buf());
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
            .env("HF_HUB_OFFLINE", "1")
            .current_dir(session);
        if crate::trace::enabled() {
            cmd.env("FLOWTRACE", "1"); // dev mode only: the wallet turns tracing on only there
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

/// The kernel's Landlock ABI version, 0 when it has none.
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
/// ARGS...`: drops the group again, restricts itself with Landlock (best effort; `--require`
/// refuses when nothing is enforced) to reading and executing the `--ro` trees, writing the
/// `--rw` ones and TCP connections to the `--port`s, then becomes PROG. Errors go to stderr,
/// the pipeline log.
pub fn sandbox_exec(args: &[String]) -> ! {
    let Err(e) = sandboxed(args);
    eprintln!("wallet --sandbox-exec: {e:#}");
    std::process::exit(126)
}

fn sandboxed(args: &[String]) -> Result<Infallible> {
    crate::drop_group()?;
    let mut it = args.iter();
    let (mut require, mut ports, mut ro, mut rw) = (false, Vec::new(), Vec::new(), Vec::new());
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
            Some("--") => break it.next().context("nothing to run")?,
            other => bail!("unexpected {other:?}"),
        }
    };
    let abi = ABI::V9;
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))?
        .handle_access(AccessNet::from_all(abi))?
        .scope(Scope::from_all(abi))?
        .create()?
        .add_rules(path_beneath_rules(&ro, AccessFs::from_read(abi)))?
        .add_rules(path_beneath_rules(&rw, AccessFs::from_all(abi)))?
        .add_rules(
            ports
                .iter()
                .map(|p| Ok::<_, landlock::RulesetError>(NetPort::new(*p, AccessNet::ConnectTcp))),
        )?
        .restrict_self()?;
    if status.ruleset == RulesetStatus::NotEnforced {
        if require {
            bail!("Landlock is not enforced on this kernel; setgid mode refuses to run without it");
        }
        eprintln!("warning: no Landlock on this kernel; the pipeline runs without its sandbox");
    }
    // A partly enforced ruleset can leave out the network rules (ABI 1-3): setgid mode then
    // ran with no port limit at all (security audit M2, pentest DR-SBX-2).
    if require && landlock_abi() < MIN_REQUIRED_ABI {
        bail!(
            "this kernel's Landlock (ABI {}) can't limit the network; setgid mode needs ABI {MIN_REQUIRED_ABI} (Linux 6.7) or later",
            landlock_abi()
        );
    }
    deny_unix_sockets()?;
    Err(Command::new(prog).args(it).exec()).with_context(|| format!("running {prog}"))
}

/// The Landlock ABI setgid mode needs: 4 is the first that limits TCP ports.
pub const MIN_REQUIRED_ABI: i64 = 4;

/// A classic BPF instruction, as `struct sock_filter`.
#[repr(C)]
struct Filter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

/// `struct sock_fprog`.
#[repr(C)]
struct Program {
    len: u16,
    filter: *const Filter,
}

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xC000_00B7;

/// The pipeline child may not create Unix-domain sockets (security audit M1, pentest
/// DR-SBX-1). Landlock below ABI 9 doesn't stop a `connect()` to a socket file, and in dev
/// mode the child keeps the `pe-clients` group (a process can't drop a supplementary group),
/// so it could open `engine.sock` and answer the engine's confirm prompts itself. `socket(2)`
/// with `AF_UNIX` now fails with `EACCES`; `socketpair(2)` (pipes between its own threads and
/// children) still works, and so does every other family. Syscalls of another ABI (i386, x32)
/// fail with `ENOSYS`, so the filter can't be stepped around.
fn deny_unix_sockets() -> Result<()> {
    const LD_W_ABS: u16 = 0x20; // BPF_LD (0) | BPF_W (0) | BPF_ABS
    const JEQ_K: u16 = 0x05 | 0x10; // BPF_JMP | BPF_JEQ | BPF_K
    const JGE_K: u16 = 0x05 | 0x30; // BPF_JMP | BPF_JGE | BPF_K
    const RET_K: u16 = 0x06; // BPF_RET | BPF_K
    const ALLOW: u32 = 0x7fff_0000; // SECCOMP_RET_ALLOW
    const ERRNO: u32 = 0x0005_0000; // SECCOMP_RET_ERRNO
    const X32_BIT: u32 = 0x4000_0000;
    let f = |code, k, jt, jf| Filter { code, jt, jf, k };
    // seccomp_data: nr at 0, arch at 4, args[0] at 16 (its low 32 bits: little-endian).
    let prog = [
        f(LD_W_ABS, 4, 0, 0),
        f(JEQ_K, AUDIT_ARCH, 1, 0),
        f(RET_K, ERRNO | libc::ENOSYS as u32, 0, 0),
        f(LD_W_ABS, 0, 0, 0),
        f(JGE_K, X32_BIT, 3, 0),
        f(JEQ_K, libc::SYS_socket as u32, 0, 3),
        f(LD_W_ABS, 16, 0, 0),
        f(JEQ_K, libc::AF_UNIX as u32, 0, 1),
        f(RET_K, ERRNO | libc::EACCES as u32, 0, 0),
        f(RET_K, ALLOW, 0, 0),
    ];
    let fprog = Program {
        len: prog.len() as u16,
        filter: prog.as_ptr(),
    };
    // SAFETY: prctl with valid arguments; `fprog` and `prog` outlive the call, and the kernel
    // copies the program. No new privileges is already set by Landlock's `restrict_self`; set
    // again here so the filter installs on a kernel without Landlock too.
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
            bail!("no_new_privs: {}", std::io::Error::last_os_error());
        }
        if libc::prctl(
            libc::PR_SET_SECCOMP,
            2, // SECCOMP_MODE_FILTER
            &fprog as *const Program,
            0,
            0,
        ) != 0
        {
            bail!(
                "installing the socket filter: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    Ok(())
}

/// The private `0700` directory of one wallet run: the child's `TMPDIR`, attached files and
/// `pipeline.log`. Removed when the wallet exits.
pub struct Session(pub PathBuf);

impl Session {
    pub fn new() -> Result<Session> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let p = std::env::temp_dir().join(format!("wallet-{}-{nanos}", std::process::id()));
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

/// The TCP ports the child may connect to under `config`: 443, the local model's port, and
/// the port of every remote endpoint on this machine (a local OpenAI-compatible server).
pub fn ports(config: &Value) -> Vec<u16> {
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
        let tee = if crate::trace::enabled() {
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

/// The pipeline's stderr when tracing: `FT ` lines to the trace file, everything else to its log.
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn config_and_ports() {
        assert_eq!(port_of("http://127.0.0.1:11434"), 11434);
        assert_eq!(port_of("https://ollama.example/v1"), 443);
        assert_eq!(port_of("http://localhost"), 80);
        assert_eq!(port_of("http://u:p@[::1]:8787/v1"), 8787);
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
    }

    /// I41(b) with the owner injected, so it runs unprivileged: a tree under the build dir
    /// passes; a group-writable directory, a file of another owner or one under a
    /// world-writable directory fails.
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
}
