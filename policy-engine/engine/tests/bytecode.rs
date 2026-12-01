//! tier: integration
//! blocks: PE-BATCH
//!
//! The contract bytecode embedded in the engine (`policy-engine/contracts/bytecode/`) must be
//! exactly what forge builds from the reviewed source. The daemon deploys and calls these
//! contracts, so stale bytecode would run code nobody reviewed. Needs `forge` on `PATH`.

use std::path::Path;
use std::process::Command;

use policy_engine::batch::abi;

#[test]
fn bytecode_matches_forge() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../contracts");
    for (name, embedded, field) in [
        ("BatchPayer", abi::BATCH_PAYER_INIT, "bytecode"),
        ("BatchPayer", abi::BATCH_PAYER_RUNTIME, "deployedBytecode"),
        ("BatchExecutor", abi::BATCH_EXECUTOR_INIT, "bytecode"),
        (
            "BatchExecutor",
            abi::BATCH_EXECUTOR_RUNTIME,
            "deployedBytecode",
        ),
        ("RecurringPayment", abi::RECURRING_INIT, "bytecode"),
        ("MandateExecutor", abi::MANDATE_EXECUTOR_INIT, "bytecode"),
        (
            "MandateExecutor",
            abi::MANDATE_EXECUTOR_RUNTIME,
            "deployedBytecode",
        ),
        ("RecurringPayer", abi::RECURRING_PAYER_INIT, "bytecode"),
        (
            "RecurringPayer",
            abi::RECURRING_PAYER_RUNTIME,
            "deployedBytecode",
        ),
        // Planted on anvil by scripts/demo.sh (D164); never deployed elsewhere.
        (
            "TestUSDT",
            policy_engine::cast::TEST_USDT_RUNTIME,
            "deployedBytecode",
        ),
    ] {
        let out = Command::new("forge")
            .args(["inspect", name, field])
            .current_dir(&dir)
            .output()
            .expect("running forge. Is Foundry installed and on PATH?");
        assert!(out.status.success(), "forge inspect {name} failed");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            embedded.trim(),
            "contracts/bytecode/{name} ({field}) is stale: re-export it with forge inspect"
        );
    }
}
