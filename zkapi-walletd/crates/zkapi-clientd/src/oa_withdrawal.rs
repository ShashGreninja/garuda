//! Durable OA withdrawal reservation. Every call runs under the wallet lock.
//! The snapshot is local recovery material and is never returned over HTTP.
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha3::{Digest, Keccak256};
use zkapi_client::note_state::NoteState;
use zkapi_core::v2;
use zkapi_types::Felt252;

use crate::config::AuthConfig;
use crate::error::AuthError;
use crate::service::{WithdrawalMode, WithdrawalPlan};

const FILE: &str = "oa-withdrawal.json";

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Reservation {
    version: u8,
    pub snapshot: NoteState,
    pub destination: [u8; 20],
    pub nullifier: Felt252,
    pub plan: Option<WithdrawalPlan>,
    pub complete: bool,
    pub transaction_hash: Option<String>,
}

fn storage_error() -> AuthError {
    AuthError::Wallet(
        "withdrawal recovery storage is unavailable or invalid; preserve its files".into(),
    )
}

pub(crate) fn destination(value: &str) -> Result<[u8; 20], AuthError> {
    let bytes = hex_bytes(value, 20)?;
    let mut result = [0; 20];
    result.copy_from_slice(&bytes);
    if result == [0; 20] {
        return Err(AuthError::InvalidInput(
            "withdrawal destination cannot be the zero address".into(),
        ));
    }
    Ok(result)
}

fn hex_bytes(value: &str, size: usize) -> Result<Vec<u8>, AuthError> {
    if !value.starts_with("0x")
        || value.len() != 2 + size * 2
        || !value[2..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(AuthError::InvalidInput(
            "invalid withdrawal hexadecimal value".into(),
        ));
    }
    (2..value.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&value[i..i + 2], 16)
                .map_err(|_| AuthError::InvalidInput("invalid withdrawal hexadecimal value".into()))
        })
        .collect()
}

fn hex(value: &[u8]) -> String {
    format!(
        "0x{}",
        value.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )
}

fn same_state(left: &NoteState, right: &NoteState) -> bool {
    matches!((serde_json::to_value(left), serde_json::to_value(right)), (Ok(left), Ok(right)) if left == right)
}

pub(crate) fn load(config: &AuthConfig) -> Result<Option<Reservation>, AuthError> {
    let path = config.state_dir.join(FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(storage_error()),
    };
    if !metadata.is_file() || metadata.len() > 1 << 20 {
        return Err(storage_error());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o600 {
            return Err(storage_error());
        }
    }
    let record: Reservation = serde_json::from_slice(&fs::read(path).map_err(|_| storage_error())?)
        .map_err(|_| storage_error())?;
    if record.version != 1
        || record.snapshot.protocol_version != config.protocol_version
        || record.snapshot.chain_id != config.chain_id
        || record.snapshot.contract_address != config.contract_address
        || record.destination == [0; 20]
        || record.nullifier
            != v2::nullifier(&record.snapshot.secret_s, &record.snapshot.current_anchor)
        || (record.complete && record.transaction_hash.is_none())
    {
        return Err(storage_error());
    }
    if let Some(plan) = &record.plan {
        validate_plan(&record, plan)?;
    }
    if let Some(hash) = &record.transaction_hash {
        hex_bytes(hash, 32)?;
    }
    Ok(Some(record))
}

pub(crate) fn reserve(
    config: &AuthConfig,
    state: &NoteState,
    destination: [u8; 20],
) -> Result<Reservation, AuthError> {
    if state.protocol_version != config.protocol_version
        || state.chain_id != config.chain_id
        || state.contract_address != config.contract_address
        || destination == [0; 20]
    {
        return Err(AuthError::WithdrawalConflict);
    }
    if let Some(previous) = load(config)? {
        if previous.complete && previous.snapshot.note_id != state.note_id {
            archive(
                config,
                &previous,
                "reservation",
                &serde_json::to_vec(&previous).map_err(|_| storage_error())?,
            )?;
        } else {
            if previous.destination != destination || !same_state(&previous.snapshot, state) {
                return Err(AuthError::WithdrawalConflict);
            }
            return Ok(previous);
        }
    }
    let record = Reservation {
        version: 1,
        snapshot: state.clone(),
        destination,
        nullifier: v2::nullifier(&state.secret_s, &state.current_anchor),
        plan: None,
        complete: false,
        transaction_hash: None,
    };
    save(config, &record)?;
    Ok(record)
}

