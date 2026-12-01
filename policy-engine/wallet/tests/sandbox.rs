//! tier: integration
//! blocks: FE-SANDBOX
//!
//! The pipeline child's trampoline (`wallet --sandbox-exec`, helper.rs): under Landlock the
//! program it runs reads only the trees it was given. Skipped where the kernel has none.

use std::path::Path;
use std::process::Command;

fn landlock() -> bool {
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

fn cat(allowed: &Path, file: &Path) -> bool {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wallet"));
    cmd.args(["--sandbox-exec", "--require", "--port", "443"]);
    for ro in ["/usr", "/lib", "/lib64", "/etc"] {
        cmd.args(["--ro", ro]);
    }
    cmd.arg("--ro")
        .arg(allowed)
        .args(["--", "/usr/bin/cat"])
        .arg(file);
    cmd.output().unwrap().status.success()
}

#[test]
fn a_sandboxed_child_reads_only_what_it_was_given() {
    if !landlock() {
        assert!(
            std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
            "this kernel has no Landlock"
        );
        eprintln!("skipped: this kernel has no Landlock");
        return;
    }
    let base =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sandbox-{}", std::process::id()));
    let (yes, no) = (base.join("allowed"), base.join("denied"));
    std::fs::create_dir_all(&yes).unwrap();
    std::fs::create_dir_all(&no).unwrap();
    std::fs::write(yes.join("f"), "ok").unwrap();
    std::fs::write(no.join("f"), "secret").unwrap();
    assert!(cat(&yes, &yes.join("f")), "an allowed file is readable");
    assert!(
        !cat(&yes, &no.join("f")),
        "a file outside the sandbox is not"
    );
    std::fs::remove_dir_all(&base).unwrap();
}

/// Security audit M1 (pentest DR-SBX-1): the child can't create a Unix-domain socket, so it
/// can't open `engine.sock` even where Landlock doesn't stop the `connect()`; `socketpair()`
/// still works. Runs with or without Landlock (the filter is seccomp).
// regression: D166
#[test]
fn a_sandboxed_child_cant_open_unix_sockets() {
    let python = ["/usr/bin/python3", "/usr/local/bin/python3"]
        .into_iter()
        .find(|p| Path::new(p).exists());
    let Some(python) = python else {
        assert!(
            std::env::var("TEST_REQUIRE_TOOLS").as_deref() != Ok("1"),
            "python3 is missing"
        );
        return;
    };
    let script = "import socket, sys\na, b = socket.socketpair()\n\
                  try:\n    socket.socket(socket.AF_UNIX)\nexcept PermissionError:\n    sys.exit(7)\n\
                  socket.socket(socket.AF_INET).close()\nsys.exit(0)";
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wallet"));
    cmd.args(["--sandbox-exec", "--port", "443"]);
    for ro in ["/usr", "/lib", "/lib64", "/etc"] {
        cmd.args(["--ro", ro]);
    }
    let out = cmd.args(["--", python, "-c", script]).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(7),
        "AF_UNIX must be refused: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
