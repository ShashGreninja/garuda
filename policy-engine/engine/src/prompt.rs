//! f010201. Interactive menus: add payee, over-cap warning.
//! Text that goes with a prompt is printed to stderr, where dialoguer draws the prompt, so it
//! is seen even when stdout is redirected.

use alloy_primitives::{Address, U256};
use anyhow::{Result, bail};
use dialoguer::{Confirm, Input, Select};

use crate::input::{self, fmt_eth};
use crate::types::{CapBreach, CapKind, ResolvedTx};

pub enum AddChoice {
    Add,
    NotNow,
    NeverAsk,
}

pub fn ask_address(name: &str) -> Result<Address> {
    let s: String = Input::new()
        .with_prompt(format!("Address for \"{name}\" (full 0x...)"))
        .validate_with(|s: &String| input::address(s).map(|_| ()).map_err(|e| e.to_string()))
        .interact_text()?;
    input::address(&s)
}

pub fn ask_add(who: &str) -> Result<AddChoice> {
    let choice = Select::new()
        .with_prompt(format!("Save {who} to your payee list?"))
        .items(["Add", "Not now", "Never ask again for this payee"])
        .default(1)
        .interact()?;
    Ok(match choice {
        0 => AddChoice::Add,
        2 => AddChoice::NeverAsk,
        _ => AddChoice::NotNow,
    })
}

/// Asks before creating an unknown tag. A non-interactive run must add it explicitly with
/// `policy-engine tag add`, so the pipeline can never invent a category.
pub fn confirm_new_tag(tag: &str) -> Result<bool> {
    use std::io::IsTerminal;
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        bail!("tag \"{tag}\" is not saved; add it with `policy-engine tag add {tag}`");
    }
    Ok(Confirm::new()
        .with_prompt(format!("Tag \"{tag}\" isn't saved. Add it?"))
        .default(false)
        .interact()?)
}

pub fn ask_name(suggested: Option<&str>) -> Result<String> {
    let mut prompt = Input::<String>::new().with_prompt("Payee name");
    if let Some(s) = suggested {
        prompt = prompt.default(s.to_string());
    }
    let s = prompt
        .validate_with(|s: &String| input::name(s).map(|_| ()).map_err(|e| e.to_string()))
        .interact_text()?;
    input::name(&s)
}

/// Empty answer = no cap.
pub fn ask_cap(label: &str) -> Result<Option<U256>> {
    let s: String = Input::new()
        .with_prompt(format!("{label} in ETH (empty for none)"))
        .allow_empty(true)
        .validate_with(|s: &String| {
            if s.trim().is_empty() {
                Ok(())
            } else {
                input::eth(s).map(|_| ()).map_err(|e| e.to_string())
            }
        })
        .interact_text()?;
    if s.trim().is_empty() {
        Ok(None)
    } else {
        input::eth(&s).map(Some)
    }
}

/// For changing an existing cap. Returns `None` to keep it, else the raw answer
/// (an ETH amount or "none"), validated with the same parser as the CLI flag.
pub fn ask_cap_update(label: &str, current: Option<U256>) -> Result<Option<String>> {
    let current = current.map_or_else(|| "none".into(), |w| format!("{} ETH", fmt_eth(w)));
    let s: String = Input::new()
        .with_prompt(format!(
            "{label}, currently {current} (Enter to keep, an ETH amount, or none)"
        ))
        .allow_empty(true)
        .validate_with(|s: &String| {
            if s.trim().is_empty() {
                Ok(())
            } else {
                crate::admin::cap_change(Some(s.clone()))
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
        })
        .interact_text()?;
    Ok(Some(s.trim().to_string()).filter(|s| !s.is_empty()))
}

pub fn over_cap_warning(tx: &ResolvedTx, breaches: &[CapBreach]) {
    let who = tx.payee_name.as_deref().unwrap_or("this payee");
    eprintln!(
        "\n!! This payment to \"{who}\" ({}) is over a cap you set:",
        tx.payee_address
    );
    for b in breaches {
        let over = fmt_eth(b.attempted_wei - b.cap_wei);
        match b.kind {
            CapKind::PerTx => eprintln!(
                "   per-transaction cap {} ETH, this payment {} ETH ({over} ETH over)",
                fmt_eth(b.cap_wei),
                fmt_eth(b.attempted_wei)
            ),
            CapKind::Weekly => eprintln!(
                "   weekly cap {} ETH, 7-day total with this payment {} ETH ({over} ETH over)",
                fmt_eth(b.cap_wei),
                fmt_eth(b.attempted_wei)
            ),
            kind => eprintln!(
                "   {} cap {} ETH, this wallet's total with this payment {} ETH ({over} ETH over)",
                kind.label(),
                fmt_eth(b.cap_wei),
                fmt_eth(b.attempted_wei)
            ),
        }
    }
    eprintln!("   If you didn't ask for this amount, cancel.\n");
}
