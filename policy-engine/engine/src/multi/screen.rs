//! f020203. The run's approval screen (one page: the mode reminder, every chunk with its
//! payments, every separate transaction, totals) and the final report.
//!
//! `lines` and `report` are pure and built only from resolved data, preflight numbers and
//! the decider's plan, never from pipeline text (AGENTS.md, D15). `approve` shows the lines
//! in a ratatui pager and returns the key the user chose; it refuses without a terminal on
//! stdin and stdout (D22).

use std::io::IsTerminal;

use alloy_primitives::U256;
use anyhow::{Result, bail};

use crate::batch::run::cap_line;
use crate::input::{fmt_eth, fmt_units};
use crate::store::Payer;
use crate::types::{Network, ResolvedTx};

use super::plan::{Decision, Verdict};
use super::send::{Fees, Outcome};
use super::settings::{Method, Mode};

/// One transaction as the screen shows it.
pub struct TxView {
    pub label: String,
    /// "chunk" lines say what fails together; "separate" lines say why it is on its own.
    pub heading: String,
    pub items: Vec<usize>,
    pub value: U256,
    pub gas_limit: u64,
}

pub struct View<'a> {
    pub net: &'a Network,
    pub payer: &'a Payer,
    pub run_id: &'a str,
    pub mode: Mode,
    pub saved_mode: Mode,
    pub method: Option<Method>,
    pub payments: &'a [ResolvedTx],
    /// Full id per payment (`R-…-C1-P3`), indexed like `payments`.
    pub ids: &'a [String],
    pub txs: &'a [TxView],
    pub decision: &'a Decision,
    pub fees: Fees,
    pub gas_price: U256,
    pub balance: U256,
    pub setup_note: Option<String>,
}

fn name(tx: &ResolvedTx) -> &str {
    tx.payee_name.as_deref().unwrap_or("(one-off)")
}

fn gas_eth(gas: u64, price: U256) -> String {
    fmt_eth(U256::from(gas).saturating_mul(price))
}

pub fn lines(v: &View) -> Vec<String> {
    let mut l = Vec::new();
    let total_value = v
        .payments
        .iter()
        .fold(U256::ZERO, |a, t| a.saturating_add(t.amount_wei));
    let max_gas = v.txs.iter().fold(U256::ZERO, |a, t| {
        a.saturating_add(U256::from(t.gas_limit).saturating_mul(v.fees.max_fee))
    });
    l.push(format!(
        "Send {} payments from \"{}\" on {} (testnet, chain {}) · run {}",
        v.payments.len(),
        v.payer.name,
        v.net.name,
        v.net.chain_id,
        v.run_id
    ));
    l.push(format!("  From {}", v.payer.address));
    l.push(String::new());

    // The reminder: always shown, before anything else about the payments.
    let whose = if v.mode == v.saved_mode {
        "your saved choice".to_string()
    } else {
        format!(
            "changed for this run; saved choice is {}",
            v.saved_mode.code()
        )
    };
    l.push(format!("Batching: {}  ({whose})", v.mode.label()));
    l.push(format!("  {}", v.mode.example()));
    if v.mode == Mode::AllOrNothing && !v.decision.singles.is_empty() {
        l.push(format!(
            "  ! {} payment(s) can't go in the batch and are sent separately (listed below): they succeed or fail on their own, even in mode B.",
            v.decision.singles.len()
        ));
    }
    if let Some(m) = v.method.filter(|_| v.decision.batches()) {
        l.push(format!("  Method: {}", m.label()));
    }
    l.push(
        "  [m] change it for this run (needs the policy password; 3 wrong tries cancel the run)"
            .into(),
    );
    match v.decision.verdict() {
        Verdict::Saves(g) => l.push(format!(
            "  Gas: batching saves about {} ETH against sending separately (A).",
            gas_eth(g, v.gas_price)
        )),
        Verdict::CostsMore(g) if v.mode.batches() => l.push(format!(
            "  Gas: for this run A (no batching) would be cheaper by about {} ETH{}.",
            gas_eth(g, v.gas_price),
            if v.decision.setup_gas > 0 {
                ", mostly the one-time setup"
            } else {
                ""
            }
        )),
        _ => {}
    }
    if let Some(n) = &v.setup_note {
        l.push(format!("  {n}"));
    }
    l.push(
        "  Order: one wallet's transactions are mined in nonce order. A reverted one never blocks the rest; a stuck one is reported and you choose."
            .into(),
    );
    l.push(String::new());

    for (k, t) in v.txs.iter().enumerate() {
        l.push(format!(
            "{} · {} payment(s) · {} ETH · sent {} of {}",
            t.heading,
            t.items.len(),
            fmt_eth(t.value),
            k + 1,
            v.txs.len()
        ));
        l.push(format!(
            "    gas at most {} ETH ({} units at up to {} gwei)",
            gas_eth(t.gas_limit, v.fees.max_fee),
            t.gas_limit,
            fmt_units(v.fees.max_fee, 9)
        ));
        for &i in &t.items {
            let p = &v.payments[i];
            l.push(format!(
                "  {:<22} {:<12} {}  {} ETH",
                v.ids[i],
                name(p),
                p.payee_address,
                fmt_eth(p.amount_wei)
            ));
            l.push(format!("  {:<22} {}", "", cap_line(p)));
            if !p.cap_breaches.is_empty() {
                l.push(format!(
                    "  {:<22} !!! a cap was overridden with the policy password !!!",
                    ""
                ));
            }
        }
        l.push(String::new());
    }

    l.push(format!(
        "Total: {} ETH to {} payees + gas at most {} ETH = at most {} ETH",
        fmt_eth(total_value),
        v.payments.len(),
        fmt_eth(max_gas),
        fmt_eth(total_value.saturating_add(max_gas))
    ));
    l.push(format!(
        "Balance: {} ETH now, at least {} ETH after.",
        fmt_eth(v.balance),
        fmt_eth(
            v.balance
                .saturating_sub(total_value.saturating_add(max_gas))
        )
    ));
    l.push(format!(
        "Testnet only ({}, chain {}). Nothing is sent until you press y.",
        v.net.name, v.net.chain_id
    ));
    l
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Send,
    Cancel,
    ChangeMode,
}

