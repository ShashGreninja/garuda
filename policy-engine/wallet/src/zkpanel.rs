//! The zkAPI panel (F7): the zkAPI wallet's state and its money controls, on top of the Go
//! client's management API (`zkapi_admin`). Fund, top up, withdraw and return each go
//! quote → approval (the policy password, asked by the engine through `authorize`, with
//! lines built only from the client's checked quote) → the client signs and sends → the
//! panel follows it to the end. A top up is withdraw-then-deposit, since an active private
//! note can't take more (upstream): one approval covers both. When the client can't run
//! (never funded, or a recovery it refuses to start with), [F] opens upstream's guided
//! `zkapi-clientd config` in a terminal instead. zkAPI money is outside the engine's caps.

use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use engine_proto::ToEngine;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use serde_json::{Value, json};

use crate::server_manager::{self, RuntimePaths};
use crate::zkapi_admin::{self, Admin, Quote, eth_gwei, eth_wei};
use crate::{App, Ev, Kind, Who};

const POLL: Duration = if cfg!(test) {
    Duration::from_millis(5)
} else {
    Duration::from_secs(4)
};
/// The status is fetched again this often while the panel is open and idle.
const STATUS_EVERY: Duration = Duration::from_secs(15);

/// What the user is typing.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Field {
    FundAmount,
    TopUpAmount,
    WithdrawTo,
    ReturnTo,
}

impl Field {
    fn prompt(self) -> &'static str {
        match self {
            Field::FundAmount => "Deposit how much ETH? (e.g. 0.01)",
            Field::TopUpAmount => "Add how much ETH? (e.g. 0.01)",
            Field::WithdrawTo => "Withdraw everything to (address, or a saved wallet/payee name):",
            Field::ReturnTo => "Return public ETH to (address or name) [amount ETH, empty = all]:",
        }
    }
}

/// A money move being prepared or run.
#[derive(Clone, Debug)]
pub enum Flow {
    Fund(Quote),
    Withdraw(Quote),
    Return(Quote),
    /// Withdraw the note to the payment address, then deposit it with `add` gwei more.
    TopUp {
        withdraw: Quote,
        add: u64,
    },
    /// A top up's second half: the withdrawal is done; deposit `amount` gwei once the ETH
    /// is there. Already approved with the plan.
    TopUpDeposit {
        amount: u64,
        quote: Option<Quote>,
    },
}

/// What a background job reports.
pub enum ZkEv {
    Status(Box<Status>),
    /// A fresh quote (or a refusal) for the flow being prepared.
    Quoted(Result<Box<Flow>, String>),
    /// A line of progress from a running move.
    Progress(String),
    /// A move ended: what to say, and for a top up's withdrawal, the deposit to follow.
    Finished(Result<String, String>, Option<u64>),
}

