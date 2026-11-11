//! f030203. `policy-engine next` against a temporary spool, without a chain: claims are filed
//! under `done/` or `rejected/`, and saving the default store exports `share/directory.json`.
//! The signing path is the same `pay` flow `run` uses, covered by `anvil.rs` and `multi_anvil.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct TempHome(PathBuf);

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pe(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_policy-engine"))
        .args(args)
        .env("HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("POLICY_RPC_URL")
        .output()
        .unwrap()
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    v.sort();
    v
}

const ALICE: &str = "0x0000000000000000000000000000000000000001";

fn alice_directory() -> serde_json::Value {
    serde_json::json!({"payers": [], "payees": [{"name": "alice", "address": ALICE}]})
}

fn write_store(home: &Path, pipeline_reads: bool) {
    let dir = home.join(".config/policy-engine");
    fs::create_dir_all(&dir).unwrap();
    let store = serde_json::json!({
        "payees": [{"name": "alice", "address": ALICE, "weeklyCapWei": "0x16345785d8a0000"}],
        "pipelineReads": pipeline_reads,
    });
    fs::write(dir.join("store.json"), store.to_string()).unwrap();
}

fn temp_home(tag: &str) -> TempHome {
    let home =
        TempHome(std::env::temp_dir().join(format!("pe-spool-it-{}-{tag}", std::process::id())));
    let _ = fs::remove_dir_all(&home.0);
    home
}

/// A `config` request is only a proposal: without a terminal to approve it, nothing changes
/// and it is filed under `rejected/` (D70).
#[test]
fn config_request_changes_nothing_without_approval() {
    let home = temp_home("config");
    let spool = home.0.join("spool");
    for d in ["inbox", "processing", "done", "rejected"] {
        fs::create_dir_all(spool.join(d)).unwrap();
    }
    write_store(&home.0, false);
    let store = home.0.join(".config/policy-engine/store.json");
    let before = fs::read(&store).unwrap();
    fs::write(
        spool.join("inbox/1.json"),
        r#"{"intent":"config","changes":[{"change":"payee_set_cap","name":"alice","weekly_cap":"none"}]}"#,
    )
    .unwrap();
    let out = pe(&home.0, &["next"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("interactive terminal"));
    assert_eq!(files(&spool.join("rejected")).len(), 1);
    assert_eq!(fs::read(&store).unwrap(), before);
}

/// `query` answers only while the switch is on, and never writes (D69).
#[test]
fn query_needs_the_switch() {
    let home = temp_home("query");
    write_store(&home.0, false);
    let out = pe(&home.0, &["query", "directory"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("pipeline allow"));

    write_store(&home.0, true);
    let out = pe(&home.0, &["query", "directory"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v, alice_directory());

    let out = pe(&home.0, &["query", "caps"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["payees"][0]["weekly_left_eth"], "0.1");

    // `pipeline allow` needs the policy password at a terminal; here there is none.
    let out = pe(&home.0, &["pipeline", "allow"]);
    assert!(!out.status.success());
}

#[test]
fn next_files_requests_and_store_exports_names() {
    let home = temp_home("next");
    let spool = home.0.join("spool");
    for d in ["inbox", "processing", "done", "rejected"] {
        fs::create_dir_all(spool.join(d)).unwrap();
    }
    fs::create_dir_all(home.0.join("share")).unwrap();

    // `payee add` needs the policy password at a terminal (D68), so the store is written
    // here; opening the default store exports names and addresses only.
    write_store(&home.0, false);
    let out = pe(&home.0, &["next"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Inbox empty"));
    let dir: serde_json::Value =
        serde_json::from_slice(&fs::read(home.0.join("share/directory.json")).unwrap()).unwrap();
    assert_eq!(dir, alice_directory());

    let valid = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pipeline-outputs/valid");
    let inbox = spool.join("inbox");
    fs::write(inbox.join("1.json"), "{\"intent\":\"pay\"").unwrap();
    fs::copy(valid.join("recurring.json"), inbox.join("2.json")).unwrap();
    // The payer "savings" isn't saved, so nothing is signed.
    fs::copy(valid.join("pay.json"), inbox.join("3.json")).unwrap();
    for (i, name) in ["1.json", "2.json", "3.json"].iter().enumerate() {
        let f = fs::File::options()
            .write(true)
            .open(inbox.join(name))
            .unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000 + i as u64))
            .unwrap();
    }

    let out = pe(&home.0, &["next"]);
    assert!(!out.status.success(), "invalid JSON is refused");
    assert_eq!(files(&spool.join("rejected")).len(), 1);

    let out = pe(&home.0, &["next"]);
    assert!(out.status.success());
    let done = files(&spool.join("done"));
    assert_eq!(done.len(), 1);
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains(&format!("pe batch plan {}", done[0].display()))
    );
    assert_eq!(
        fs::read(&done[0]).unwrap(),
        fs::read(valid.join("recurring.json")).unwrap()
    );

    let out = pe(&home.0, &["next", "--network", "anvil"]);
    assert!(!out.status.success(), "unknown payer is refused");
    assert_eq!(files(&spool.join("rejected")).len(), 2);

    assert!(files(&inbox).is_empty());
    assert!(files(&spool.join("processing")).is_empty());
}