/// Key handling for the pager, separate from the terminal so it can be tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Up,
    Down,
    PageUp,
    PageDown,
    Esc,
    Other,
}

pub enum Step {
    Done(Action),
    Scroll(u16),
    Stay,
}

pub fn on_key(key: Key, scroll: u16, max: u16, page: u16) -> Step {
    match key {
        Key::Char('y') | Key::Char('Y') => Step::Done(Action::Send),
        Key::Char('n') | Key::Char('N') | Key::Char('q') | Key::Esc => Step::Done(Action::Cancel),
        Key::Char('m') | Key::Char('M') => Step::Done(Action::ChangeMode),
        Key::Up | Key::Char('k') => Step::Scroll(scroll.saturating_sub(1)),
        Key::Down | Key::Char('j') => Step::Scroll((scroll + 1).min(max)),
        Key::PageUp => Step::Scroll(scroll.saturating_sub(page)),
        Key::PageDown | Key::Char(' ') => Step::Scroll((scroll + page).min(max)),
        _ => Step::Stay,
    }
}

pub fn require_terminal() -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("approval needs an interactive terminal (stdin and stdout); nothing was sent");
    }
    Ok(())
}

/// Shows the screen full-page until y, n or m. Afterwards the lines are printed to stdout
/// too, so what was approved stays in the scrollback.
pub fn approve(lines: &[String]) -> Result<Action> {
    require_terminal()?;
    let mut terminal = ratatui::init();
    let result = pager(&mut terminal, lines);
    ratatui::restore();
    for line in lines {
        println!("{line}");
    }
    result
}