#[derive(Default, Clone)]
pub struct Status {
    pub funding: Value,
    pub withdrawal: Value,
    pub ret: Value,
    pub models: Vec<String>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Panel {
    pub open: bool,
    pub status: Status,
    status_at: Option<Instant>,
    pub flow: Option<Flow>,
    pub input: Option<(Field, String)>,
    /// A job is running: what it is doing.
    pub busy: Option<String>,
    /// The last result or refusal, shown under the status.
    pub note: Option<(bool, String)>,
    pub log: Vec<String>,
    pub show_log: bool,
    /// Waiting for the engine's `authorize` answer.
    pub authorizing: bool,
    /// Tests: act as if the client runs (they can't start the Go process).
    #[cfg(test)]
    pub test_running: bool,
}

impl Panel {
    fn push_log(&mut self, line: impl Into<String>) {
        self.log.push(line.into());
        if self.log.len() > 40 {
            self.log.remove(0);
        }
    }
}

fn admin() -> Result<Admin, String> {
    RuntimePaths::resolve()
        .and_then(|p| Admin::load(&p))
        .map_err(|e| format!("zkAPI is not configured yet: {e}"))
}

fn fetch_status(a: &Admin) -> Status {
    let mut s = Status::default();
    let mut errors = Vec::new();
    match a.get("/admin/funding/address").and_then(|v| a.state(v)) {
        Ok(v) => s.funding = v,
        Err(e) => errors.push(e),
    }
    match a.get("/admin/withdrawal").and_then(|v| a.state(v)) {
        Ok(v) => s.withdrawal = v,
        Err(e) => errors.push(e),
    }
    if let Ok(v) = a.get("/admin/return").and_then(|v| a.state(v)) {
        s.ret = v;
    }
    if let Ok(v) = a.get("/v1/models") {
        s.models = (v["data"].as_array().into_iter().flatten())
            .filter_map(|m| m["id"].as_str().map(String::from))
            .collect();
    }
    s.error = errors.into_iter().next();
    s
}

/// The deposit follows to `active`, as `zkapi-clientd fund` does.
fn follow_deposit(
    a: &Admin,
    amount: u64,
    mut state: Value,
    tx: &Sender<Ev>,
) -> Result<String, String> {
    let mut last = String::new();
    loop {
        if state["amount"].as_u64() != Some(amount) {
            return Err("the saved deposit amount changed; stopped".into());
        }
        let line = progress_line(&state);
        if line != last {
            let _ = tx.send(Ev::Zk(ZkEv::Progress(line.clone())));
            last = line;
        }
        match state["phase"].as_str().unwrap_or_default() {
            "active" => return Ok(format!("Deposit of {} ETH is active.", eth_gwei(amount))),
            "deposit_pending" | "approval_pending" | "confirming" => {}
            "waiting_funds" | "ready" => {
                return Err(
                    "no transaction was sent: send the ETH to the payment address, then \
                    approve a fresh quote"
                        .into(),
                );
            }
            _ => return Err(message(&state, "funding stopped; its progress is saved")),
        }
        thread::sleep(POLL);
        state = a
            .post("/admin/funding/deposit", &json!({ "amount": amount }))
            .and_then(|v| a.state(v))?;
    }
}

/// The withdrawal follows to `complete`, as `zkapi-clientd withdraw` does.
fn follow_withdrawal(
    a: &Admin,
    destination: &str,
    note_id: u64,
    mut state: Value,
    tx: &Sender<Ev>,
) -> Result<String, String> {
    let mut last = String::new();
    loop {
        let saved = state["destination"].as_str().unwrap_or_default();
        if !saved.is_empty() && !saved.eq_ignore_ascii_case(destination) {
            return Err("the saved withdrawal destination changed; stopped".into());
        }
        let line = progress_line(&state);
        if line != last {
            let _ = tx.send(Ev::Zk(ZkEv::Progress(line.clone())));
            last = line;
        }
        match state["phase"].as_str().unwrap_or_default() {
            "complete" => {
                return Ok(format!(
                    "Withdrawn to {destination}; the private note is closed."
                ));
            }
            "withdrawal_pending" | "confirming" => {}
            "waiting_settlement" => {
                return Err("an inference request is still settling; try again in a minute".into());
            }
            "waiting_funds" => {
                return Err(
                    "the payment address needs ETH for the network fee; send some, then \
                    approve a fresh quote"
                        .into(),
                );
            }
            "reverted" => {
                return Err("the withdrawal reverted; approve a fresh quote to retry".into());
            }
            _ => return Err(message(&state, "withdrawal stopped; its progress is saved")),
        }
        thread::sleep(POLL);
        state = a
            .post(
                "/admin/withdrawal",
                &json!({ "destination": destination, "note_id": note_id }),
            )
            .and_then(|v| a.state(v))?;
    }
}

/// The public return follows to `complete`, as `zkapi-clientd fund return` does.
fn follow_return(a: &Admin, mut state: Value, tx: &Sender<Ev>) -> Result<String, String> {
    let mut last = String::new();
    loop {
        let line = progress_line(&state);
        if line != last {
            let _ = tx.send(Ev::Zk(ZkEv::Progress(line.clone())));
            last = line;
        }
        match state["phase"].as_str().unwrap_or_default() {
            "complete" => return Ok("The public ETH was returned.".into()),
            "return_pending" | "confirming" => {}
            _ => return Err(message(&state, "return stopped; its progress is saved")),
        }
        thread::sleep(POLL);
        state = a
            .post("/admin/return", &json!({}))
            .and_then(|v| a.state(v))?;
    }
}

fn message(state: &Value, fallback: &str) -> String {
    state["message"]
        .as_str()
        .filter(|m| !m.is_empty())
        .map(|m| m.chars().filter(|c| !c.is_control()).take(300).collect())
        .unwrap_or_else(|| fallback.to_string())
}

fn progress_line(state: &Value) -> String {
    let mut line = format!(
        "{}: {}",
        state["phase"].as_str().unwrap_or("?"),
        message(state, "")
    );
    if let Some(h) = state["transaction_hash"].as_str().filter(|h| !h.is_empty()) {
        line.push_str(&format!(" (tx {h})"));
    }
    line
}

/// The lines of the approval, from the checked quote only.
fn quote_lines(q: &Quote, network: &str) -> Vec<String> {
    let mut lines = vec![format!("Network: {network} (chain {})", q.chain_id)];
    match q.kind.as_str() {
        "deposit" => lines.push(format!("Deposit: {} ETH into zkAPI", eth_gwei(q.amount))),
        "withdrawal" => lines.push(format!(
            "Withdraw: all {} ETH of note #{} to {}",
            eth_gwei(q.amount),
            q.note_id,
            q.destination.as_deref().unwrap_or("?")
        )),
        _ => lines.push(format!(
            "Return: {} ETH to {}",
            eth_wei(&q.principal_wei),
            q.destination.as_deref().unwrap_or("?")
        )),
    }
    lines.push(format!(
        "Network fee: about {} ETH",
        eth_wei(&q.expected_fee_wei)
    ));
    lines.push(format!("Contract: {}", q.contract_address));
    lines.push(format!("From payment address: {}", q.address));
    lines
}

impl App {
    fn zk_spawn(
        &mut self,
        what: &str,
        job: impl FnOnce(Admin, &Sender<Ev>) -> ZkEv + Send + 'static,
    ) {
        let a = match admin() {
            Ok(a) => a,
            Err(e) => {
                self.zk.note = Some((false, e));
                return;
            }
        };
        self.zk.busy = Some(what.to_string());
        self.zk.note = None;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let ev = job(a, &tx);
            let _ = tx.send(Ev::Zk(ev));
        });
    }

    fn zk_running(&self) -> bool {
        #[cfg(test)]
        if self.zk.test_running {
            return true;
        }
        self.zkapi_server.is_some()
    }

    pub(crate) fn zk_open(&mut self) {
        self.zk.open = true;
        self.zk_refresh();
    }

    fn zk_refresh(&mut self) {
        if !self.zk_running() || self.zk.busy.is_some() {
            return;
        }
        self.zk.status_at = Some(Instant::now());
        let a = match admin() {
            Ok(a) => a,
            Err(e) => return self.zk.status.error = Some(e),
        };
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Ev::Zk(ZkEv::Status(Box::new(fetch_status(&a)))));
        });
    }

    /// Called every loop: the status, again, while the panel is open.
    pub(crate) fn zk_tick(&mut self) {
        if self.zk.open
            && self
                .zk
                .status_at
                .is_none_or(|t| t.elapsed() >= STATUS_EVERY)
        {
            self.zk_refresh();
        }
    }

    pub(crate) fn zk_event(&mut self, ev: ZkEv) {
        match ev {
            ZkEv::Status(s) => self.zk.status = *s,
            ZkEv::Quoted(r) => {
                self.zk.busy = None;
                match r {
                    Ok(flow) => self.zk.flow = Some(*flow),
                    Err(e) => self.zk_fail(e),
                }
            }
            ZkEv::Progress(line) => {
                self.zk.busy = Some(line.clone());
                self.zk.push_log(line);
            }
            ZkEv::Finished(r, then_deposit) => {
                self.zk.busy = None;
                match r {
                    Ok(text) => {
                        self.zk.push_log(&text);
                        self.say(Who::Note, format!("zkAPI: {text}"));
                        self.zk.note = Some((true, text));
                        self.zk.flow = then_deposit.map(|amount| Flow::TopUpDeposit {
                            amount,
                            quote: None,
                        });
                        if let Some(amount) = then_deposit {
                            self.zk_quote_topup_deposit(amount);
                        }
                    }
                    Err(e) => {
                        self.zk.flow = None;
                        self.zk_fail(e);
                    }
                }
                self.zk_refresh();
            }
        }
    }

    fn zk_fail(&mut self, e: String) {
        self.zk.push_log(format!("error: {e}"));
        self.zk.note = Some((false, e));
    }

    /// [F]: what funding means right now.
    fn zk_fund_label(&self) -> &'static str {
        if !self.zk_running() {
            return "First funding / setup";
        }
        let f = &self.zk.status.funding;
        if matches!(
            f["phase"].as_str(),
            Some("deposit_pending" | "approval_pending" | "confirming")
        ) {
            return "Resume deposit";
        }
        if matches!(
            self.zk.status.ret["phase"].as_str(),
            Some("return_pending" | "confirming")
        ) {
            return "Resume return";
        }
        match self.zk.status.withdrawal["phase"].as_str() {
            Some("ready" | "waiting_settlement") => "Top up",
            Some("withdrawal_pending" | "confirming") => "Resume withdrawal",
            _ => "Fund",
        }
    }

    pub(crate) fn zk_key(&mut self, k: KeyEvent) -> bool {
        if let Some((field, text)) = &mut self.zk.input {
            match k.code {
                KeyCode::Esc => self.zk.input = None,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if text.len() < 120 => text.push(c),
                KeyCode::Enter => {
                    let (field, text) = (*field, text.trim().to_string());
                    self.zk.input = None;
                    self.zk_submit(field, &text);
                }
                _ => {}
            }
            return true;
        }
        let idle = self.zk.busy.is_none() && !self.zk.authorizing;
        match k.code {
            KeyCode::Esc | KeyCode::F(7) => {
                if self.zk.flow.is_some() && idle {
                    self.zk.flow = None;
                } else {
                    self.zk.open = false;
                }
            }
            KeyCode::Enter if idle && self.zk.flow.is_some() => self.zk_continue(),
            KeyCode::Char('o' | 'O') if idle => {
                let on = !self.zkapi_mode.enabled();
                if let Err(e) = self.set_zkapi_enabled(on) {
                    self.zk_fail(e);
                }
            }
            KeyCode::Char('f' | 'F') if idle => self.zk_fund(),
            KeyCode::Char('w' | 'W') if idle && self.zk_running() => {
                self.zk.input = Some((Field::WithdrawTo, String::new()))
            }
            KeyCode::Char('r' | 'R') if idle && self.zk_running() => {
                self.zk.input = Some((Field::ReturnTo, String::new()))
            }
            KeyCode::Char('n' | 'N') if idle => self.zk_terminal(&["config", "--edit"]),
            // Upstream's own wallet menu: the Sepolia password, recovery of a reverted
            // withdrawal (a reviewed retry, or confirming an independent payout), the API key.
            KeyCode::Char('m' | 'M') if idle => self.zk_terminal(&["config", "--menu"]),
            KeyCode::Char('l' | 'L') => self.zk.show_log = !self.zk.show_log,
            KeyCode::Char('s' | 'S') if idle => self.zk_restart(),
            _ => {}
        }
        true
    }

    fn zk_fund(&mut self) {
        if !self.zk_running() {
            // Upstream's guided setup: deposit with a QR, and any recovery the client won't
            // start without. A first run needs `--edit`: plain `config` would create a
            // mainnet profile without asking for the network.
            let configured =
                RuntimePaths::resolve().is_ok_and(|p| p.config_dir.join("config.json").exists());
            return self.zk_terminal(if configured {
                &["config"]
            } else {
                &["config", "--edit"]
            });
        }
        match self.zk_fund_label() {
            "Resume deposit" => {
                let amount = self.zk.status.funding["amount"].as_u64().unwrap_or(0);
                let state = self.zk.status.funding.clone();
                self.zk_spawn("Resuming the deposit…", move |a, tx| {
                    ZkEv::Finished(follow_deposit(&a, amount, state, tx), None)
                });
            }
            "Resume withdrawal" => {
                let w = self.zk.status.withdrawal.clone();
                let dest = w["destination"].as_str().unwrap_or_default().to_string();
                let note = w["note_id"].as_u64().unwrap_or(0);
                self.zk_spawn("Resuming the withdrawal…", move |a, tx| {
                    ZkEv::Finished(follow_withdrawal(&a, &dest, note, w, tx), None)
                });
            }
            "Resume return" => {
                let state = self.zk.status.ret.clone();
                self.zk_spawn("Resuming the return…", move |a, tx| {
                    ZkEv::Finished(follow_return(&a, state, tx), None)
                });
            }
            "Top up" => self.zk.input = Some((Field::TopUpAmount, String::new())),
            _ => self.zk.input = Some((Field::FundAmount, String::new())),
        }
    }

    /// A saved payer or payee name, or an address as typed.
    fn zk_destination(&self, text: &str) -> Option<String> {
        if zkapi_admin::is_address(&Value::String(text.to_string())) {
            return Some(text.to_string());
        }
        ["payers", "payees"].iter().find_map(|k| {
            (self.directory[*k].as_array().into_iter().flatten())
                .find(|p| {
                    p["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(text))
                })
                .and_then(|p| p["address"].as_str().map(String::from))
        })
    }

    fn zk_submit(&mut self, field: Field, text: &str) {
        match field {
            Field::FundAmount | Field::TopUpAmount => {
                let Some(gwei) = zkapi_admin::parse_gwei(text) else {
                    return self
                        .zk_fail(format!("{text:?} is not an ETH amount (up to 9 decimals)"));
                };
                if field == Field::FundAmount {
                    self.zk_quote_fund(gwei);
                } else {
                    self.zk_quote_topup(gwei);
                }
            }
            Field::WithdrawTo => {
                let Some(dest) = self.zk_destination(text) else {
                    return self.zk_fail(format!("{text:?} is not an address or a saved name"));
                };
                self.zk_spawn("Quoting the withdrawal…", move |a, _| {
                    ZkEv::Quoted((quote_withdrawal(&a, &dest).map(Flow::Withdraw)).map(Box::new))
                });
            }
            Field::ReturnTo => {
                let mut words = text.split_whitespace();
                let Some(dest) = words.next().and_then(|w| self.zk_destination(w)) else {
                    return self.zk_fail(format!(
                        "{text:?} does not start with an address or a saved name"
                    ));
                };
                let amount = match words.next() {
                    None => String::new(),
                    Some(a) => match zkapi_admin::parse_wei(a) {
                        Some(w) => w,
                        None => return self.zk_fail(format!("{a:?} is not an ETH amount")),
                    },
                };
                self.zk_spawn("Quoting the return…", move |a, _| {
                    ZkEv::Quoted((quote_return(&a, &dest, &amount).map(Flow::Return)).map(Box::new))
                });
            }
        }
    }

    fn zk_quote_fund(&mut self, gwei: u64) {
        self.zk_spawn("Quoting the deposit…", move |a, _| {
            ZkEv::Quoted((quote_deposit(&a, gwei).map(Flow::Fund)).map(Box::new))
        });
    }

    fn zk_quote_topup(&mut self, add: u64) {
        let to = self.zk.status.funding["address"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.zk_spawn("Quoting the top up…", move |a, _| {
            ZkEv::Quoted(
                (quote_withdrawal(&a, &to).map(|withdraw| Flow::TopUp { withdraw, add }))
                    .map(Box::new),
            )
        });
    }

    fn zk_quote_topup_deposit(&mut self, amount: u64) {
        self.zk_spawn("Quoting the deposit…", move |a, _| {
            ZkEv::Quoted(
                (quote_deposit(&a, amount).map(|q| Flow::TopUpDeposit {
                    amount,
                    quote: Some(q),
                }))
                .map(Box::new),
            )
        });
    }

    /// Enter on a shown flow: a fresh quote first (they expire), then the approval.
    fn zk_continue(&mut self) {
        let Some(flow) = self.zk.flow.clone() else {
            return;
        };
        let ready = |q: &Quote| !q.short() && q.expires_at > now_ms() + 30_000;
        match flow {
            Flow::Fund(q) if ready(&q) => self.zk_authorize(),
            Flow::Fund(q) => self.zk_quote_fund(q.amount),
            Flow::Withdraw(q) if ready(&q) => self.zk_authorize(),
            Flow::Withdraw(q) => {
                let dest = q.destination.unwrap_or_default();
                self.zk_spawn("Quoting the withdrawal…", move |a, _| {
                    ZkEv::Quoted((quote_withdrawal(&a, &dest).map(Flow::Withdraw)).map(Box::new))
                });
            }
            Flow::Return(q) if ready(&q) => self.zk_authorize(),
            Flow::Return(q) => {
                let dest = q.destination.unwrap_or_default();
                let amount = q.principal_wei;
                self.zk_spawn("Quoting the return…", move |a, _| {
                    ZkEv::Quoted((quote_return(&a, &dest, &amount).map(Flow::Return)).map(Box::new))
                });
            }
            Flow::TopUp { withdraw, .. } if ready(&withdraw) => self.zk_authorize(),
            Flow::TopUp { add, .. } => self.zk_quote_topup(add),
            // Approved with the plan: only the ETH must have arrived.
            Flow::TopUpDeposit {
                quote: Some(q),
                amount,
            } if ready(&q) => {
                let id = q.id.clone();
                self.zk_spawn("Depositing…", move |a, tx| {
                    ZkEv::Finished(approve_deposit(&a, &id, amount, tx), None)
                });
            }
            Flow::TopUpDeposit { amount, .. } => self.zk_quote_topup_deposit(amount),
        }
    }

    /// The approval: the engine asks for the policy password with these lines.
    fn zk_authorize(&mut self) {
        let Some(flow) = &self.zk.flow else { return };
        let network = admin().map(|a| a.network).unwrap_or_default();
        let (reason, details) = match flow {
            Flow::Fund(q) => ("approve a deposit", quote_lines(q, &network)),
            Flow::Withdraw(q) => ("approve a withdrawal", quote_lines(q, &network)),
            Flow::Return(q) => ("approve a public ETH return", quote_lines(q, &network)),
            Flow::TopUp { withdraw, add } => {
                let mut lines = vec!["Top up, in two steps:".to_string()];
                lines.extend(
                    quote_lines(withdraw, &network)
                        .into_iter()
                        .map(|l| format!("1. {l}")),
                );
                lines.push(format!(
                    "2. Then deposit {} ETH ({} back + {} new) as a new note; you send the new ETH",
                    eth_gwei(withdraw.amount + add),
                    eth_gwei(withdraw.amount),
                    eth_gwei(*add)
                ));
                ("approve a top up", lines)
            }
            Flow::TopUpDeposit { .. } => return,
        };
        self.zk.authorizing = true;
        self.send(Kind::ZkAuthorize, |id| ToEngine::Authorize {
            id,
            reason: reason.into(),
            details,
        });
    }

    /// The engine's answer to `authorize`.
    pub(crate) fn zk_authorized(&mut self, ok: bool, code: &str, message: &str) {
        self.zk.authorizing = false;
        if !ok {
            return self.zk_fail(format!("not approved: {message} ({code})"));
        }
        let Some(flow) = self.zk.flow.clone() else {
            return;
        };
        match flow {
            Flow::Fund(q) => self.zk_spawn("Depositing…", move |a, tx| {
                ZkEv::Finished(approve_deposit(&a, &q.id, q.amount, tx), None)
            }),
            Flow::Withdraw(q) => self.zk_spawn("Withdrawing…", move |a, tx| {
                ZkEv::Finished(approve_withdrawal(&a, &q, tx), None)
            }),
            Flow::Return(q) => self.zk_spawn("Returning…", move |a, tx| {
                let r = a
                    .post("/admin/return/approve", &json!({ "quote_id": q.id }))
                    .and_then(|v| a.state(v))
                    .and_then(|s| follow_return(&a, s, tx));
                ZkEv::Finished(r, None)
            }),
            Flow::TopUp { withdraw, add } => {
                let total = withdraw.amount + add;
                self.zk_spawn("Top up: withdrawing the old note…", move |a, tx| {
                    match approve_withdrawal(&a, &withdraw, tx) {
                        Ok(text) => ZkEv::Finished(Ok(text), Some(total)),
                        Err(e) => ZkEv::Finished(Err(e), None),
                    }
                })
            }
            Flow::TopUpDeposit { .. } => {}
        }
    }

    /// Stops the client and runs `zkapi-clientd config …` in a terminal (the TUI is
    /// suspended meanwhile), then starts it again if zkAPI is on.
    fn zk_terminal(&mut self, args: &[&'static str]) {
        self.zkapi_terminal = Some(args.to_vec());
        self.zkapi_setup_pending = true;
        self.flash("Opening zkAPI setup in a new terminal…");
    }

    fn zk_restart(&mut self) {
        if !self.zkapi_mode.enabled() {
            return self.zk_fail("zkAPI is off: [O] turns it on".into());
        }
        self.zkapi_proxy = None;
        self.zkapi_server = None;
        self.zkapi_setup_pending = true;
        self.flash("Restarting zkapi-clientd…");
    }

    pub(crate) fn draw_zk(&self, f: &mut Frame) {
        let dim = Style::new().fg(Color::DarkGray);
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let s = &self.zk.status;
        let row = |label: &str, value: String| {
            Line::from(vec![
                Span::styled(format!(" {label:<17}"), bold),
                Span::raw(value),
            ])
        };
        let network = admin()
            .map(|a| a.network)
            .unwrap_or_else(|_| "not configured".into());
        let mut lines = vec![row(
            "Status",
            format!(
                "{}    network {}    mode {}",
                if self.zk_running() {
                    "● running"
                } else {
                    "○ stopped"
                },
                network,
                if self.zkapi_mode.enabled() {
                    "ON"
                } else {
                    "OFF"
                }
            ),
        )];
        if self.zk_running() {
            let private = s.withdrawal["private_balance"].as_u64().unwrap_or(0);
            let deposited = s.funding["amount"].as_u64().unwrap_or(0);
            let low = private > 0 && deposited > 0 && private < deposited / 10;
            let note = s.withdrawal["note_id"].as_u64();
            lines.push(row(
                "Private balance",
                format!(
                    "{} ETH{}{}",
                    eth_gwei(private),
                    note.map(|n| format!(" (note #{n})")).unwrap_or_default(),
                    if low { "   ⚠ low: [F] tops up" } else { "" }
                ),
            ));
            lines.push(row(
                "Payment address",
                format!(
                    "{}   public {} ETH",
                    s.funding["address"].as_str().unwrap_or("?"),
                    eth_wei(s.funding["eth_balance"].as_str().unwrap_or("0"))
                ),
            ));
            let pending = [&s.funding, &s.withdrawal, &s.ret]
                .into_iter()
                .filter(|v| {
                    !matches!(
                        v["phase"].as_str(),
                        None | Some("ready" | "active" | "no_note" | "complete" | "waiting_funds")
                    )
                })
                .map(progress_line)
                .next()
                .unwrap_or_else(|| "none".into());
            lines.push(row("In progress", pending));
            let model = |role: &str| {
                self.config[role]["primary"]["model"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            };
            let mark = |m: &str| {
                if s.models.is_empty() {
                    "?"
                } else if s.models.iter().any(|x| x == m) {
                    "✓"
                } else {
                    "✗ not offered"
                }
            };
            let (p, q) = (model("pllm"), model("qllm"));
            lines.push(row(
                "Models",
                format!("planner {p} {}   extractor {q} {}", mark(&p), mark(&q)),
            ));
            if let Some(e) = &s.error {
                lines.push(Line::styled(format!(" ⚠ {e}"), Style::new().fg(Color::Red)));
            }
        } else if let Ok(paths) = RuntimePaths::resolve()
            && let Some(last) = server_manager::last_log_line(&paths.config_dir)
        {
            lines.push(row("Last client line", last));
        }
        lines.push(Line::styled(" ─".repeat(34), dim));
        if let Some((field, text)) = &self.zk.input {
            lines.push(Line::raw(format!(" {}", field.prompt())));
            lines.push(Line::styled(
                format!(" › {text}▏"),
                Style::new().fg(Color::Yellow),
            ));
            lines.push(Line::styled(" Enter confirm · Esc cancel", dim));
        } else if let Some(flow) = &self.zk.flow {
            lines.extend(self.flow_lines(flow, &network));
        }
        if let Some(b) = &self.zk.busy {
            lines.push(Line::styled(
                format!(" ⏳ {b}"),
                Style::new().fg(Color::Yellow),
            ));
        }
        if self.zk.authorizing {
            lines.push(Line::styled(
                " Waiting for the policy password…",
                Style::new().fg(Color::Yellow),
            ));
        }
        if let Some((ok, text)) = &self.zk.note {
            let color = if *ok { Color::Green } else { Color::Red };
            lines.push(Line::styled(format!(" {text}"), Style::new().fg(color)));
        }
        if self.zk.show_log {
            lines.push(Line::styled(" ─ log".to_string() + &" ─".repeat(31), dim));
            let mut tail: Vec<String> = self.zk.log.iter().rev().take(6).cloned().collect();
            if let Ok(paths) = RuntimePaths::resolve()
                && let Some(last) = server_manager::last_log_line(&paths.config_dir)
            {
                tail.push(format!("client: {last}"));
            }
            for l in tail.into_iter().rev() {
                lines.push(Line::styled(format!(" {l}"), dim));
            }
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            format!(
                " [O] on/off  [F] {}  [W] withdraw  [R] return",
                self.zk_fund_label()
            ),
            dim,
        ));
        lines.push(Line::styled(
            " [N] network  [M] advanced menu  [L] log  [S] restart  Esc close",
            dim,
        ));
        let area = f.area();
        let w = 80.min(area.width);
        let h = (lines.len() as u16 + 2).min(area.height);
        let area = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .title(" zkAPI · F7 "),
            ),
            area,
        );
    }

    fn flow_lines(&self, flow: &Flow, network: &str) -> Vec<Line<'static>> {
        let dim = Style::new().fg(Color::DarkGray);
        let warn = Style::new().fg(Color::Yellow);
        let mut out = Vec::new();
        let send = |q: &Quote, out: &mut Vec<Line<'static>>| {
            if q.short() {
                out.push(Line::styled(
                    format!(
                        " Send {} ETH to {}, then Enter.",
                        eth_wei(&q.shortfall_wei),
                        q.address
                    ),
                    warn,
                ));
                out.push(Line::styled(
                    format!(
                        " (needed in total: {} ETH, including the network fee)",
                        eth_wei(&q.required_total_wei)
                    ),
                    dim,
                ));
            }
        };
        match flow {
            Flow::Fund(q) | Flow::Withdraw(q) | Flow::Return(q) => {
                out.extend(
                    quote_lines(q, network)
                        .into_iter()
                        .map(|l| Line::raw(format!(" {l}"))),
                );
                send(q, &mut out);
                if !q.short() {
                    out.push(Line::styled(
                        " Enter: approve with the policy password · Esc cancel",
                        dim,
                    ));
                }
            }
            Flow::TopUp { withdraw, add } => {
                out.push(Line::raw(" Top up: an active note can't take more, so:"));
                out.push(Line::raw(format!(
                    " 1. Withdraw all {} ETH to the payment address (fee about {} ETH)",
                    eth_gwei(withdraw.amount),
                    eth_wei(&withdraw.expected_fee_wei)
                )));
                out.push(Line::raw(format!(
                    " 2. You send {} ETH (+ fees); deposit {} ETH as a new note",
                    eth_gwei(*add),
                    eth_gwei(withdraw.amount + add)
                )));
                out.push(Line::styled(
                    " zkAPI inference pauses between the two steps.",
                    dim,
                ));
                send(withdraw, &mut out);
                if !withdraw.short() {
                    out.push(Line::styled(
                        " Enter: approve the plan with the policy password · Esc cancel",
                        dim,
                    ));
                }
            }
            Flow::TopUpDeposit { amount, quote } => {
                out.push(Line::raw(format!(
                    " Top up step 2: deposit {} ETH (approved).",
                    eth_gwei(*amount)
                )));
                match quote {
                    Some(q) if q.short() => send(q, &mut out),
                    Some(_) => out.push(Line::styled(" The ETH is there. Enter: deposit.", dim)),
                    None => {}
                }
            }
        }
        out
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn quote_deposit(a: &Admin, gwei: u64) -> Result<Quote, String> {
    let q = a.quote(
        a.post("/admin/funding/quote", &json!({ "amount": gwei }))?,
        "deposit",
    )?;
    if q.amount != gwei {
        return Err("the deposit quote changed the amount; try again".into());
    }
    Ok(q)
}

