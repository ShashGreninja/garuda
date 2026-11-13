//! f010202. End-to-end execution tests against a local `anvil` chain.
//!
//! One test runs the scenarios in order. Cargo starts each integration test binary in its own
//! process, so the `HOME` and `ETH_PASSWORD` variables set here cannot race another test file.
//! `HOME` points at a throwaway directory, so keystores never touch the real ~/.foundry.

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::str::FromStr;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alloy_primitives::{Address, U256};
use policy_engine::cast;
use policy_engine::input::eth;
use policy_engine::types::{Network, ResolvedTx};
use serde_json::Value;

const TEST_PASSWORD: &str = "policy-engine-test";
const PAYEE: &str = "0x00000000000000000000000000000000000000aa";

struct Anvil {
    child: Child,
    url: String,
}

impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The throwaway HOME (keystores and password file). Removed on drop; if the run is killed,
/// what is left is a test key with anvil-only funds in the OS temp dir, not in ~/.foundry.
struct TempHome(PathBuf);

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(bin: &str, args: &[&str]) -> Output {
    Command::new(bin).args(args).output().unwrap_or_else(|e| {
        panic!("running {bin} {args:?}: {e}. Is Foundry installed and on PATH?")
    })
}

fn ok(bin: &str, args: &[&str]) -> String {
    let out = run(bin, args);
    assert!(
        out.status.success(),
        "{bin} {args:?} failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("binding an ephemeral port")
        .local_addr()
        .expect("local address")
        .port()
}

fn start_anvil() -> Anvil {
    let port = free_port();
    let child = Command::new("anvil")
        .args(["--port", &port.to_string(), "--silent"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("starting anvil. Is Foundry installed and on PATH?");
    let url = format!("http://127.0.0.1:{port}");

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let ready = Command::new("cast")
            .args(["chain-id", "--rpc-url", &url])
            .output()
            .is_ok_and(|o| o.status.success());
        if ready {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "anvil did not answer on {url} within 20 seconds"
        );
        sleep(Duration::from_millis(100));
    }

    Anvil { child, url }
}

/// Creates a throwaway keystore with a fresh random key. The key is never printed,
/// exported or committed; only the account name and address reach this process.
fn unique_account() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before 1970")
        .as_nanos();
    format!("pe-test-{}-{nanos}", std::process::id())
}

fn new_keystore(account: &str) -> Address {
    let out = ok(
        "cast",
        &["wallet", "new", account, "--unsafe-password", TEST_PASSWORD],
    );
    out.lines()
        .rev()
        .find_map(|line| Address::from_str(line.trim()).ok())
        .expect("cast wallet new printed no address")
}

fn set_balance(url: &str, who: Address, wei: U256) {
    ok(
        "cast",
        &[
            "rpc",
            "anvil_setBalance",
            &who.to_string(),
            &format!("0x{wei:x}"),
            "--rpc-url",
            url,
        ],
    );
}

fn balance(url: &str, who: Address) -> U256 {
    let text = ok("cast", &["balance", &who.to_string(), "--rpc-url", url]);
    U256::from_str(&text).expect("cast balance returned a decimal wei amount")
}

fn quantity(v: &Value) -> U256 {
    let s = v.as_str().expect("receipt quantity is a string");
    if let Some(hex) = s.strip_prefix("0x") {
        U256::from_str_radix(hex, 16).expect("hex quantity")
    } else {
        U256::from_str(s).expect("decimal quantity")
    }
}

/// What the chain actually charged, taken from the receipt rather than trusted from preflight.
fn receipt_fees(url: &str, hash: &str) -> (U256, U256) {
    let text = ok("cast", &["receipt", hash, "--json", "--rpc-url", url]);
    let v: Value = serde_json::from_str(&text).expect("cast receipt JSON");
    let gas_used = quantity(v.get("gasUsed").expect("gasUsed"));
    let price = v
        .get("effectiveGasPrice")
        .or_else(|| v.get("gasPrice"))
        .expect("effectiveGasPrice or gasPrice");
    (gas_used, quantity(price))
}

#[test]
fn anvil_execution_scenarios() {
    let home = TempHome(std::env::temp_dir().join(format!("pe-test-{}", unique_account())));
    std::fs::create_dir(&home.0).expect("creating the throwaway HOME");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&home.0, std::fs::Permissions::from_mode(0o700))
            .expect("chmod 700 the throwaway HOME");
    }
    let password_file = home.0.join("password");
    std::fs::write(&password_file, TEST_PASSWORD).expect("writing the throwaway password file");
    // cast reads ETH_PASSWORD as the path to a password file, so it never prompts here.
    // HOME redirects `cast wallet new <name>` and `--account <name>` to <home>/.foundry/keystores.
    // This is the only test in this binary.
    unsafe {
        std::env::set_var("HOME", &home.0);
        std::env::set_var("ETH_PASSWORD", &password_file);
    }

    let anvil = start_anvil();
    let net = Network {
        name: "anvil",
        chain_id: 31_337,
        rpc_url: anvil.url.clone(),
    };

    let account = unique_account();
    let payer = new_keystore(&account);
    set_balance(&anvil.url, payer, eth("2").unwrap());

    let tx = ResolvedTx {
        payer_name: "savings".to_string(),
        payer_address: payer,
        keystore_account: account.clone(),
        payee_name: Some("alice".to_string()),
        payee_address: Address::from_str(PAYEE).unwrap(),
        payee_known: true,
        amount_wei: eth("0.25").unwrap(),
        tx_cap_wei: Some(eth("0.5").unwrap()),
        weekly_cap_wei: Some(eth("1").unwrap()),
        week_total_wei: eth("0.9").unwrap(),
        token: None,
        cap_breaches: Vec::new(),
        wallet_tx_cap_wei: None,
        wallet_weekly_cap_wei: None,
        wallet_week_total_wei: U256::ZERO,
    };

    // 1. A successful transfer, with the balance change read back from the chain.
    let pre = cast::preflight(&tx, &net).expect("preflight on a funded account");
    assert_eq!(pre.gas_units, 21_000);
    let before = balance(&anvil.url, payer);
    let receipt = cast::send(&tx, &pre, &net).expect("sending a funded transfer");
    assert!(receipt.success, "transfer reverted: {receipt:?}");
    assert_eq!(receipt.tx_hash.len(), 66);
    assert!(receipt.block > 0);
    let (gas_used, gas_price) = receipt_fees(&anvil.url, &receipt.tx_hash);
    assert_eq!(gas_used, U256::from(receipt.gas_used));
    let spent = tx.amount_wei + gas_used * gas_price;
    assert_eq!(
        balance(&anvil.url, payer),
        before - spent,
        "the payer must lose exactly the payment plus the gas the chain charged"
    );

    // 2. A chain-ID mismatch must stop before any signing.
    let wrong = Network {
        name: "sepolia",
        chain_id: 11_155_111,
        rpc_url: anvil.url.clone(),
    };
    let err = cast::preflight(&tx, &wrong).unwrap_err().to_string();
    assert!(
        err.contains("chain id"),
        "preflight must refuse the wrong chain: {err}"
    );

    // 3. Insufficient funds must stop before any signing.
    let poor_account = unique_account();
    let poor = new_keystore(&poor_account);
    set_balance(&anvil.url, poor, U256::from(1_000u64));
    let mut poor_tx = tx.clone();
    poor_tx.payer_address = poor;
    poor_tx.keystore_account = poor_account;
    poor_tx.amount_wei = eth("1").unwrap();
    let err = cast::preflight(&poor_tx, &net).unwrap_err().to_string();
    assert!(
        err.contains("insufficient funds"),
        "preflight must refuse a payment plus gas above the balance: {err}"
    );

    // 4. Record what cast does when --from and --account disagree. I3 expects a refusal.
    let mut mismatch = tx.clone();
    mismatch.payer_address =
        Address::from_str("0x0000000000000000000000000000000000000099").expect("valid address");
    let err = cast::send(&mismatch, &pre, &net).unwrap_err().to_string();
    assert!(
        err.contains("does not match"),
        "cast must refuse a --from that does not match the keystore account: {err}"
    );

    // 5. Sending everything preflight allows must not fail at broadcast: the node checks the
    // balance against the same gas limit and max fee that preflight did.
    let left = balance(&anvil.url, payer);
    let mut all_in = tx.clone();
    all_in.amount_wei = U256::from(1u64);
    let pre = cast::preflight(&all_in, &net).expect("preflight for the all-in payment");
    all_in.amount_wei = left - U256::from(pre.gas_units) * pre.gas_price_wei;
    let pre = cast::preflight(&all_in, &net).expect("preflight allows amount + max gas == balance");
    let receipt = cast::send(&all_in, &pre, &net).expect("sending the most preflight allows");
    assert!(receipt.success, "all-in transfer reverted: {receipt:?}");
    let (gas_used, gas_price) = receipt_fees(&anvil.url, &receipt.tx_hash);
    assert!(gas_price <= pre.gas_price_wei, "charged above the max fee");
    assert_eq!(
        balance(&anvil.url, payer),
        left - all_in.amount_wei - gas_used * gas_price
    );

    // 6. A batch whose payments each fit the balance but not together stops before signing.
    set_balance(&anvil.url, payer, eth("1").unwrap());
    let to = |byte: u8, amount: &str| {
        let mut t = tx.clone();
        t.payee_address = Address::repeat_byte(byte);
        t.amount_wei = eth(amount).unwrap();
        t
    };
    let too_much = [to(0xb1, "0.6"), to(0xb2, "0.6")];
    let err = cast::preflight_all(&too_much, &net)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("insufficient funds") && err.contains("2 payments"),
        "preflight_all must check the batch total: {err}"
    );

    // 7. A batch that fits is sent one after another; each lands with its own nonce.
    let batch = [to(0xb1, "0.3"), to(0xb2, "0.2")];
    let pres = cast::preflight_all(&batch, &net).expect("preflight for a batch that fits");
    for (t, pre) in batch.iter().zip(&pres) {
        let receipt = cast::send(t, pre, &net).expect("sending a batch payment");
        assert!(receipt.success, "batch payment reverted: {receipt:?}");
        assert_eq!(balance(&anvil.url, t.payee_address), t.amount_wei);
    }
}