fn pager(terminal: &mut ratatui::DefaultTerminal, lines: &[String]) -> Result<Action> {
    use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
    use ratatui::layout::{Constraint, Layout};
    use ratatui::text::Line;
    use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

    let text: Vec<Line> = lines.iter().map(|s| Line::raw(s.as_str())).collect();
    let mut scroll: u16 = 0;
    loop {
        let mut page = 10;
        terminal.draw(|f| {
            let [body, foot] =
                Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(f.area());
            page = body.height.saturating_sub(2).max(1);
            f.render_widget(
                Paragraph::new(text.clone())
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(" Approve payments "),
                    )
                    .wrap(Wrap { trim: false })
                    .scroll((scroll, 0)),
                body,
            );
            f.render_widget(
                Paragraph::new(
                    "[y] send   [n] cancel   [m] change batching mode   [↑↓ PgUp PgDn] scroll",
                ),
                foot,
            );
        })?;
        let Event::Key(k) = event::read()? else {
            continue;
        };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        let key = match k.code {
            KeyCode::Char(c) => Key::Char(c),
            KeyCode::Up => Key::Up,
            KeyCode::Down => Key::Down,
            KeyCode::PageUp => Key::PageUp,
            KeyCode::PageDown => Key::PageDown,
            KeyCode::Esc => Key::Esc,
            _ => Key::Other,
        };
        let max = (lines.len() as u16).saturating_sub(1);
        match on_key(key, scroll, max, page) {
            Step::Done(a) => return Ok(a),
            Step::Scroll(s) => scroll = s,
            Step::Stay => {}
        }
    }
}