fn quote_withdrawal(a: &Admin, destination: &str) -> Result<Quote, String> {
    let w = a.get("/admin/withdrawal").and_then(|v| a.state(v))?;
    let note = w["note_id"].as_u64().filter(|_| w["phase"] == "ready");
    let Some(note) = note else {
        return Err(message(&w, "there is no private balance ready to withdraw"));
    };
    let q = a.quote(
        a.post(
            "/admin/withdrawal/quote",
            &json!({ "destination": destination, "note_id": note }),
        )?,
        "withdrawal",
    )?;
    if q.note_id != note
        || !q
            .destination
            .as_deref()
            .unwrap_or("")
            .eq_ignore_ascii_case(destination)
    {
        return Err("the withdrawal quote changed the note or destination".into());
    }
    Ok(q)
}

fn quote_return(a: &Admin, destination: &str, amount_wei: &str) -> Result<Quote, String> {
    let q = a.quote(
        a.post(
            "/admin/return/quote",
            &json!({ "destination": destination, "amount_wei": amount_wei }),
        )?,
        "return",
    )?;
    if !q
        .destination
        .as_deref()
        .unwrap_or("")
        .eq_ignore_ascii_case(destination)
        || (!amount_wei.is_empty() && q.principal_wei != amount_wei)
    {
        return Err("the return quote changed the destination or amount".into());
    }
    Ok(q)
}