pub(crate) fn save(config: &AuthConfig, record: &Reservation) -> Result<(), AuthError> {
    atomic_write(
        &config.state_dir.join(FILE),
        &serde_json::to_vec(record).map_err(|_| storage_error())?,
    )
}

pub(crate) fn check_spending(config: &AuthConfig, note_id: Option<u32>) -> Result<(), AuthError> {
    if let Some(record) = load(config)? {
        if !record.complete || note_id == Some(record.snapshot.note_id) {
            return Err(AuthError::WithdrawalConflict);
        }
    }
    Ok(())
}

pub(crate) fn validate_plan(record: &Reservation, plan: &WithdrawalPlan) -> Result<(), AuthError> {
    let inputs = &plan.public_inputs;
    if plan.mode != WithdrawalMode::Mutual
        || !inputs.has_clearance
        || inputs.protocol_version != record.snapshot.protocol_version
        || inputs.chain_id != record.snapshot.chain_id
        || inputs.contract_address != record.snapshot.contract_address
        || inputs.note_id != record.snapshot.note_id
        || inputs.final_balance != record.snapshot.current_balance
        || inputs.destination != record.destination
        || inputs.withdrawal_nullifier != record.nullifier
        || plan.siblings.len() != 32
        || inputs.withdrawal_tag
            != v2::withdrawal_tag(
                &record.nullifier,
                &inputs.destination_field(),
                inputs.final_balance,
                true,
            )
    {
        return Err(AuthError::WithdrawalConflict);
    }
    Ok(())
}

pub(crate) fn public_status(record: Option<&Reservation>) -> Value {
    match record {
        None => json!({"phase": "none"}),
        Some(record) => {
            let mut status = json!({"phase": if record.complete {"complete"} else {"reserved"},
                "note_id": record.snapshot.note_id, "destination": hex(&record.destination),
                "final_balance": record.snapshot.current_balance.to_string(), "withdrawal_nullifier": hex(record.nullifier.as_bytes())});
            if let Some(hash) = &record.transaction_hash {
                status["transaction_hash"] = json!(hash);
            }
            status
        }
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), AuthError> {
    #[cfg(unix)]
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let temporary = path.with_extension("tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temporary).map_err(|_| storage_error())?;
    #[cfg(unix)]
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|_| storage_error())?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| storage_error())?;
    fs::rename(&temporary, path).map_err(|_| storage_error())?;
    File::open(path.parent().ok_or_else(storage_error)?)
        .and_then(|f| f.sync_all())
        .map_err(|_| storage_error())
}

fn archive(
    config: &AuthConfig,
    record: &Reservation,
    label: &str,
    bytes: &[u8],
) -> Result<(), AuthError> {
    let directory = config.state_dir.join("archive");
    fs::create_dir_all(&directory).map_err(|_| storage_error())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
            .map_err(|_| storage_error())?;
    }
    File::open(&config.state_dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| storage_error())?;
    atomic_write(
        &directory.join(format!(
            "oa-withdrawal-{}-{}-{label}.json",
            record.snapshot.note_id,
            record.nullifier.to_hex()
        )),
        bytes,
    )
}

// Called only after independently checking canonical finalized payout evidence.
pub(crate) fn complete(
    config: &AuthConfig,
    record: &mut Reservation,
    hash: &str,
) -> Result<(), AuthError> {
    let active_path = config.state_dir.join("note_state.json");
    if active_path.exists() {
        let active = NoteState::load(&active_path).map_err(|_| storage_error())?;
        if !same_state(&active, &record.snapshot) {
            return Err(AuthError::WithdrawalConflict);
        }
    }
    if zkapi_client::journal::PendingRequestJournal::read(
        &config.state_dir.join("pending_journal.json"),
    )?
    .is_some()
    {
        return Err(AuthError::PendingSettlement);
    }
    archive(
        config,
        record,
        "note",
        &serde_json::to_vec(&record.snapshot).map_err(|_| storage_error())?,
    )?;
    record.transaction_hash = Some(hash.to_lowercase());
    save(config, record)?;
    match fs::remove_file(&active_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(storage_error()),
    }
    File::open(&config.state_dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| storage_error())?;
    record.complete = true;
    save(config, record)
}

