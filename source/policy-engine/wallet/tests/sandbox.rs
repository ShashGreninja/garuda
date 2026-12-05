//! tier: integration
//! blocks: FE-SANDBOX
//!
//! The pipeline child's trampoline (`wallet --sandbox-exec`, helper.rs): under the sandbox
//! (Landlock on Linux, Seatbelt on macOS, D195) the program it runs reads only the trees it was
//! given, writes only the `--rw` ones and connects only to the `--port`s. Skipped where the
//! system has no sandbox, unless TEST_REQUIRE_TOOLS=1.

use std::net::TcpListener;
use std::path::Path;
use std::process::Command;

#[cfg(target_os = "linux")]
fn sandbox() -> bool {
    // SAFETY: the version query reads no pointer.
    let v = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u8>(),
            0usize,
            1u32,
        )
    };
    v > 0
}

#[cfg(target_os = "macos")]
fn sandbox() -> bool {
    Command::new("/usr/bin/sandbox-exec")
        .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
        .status()
        .is_ok_and(|s| s.success())
}

/// Runs `argv` in the sandbox with `ro` and `rw` added to the system's own read-only trees and
/// one allowed port; whether it succeeded.
fn sandboxed(ro: &[&Path], rw: &[&Path], port: u16, argv: &[&str]) -> bool {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wallet"));
    cmd.args(["--sandbox-exec", "--require", "--port", &port.to_string()]);
    for p in [
        "/usr",
        "/bin",
        "/lib",
        "/lib64",
        "/etc",
        "/System",
        "/private/etc",
        "/dev/null",
    ] {
        cmd.args(["--ro", p]);
    }
    for p in ro {
        cmd.arg("--ro").arg(p);
    }
    for p in rw {
        cmd.arg("--rw").arg(p);
    }
    cmd.arg("--").args(argv);
    cmd.output().unwrap().status.success()
}

fn skip() -> bool {
    if sandbox() {
        return false;
    }
    assert!(
        std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
        "this system has no pipeline sandbox"
    );
    eprintln!("skipped: this system has no pipeline sandbox");
    true
}

fn tree(name: &str) -> std::path::PathBuf {
    // Canonical: on macOS the temp folder is behind the /var -> /private/var link, and the
    // sandbox matches the real path.
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sandbox-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base.canonicalize().unwrap()
}

#[test]
fn a_sandboxed_child_reads_only_what_it_was_given() {
    if skip() {
        return;
    }
    let base = tree("read");
    let (yes, no) = (base.join("allowed"), base.join("denied"));
    std::fs::create_dir_all(&yes).unwrap();
    std::fs::create_dir_all(&no).unwrap();
    std::fs::write(yes.join("f"), "ok").unwrap();
    std::fs::write(no.join("f"), "secret").unwrap();
    let cat = |f: &Path| sandboxed(&[&yes], &[], 443, &["/bin/cat", f.to_str().unwrap()]);
    assert!(cat(&yes.join("f")), "an allowed file is readable");
    assert!(!cat(&no.join("f")), "a file outside the sandbox is not");
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_sandboxed_child_writes_only_where_it_may() {
    if skip() {
        return;
    }
    let base = tree("write");
    let (rw, ro) = (base.join("rw"), base.join("ro"));
    std::fs::create_dir_all(&rw).unwrap();
    std::fs::create_dir_all(&ro).unwrap();
    let touch = |f: &Path| {
        sandboxed(
            &[&ro],
            &[&rw],
            443,
            &["/usr/bin/touch", f.to_str().unwrap()],
        )
    };
    assert!(touch(&rw.join("new")), "a --rw tree is writable");
    assert!(!touch(&ro.join("new")), "a --ro tree is not");
    assert!(!touch(&base.join("new")), "nor is anything else");
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_sandboxed_child_connects_only_to_its_ports() {
    if skip() {
        return;
    }
    let (open, closed) = (
        TcpListener::bind("127.0.0.1:0").unwrap(),
        TcpListener::bind("127.0.0.1:0").unwrap(),
    );
    let (p_open, p_closed) = (
        open.local_addr().unwrap().port(),
        closed.local_addr().unwrap().port(),
    );
    // bash's /dev/tcp: a TCP connect with nothing else around it.
    let connect = |allowed: u16, to: u16| {
        sandboxed(
            &[],
            &[],
            allowed,
            &[
                "/bin/bash",
                "-c",
                &format!("exec 3<>/dev/tcp/127.0.0.1/{to}"),
            ],
        )
    };
    assert!(connect(p_open, p_open), "the allowed port connects");
    assert!(
        !connect(p_open, p_closed),
        "another port doesn't, though it listens"
    );
}