/// The report after a run: every payment with its id, full address, amount and outcome,
/// then the ones that weren't paid again on their own.
pub fn report(run_id: &str, payments: &[ResolvedTx], ids: &[String], out: &[Outcome]) -> String {
    let paid = out.iter().filter(|o| o.is_paid()).count();
    let mut s = format!("Run {run_id}: {paid} of {} paid.\n", payments.len());
    let row = |i: usize| -> String {
        let p = &payments[i];
        let (tag, detail) = match &out[i] {
            Outcome::Paid { hash } => ("PAID", format!("tx {hash}")),
            Outcome::Failed { hash, why } => ("FAILED", format!("{why} (tx {hash})")),
            Outcome::Cancelled { hash } => ("CANCELLED", format!("cancelled by tx {hash}")),
            Outcome::NotSent(why) => ("NOT SENT", why.clone()),
            Outcome::Unknown(why) => ("UNKNOWN", why.clone()),
        };
        format!(
            "  {tag:<9} {:<22} {:<12} {}  {} ETH  {detail}\n",
            ids[i],
            name(p),
            p.payee_address,
            fmt_eth(p.amount_wei)
        )
    };
    for i in 0..payments.len() {
        s.push_str(&row(i));
    }
    let unpaid: Vec<usize> = (0..payments.len()).filter(|&i| !out[i].is_paid()).collect();
    if !unpaid.is_empty() {
        s.push_str(&format!("\nNot paid ({}):\n", unpaid.len()));
        for i in unpaid {
            s.push_str(&row(i));
        }
        if out.iter().any(|o| matches!(o, Outcome::Unknown(_))) {
            s.push_str(
                "UNKNOWN payments may still be mined: they keep counting toward weekly caps. Check each hash before paying again.\n",
            );
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multi::plan::{Decision, Single};
    use alloy_primitives::Address;

    fn tx(name: &str, last: u8, eth: u64) -> ResolvedTx {
        ResolvedTx {
            payer_name: "savings".into(),
            payer_address: Address::with_last_byte(0xee),
            keystore_account: "savings".into(),
            payee_name: Some(name.into()),
            payee_address: Address::with_last_byte(last),
            payee_known: true,
            amount_wei: U256::from(eth) * U256::from(10u64).pow(U256::from(18u64)),
            tx_cap_wei: None,
            weekly_cap_wei: None,
            week_total_wei: U256::ZERO,
            token: None,
            cap_breaches: vec![],
            wallet_tx_cap_wei: None,
            wallet_weekly_cap_wei: None,
            wallet_week_total_wei: U256::ZERO,
        }
    }

    #[test]
    fn screen_reminds_the_mode_and_lists_every_payment_in_full() {
        let net = Network {
            name: "anvil",
            chain_id: 31337,
            rpc_url: String::new(),
        };
        let payer = Payer {
            name: "savings".into(),
            address: Address::with_last_byte(0xee),
            account: "savings".into(),
            tx_cap_wei: None,
            weekly_cap_wei: None,
        };
        let pays = vec![tx("alice", 1, 1), tx("bob", 2, 2), tx("carol", 3, 3)];
        let ids: Vec<String> = ["R-1-C1-P1", "R-1-C1-P2", "R-1-S1-P3"]
            .map(String::from)
            .to_vec();
        let d = Decision {
            mode: Mode::PerChunk,
            chunks: vec![vec![0, 1]],
            singles: vec![(2, Single::HasCode)],
            gas: 80_000,
            setup_gas: 0,
            gas_separate: 63_000,
        };
        let txs = vec![
            TxView {
                label: "C1".into(),
                heading: "Chunk C1 (all or nothing within this chunk)".into(),
                items: vec![0, 1],
                value: pays[0].amount_wei + pays[1].amount_wei,
                gas_limit: 50_000,
            },
            TxView {
                label: "S1".into(),
                heading: "Separate S1 (payee has code)".into(),
                items: vec![2],
                value: pays[2].amount_wei,
                gas_limit: 21_000,
            },
        ];
        let one_gwei = U256::from(1_000_000_000u64);
        let v = View {
            net: &net,
            payer: &payer,
            run_id: "R-1",
            mode: Mode::PerChunk,
            saved_mode: Mode::AllOrNothing,
            method: Some(Method::Contract),
            payments: &pays,
            ids: &ids,
            txs: &txs,
            decision: &d,
            fees: Fees {
                max_fee: one_gwei,
                tip: one_gwei,
            },
            gas_price: one_gwei,
            balance: U256::from(10u64) * U256::from(10u64).pow(U256::from(18u64)),
            setup_note: None,
        };
        let text = lines(&v).join("\n");
        assert!(text.contains("Batching: B.1: batched in chunks, all or nothing per chunk  (changed for this run; saved choice is B)"));
        assert!(text.contains("[m] change it for this run"));
        assert!(text.contains("A (no batching) would be cheaper by about 0.000017 ETH"));
        for (p, id) in pays.iter().zip(&ids) {
            assert!(
                text.contains(&p.payee_address.to_string()),
                "full address shown"
            );
            assert!(text.contains(id.as_str()));
        }
        assert!(text.contains("Total: 6 ETH to 3 payees + gas at most 0.000071 ETH"));
        assert!(text.contains("Nothing is sent until you press y."));
        assert!(!text.contains("can't go in the batch"));
        // Mode B with a separate transaction must not claim to cover it.
        let b = View {
            mode: Mode::AllOrNothing,
            ..v
        };
        assert!(lines(&b).join("\n").contains(
            "1 payment(s) can't go in the batch and are sent separately (listed below): they succeed or fail on their own, even in mode B."
        ));
    }

    #[test]
    fn keys() {
        assert!(matches!(
            on_key(Key::Char('y'), 0, 9, 5),
            Step::Done(Action::Send)
        ));
        assert!(matches!(
            on_key(Key::Esc, 0, 9, 5),
            Step::Done(Action::Cancel)
        ));
        assert!(matches!(
            on_key(Key::Char('m'), 0, 9, 5),
            Step::Done(Action::ChangeMode)
        ));
        assert!(matches!(on_key(Key::Down, 9, 9, 5), Step::Scroll(9)));
        assert!(matches!(on_key(Key::PageUp, 3, 9, 5), Step::Scroll(0)));
        assert!(matches!(on_key(Key::Other, 3, 9, 5), Step::Stay));
    }

    #[test]
    fn report_lists_unpaid_payments_again_with_address_and_amount() {
        let pays = vec![tx("alice", 1, 1), tx("bob", 2, 2)];
        let ids = vec!["R-1-C1-P1".to_string(), "R-1-C1-P2".to_string()];
        let out = vec![
            Outcome::Paid { hash: "0xa".into() },
            Outcome::Failed {
                hash: "0xa".into(),
                why: "skipped by the contract; its ETH was refunded".into(),
            },
        ];
        let r = report("R-1", &pays, &ids, &out);
        assert!(r.starts_with("Run R-1: 1 of 2 paid."));
        let tail = r.split("Not paid (1):").nth(1).unwrap();
        assert!(tail.contains("FAILED"));
        assert!(tail.contains(&pays[1].payee_address.to_string()));
        assert!(tail.contains("2 ETH"));
        assert!(!tail.contains("alice"));
    }
}