fn withdrawal_rpc_url_allowed(config: &AuthConfig, url: &reqwest::Url) -> bool {
    let loopback_http = config.chain_id == 31337
        && url.scheme() == "http"
        && url
            .host_str()
            .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .map_or(false, |address| address.is_loopback());
    (url.scheme() == "https" || loopback_http)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

async fn rpc(config: &AuthConfig, method: &str, params: Value) -> Result<Value, AuthError> {
    let failure = || {
        AuthError::Wallet("withdrawal RPC unavailable or invalid; preserve saved progress".into())
    };
    let url = config.demo_rpc_url.as_deref().ok_or_else(failure)?;
    let parsed = reqwest::Url::parse(url).map_err(|_| failure())?;
    if !withdrawal_rpc_url_allowed(config, &parsed) {
        return Err(failure());
    }
    // New clients inherit the daemon's authenticated local CONNECT proxy,
    // using direct TCP or Wisp with no fallback or account authorization header.
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| failure())?;
    let mut response = client
        .post(url)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .map_err(|_| failure())?;
    if !response.status().is_success() {
        return Err(failure());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
        if bytes.len() + chunk.len() > 1 << 20 {
            return Err(failure());
        }
        bytes.extend_from_slice(&chunk);
    }
    let response: Value = serde_json::from_slice(&bytes).map_err(|_| failure())?;
    if response["id"] != 1
        || response["jsonrpc"] != "2.0"
        || response.get("error").is_some()
        || response.get("result").is_none()
    {
        return Err(failure());
    }
    Ok(response["result"].clone())
}

fn quantity(value: &Value) -> Result<u64, AuthError> {
    let text = value.as_str().ok_or_else(storage_error)?;
    u64::from_str_radix(text.strip_prefix("0x").ok_or_else(storage_error)?, 16)
        .map_err(|_| storage_error())
}

