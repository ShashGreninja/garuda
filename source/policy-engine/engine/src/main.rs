//! Shared wiring. Owned by neither branch: agree changes before editing.
//!
//! Everything a user does goes through the daemon's socket (`engine.sock`), from the `wallet`.
//! The command line keeps only what must not be reachable over the socket: starting the daemon,
//! setting the first policy password, and choosing who may connect (D93).

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};
use policy_engine::{admin, cast, daemon, storage, store};

#[derive(Parser)]
#[command(
    name = "policy-engine",
    about = "Policy checks and approval for wallet transactions"
)]
struct Cli {
    /// Config file (default: $XDG_CONFIG_HOME/policy-engine/store.json)
    #[arg(long, global = true)]
    store: Option<PathBuf>,

    /// Transaction history database (default: $XDG_STATE_HOME/policy-engine/policy-engine.db)
    #[arg(long, global = true)]
    db: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Serve clients (the wallet) on a Unix socket: the normal way to run the engine
    Daemon {
        /// Socket path; its folder is created 0750
        #[arg(long, default_value = engine_proto::DEFAULT_SOCKET)]
        socket: PathBuf,
        #[arg(long, default_value = "sepolia")]
        network: String,
    },
    /// Set the first policy password (change it later from the wallet: `set password`)
    #[command(subcommand)]
    Password(admin::PasswordCmd),
    /// Who can reach the socket (D93): `dev` (pe-clients members; reads need `allow reads`) or
    /// `setgid` (only the setgid wallet; reads open). Set by setup-engine-user.sh
    AccessMode { mode: store::AccessMode },
}

fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let store_path = match cli.store {
        Some(p) => p,
        None => store::default_path()?,
    };
    match cli.cmd {
        Cmd::Daemon { socket, network } => {
            let db_path = match cli.db {
                Some(p) => p,
                None => storage::default_path()?,
            };
            daemon::run(
                &socket,
                daemon::Ctx {
                    net: cast::network(&network)?,
                    store_path,
                    db_path,
                    busy: Default::default(),
                },
            )
        }
        Cmd::Password(c) => admin::password(c, &store_path),
        Cmd::AccessMode { mode } => admin::access_mode(mode, &store_path),
    }
    .map(|_| ExitCode::SUCCESS)
}