fn approve_deposit(a: &Admin, id: &str, amount: u64, tx: &Sender<Ev>) -> Result<String, String> {
    let state = a
        .post("/admin/funding/approve", &json!({ "quote_id": id }))
        .and_then(|v| a.state(v))?;
    follow_deposit(a, amount, state, tx)
}

fn approve_withdrawal(a: &Admin, q: &Quote, tx: &Sender<Ev>) -> Result<String, String> {
    let dest = q.destination.clone().unwrap_or_default();
    let state = a
        .post("/admin/withdrawal/approve", &json!({ "quote_id": q.id }))
        .and_then(|v| a.state(v))?;
    follow_withdrawal(a, &dest, q.note_id, state, tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sent;
    use engine_proto::FromEngine;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::{Arc, Mutex, mpsc};

    const PAY: &str = "0x5B06D37ed558CeBf4D21aB373d73Aa4a07Df36f0";
    const ALICE: &str = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
    const CONTRACT: &str = "0x49fA19f9bdECe7A48Ebc7749fD69aD40F577590F";

    type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;

    /// A mock `zkapi-clientd` on a private socket: `route` answers each call (method, path,
    /// body, how many times that path was called before), and every call is recorded.
    fn mock_client(
        dir: &std::path::Path,
        route: impl Fn(&str, &str, &Value, usize) -> Value + Send + 'static,
    ) -> Calls {
        let path = dir.join("clientd.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let calls: Calls = Default::default();
        let log = calls.clone();
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let Ok(mut s) = s else { return };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut l = String::new();
                    r.read_line(&mut l).unwrap();
                    if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if l == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let mut parts = first.split_whitespace();
                let (m, p) = (
                    parts.next().unwrap().to_string(),
                    parts.next().unwrap().to_string(),
                );
                let n = log
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, q, _)| *q == p)
                    .count();
                log.lock()
                    .unwrap()
                    .push((m.clone(), p.clone(), body.clone()));
                let reply = route(&m, &p, &body, n).to_string();
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        calls
    }

    fn quote(kind: &str, amount: u64, short: bool, dest: Option<&str>) -> Value {
        json!({
            "id": "ab".repeat(32), "kind": kind, "chain_id": zkapi_admin::SEPOLIA,
            "address": PAY, "contract_address": CONTRACT, "amount": amount,
            "destination": dest, "note_id": if kind == "withdrawal" { 4 } else { 0 },
            "principal_wei": format!("{}", amount as u128 * 1_000_000_000),
            "balance_wei": "0", "expected_fee_wei": "30000000000000",
            "required_total_wei": "10030000000000000",
            "shortfall_wei": if short { "10030000000000000" } else { "0" },
            "expires_at": now_ms() + 600_000,
        })
    }

    fn state(phase: &str, amount: u64) -> Value {
        json!({"chain_id": zkapi_admin::SEPOLIA, "address": PAY, "phase": phase,
               "amount": amount, "message": format!("{phase} message"),
               "eth_balance": "0", "destination": ALICE})
    }

    /// The amount of the last deposit quote: what its approve answers with.
    static QUOTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// The common routes: statuses, and the polls finishing on their second call.
    fn routes(m: &str, p: &str, body: &Value, n: usize) -> Value {
        match (m, p) {
            ("GET", "/admin/funding/address") => state("waiting_funds", 0),
            ("GET", "/admin/withdrawal") => {
                let mut s = state("ready", 4_000_000);
                s["note_id"] = 4.into();
                s["private_balance"] = 4_000_000.into();
                s
            }
            ("GET", "/admin/return") => state("ready", 0),
            ("GET", "/v1/models") => json!({"data": [{"id": "qwen"}]}),
            ("POST", "/admin/funding/quote") => {
                let amount = body["amount"].as_u64().unwrap();
                QUOTED.store(amount, std::sync::atomic::Ordering::SeqCst);
                // The first quote is short: the ETH isn't there yet.
                quote("deposit", amount, n == 0, None)
            }
            ("POST", "/admin/funding/approve") => state(
                "deposit_pending",
                QUOTED.load(std::sync::atomic::Ordering::SeqCst),
            ),
            ("POST", "/admin/funding/deposit") => {
                let amount = body["amount"].as_u64().unwrap();
                state(if n == 0 { "confirming" } else { "active" }, amount)
            }
            ("POST", "/admin/withdrawal/quote") => {
                quote("withdrawal", 4_000_000, false, body["destination"].as_str())
            }
            ("POST", "/admin/withdrawal/approve") => {
                let mut s = state("withdrawal_pending", 4_000_000);
                s["destination"] = Value::Null;
                s
            }
            ("POST", "/admin/withdrawal") => {
                let mut s = state(if n == 0 { "confirming" } else { "complete" }, 4_000_000);
                s["destination"] = body["destination"].clone();
                s
            }
            ("POST", "/admin/return/quote") => {
                quote("return", 1_000_000, false, body["destination"].as_str())
            }
            ("POST", "/admin/return/approve") => state("return_pending", 0),
            ("POST", "/admin/return") => state(if n == 0 { "confirming" } else { "complete" }, 0),
            other => panic!("unexpected call {other:?}"),
        }
    }

    fn setup(
        tag: &str,
    ) -> (
        App,
        mpsc::Receiver<Ev>,
        BufReader<UnixStream>,
        Calls,
        std::path::PathBuf,
    ) {
        let dir = std::env::temp_dir().join(format!("zkpanel-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        for (name, text) in [
            (
                "config.json",
                format!(
                    r#"{{"api_key":"{}","zkapi":{{"network":"sepolia"}}}}"#,
                    "k".repeat(40)
                ),
            ),
            ("management-token", "t".repeat(64)),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o600))
                .unwrap();
        }
        let calls = mock_client(&dir, routes);
        let (w, engine) = UnixStream::pair().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(w, tx, None);
        app.zk.test_running = true;
        app.zk.open = true;
        app.zk.status_at = Some(Instant::now());
        app.zk.status.funding = state("waiting_funds", 0);
        app.zk.status.withdrawal = json!({"phase": "no_note"});
        (app, rx, BufReader::new(engine), calls, dir)
    }

    fn key(app: &mut App, code: KeyCode) {
        assert!(app.zk_key(KeyEvent::from(code)));
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            key(app, KeyCode::Char(c));
        }
        key(app, KeyCode::Enter);
    }

    fn wait(app: &mut App, rx: &mpsc::Receiver<Ev>, done: impl Fn(&App) -> bool) {
        while !done(app) {
            let ev = rx
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| {
                    panic!(
                        "the panel went quiet: busy {:?} note {:?} flow {:?}",
                        app.zk.busy,
                        app.zk.note,
                        app.zk.flow.is_some()
                    )
                });
            app.handle(ev);
        }
    }

    fn paths(calls: &Calls) -> Vec<String> {
        calls
            .lock()
            .unwrap()
            .iter()
            .map(|(m, p, _)| format!("{m} {p}"))
            .collect()
    }

    /// The engine's `authorize`: its lines, then the answer.
    fn authorize(app: &mut App, engine: &mut BufReader<UnixStream>, ok: bool) -> Vec<String> {
        let ToEngine::Authorize {
            id,
            reason,
            details,
        } = sent(engine)
        else {
            panic!("expected authorize")
        };
        assert!(reason.starts_with("approve a"), "{reason}");
        assert!(app.zk.authorizing);
        app.engine(FromEngine::Done {
            re: id,
            ok,
            code: if ok { "ok".into() } else { "declined".into() },
            message: if ok {
                "authorized".into()
            } else {
                "the user cancelled".into()
            },
            data: json!({"authorized": ok}),
        });
        details
    }

    // One test: the panel's helpers read the config dir from the environment.
    #[test]
    fn every_money_move_is_quoted_then_authorized_then_followed_to_the_end() {
        // Fund: a short quote asks for ETH; Enter quotes again; then the policy password,
        // and only then the client's approve, followed to `active`.
        let (mut app, rx, mut engine, calls, dir) = setup("all");
        // SAFETY: the only test that sets it; the others never read it.
        unsafe { std::env::set_var("ZKAPI_CLIENTD_CONFIG_DIR", &dir) };
        assert_eq!(app.zk_fund_label(), "Fund");
        key(&mut app, KeyCode::Char('f'));
        assert_eq!(app.zk.input.as_ref().map(|i| i.0), Some(Field::FundAmount));
        typed(&mut app, "0.01");
        wait(&mut app, &rx, |a| a.zk.flow.is_some());
        let Some(Flow::Fund(q)) = &app.zk.flow else {
            panic!()
        };
        assert!(q.short() && q.amount == 10_000_000);
        key(&mut app, KeyCode::Enter); // the ETH was sent: quote again
        wait(
            &mut app,
            &rx,
            |a| matches!(&a.zk.flow, Some(Flow::Fund(q)) if !q.short()),
        );
        assert!(!paths(&calls).iter().any(|p| p.contains("approve")));
        key(&mut app, KeyCode::Enter);
        let details = authorize(&mut app, &mut engine, true);
        assert!(
            details.contains(&"Deposit: 0.01 ETH into zkAPI".to_string()),
            "{details:?}"
        );
        assert!(
            details
                .iter()
                .any(|d| d == &format!("Contract: {CONTRACT}"))
        );
        wait(&mut app, &rx, |a| {
            a.zk.busy.is_none() && a.zk.note.is_some()
        });
        assert_eq!(
            app.zk.note,
            Some((true, "Deposit of 0.01 ETH is active.".into()))
        );
        let p = paths(&calls);
        let approve = p
            .iter()
            .position(|x| x == "POST /admin/funding/approve")
            .unwrap();
        assert_eq!(
            p[approve + 1..]
                .iter()
                .filter(|x| *x == "POST /admin/funding/deposit")
                .count(),
            2
        );
        assert!(
            app.log
                .iter()
                .any(|(_, t)| t.contains("Deposit of 0.01 ETH is active"))
        );

        // A declined password approves nothing.
        calls.lock().unwrap().clear();
        app.zk.note = None;
        key(&mut app, KeyCode::Char('w'));
        typed(&mut app, ALICE);
        wait(&mut app, &rx, |a| a.zk.flow.is_some());
        key(&mut app, KeyCode::Enter);
        authorize(&mut app, &mut engine, false);
        assert!(matches!(&app.zk.note, Some((false, t)) if t.contains("not approved")));
        assert!(!paths(&calls).iter().any(|p| p.contains("approve")));

        // Withdraw to a saved name: the address comes from the directory, never typed text.
        app.directory = json!({"payees": [{"name": "alice", "address": ALICE}]});
        app.zk.flow = None;
        key(&mut app, KeyCode::Char('w'));
        typed(&mut app, "alice");
        wait(&mut app, &rx, |a| a.zk.flow.is_some());
        key(&mut app, KeyCode::Enter);
        let details = authorize(&mut app, &mut engine, true);
        assert!(
            details
                .iter()
                .any(|d| d.contains(&format!("note #4 to {ALICE}"))),
            "{details:?}"
        );
        wait(&mut app, &rx, |a| {
            a.zk.busy.is_none() && a.zk.note.is_some()
        });
        assert!(
            matches!(&app.zk.note, Some((true, t)) if t.contains("Withdrawn to")),
            "{:?}",
            app.zk.note
        );
        let body = &calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.1 == "/admin/withdrawal/quote")
            .unwrap()
            .2
            .clone();
        assert_eq!(body["destination"], ALICE);
        assert_eq!(body["note_id"], 4);

        // A name nobody saved is refused before any call.
        calls.lock().unwrap().clear();
        key(&mut app, KeyCode::Char('w'));
        typed(&mut app, "mallory");
        assert!(
            matches!(&app.zk.note, Some((false, t)) if t.contains("not an address or a saved name"))
        );
        assert!(calls.lock().unwrap().is_empty());

        // Return with an amount.
        key(&mut app, KeyCode::Char('r'));
        typed(&mut app, &format!("{ALICE} 0.001"));
        wait(&mut app, &rx, |a| a.zk.flow.is_some());
        let body = calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.1 == "/admin/return/quote")
            .unwrap()
            .2
            .clone();
        assert_eq!(body["amount_wei"], "1000000000000000");
        key(&mut app, KeyCode::Enter);
        let details = authorize(&mut app, &mut engine, true);
        assert!(
            details
                .iter()
                .any(|d| d.starts_with("Return: 0.001 ETH to")),
            "{details:?}"
        );
        wait(&mut app, &rx, |a| {
            a.zk.busy.is_none() && a.zk.note.is_some()
        });
        assert!(matches!(&app.zk.note, Some((true, t)) if t.contains("returned")));

        // Top up: one approval for the plan; withdraw to the payment address, then deposit
        // old + new with no second password.
        calls.lock().unwrap().clear();
        app.zk.status.withdrawal =
            json!({"phase": "ready", "note_id": 4, "private_balance": 4_000_000});
        app.zk.status.funding = state("active", 10_000_000);
        assert_eq!(app.zk_fund_label(), "Top up");
        key(&mut app, KeyCode::Char('f'));
        assert_eq!(app.zk.input.as_ref().map(|i| i.0), Some(Field::TopUpAmount));
        typed(&mut app, "0.01");
        wait(&mut app, &rx, |a| {
            matches!(a.zk.flow, Some(Flow::TopUp { .. }))
        });
        key(&mut app, KeyCode::Enter);
        let details = authorize(&mut app, &mut engine, true);
        assert!(
            details
                .iter()
                .any(|d| d.contains("2. Then deposit 0.014 ETH (0.004 back + 0.01 new)")),
            "{details:?}"
        );
        wait(&mut app, &rx, |a| {
            matches!(&a.zk.flow, Some(Flow::TopUpDeposit { quote: Some(_), .. }))
        });
        let body = calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.1 == "/admin/withdrawal/quote")
            .unwrap()
            .2
            .clone();
        assert_eq!(
            body["destination"], PAY,
            "the old note goes back to the payment address"
        );
        let Some(Flow::TopUpDeposit {
            amount,
            quote: Some(q),
        }) = app.zk.flow.clone()
        else {
            panic!()
        };
        assert_eq!(amount, 14_000_000);
        assert!(q.short(), "the new ETH isn't there yet");
        key(&mut app, KeyCode::Enter); // sent: quote again, now enough
        wait(
            &mut app,
            &rx,
            |a| matches!(&a.zk.flow, Some(Flow::TopUpDeposit { quote: Some(q), .. }) if !q.short()),
        );
        key(&mut app, KeyCode::Enter);
        wait(&mut app, &rx, |a| {
            a.zk.busy.is_none() && matches!(&a.zk.note, Some((true, t)) if t.contains("active"))
        });
        assert_eq!(
            app.zk.note,
            Some((true, "Deposit of 0.014 ETH is active.".into()))
        );
        engine.get_ref().set_nonblocking(true).unwrap();
        let mut extra = String::new();
        assert!(
            engine.read_line(&mut extra).is_err(),
            "no second authorize: {extra}"
        );
        engine.get_ref().set_nonblocking(false).unwrap();

        // Resume an interrupted deposit: no quote, no password, just followed.
        calls.lock().unwrap().clear();
        app.zk.flow = None;
        app.zk.status.withdrawal = json!({"phase": "no_note"});
        app.zk.status.funding = state("confirming", 10_000_000);
        assert_eq!(app.zk_fund_label(), "Resume deposit");
        key(&mut app, KeyCode::Char('f'));
        wait(&mut app, &rx, |a| {
            a.zk.busy.is_none() && a.zk.note.is_some()
        });
        assert!(matches!(&app.zk.note, Some((true, t)) if t.contains("active")));
        assert!(
            !paths(&calls)
                .iter()
                .any(|p| p.contains("quote") || p.contains("approve"))
        );

        // Resume an interrupted return the same way.
        calls.lock().unwrap().clear();
        app.zk.status.funding = state("ready", 0);
        app.zk.status.ret = state("confirming", 0);
        assert_eq!(app.zk_fund_label(), "Resume return");
        key(&mut app, KeyCode::Char('f'));
        wait(&mut app, &rx, |a| {
            a.zk.busy.is_none() && a.zk.note.is_some()
        });
        assert!(
            matches!(&app.zk.note, Some((true, t)) if t.contains("returned")),
            "{:?}",
            app.zk.note
        );
        let p = paths(&calls);
        assert!(p.iter().any(|x| x == "POST /admin/return"), "{p:?}");
        assert!(
            !p.iter()
                .any(|x| x.contains("quote") || x.contains("approve")),
            "{p:?}"
        );

        // [M]: upstream's own wallet menu in a terminal.
        key(&mut app, KeyCode::Char('m'));
        assert_eq!(app.zkapi_terminal, Some(vec!["config", "--menu"]));
        app.zkapi_terminal = None;
        app.zkapi_setup_pending = false;

        // A client that isn't running: [F] means upstream's setup in a terminal, `--edit`
        // when there is no profile yet, so the network is asked.
        app.zk.test_running = false;
        assert_eq!(app.zk_fund_label(), "First funding / setup");
        key(&mut app, KeyCode::Char('f'));
        assert_eq!(app.zkapi_terminal, Some(vec!["config"]));
        assert!(app.zkapi_setup_pending);
        app.zkapi_setup_pending = false;
        std::fs::remove_file(dir.join("config.json")).unwrap();
        key(&mut app, KeyCode::Char('f'));
        assert_eq!(app.zkapi_terminal, Some(vec!["config", "--edit"]));
        unsafe { std::env::remove_var("ZKAPI_CLIENTD_CONFIG_DIR") };
        let _ = std::fs::remove_dir_all(&dir);
    }
}
