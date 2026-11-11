//! f0301. The policy engine as a client of `winsol-bridge`'s `engine.sock`.
//!
//! Before this, the approval screen was a terminal prompt and the engine signed with a
//! Foundry keystore. With WinSol the user approves in the extension instead: the engine
//! parses and checks the request, builds unsigned transactions (`cast mktx
//! --raw-unsigned`), sends `approval.request`, checks every transaction the vault signed
//! and publishes it with `cast publish`. No key enters this process.
//!
//! The message formats are docs/extension/PROTOCOL.md 2.2-2.4; this module implements the
//! engine's half of them.

pub mod conn;
pub mod flow;
pub mod verify;

use std::collections::VecDeque;
use std::path::Path;
use std::process::ExitCode;

use alloy_primitives::Address;
use anyhow::{Context, Result};

use crate::store::Store;
use crate::types::Network;

use flow::Ctx;

/// How long to wait before trying the socket again when the bridge is not running.
const RETRY: std::time::Duration = std::time::Duration::from_secs(2);

/// `policy-engine serve`: connect to the extension, then answer `review` until stopped.
/// With `one`, handle that request id once and exit (tests, and a one-off run).
pub fn serve(
    net: &Network,
    spool: &Path,
    store_path: &Path,
    db_path: &Path,
    one: Option<&str>,
) -> Result<ExitCode> {
    let ctx = Ctx {
        net,
        spool,
        store_path,
        db_path,
    };
    let home = conn::home()?;
    eprintln!(
        "policy-engine serve: {} on {}, socket {}",
        store_path.display(),
        net.name,
        conn::socket_path(&home).display()
    );
    // Request ids the extension asked for while the engine was busy with another.
    let mut pending: VecDeque<String> = VecDeque::new();
    loop {
        match conn::Conn::open(&home) {
            Ok(mut c) => {
                eprintln!("winsol-bridge connected; waiting for the extension to ask for a review");
                if let Err(e) = announce(&mut c, net, store_path) {
                    eprintln!("could not announce the engine: {e:#}");
                }
                if let Some(id) = one {
                    flow::review(&mut c, &ctx, id, &mut pending);
                    for other in pending {
                        eprintln!("not reviewing {other}: --one handles a single request");
                    }
                    return Ok(ExitCode::SUCCESS);
                }
                if let Err(e) = answer(&mut c, &ctx, store_path, &mut pending) {
                    eprintln!("connection lost: {e:#}; reconnecting");
                }
            }
            Err(e) => eprintln!("{e:#}"),
        }
        std::thread::sleep(RETRY);
    }
}

/// `engine.status`, then `directory`, so the extension's address book and health line fill
/// in as soon as the engine connects.
fn announce(c: &mut conn::Conn, net: &Network, store_path: &Path) -> Result<()> {
    c.status(false, net.name)?;
    match Store::open(store_path) {
        Ok(store) => c.directory(&store.data),
        // No store yet, or another engine run holds it: a child process could not take the
        // lock. Health still works; the names arrive on the next `directory.get`.
        Err(e) => {
            eprintln!("no directory yet: {e:#}");
            Ok(())
        }
    }
}

fn answer(
    c: &mut conn::Conn,
    ctx: &Ctx,
    store_path: &Path,
    pending: &mut VecDeque<String>,
) -> Result<()> {
    loop {
        // Reviews that arrived while another ran, oldest first. They survive a reconnect:
        // the extension that asked is still waiting for them.
        if let Some(next) = pending.pop_front() {
            eprintln!("processing queued review {next}");
            flow::review(c, ctx, &next, pending);
            continue;
        }
        let msg = match c.read_message().context("reading a message")? {
            conn::Incoming::Msg(msg) => msg,
            // One unusable line must not cost the connection: the bridge keeps the socket
            // open, so the next line still lines up. Say so when the line named a request.
            conn::Incoming::Bad { why, request } => {
                eprintln!("refused a message: {why}");
                if let Some(request) = request {
                    c.request_error(&request, "bad_message")?;
                }
                continue;
            }
        };
        match msg {
            conn::Msg::Review { request, .. } => flow::review(c, ctx, &request, pending),
            conn::Msg::DirectoryGet { .. } => match Store::open(store_path) {
                Ok(store) => c.directory(&store.data)?,
                // A run holds the lock: the names can wait for the next request.
                Err(e) => eprintln!("directory.get: {e:#}"),
            },
            conn::Msg::AccountRegister { name, address, .. } => {
                register(c, store_path, &name, address)?;
            }
            // hello.* only happens during the handshake, and a prompt answer with nothing
            // outstanding is stale: both are ignored.
            conn::Msg::Refused { code } => eprintln!("winsol-bridge refused a message: {code}"),
            _ => {}
        }
    }
}

/// `account.register` (PROTOCOL.md 2.2). A payer the store already knows must match; the
/// engine never invents one, because `payer add` also needs the address. See ISSUES I3.
fn register(c: &mut conn::Conn, store_path: &Path, name: &str, address: Address) -> Result<()> {
    let store = match Store::open(store_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("account.register: {e:#}");
            return Ok(());
        }
    };
    match store.data.payer(name) {
        Some(p) if p.address == address => {}
        Some(p) => eprintln!(
            "account.register: \"{name}\" is {address} in WinSol but {} here; not registering",
            p.address
        ),
        None => eprintln!(
            "account.register: no wallet \"{name}\" here; add it with `policy-engine payer add`"
        ),
    }
    c.directory(&store.data)
}