pub(crate) fn validate_close_event(
    record: &Reservation,
    receipt: &Value,
    hash: &str,
) -> Result<(), AuthError> {
    if receipt["status"] != "0x1"
        || !receipt["transactionHash"]
            .as_str()
            .is_some_and(|value| value.eq_ignore_ascii_case(hash))
    {
        return Err(AuthError::InvalidInput(
            "withdrawal receipt is not a successful matching transaction".into(),
        ));
    }
    let topic = format!(
        "0x{:x}",
        Keccak256::digest(b"MutualClose(uint32,uint256,uint128,address)")
    );
    let vault = hex(&record.snapshot.contract_address.as_bytes()[12..]);
    let note_topic = format!("0x{:064x}", record.snapshot.note_id);
    // All event parameters except indexed noteId are fixed ABI words.
    let expected_data = format!(
        "{}{:064x}{}{}",
        hex(record.nullifier.as_bytes()),
        record.snapshot.current_balance,
        "0".repeat(24),
        &hex(&record.destination)[2..]
    );
    let matches = receipt["logs"]
        .as_array()
        .ok_or_else(storage_error)?
        .iter()
        .filter(|log| {
            log["removed"] != true
                && log["address"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(&vault))
                && log["topics"].as_array().is_some_and(|topics| {
                    topics.len() == 2
                        && topics[0]
                            .as_str()
                            .is_some_and(|value| value.eq_ignore_ascii_case(&topic))
                        && topics[1]
                            .as_str()
                            .is_some_and(|value| value.eq_ignore_ascii_case(&note_topic))
                })
                && log["data"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(&expected_data))
        })
        .count();
    if matches != 1 {
        return Err(AuthError::InvalidInput(
            "withdrawal receipt has no unique matching MutualClose payout event".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn confirm_receipt(
    config: &AuthConfig,
    record: &Reservation,
    hash: &str,
) -> Result<(), AuthError> {
    confirm_receipt_using(config, record, hash, |method, params| {
        rpc(config, method, params)
    })
    .await
}

async fn confirm_receipt_using<F, Fut>(
    config: &AuthConfig,
    record: &Reservation,
    hash: &str,
    mut request: F,
) -> Result<(), AuthError>
where
    F: FnMut(&'static str, Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value, AuthError>>,
{
    hex_bytes(hash, 32)?;
    if quantity(&request("eth_chainId", json!([])).await?)? != config.chain_id {
        return Err(AuthError::WithdrawalConflict);
    }
    let receipt = request("eth_getTransactionReceipt", json!([hash])).await?;
    if receipt.is_null() {
        return Err(AuthError::OaWithdrawalPending);
    }
    validate_close_event(record, &receipt, hash)?;
    let number = quantity(&receipt["blockNumber"])?;
    let hash = receipt["blockHash"].as_str().ok_or_else(storage_error)?;
    hex_bytes(hash, 32)?;
    let finalized = request("eth_getBlockByNumber", json!(["finalized", false])).await?;
    if quantity(&finalized["number"])? < number {
        return Err(AuthError::OaWithdrawalPending);
    }
    let canonical = request(
        "eth_getBlockByNumber",
        json!([receipt["blockNumber"], false]),
    )
    .await?;
    if quantity(&canonical["number"])? != number
        || !canonical["hash"]
            .as_str()
            .is_some_and(|value| value.eq_ignore_ascii_case(hash))
    {
        return Err(AuthError::OaWithdrawalPending);
    }
    if quantity(&request("eth_chainId", json!([])).await?)? != config.chain_id {
        return Err(AuthError::WithdrawalConflict);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn withdrawal_rpc_allows_http_only_for_loopback_anvil() {
        let mut config = AuthConfig { chain_id: 31337, ..Default::default() };
        for allowed in ["http://127.0.0.1:8545", "http://[::1]:8545"] {
            let url = reqwest::Url::parse(allowed).unwrap();
            assert!(withdrawal_rpc_url_allowed(&config, &url), "{allowed}");
        }
        for denied in ["http://192.0.2.1:8545", "http://127.0.0.1:8545/#fragment", "http://user@127.0.0.1:8545"] {
            let url = reqwest::Url::parse(denied).unwrap();
            assert!(!withdrawal_rpc_url_allowed(&config, &url), "{denied}");
        }
        let public_http = reqwest::Url::parse("http://127.0.0.1:8545").unwrap();
        config.chain_id = 11155111;
        assert!(!withdrawal_rpc_url_allowed(&config, &public_http));
        let production_https = reqwest::Url::parse("https://rpc.example").unwrap();
        assert!(withdrawal_rpc_url_allowed(&config, &production_https));
    }

    pub(crate) fn fixture() -> (tempfile::TempDir, AuthConfig, NoteState) {
        let directory = tempfile::tempdir().unwrap();
        let config = AuthConfig {
            state_dir: directory.path().to_path_buf(),
            chain_id: 11_155_111,
            contract_address: Felt252::from_u64(0x12345),
            indexer_url: "http://127.0.0.1:1".into(),
            protocol_server_url: "http://127.0.0.1:1".into(),
            ..Default::default()
        };
        let note = NoteState::new_from_deposit(
            2,
            config.chain_id,
            config.contract_address,
            7,
            Felt252::from_u64(42),
            1_500_000,
            4_000_000_000,
            "0x1".into(),
            Felt252::ONE,
            Felt252::ONE,
        );
        note.save(&config.state_dir.join("note_state.json"))
            .unwrap();
        (directory, config, note)
    }

    pub(crate) fn plan(record: &Reservation) -> WithdrawalPlan {
        let mut destination = [0; 32];
        destination[12..].copy_from_slice(&record.destination);
        WithdrawalPlan {
            mode: WithdrawalMode::Mutual,
            siblings: vec![Felt252::ZERO; 32],
            public_inputs: zkapi_types::WithdrawalPublicInputsV2 {
                protocol_version: 2,
                chain_id: record.snapshot.chain_id,
                contract_address: record.snapshot.contract_address,
                active_root: Felt252::ONE,
                state_signing_key_x: Felt252::ZERO,
                state_signing_key_y: Felt252::ONE,
                clearance_signing_key_x: Felt252::ZERO,
                clearance_signing_key_y: Felt252::ONE,
                note_id: record.snapshot.note_id,
                final_balance: record.snapshot.current_balance,
                destination: record.destination,
                withdrawal_nullifier: record.nullifier,
                has_clearance: true,
                withdrawal_tag: v2::withdrawal_tag(
                    &record.nullifier,
                    &Felt252(destination),
                    record.snapshot.current_balance,
                    true,
                ),
            },
            proof: zkapi_types::wire::Groth16ProofWire {
                backend: zkapi_types::wire::ProofBackendWire::Groth16Bn254,
                proof: "test-proof".into(),
            },
        }
    }

    fn receipt(record: &Reservation, hash: &str) -> Value {
        json!({"status":"0x1","transactionHash":hash,"blockNumber":"0x64","blockHash":hex(&[3;32]),
            "logs":[{"address":hex(&record.snapshot.contract_address.as_bytes()[12..]),
                "topics":[format!("0x{:x}",Keccak256::digest(b"MutualClose(uint32,uint256,uint128,address)")),format!("0x{:064x}",record.snapshot.note_id)],
                "data":format!("{}{:064x}{}{}",hex(record.nullifier.as_bytes()),record.snapshot.current_balance,"0".repeat(24),&hex(&record.destination)[2..])}]})
    }

    #[test]
    fn reservation_survives_restart_and_freezes_private_state() {
        let (_directory, config, note) = fixture();
        let record = reserve(&config, &note, [1; 20]).unwrap();
        let restored = load(&config).unwrap().unwrap();
        assert!(same_state(&restored.snapshot, &note));
        assert!(check_spending(&config, Some(note.note_id)).is_err());
        assert!(check_spending(&config, None).is_err());
        assert!(reserve(&config, &note, [2; 20]).is_err());
        let mut changed = note.clone();
        changed.current_balance -= 1;
        assert!(reserve(&config, &changed, [1; 20]).is_err());
        let public = public_status(Some(&record));
        assert_eq!(public["phase"], "reserved");
        assert_eq!(public["final_balance"], "1500000");
        assert_eq!(public["withdrawal_nullifier"].as_str().unwrap().len(), 66);
        for secret_field in [
            "snapshot",
            "secret_s",
            "current_anchor",
            "balance_blinding",
            "state_signature",
            "plan",
        ] {
            assert!(public.get(secret_field).is_none());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(config.state_dir.join(FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        let mut wrong_chain = config.clone();
        wrong_chain.chain_id += 1;
        assert!(load(&wrong_chain).is_err());
        let mut wrong_vault = config.clone();
        wrong_vault.contract_address = Felt252::ONE;
        assert!(load(&wrong_vault).is_err());
        fs::write(config.state_dir.join(FILE), "broken").unwrap();
        assert!(check_spending(&config, Some(note.note_id)).is_err());
    }

    #[test]
    fn durable_close_retains_archive_and_allows_only_distinct_new_note() {
        let (_directory, config, note) = fixture();
        let mut record = reserve(&config, &note, [1; 20]).unwrap();
        record.plan = Some(plan(&record));
        save(&config, &record).unwrap();
        let hash = hex(&[4; 32]);
        // Reproduce a crash after the old note was removed, before complete saved.
        record.transaction_hash = Some(hash.clone());
        save(&config, &record).unwrap();
        fs::remove_file(config.state_dir.join("note_state.json")).unwrap();
        complete(&config, &mut record, &hash).unwrap();
        assert!(load(&config).unwrap().unwrap().complete);
        assert!(check_spending(&config, Some(note.note_id)).is_err());
        assert!(check_spending(&config, None).is_ok());
        let mut next = note.clone();
        next.note_id += 1;
        next.save(&config.state_dir.join("note_state.json"))
            .unwrap();
        assert!(check_spending(&config, Some(next.note_id)).is_ok());
        assert!(
            complete(&config, &mut record, &hash).is_err(),
            "must not delete a newer note"
        );
        let next_record = reserve(&config, &next, [2; 20]).unwrap();
        assert_eq!(next_record.snapshot.note_id, next.note_id);
        assert!(!next_record.complete);
        let archived: Vec<_> = fs::read_dir(config.state_dir.join("archive"))
            .unwrap()
            .collect();
        assert_eq!(
            archived.len(),
            2,
            "both the closed note and prior reservation must survive"
        );
    }

    #[test]
    fn close_fails_closed_for_pending_or_corrupt_settlement_journal() {
        let (_directory, config, note) = fixture();
        let mut record = reserve(&config, &note, [1; 20]).unwrap();
        fs::write(config.state_dir.join("pending_journal.json"), "corrupt").unwrap();
        assert!(complete(&config, &mut record, &hex(&[4; 32])).is_err());
        assert!(config.state_dir.join("note_state.json").exists());
        assert!(!load(&config).unwrap().unwrap().complete);
    }

    #[test]
    fn payout_requires_exact_unique_event_not_just_closed_note_status() {
        let (_directory, config, note) = fixture();
        let record = reserve(&config, &note, [1; 20]).unwrap();
        let hash = hex(&[4; 32]);
        let valid = receipt(&record, &hash);
        validate_close_event(&record, &valid, &hash).unwrap();
        for field in ["address", "data"] {
            let mut bad = valid.clone();
            bad["logs"][0][field] = json!("0x00");
            assert!(
                validate_close_event(&record, &bad, &hash).is_err(),
                "{field}"
            );
        }
        for topic in 0..2 {
            let mut bad = valid.clone();
            bad["logs"][0]["topics"][topic] = json!(hex(&[0; 32]));
            assert!(validate_close_event(&record, &bad, &hash).is_err());
        }
        let mut bad = valid.clone();
        bad["logs"][0]["removed"] = json!(true);
        assert!(validate_close_event(&record, &bad, &hash).is_err());
        let mut bad = valid.clone();
        bad["status"] = json!("0x0");
        assert!(validate_close_event(&record, &bad, &hash).is_err());
        let mut bad = valid.clone();
        bad["logs"] = json!([valid["logs"][0], valid["logs"][0]]);
        assert!(validate_close_event(&record, &bad, &hash).is_err());
        assert!(validate_close_event(&record, &valid, &hex(&[5; 32])).is_err());
    }

    #[tokio::test]
    async fn confirmation_requires_finalized_canonical_block_and_stable_chain() {
        let (_directory, config, note) = fixture();
        let record = reserve(&config, &note, [1; 20]).unwrap();
        let hash = hex(&[4; 32]);
        for case in [
            "valid",
            "pending",
            "unfinalized",
            "reorg",
            "wrong_chain",
            "changed_chain",
        ] {
            let mut chain_reads = 0;
            let outcome = confirm_receipt_using(&config, &record, &hash, |method, _params| {
                std::future::ready(Ok(match method {
                    "eth_chainId" => {
                        chain_reads += 1;
                        json!(format!(
                            "0x{:x}",
                            if case == "wrong_chain"
                                || (case == "changed_chain" && chain_reads == 2)
                            {
                                1
                            } else {
                                config.chain_id
                            }
                        ))
                    }
                    "eth_getTransactionReceipt" => {
                        if case == "pending" {
                            Value::Null
                        } else {
                            receipt(&record, &hash)
                        }
                    }
                    "eth_getBlockByNumber" if _params[0] == "finalized" => {
                        json!({"number":if case == "unfinalized" {"0x63"} else {"0x64"}})
                    }
                    "eth_getBlockByNumber" => {
                        json!({"number":"0x64","hash":hex(&[if case == "reorg" {7} else {3};32])})
                    }
                    _ => panic!("unexpected RPC"),
                }))
            })
            .await;
            assert_eq!(outcome.is_ok(), case == "valid", "{case}");
            assert!(
                config.state_dir.join("note_state.json").exists(),
                "checking evidence alone must never remove private state"
            );
        }
    }

    #[test]
    fn destination_is_an_explicit_nonzero_evm_address() {
        assert_eq!(destination(&hex(&[1; 20])).unwrap(), [1; 20]);
        for bad in [
            hex(&[0; 20]),
            hex(&[1; 32]),
            "11".repeat(20),
            "0xwrong".into(),
        ] {
            assert!(destination(&bad).is_err());
        }
    }
}
