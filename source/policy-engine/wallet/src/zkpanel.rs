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
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::{Value, json};

use crate::server_manager::{self, RuntimePaths};
use crate::zkapi_admin::{self, Admin, NoteExpiry, Quote, eth_gwei, eth_wei};
use crate::zkexpiry::{self, Record, Stage};
use crate::{App, Ev, Kind, Who};

const POLL: Duration = if cfg!(test) {
    Duration::from_millis(5)
} else {
    Duration::from_secs(4)
};
/// The status is fetched again this often while the panel is open and idle (local socket
/// calls only), so settlements, confirmations and arriving ETH show without a key press.
const STATUS_EVERY: Duration = Duration::from_secs(5);

/// What the user is typing.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Field {
    FundAmount,
    TopUpAmount,
    WithdrawTo,
    ReturnTo,
    /// The destination of the note's automatic withdrawal in its last 7 days.
    AutoTo,
}

impl Field {
    fn prompt(self) -> &'static str {
        match self {
            Field::FundAmount => "Deposit how much ETH? (e.g. 0.01)",
            Field::TopUpAmount => "Add how much ETH? (e.g. 0.01)",
            Field::WithdrawTo => "Withdraw everything to (address, or a saved wallet/payee name):",
            Field::ReturnTo => "Return public ETH to (address or name) [amount ETH, empty = all]:",
            Field::AutoTo => {
                "Withdraw this note automatically in its last 7 days, to (address or saved \
                 name)? Esc: not now ([A] sets it later)"
            }
        }
    }
}

/// A money move being prepared or run.
#[derive(Clone, Debug)]
pub enum Flow {
    Fund(Quote),
    Withdraw(Quote),
    /// `true`: the whole public balance (its amount is the balance less the fee, which drifts).
    Return(Quote, bool),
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
    /// After the password the fresh quote was not the approved move (or its fee rose too
    /// much): shown again, for a new approval.
    Changed(Box<Flow>, String),
    /// A move ended: what to say, and for a top up's withdrawal, the deposit to follow.
    Finished(Result<String, String>, Option<u64>),
    /// The status fetched for the once-per-run expiry check.
    Expiry(Box<Status>),
    /// The note an automatic withdrawal is being approved for (status fetched fresh).
    AutoPlanned(Result<Box<(Status, Record)>, String>),
    /// The automatic withdrawal ended.
    AutoDone(Result<String, String>),
}

#[derive(Default, Clone)]
pub struct Status {
    pub funding: Value,
    pub withdrawal: Value,
    pub ret: Value,
    pub models: Vec<String>,
    pub error: Option<String>,
    /// The active note and its expiry, from the companion (None: no note, or unknown).
    pub note: Option<NoteExpiry>,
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
    /// That answer is for opening upstream's menu ([M]), not for a flow.
    pub menu_authorizing: bool,
    /// The menu was approved: Enter opens it (a key press is what suspends the TUI).
    pub menu_approved: bool,
    /// A status fetch is running.
    refreshing: bool,
    /// The expiry check of this wallet run was done (it runs once, when the client is up,
    /// or from the saved record when zkAPI is off).
    pub expiry_checked: bool,
    /// What the wallet keeps for the active note (its expiry, an approved auto-withdrawal).
    pub record: Option<Record>,
    /// Waiting for the policy password for this automatic withdrawal.
    pub auto_authorizing: Option<Record>,
    /// The last-week automatic withdrawal is due; it starts once the panel is idle.
    pub auto_due: bool,
    /// The running job is a deposit: when it is active, offer the automatic withdrawal.
    pub after_deposit: bool,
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
    // The expiry is the companion's (it holds the note); unknown if it doesn't answer.
    s.note = RuntimePaths::resolve()
        .ok()
        .and_then(|p| zkapi_admin::note_expiry(&p).ok().flatten());
    s
}

/// The last-week automatic withdrawal, approved earlier for this note and destination: a
/// quote, checked against the approval (same note, same destination, a covered fee of at
/// most `AUTO_FEE_PERCENT` of the note), then the client's approve, followed to the end.
fn auto_withdraw(a: &Admin, r: &Record, tx: &Sender<Ev>) -> Result<String, String> {
    let dest = r
        .auto
        .clone()
        .ok_or("no automatic withdrawal is approved")?;
    let q = quote_withdrawal(a, &dest)?;
    if q.note_id != r.note_id
        || !q
            .destination
            .as_deref()
            .unwrap_or("")
            .eq_ignore_ascii_case(&dest)
    {
        return Err("the note or destination changed since the approval; withdraw by hand".into());
    }
    if q.short() {
        return Err(format!(
            "the payment address {} needs {} ETH more for the network fee; the private balance \
             is now reserved for {dest} and [F] in F7 resumes it once the ETH is there",
            q.address,
            eth_shown(&q.shortfall_wei)
        ));
    }
    let fee = q.expected_fee_wei.parse::<u128>().unwrap_or(u128::MAX);
    let cap = u128::from(q.amount) * 1_000_000_000 * zkexpiry::AUTO_FEE_PERCENT / 100;
    if fee > cap {
        return Err(format!(
            "the network fee (about {} ETH) is more than {}% of the note; approve it by hand \
             (F7 → [F] resumes the reserved withdrawal)",
            eth_shown(&q.expected_fee_wei),
            zkexpiry::AUTO_FEE_PERCENT
        ));
    }
    approve_withdrawal(a, &q, tx)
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

/// The note a withdrawal status is about. The client serialises `note_id` with
/// `omitempty`, so note #0 comes without the field: any phase that has a note means #0 then.
fn note_id(w: &Value) -> Option<u64> {
    match w["phase"].as_str() {
        None | Some("no_note" | "complete") => None,
        _ => Some(w["note_id"].as_u64().unwrap_or(0)),
    }
}

/// A withdrawal quote reserved the whole note for a saved destination (there is no cancel
/// upstream): zkAPI inference is paused until that withdrawal is approved and finished.
fn reserved(w: &Value) -> bool {
    matches!(w["phase"].as_str(), Some("quoted" | "waiting_funds"))
}

/// Public ETH can be returned only once no private note, deposit or withdrawal is open
/// (upstream `ensureAddressReturnAllowed`).
fn return_allowed(s: &Status) -> bool {
    matches!(s.withdrawal["phase"].as_str(), Some("no_note" | "complete"))
        && !matches!(
            s.funding["phase"].as_str(),
            Some("deposit_pending" | "approval_pending" | "confirming" | "withdrawal_pending")
        )
}

/// Wei as ETH for a person: an amount too small for 6 decimals is not shown as 0.
fn eth_shown(wei: &str) -> String {
    let text = eth_wei(wei);
    if text == "0" && wei.parse::<u128>().is_ok_and(|w| w > 0) {
        "less than 0.000001".into()
    } else {
        text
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
        eth_shown(&q.expected_fee_wei)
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
        // A result from an earlier visit (maybe another run of the stack) is stale now.
        self.zk.note = None;
        self.zk_refresh_now();
    }

    /// A fetch now, even if one ran a moment ago.
    fn zk_refresh_now(&mut self) {
        self.zk.status_at = None;
        self.zk_refresh();
    }

    fn zk_refresh(&mut self) {
        if !self.zk_running() || self.zk.busy.is_some() || self.zk.refreshing {
            return;
        }
        self.zk.status_at = Some(Instant::now());
        let a = match admin() {
            Ok(a) => a,
            Err(e) => return self.zk.status.error = Some(e),
        };
        self.zk.refreshing = true;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Ev::Zk(ZkEv::Status(Box::new(fetch_status(&a)))));
        });
    }

    /// Called every loop: the status, again, while the panel is open; the expiry check once
    /// per run; a due automatic withdrawal once the panel is idle.
    pub(crate) fn zk_tick(&mut self) {
        if self.zk.open
            && self
                .zk
                .status_at
                .is_none_or(|t| t.elapsed() >= STATUS_EVERY)
        {
            self.zk_refresh();
        }
        if !self.zk.expiry_checked {
            self.zk_expiry_check();
        }
        if self.zk.auto_due && self.zk_idle() && self.zk_running() {
            self.zk_auto_withdraw();
        }
    }

    fn zk_idle(&self) -> bool {
        self.zk.busy.is_none()
            && !self.zk.authorizing
            && self.zk.flow.is_none()
            && self.zk.input.is_none()
            && !self.zk.refreshing
    }

    /// Once per wallet run: with the client up, a fresh status (the companion's expiry); with
    /// zkAPI off, the record saved last time. Waits while zkAPI is still starting.
    fn zk_expiry_check(&mut self) {
        if self.zk_running() {
            if !self.zk_idle() {
                return;
            }
            let Ok(a) = admin() else { return };
            self.zk.expiry_checked = true;
            self.zk.refreshing = true;
            let tx = self.tx.clone();
            thread::spawn(move || {
                let _ = tx.send(Ev::Zk(ZkEv::Expiry(Box::new(fetch_status(&a)))));
            });
        } else if !self.zkapi_mode.enabled() && !self.zkapi_setup_pending {
            self.zk.expiry_checked = true;
            let Some(dir) = self.models.dir.clone() else {
                return;
            };
            match Record::load(&dir) {
                Ok(Some(r)) => {
                    let now = zkexpiry::now_secs(r.chain_id);
                    self.zk.record = Some(r.clone());
                    if let Some((red, text)) = zkexpiry::notice(&r, now, false) {
                        self.say(if red { Who::Error } else { Who::Note }, text);
                    }
                }
                Ok(None) => {}
                Err(e) => self.say(Who::Error, format!("zkAPI expiry reminder: {e}")),
            }
        }
    }

    /// Keeps the saved record in step with the client: a new note starts without an
    /// approval, a closed note's record is removed.
    fn zk_observe(&mut self) {
        let chain = admin().map(|a| a.chain_id).unwrap_or_default();
        let s = &self.zk.status;
        if s.funding.is_null() || s.withdrawal.is_null() {
            return; // the client didn't answer: keep what we have
        }
        let deployment = s.funding["deployment_id"].as_str().unwrap_or_default();
        let note = match s.withdrawal["phase"].as_str() {
            Some("no_note" | "complete") => None,
            _ if s.note.is_none() => return, // the companion didn't answer
            _ => s.note.as_ref(),
        };
        let next = zkexpiry::observe(self.zk.record.as_ref(), chain, deployment, note);
        if next == self.zk.record {
            return;
        }
        if let Some(dir) = self.models.dir.clone() {
            let saved = match &next {
                Some(r) => r.save(&dir),
                None => Record::clear(&dir),
            };
            if let Err(e) = saved {
                self.zk.push_log(format!("error: {e}"));
            }
        }
        self.zk.record = next;
    }

    /// The once-per-run check's answer: tell the user, and start a due auto-withdrawal.
    fn zk_expiry_status(&mut self, s: Status) {
        self.zk.refreshing = false;
        self.zk.status = s;
        // The saved approval, before the record follows the client.
        if self.zk.record.is_none()
            && let Some(dir) = self.models.dir.clone()
        {
            self.zk.record = Record::load(&dir).ok().flatten();
        }
        self.zk_observe();
        let Some(r) = self.zk.record.clone() else {
            return;
        };
        let now = zkexpiry::now_secs(r.chain_id);
        if let Some((red, text)) = zkexpiry::notice(&r, now, true) {
            self.say(if red { Who::Error } else { Who::Note }, text);
        }
        if r.stage(now) == Stage::LastWeek && r.auto.is_some() {
            self.zk.auto_due = true;
        }
    }

    fn zk_auto_withdraw(&mut self) {
        self.zk.auto_due = false;
        let Some(r) = self.zk.record.clone().filter(|r| r.auto.is_some()) else {
            return;
        };
        self.zk.push_log(format!(
            "automatic withdrawal of note #{} to {}",
            r.note_id,
            r.auto.as_deref().unwrap_or("?")
        ));
        self.zk_spawn("Automatic withdrawal…", move |a, tx| {
            ZkEv::AutoDone(auto_withdraw(&a, &r, tx))
        });
    }

    pub(crate) fn zk_event(&mut self, ev: ZkEv) {
        match ev {
            ZkEv::Status(s) => {
                self.zk.refreshing = false;
                self.zk.status = *s;
                self.zk_observe();
            }
            ZkEv::Expiry(s) => self.zk_expiry_status(*s),
            ZkEv::AutoPlanned(r) => {
                self.zk.busy = None;
                match r {
                    Ok(plan) => {
                        let (status, record) = *plan;
                        self.zk.status = status;
                        self.zk_observe();
                        self.zk_authorize_auto(record);
                    }
                    Err(e) => self.zk_fail(e),
                }
            }
            ZkEv::AutoDone(r) => {
                self.zk.busy = None;
                match r {
                    Ok(text) => {
                        self.zk.push_log(&text);
                        self.say(
                            Who::Note,
                            format!("zkAPI: automatic withdrawal done. {text}"),
                        );
                        self.zk.note = Some((true, text));
                    }
                    Err(e) => {
                        self.zk_fail(e.clone());
                        self.say(
                            Who::Error,
                            format!(
                                "zkAPI: the automatic withdrawal did not finish: {e}. It is \
                                 tried again the next time the wallet starts."
                            ),
                        );
                    }
                }
                self.zk_refresh_now();
            }
            ZkEv::Quoted(r) => {
                self.zk.busy = None;
                self.zk.after_deposit = false;
                match r {
                    Ok(flow) => self.zk.flow = Some(*flow),
                    Err(e) => self.zk_fail(e),
                }
            }
            ZkEv::Changed(flow, why) => {
                self.zk.busy = None;
                self.zk.after_deposit = false;
                self.zk.flow = Some(*flow);
                self.zk_fail(why);
            }
            ZkEv::Progress(line) => {
                self.zk.busy = Some(line.clone());
                self.zk.push_log(line);
            }
            ZkEv::Finished(r, then_deposit) => {
                self.zk.busy = None;
                let deposited = std::mem::take(&mut self.zk.after_deposit);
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
                        } else if deposited {
                            // A new note: choose its automatic withdrawal now (or [A] later).
                            self.zk.input = Some((Field::AutoTo, String::new()));
                        }
                    }
                    Err(e) => {
                        self.zk.flow = None;
                        self.zk_fail(e);
                    }
                }
                self.zk_refresh_now();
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
        let w = &self.zk.status.withdrawal;
        if reserved(w) {
            let to = w["destination"].as_str().unwrap_or_default();
            let pay = f["address"].as_str().unwrap_or_default();
            return if !to.is_empty() && to.eq_ignore_ascii_case(pay) {
                "Resume top up"
            } else {
                "Resume withdrawal"
            };
        }
        match w["phase"].as_str() {
            Some("ready" | "waiting_settlement") => "Top up",
            Some("withdrawal_pending" | "confirming") => "Resume withdrawal",
            _ => "Fund",
        }
    }

    pub(crate) fn zk_key(&mut self, k: KeyEvent) -> bool {
        self.popup_scroll.set(None);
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
        if idle && !matches!(k.code, KeyCode::Char('l' | 'L')) {
            // A new action: the last result or refusal no longer applies.
            self.zk.note = None;
        }
        match k.code {
            KeyCode::Esc | KeyCode::F(7) if idle && self.zk.menu_approved => {
                self.zk.menu_approved = false;
            }
            KeyCode::Esc | KeyCode::F(7) if idle && self.zk.flow.is_some() => {
                if let Some(Flow::Withdraw(_) | Flow::TopUp { .. }) = self.zk.flow.take() {
                    // The quote reserved the note and upstream has no cancel.
                    self.zk.note = Some((
                        false,
                        "Not approved. The whole private balance stays reserved and zkAPI \
                        inference is paused: [F] resumes it."
                            .into(),
                    ));
                    self.zk_refresh_now();
                }
            }
            KeyCode::Esc | KeyCode::F(7) => self.zk.open = false,
            KeyCode::Enter if idle && self.zk.menu_approved => {
                self.zk.menu_approved = false;
                self.zk_terminal(&["config", "--menu"]);
            }
            KeyCode::Enter if idle && self.zk.flow.is_some() => self.zk_continue(),
            KeyCode::Char('o' | 'O') if idle => {
                if self.zkapi_mode.enabled() {
                    self.start_zk_in_background();
                } else {
                    self.request_privacy(crate::prefs::Privacy::Maximum);
                }
            }
            KeyCode::Char('f' | 'F') if idle => self.zk_fund(),
            KeyCode::Char('w' | 'W') if idle && self.zk_running() => {
                self.zk.input = Some((Field::WithdrawTo, String::new()))
            }
            KeyCode::Char('r' | 'R') if idle && self.zk_running() => {
                if return_allowed(&self.zk.status) {
                    self.zk.input = Some((Field::ReturnTo, String::new()))
                } else {
                    self.zk_fail(
                        "Return is for public ETH left on the payment address once no private \
                        balance is open: withdraw it first ([W])."
                            .into(),
                    );
                }
            }
            KeyCode::Char('a' | 'A') if idle && self.zk_running() => self.zk_auto_key(),
            KeyCode::Char('n' | 'N') if idle => self.zk_terminal(&["config", "--edit"]),
            // Upstream's own wallet menu: the Sepolia password, recovery of a reverted
            // withdrawal (a reviewed retry, or confirming an independent payout), the API key.
            // It moves money with no approval of its own, so the policy password comes first.
            KeyCode::Char('m' | 'M') if idle => self.zk_authorize_menu(),
            KeyCode::Char('l' | 'L') => self.zk.show_log = !self.zk.show_log,
            KeyCode::Char('s' | 'S') if idle => self.zk_restart(),
            _ => {}
        }
        true
    }

    /// [A]: turns the note's automatic withdrawal off, or asks where it should go.
    fn zk_auto_key(&mut self) {
        if let Some(r) = self.zk.record.clone().filter(|r| r.auto.is_some()) {
            let off = Record { auto: None, ..r };
            let saved = match self.models.dir.clone() {
                Some(dir) => off.save(&dir),
                None => Err("wallet config directory is unavailable".into()),
            };
            return match saved {
                Ok(()) => {
                    let text = format!("Automatic withdrawal of note #{} is off.", off.note_id);
                    self.zk.push_log(&text);
                    self.zk.note = Some((true, text));
                    self.zk.record = Some(off);
                }
                Err(e) => self.zk_fail(e),
            };
        }
        if note_id(&self.zk.status.withdrawal).is_none() {
            return self.zk_fail("There is no private note to withdraw automatically.".into());
        }
        self.zk.input = Some((Field::AutoTo, String::new()));
    }

    /// The approval of an automatic withdrawal: the policy password, with lines built from
    /// the companion's note and the destination the user typed.
    fn zk_authorize_auto(&mut self, r: Record) {
        let network = admin().map(|a| a.network).unwrap_or_default();
        let to = r.auto.clone().unwrap_or_default();
        let pay = self.zk.status.funding["address"]
            .as_str()
            .unwrap_or("?")
            .to_string();
        let details = vec![
            format!("Network: {network} (chain {})", r.chain_id),
            format!(
                "Automatic withdrawal of all of note #{} (now {} ETH)",
                r.note_id,
                eth_gwei(r.balance)
            ),
            format!("To: {to}"),
            format!(
                "When: the first wallet start on or after {} (the note expires on {})",
                zkexpiry::date(r.last_week_from()),
                zkexpiry::date(r.expiry_ts)
            ),
            format!(
                "Network fee: from the payment address {pay}, at most {}% of the note",
                zkexpiry::AUTO_FEE_PERCENT
            ),
            "No password is asked again for it. [A] in F7 turns it off.".into(),
        ];
        self.zk.auto_authorizing = Some(r);
        self.zk.authorizing = true;
        self.send(Kind::ZkAuthorize, |id| ToEngine::Authorize {
            id,
            reason: "approve an automatic zkAPI withdrawal".into(),
            details,
        });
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
                self.zk.after_deposit = true;
                self.zk_spawn("Resuming the deposit…", move |a, tx| {
                    ZkEv::Finished(follow_deposit(&a, amount, state, tx), None)
                });
            }
            // Reserved by an earlier quote (Esc, a crash, a fee shortfall): a fresh quote for
            // the saved destination, then the policy password as usual.
            "Resume top up" => self.zk.input = Some((Field::TopUpAmount, String::new())),
            "Resume withdrawal" if reserved(&self.zk.status.withdrawal) => {
                let dest = (self.zk.status.withdrawal["destination"].as_str())
                    .unwrap_or_default()
                    .to_string();
                self.zk_spawn("Quoting the reserved withdrawal…", move |a, _| {
                    ZkEv::Quoted((quote_withdrawal(&a, &dest).map(Flow::Withdraw)).map(Box::new))
                });
            }
            "Resume withdrawal" => {
                let w = self.zk.status.withdrawal.clone();
                let dest = w["destination"].as_str().unwrap_or_default().to_string();
                let note = note_id(&w).unwrap_or(0);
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
                    let all = amount.is_empty();
                    ZkEv::Quoted(
                        (quote_return(&a, &dest, &amount).map(|q| Flow::Return(q, all)))
                            .map(Box::new),
                    )
                });
            }
            Field::AutoTo => {
                let Some(dest) = self.zk_destination(text) else {
                    return self.zk_fail(format!("{text:?} is not an address or a saved name"));
                };
                // The note as the client and companion hold it now (a deposit may have just
                // become active): the approval is for exactly that note.
                self.zk_spawn("Reading the note…", move |a, _| {
                    let s = fetch_status(&a);
                    let deployment = s.funding["deployment_id"].as_str().unwrap_or_default();
                    let plan = match (&s.note, note_id(&s.withdrawal)) {
                        (Some(n), Some(id)) if n.note_id == id => {
                            zkexpiry::observe(None, a.chain_id, deployment, Some(n)).map(|r| {
                                Record {
                                    auto: Some(dest),
                                    ..r
                                }
                            })
                        }
                        _ => None,
                    };
                    ZkEv::AutoPlanned(
                        plan.map(|r| Box::new((s, r)))
                            .ok_or_else(|| "no active private note to approve this for".into()),
                    )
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
        // Upstream quotes live 30 s, less than typing a password may take: the shown quote
        // only has to cover the move; a fresh one is approved after the password.
        let ready = |q: &Quote| !q.short();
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
            Flow::Return(q, _) if ready(&q) => self.zk_authorize(),
            Flow::Return(q, all) => {
                let dest = q.destination.unwrap_or_default();
                let amount = if all { String::new() } else { q.principal_wei };
                self.zk_spawn("Quoting the return…", move |a, _| {
                    ZkEv::Quoted(
                        (quote_return(&a, &dest, &amount).map(|q| Flow::Return(q, all)))
                            .map(Box::new),
                    )
                });
            }
            Flow::TopUp { withdraw, .. } if ready(&withdraw) => self.zk_authorize(),
            Flow::TopUp { add, .. } => self.zk_quote_topup(add),
            // Approved with the plan: a fresh quote, deposited at once if the ETH is there.
            Flow::TopUpDeposit { amount, .. } => {
                self.zk.after_deposit = true;
                self.zk_spawn("Depositing…", move |a, tx| {
                    match quote_deposit(&a, amount) {
                        Err(e) => ZkEv::Finished(Err(e), None),
                        Ok(q) if q.short() => ZkEv::Quoted(Ok(Box::new(Flow::TopUpDeposit {
                            amount,
                            quote: Some(q),
                        }))),
                        Ok(q) => ZkEv::Finished(approve_deposit(&a, &q.id, amount, tx), None),
                    }
                });
            }
        }
    }

    /// The approval: the engine asks for the policy password with these lines.
    fn zk_authorize(&mut self) {
        let Some(flow) = &self.zk.flow else { return };
        let network = admin().map(|a| a.network).unwrap_or_default();
        let (reason, details) = match flow {
            Flow::Fund(q) => ("approve a deposit", quote_lines(q, &network)),
            Flow::Withdraw(q) => ("approve a withdrawal", quote_lines(q, &network)),
            Flow::Return(q, _) => ("approve a public ETH return", quote_lines(q, &network)),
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

    /// [M]: upstream's menu can withdraw and return zkAPI money with only Enter, so it
    /// opens only after the policy password.
    fn zk_authorize_menu(&mut self) {
        let network = admin()
            .map(|a| a.network)
            .unwrap_or_else(|_| "not configured".into());
        self.zk.flow = None;
        self.zk.authorizing = true;
        self.zk.menu_authorizing = true;
        self.send(Kind::ZkAuthorize, |id| ToEngine::Authorize {
            id,
            reason: "open the zkAPI wallet menu".into(),
            details: vec![
                format!("Network: {network}"),
                "The menu can withdraw the private balance and return public ETH".into(),
                "to any address without asking again.".into(),
            ],
        });
    }

    /// The engine's answer to `authorize`.
    pub(crate) fn zk_authorized(&mut self, ok: bool, code: &str, message: &str) {
        self.zk.authorizing = false;
        if !ok {
            self.zk.menu_authorizing = false;
            self.zk.auto_authorizing = None;
            return self.zk_fail(format!("not approved: {message} ({code})"));
        }
        if let Some(r) = self.zk.auto_authorizing.take() {
            let saved = match self.models.dir.clone() {
                Some(dir) => r.save(&dir),
                None => Err("wallet config directory is unavailable".into()),
            };
            return match saved {
                Ok(()) => {
                    let text = format!(
                        "Automatic withdrawal set: note #{} goes to {} the first time the \
                         wallet starts on or after {}.",
                        r.note_id,
                        r.auto.as_deref().unwrap_or("?"),
                        zkexpiry::date(r.last_week_from())
                    );
                    self.zk.push_log(&text);
                    self.say(Who::Note, format!("zkAPI: {text}"));
                    self.zk.note = Some((true, text));
                    self.zk.record = Some(r);
                }
                Err(e) => self.zk_fail(format!("the approval could not be saved: {e}")),
            };
        }
        if std::mem::take(&mut self.zk.menu_authorizing) {
            self.zk.menu_approved = true;
            return;
        }
        let Some(flow) = self.zk.flow.clone() else {
            return;
        };
        // The approved quote has likely expired by now (30 s upstream): each job quotes
        // again and approves only the same move at a fee close to the approved one.
        match flow {
            Flow::Fund(q) => {
                self.zk.after_deposit = true;
                self.zk_spawn("Depositing…", move |a, tx| {
                    match quote_deposit(&a, q.amount).map(|f| checked(&q, f)) {
                        Err(e) => ZkEv::Finished(Err(e), None),
                        Ok(Err(changed)) => {
                            let (f, why) = *changed;
                            ZkEv::Changed(Box::new(Flow::Fund(f)), why)
                        }
                        Ok(Ok(f)) => ZkEv::Finished(approve_deposit(&a, &f.id, f.amount, tx), None),
                    }
                })
            }
            Flow::Withdraw(q) => self.zk_spawn("Withdrawing…", move |a, tx| {
                let dest = q.destination.clone().unwrap_or_default();
                match quote_withdrawal(&a, &dest).map(|f| checked(&q, f)) {
                    Err(e) => ZkEv::Finished(Err(e), None),
                    Ok(Err(changed)) => {
                        let (f, why) = *changed;
                        ZkEv::Changed(Box::new(Flow::Withdraw(f)), why)
                    }
                    Ok(Ok(f)) => ZkEv::Finished(approve_withdrawal(&a, &f, tx), None),
                }
            }),
            Flow::Return(q, all) => self.zk_spawn("Returning…", move |a, tx| {
                let dest = q.destination.clone().unwrap_or_default();
                let amount = if all { "" } else { q.principal_wei.as_str() };
                match quote_return(&a, &dest, amount).map(|f| checked_amount(&q, f, all)) {
                    Err(e) => ZkEv::Finished(Err(e), None),
                    Ok(Err(changed)) => {
                        let (f, why) = *changed;
                        ZkEv::Changed(Box::new(Flow::Return(f, all)), why)
                    }
                    Ok(Ok(f)) => {
                        let r = a
                            .post("/admin/return/approve", &json!({ "quote_id": f.id }))
                            .and_then(|v| a.state(v))
                            .and_then(|s| follow_return(&a, s, tx));
                        ZkEv::Finished(r, None)
                    }
                }
            }),
            Flow::TopUp { withdraw, add } => {
                let total = withdraw.amount + add;
                self.zk_spawn("Top up: withdrawing the old note…", move |a, tx| {
                    let dest = withdraw.destination.clone().unwrap_or_default();
                    match quote_withdrawal(&a, &dest).map(|f| checked(&withdraw, f)) {
                        Err(e) => ZkEv::Finished(Err(e), None),
                        Ok(Err(changed)) => {
                            let (f, why) = *changed;
                            ZkEv::Changed(Box::new(Flow::TopUp { withdraw: f, add }), why)
                        }
                        Ok(Ok(f)) => match approve_withdrawal(&a, &f, tx) {
                            Ok(text) => ZkEv::Finished(Ok(text), Some(total)),
                            Err(e) => ZkEv::Finished(Err(e), None),
                        },
                    }
                })
            }
            Flow::TopUpDeposit { .. } => {}
        }
    }

    /// Stops the client and runs `zkapi-clientd config …` in a terminal (the TUI is
    /// suspended meanwhile), then starts it again if zkAPI is on.
    fn zk_terminal(&mut self, args: &[&'static str]) {
        if self.zk_starting {
            return self.zk_fail("Wait for the current zkAPI connection attempt to finish.".into());
        }
        if !self.zkapi_mode.enabled() {
            return self.zk_fail("Select Maximum privacy in Preferences to set up zkAPI.".into());
        }
        self.zkapi_terminal = Some(args.to_vec());
        self.zkapi_setup_pending = true;
        self.flash("Opening zkAPI setup…");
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
        let width = crate::centered(f.area(), 0).width.min(80);
        let inner = width.saturating_sub(4);
        // The popup already pads by one column; the padded label makes wraps hang under the value.
        let row = |label: &str, value: String| {
            Line::from(vec![
                Span::styled(format!("{label:<16}"), bold),
                Span::raw(value),
            ])
        };
        let rule = |title: &str| {
            let rest = (inner as usize).saturating_sub(title.chars().count());
            Line::styled(format!("{title}{}", "─".repeat(rest)), dim)
        };
        let network = admin()
            .map(|a| a.network)
            .unwrap_or_else(|_| "not configured".into());
        let mut lines = vec![
            row(
                "Status",
                if self.zk_running() {
                    "● running"
                } else {
                    "○ stopped"
                }
                .into(),
            ),
            row("Network", network.clone()),
            row(
                "Mode",
                if self.zkapi_mode.enabled() {
                    "ON"
                } else {
                    "OFF"
                }
                .into(),
            ),
        ];
        if self.zk_running() {
            let private = s.withdrawal["private_balance"].as_u64().unwrap_or(0);
            let deposited = s.funding["amount"].as_u64().unwrap_or(0);
            let low = private > 0 && deposited > 0 && private < deposited / 10;
            let note = note_id(&s.withdrawal);
            lines.push(Line::raw(""));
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
                s.funding["address"].as_str().unwrap_or("?").to_string(),
            ));
            lines.push(row(
                "Public balance",
                format!(
                    "{} ETH",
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
            if let Some(line) = self.expiry_line() {
                lines.push(line);
            }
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
            lines.push(Line::raw(""));
            lines.push(row("Planner", format!("{p} {}", mark(&p))));
            lines.push(row("Extractor", format!("{q} {}", mark(&q))));
            if let Some(e) = &s.error {
                lines.push(Line::raw(""));
                lines.push(Line::styled(format!("⚠ {e}"), Style::new().fg(Color::Red)));
            }
        } else if let Ok(paths) = RuntimePaths::resolve()
            && let Some(last) = server_manager::last_log_line(&paths.config_dir)
        {
            lines.push(row("Last client line", last));
        }
        lines.push(Line::raw(""));
        lines.push(rule(""));
        lines.push(Line::raw(""));
        if let Some((field, text)) = &self.zk.input {
            lines.push(Line::raw(field.prompt().to_string()));
            if matches!(field, Field::WithdrawTo | Field::TopUpAmount) {
                lines.push(Line::styled(
                    "Quoting reserves the whole private balance and pauses zkAPI inference \
                    until the withdrawal is done (no cancel; [F] resumes it).",
                    Style::new().fg(Color::Yellow),
                ));
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                format!("{}▌ ", crate::input_tail(text, inner.saturating_sub(2))),
                Style::new().bg(crate::look::FOCUS),
            ));
        } else if let Some(flow) = &self.zk.flow {
            lines.extend(self.flow_lines(flow, &network));
        } else if self.zk.menu_approved {
            lines.push(Line::styled(
                "The policy password was accepted.",
                Style::new().fg(Color::Green),
            ));
        }
        let mut status = Vec::new();
        if let Some(b) = &self.zk.busy {
            status.push(Line::styled(
                format!("⏳ {b}"),
                Style::new().fg(Color::Yellow),
            ));
        }
        if self.zk.authorizing {
            status.push(Line::styled(
                "Waiting for the policy password…",
                Style::new().fg(Color::Yellow),
            ));
        }
        if let Some((ok, text)) = &self.zk.note {
            let color = if *ok { Color::Green } else { Color::Red };
            status.push(Line::styled(text.clone(), Style::new().fg(color)));
        }
        if !status.is_empty() {
            if lines.last().is_some_and(|l| l.width() > 0) {
                lines.push(Line::raw(""));
            }
            lines.extend(status);
        }
        if self.zk.show_log {
            lines.push(Line::raw(""));
            lines.push(rule("─ log "));
            let mut tail: Vec<String> = self.zk.log.iter().rev().take(6).cloned().collect();
            if let Ok(paths) = RuntimePaths::resolve()
                && let Some(last) = server_manager::last_log_line(&paths.config_dir)
            {
                tail.push(format!("client: {last}"));
            }
            for l in tail.into_iter().rev() {
                lines.push(Line::styled(l, dim));
            }
        }
        let idle = self.zk.busy.is_none() && !self.zk.authorizing;
        let mut buttons = Vec::new();
        if self.zk.input.is_some() {
            buttons.extend([("Continue", KeyCode::Enter), ("Cancel", KeyCode::Esc)]);
        } else if idle && (self.zk.menu_approved || self.zk.flow.is_some()) {
            buttons.extend([
                (
                    if self.zk.menu_approved {
                        "Open wallet menu"
                    } else {
                        "Continue"
                    },
                    KeyCode::Enter,
                ),
                ("Cancel", KeyCode::Esc),
            ]);
        }
        // The idle panel's buttons in two rows: money moves, then the client's upkeep.
        let mut upkeep = Vec::new();
        if buttons.is_empty() {
            if idle {
                buttons.push((self.zk_fund_label(), KeyCode::Char('f')));
                if self.zk_running() {
                    buttons.extend([
                        ("Withdraw", KeyCode::Char('w')),
                        ("Auto-withdraw", KeyCode::Char('a')),
                    ]);
                    if return_allowed(s) {
                        buttons.push(("Return public ETH", KeyCode::Char('r')));
                    }
                }
                buttons.push((
                    if self.zkapi_mode.enabled() {
                        "Retry Maximum mode"
                    } else {
                        "Select Maximum mode"
                    },
                    KeyCode::Char('o'),
                ));
                upkeep.extend([
                    ("Network", KeyCode::Char('n')),
                    ("Advanced", KeyCode::Char('m')),
                    ("Restart client", KeyCode::Char('s')),
                ]);
            }
            upkeep.push((
                if self.zk.show_log {
                    "Hide log"
                } else {
                    "Show log"
                },
                KeyCode::Char('l'),
            ));
            upkeep.push(("Close", KeyCode::Esc));
        }
        let body = crate::look::wrap_lines(&lines, inner);
        let mut controls = crate::key_buttons(inner, &buttons);
        if !upkeep.is_empty() {
            let row = controls.0.len() as u16;
            let (more, targets) = crate::look::buttons(
                inner,
                upkeep
                    .iter()
                    .map(|&(l, k)| (crate::Click::Key(k), l, false)),
            );
            controls.0.extend(more);
            controls.1.extend(targets.into_iter().map(|(mut r, c)| {
                r.y += row;
                (r, c)
            }));
        }
        // Border (2) and the gap above the buttons (1), as `draw_popup` lays them out.
        let available = f.area().height.saturating_sub(controls.0.len() as u16 + 3) as usize;
        let offset = self.popup_offset("zkapi", body.len().saturating_sub(available));
        let (body, _) = crate::draw_popup(
            f,
            &mut self.hits.borrow_mut(),
            " zkAPI ",
            &body,
            &controls,
            ("zkapi", width, offset),
        );
        if self.zk.input.is_some()
            && let Some(caret) = crate::find_text(f.buffer_mut(), body, "▌")
        {
            f.set_cursor_position((caret.x, caret.y));
        }
    }

    /// The note's expiry row: yellow from the reminders on, red in the last week without an
    /// approved automatic withdrawal (and once expired).
    fn expiry_line(&self) -> Option<Line<'static>> {
        let r = self.zk.record.as_ref()?;
        let now = zkexpiry::now_secs(r.chain_id);
        let stage = r.stage(now);
        let auto = match &r.auto {
            Some(to) => format!(
                "auto-withdraw → {to} from {}",
                zkexpiry::date(r.last_week_from())
            ),
            None => "auto-withdraw off: [A] sets it".into(),
        };
        let text = if stage == Stage::Expired {
            format!(
                "{} EXPIRED: withdraw now ([W])",
                zkexpiry::date(r.expiry_ts)
            )
        } else {
            format!(
                "{} ({} days left) · {auto}",
                zkexpiry::date(r.expiry_ts),
                zkexpiry::days_left(now, r.expiry_ts)
            )
        };
        let style = match (stage, &r.auto) {
            (Stage::Expired, _) | (Stage::LastWeek, None) => {
                Style::new().fg(Color::Red).add_modifier(Modifier::BOLD)
            }
            (Stage::LastWeek | Stage::Remind, _) => Style::new().fg(Color::Yellow),
            (Stage::Early, _) => Style::new(),
        };
        Some(Line::from(vec![
            Span::styled(
                format!("{:<16}", "Expires"),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Span::styled(text, style),
        ]))
    }

    fn flow_lines(&self, flow: &Flow, network: &str) -> Vec<Line<'static>> {
        let dim = Style::new().fg(Color::DarkGray);
        let warn = Style::new().fg(Color::Yellow);
        let mut out = Vec::new();
        let send = |q: &Quote, out: &mut Vec<Line<'static>>| {
            if q.short() {
                out.push(Line::raw(""));
                out.push(Line::styled(
                    format!(
                        "Send {} ETH to {}, then Enter.",
                        eth_shown(&q.shortfall_wei),
                        q.address
                    ),
                    warn,
                ));
                out.push(Line::styled(
                    format!(
                        "(needed in total: {} ETH, including the network fee)",
                        eth_wei(&q.required_total_wei)
                    ),
                    dim,
                ));
            }
        };
        match flow {
            Flow::Fund(q) | Flow::Withdraw(q) | Flow::Return(q, _) => {
                out.extend(quote_lines(q, network).into_iter().map(Line::raw));
                send(q, &mut out);
                if !q.short() {
                    out.push(Line::raw(""));
                    out.push(Line::styled(
                        "Enter: approve with the policy password · Esc cancel",
                        dim,
                    ));
                }
            }
            Flow::TopUp { withdraw, add } => {
                out.push(Line::raw("Top up: an active note can't take more, so:"));
                out.push(Line::raw(format!(
                    "1. Withdraw all {} ETH to the payment address (fee about {} ETH)",
                    eth_gwei(withdraw.amount),
                    eth_wei(&withdraw.expected_fee_wei)
                )));
                out.push(Line::raw(format!(
                    "2. You send {} ETH (+ fees); deposit {} ETH as a new note",
                    eth_gwei(*add),
                    eth_gwei(withdraw.amount + add)
                )));
                out.push(Line::styled(
                    "zkAPI inference pauses between the two steps.",
                    dim,
                ));
                send(withdraw, &mut out);
                if !withdraw.short() {
                    out.push(Line::raw(""));
                    out.push(Line::styled(
                        "Enter: approve the plan with the policy password · Esc cancel",
                        dim,
                    ));
                }
            }
            Flow::TopUpDeposit { amount, quote } => {
                out.push(Line::raw(format!(
                    "Top up step 2: deposit {} ETH (approved).",
                    eth_gwei(*amount)
                )));
                match quote {
                    Some(q) if q.short() => send(q, &mut out),
                    Some(_) => out.push(Line::styled("The ETH is there. Enter: deposit.", dim)),
                    None => {}
                }
            }
        }
        out
    }
}

#[cfg(test)]
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The most a fresh quote's network fee may rise over the approved one (fees drift block to
/// block) before the user is asked again: +25%.
const FEE_MARGIN_PERCENT: u128 = 25;

/// A fresh quote stands for what the user approved: the same move (kind, network, contract,
/// payment address, amount, note, destination), still covered, and a network fee at most
/// `FEE_MARGIN_PERCENT` above the approved one. Otherwise the fresh quote and why.
fn checked(approved: &Quote, fresh: Quote) -> Result<Quote, Box<(Quote, String)>> {
    checked_amount(approved, fresh, false)
}

/// As `checked`; with `all` (a return of the whole public balance, whose amount is the
/// balance less the fee) the amount may also fall by as much as the fee may rise.
fn checked_amount(
    approved: &Quote,
    fresh: Quote,
    all: bool,
) -> Result<Quote, Box<(Quote, String)>> {
    let wei = |s: &str| s.parse::<u128>().unwrap_or(u128::MAX);
    let fee = |q: &Quote| wei(&q.expected_fee_wei);
    let limit = fee(approved).saturating_mul(100 + FEE_MARGIN_PERCENT) / 100;
    let (was, now) = (wei(&approved.principal_wei), wei(&fresh.principal_wei));
    let same_amount = if all {
        now <= was && was - now <= limit.saturating_sub(fee(approved))
    } else {
        fresh.principal_wei == approved.principal_wei
    };
    let dest = |q: &Quote| {
        q.destination
            .clone()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let same = fresh.kind == approved.kind
        && fresh.chain_id == approved.chain_id
        && fresh
            .contract_address
            .eq_ignore_ascii_case(&approved.contract_address)
        && fresh.address.eq_ignore_ascii_case(&approved.address)
        && fresh.amount == approved.amount
        && fresh.note_id == approved.note_id
        && same_amount
        && dest(&fresh) == dest(approved);
    if !same {
        return Err(Box::new((
            fresh,
            "the move changed since you approved it: review it and approve again".into(),
        )));
    }
    if fresh.short() {
        return Err(Box::new((
            fresh,
            "the payment address no longer covers the amount and fee: review it".into(),
        )));
    }
    if fee(&fresh) > limit {
        let why = format!(
            "the network fee rose from about {} to {} ETH: review it and approve again",
            eth_shown(&approved.expected_fee_wei),
            eth_shown(&fresh.expected_fee_wei)
        );
        return Err(Box::new((fresh, why)));
    }
    Ok(fresh)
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
    if reserved(&w) {
        // Only the saved destination can be re-quoted (upstream rule).
        let saved = w["destination"].as_str().unwrap_or_default();
        if !saved.eq_ignore_ascii_case(destination) {
            return Err(format!(
                "a withdrawal of the whole balance to {saved} is already reserved; \
                [F] resumes it"
            ));
        }
    } else if w["phase"] != "ready" {
        return Err(format!(
            "nothing to withdraw now ({}): {}",
            w["phase"].as_str().unwrap_or("?"),
            message(&w, "there is no private balance ready to withdraw")
        ));
    }
    let Some(note) = note_id(&w) else {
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
            "expires_at": now_ms() + 30_000, // as upstream
        })
    }

    fn state(phase: &str, amount: u64) -> Value {
        json!({"chain_id": zkapi_admin::SEPOLIA, "address": PAY, "phase": phase,
               "amount": amount, "message": format!("{phase} message"),
               "eth_balance": "0", "destination": ALICE})
    }

    /// Overrides `GET /admin/withdrawal` (and the withdrawal quote's note) when set.
    static WITHDRAWAL: Mutex<Option<Value>> = Mutex::new(None);

    /// What the mock companion's `GET /wallet/status` answers.
    static NOTE: Mutex<Value> = Mutex::new(Value::Null);

    /// A mock `zkapi-walletd` companion on `walletd.sock`: `/wallet/status` answers `NOTE`
    /// when the request carries the profile's bridge token.
    fn mock_companion(dir: &std::path::Path) {
        let path = dir.join("walletd.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let Ok(mut s) = s else { return };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut l = String::new();
                    if r.read_line(&mut l).unwrap_or(0) == 0 || l == "\r\n" {
                        break;
                    }
                    head.push_str(&l);
                }
                let ok = head.starts_with("GET /wallet/status ")
                    && head.contains(&format!("Authorization: Bearer {}", "b".repeat(40)));
                let reply = if ok {
                    NOTE.lock().unwrap().to_string()
                } else {
                    "{}".into()
                };
                let code = if ok { "200 OK" } else { "401 Unauthorized" };
                let _ = write!(
                    s,
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
    }

    /// The amount of the last deposit quote: what its approve answers with.
    static QUOTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// The common routes: statuses, and the polls finishing on their second call.
    fn routes(m: &str, p: &str, body: &Value, n: usize) -> Value {
        match (m, p) {
            ("GET", "/admin/funding/address") => state("waiting_funds", 0),
            ("GET", "/admin/withdrawal") if WITHDRAWAL.lock().unwrap().is_some() => {
                WITHDRAWAL.lock().unwrap().clone().unwrap()
            }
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
                let mut q = quote("withdrawal", 4_000_000, false, body["destination"].as_str());
                if let Some(w) = &*WITHDRAWAL.lock().unwrap() {
                    // Upstream's `omitempty`: note #0 has no `note_id` at all.
                    match w["note_id"].as_u64() {
                        Some(n) => q["note_id"] = n.into(),
                        None => drop(q.as_object_mut().unwrap().remove("note_id")),
                    }
                }
                q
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
                    r#"{{"api_key":"{}","zkapi":{{"network":"sepolia","bridge_token":"{}"}}}}"#,
                    "k".repeat(40),
                    "b".repeat(40)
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

    /// Waits for a status fetch the last step started, so a test's own status stays.
    fn settle(app: &mut App, rx: &mpsc::Receiver<Ev>) {
        wait(app, rx, |a| !a.zk.refreshing);
    }

    /// The engine's `authorize`: its lines, then the answer.
    fn authorize(app: &mut App, engine: &mut BufReader<UnixStream>, ok: bool) -> Vec<String> {
        authorize_for(app, engine, ok, "approve a")
    }

    fn authorize_for(
        app: &mut App,
        engine: &mut BufReader<UnixStream>,
        ok: bool,
        reason_start: &str,
    ) -> Vec<String> {
        let ToEngine::Authorize {
            id,
            reason,
            details,
        } = sent(engine)
        else {
            panic!("expected authorize")
        };
        assert!(reason.starts_with(reason_start), "{reason}");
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

    #[test]
    fn a_fresh_quote_is_approved_only_for_the_same_move_and_a_close_fee() {
        let parse = |v: Value| Admin::parse_quote_for_tests(&v);
        let approved = parse(quote("withdrawal", 4_000_000, false, Some(ALICE)));
        let fee = |wei: &str| {
            let mut v = quote("withdrawal", 4_000_000, false, Some(ALICE));
            v["expected_fee_wei"] = wei.into();
            parse(v)
        };
        // Same move, fee within +25% (30000 gwei approved): approved.
        assert!(checked(&approved, fee("37500000000000")).is_ok());
        assert!(checked(&approved, fee("10000000000000")).is_ok());
        // Fee more than 25% higher: shown again.
        let (_, why) = *checked(&approved, fee("37500000000001")).unwrap_err();
        assert!(why.contains("fee rose"), "{why}");
        // Another destination, amount or note: shown again.
        let other = parse(quote("withdrawal", 4_000_000, false, Some(PAY)));
        assert!(checked(&approved, other).unwrap_err().1.contains("changed"));
        let more = parse(quote("withdrawal", 5_000_000, false, Some(ALICE)));
        assert!(checked(&approved, more).is_err());
        let mut v = quote("withdrawal", 4_000_000, false, Some(ALICE));
        v["note_id"] = 5.into();
        assert!(checked(&approved, parse(v)).is_err());
        // No longer covered by the payment address: shown again.
        let short = parse(quote("withdrawal", 4_000_000, true, Some(ALICE)));
        assert!(
            checked(&approved, short)
                .unwrap_err()
                .1
                .contains("no longer covers")
        );

        // Return everything: the amount is the balance less the fee, so it may fall by as
        // much as the fee may rise (25% of 30000 gwei = 7500 gwei), never rise.
        let ret = |principal: u128, fee: &str| {
            let mut v = quote("return", 0, false, Some(ALICE));
            v["principal_wei"] = principal.to_string().into();
            v["expected_fee_wei"] = fee.into();
            parse(v)
        };
        let all = ret(287_000_000_000_000, "30000000000000");
        let drift = ret(287_000_000_000_000 - 7_500_000_000_000, "37500000000000");
        assert!(checked_amount(&all, drift.clone(), true).is_ok());
        assert!(
            checked(&all, drift).is_err(),
            "an exact amount must not drift"
        );
        let lower = ret(287_000_000_000_000 - 7_500_000_000_001, "30000000000000");
        assert!(checked_amount(&all, lower, true).is_err());
        let higher = ret(287_000_000_000_001, "30000000000000");
        assert!(checked_amount(&all, higher, true).is_err());
    }

    #[test]
    fn tiny_amounts_are_not_shown_as_zero() {
        assert_eq!(eth_shown("5"), "less than 0.000001");
        assert_eq!(eth_shown("0"), "0");
        assert_eq!(eth_shown("287664453651780"), "0.000287");
    }

    // One test: the panel's helpers read the config dir from the environment.
    // regression: PR #125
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
        // A new note: its automatic withdrawal is offered at once; Esc is "not now".
        assert_eq!(app.zk.input.as_ref().map(|i| i.0), Some(Field::AutoTo));
        key(&mut app, KeyCode::Esc);
        assert!(app.zk.input.is_none());
        let p = paths(&calls);
        let approve = p
            .iter()
            .position(|x| x == "POST /admin/funding/approve")
            .unwrap();
        // Quotes live 30 s upstream: after the password a fresh one is fetched and approved.
        assert_eq!(p[approve - 1], "POST /admin/funding/quote", "{p:?}");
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

        // Let the completed withdrawal's status refresh finish before checking
        // that an unsaved name makes no client requests.
        settle(&mut app, &rx);
        calls.lock().unwrap().clear();
        key(&mut app, KeyCode::Char('w'));
        typed(&mut app, "mallory");
        assert!(
            matches!(&app.zk.note, Some((false, t)) if t.contains("not an address or a saved name"))
        );
        let requests = paths(&calls);
        assert!(requests.is_empty(), "{requests:?}");

        // Return with an amount: only once no note is open (upstream refuses otherwise).
        app.zk.status.withdrawal = json!({"phase": "ready", "private_balance": 4_000_000});
        key(&mut app, KeyCode::Char('r'));
        assert!(app.zk.input.is_none());
        assert!(
            matches!(&app.zk.note, Some((false, t)) if t.contains("withdraw it first")),
            "{:?}",
            app.zk.note
        );
        app.zk.status.withdrawal = json!({"phase": "complete", "note_id": 4});
        app.zk.status.funding = state("ready", 0);
        key(&mut app, KeyCode::Char('r'));
        assert_eq!(app.zk.input.as_ref().map(|i| i.0), Some(Field::ReturnTo));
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
        settle(&mut app, &rx);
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
        // Sent: one Enter quotes again and, now that it is enough, deposits at once.
        key(&mut app, KeyCode::Enter);
        wait(&mut app, &rx, |a| {
            a.zk.busy.is_none() && matches!(&a.zk.note, Some((true, t)) if t.contains("active"))
        });
        assert_eq!(
            app.zk.note,
            Some((true, "Deposit of 0.014 ETH is active.".into()))
        );
        assert_eq!(app.zk.input.as_ref().map(|i| i.0), Some(Field::AutoTo));
        key(&mut app, KeyCode::Esc);
        engine.get_ref().set_nonblocking(true).unwrap();
        let mut extra = String::new();
        assert!(
            engine.read_line(&mut extra).is_err(),
            "no second authorize: {extra}"
        );
        engine.get_ref().set_nonblocking(false).unwrap();

        // Resume an interrupted deposit: no quote, no password, just followed.
        settle(&mut app, &rx);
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
        assert_eq!(app.zk.input.as_ref().map(|i| i.0), Some(Field::AutoTo));
        key(&mut app, KeyCode::Esc);
        assert!(
            !paths(&calls)
                .iter()
                .any(|p| p.contains("quote") || p.contains("approve"))
        );

        // Resume an interrupted return the same way.
        settle(&mut app, &rx);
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

        settle(&mut app, &rx);

        // Note #0: upstream omits `note_id` 0; the panel still shows and withdraws it.
        let mut ready = state("ready", 4_000_000);
        ready["private_balance"] = 4_000_000.into();
        *WITHDRAWAL.lock().unwrap() = Some(ready);
        app.zk.status.withdrawal = WITHDRAWAL.lock().unwrap().clone().unwrap();
        app.zk.status.funding = state("active", 4_000_000);
        assert_eq!(note_id(&app.zk.status.withdrawal), Some(0));
        assert_eq!(app.zk_fund_label(), "Top up");
        calls.lock().unwrap().clear();
        key(&mut app, KeyCode::Char('w'));
        typed(&mut app, ALICE);
        wait(&mut app, &rx, |a| {
            a.zk.flow.is_some() || a.zk.note.is_some()
        });
        let Some(Flow::Withdraw(q)) = &app.zk.flow else {
            panic!("{:?}", app.zk.note)
        };
        assert_eq!(q.note_id, 0);
        let body = calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.1 == "/admin/withdrawal/quote")
            .unwrap()
            .2
            .clone();
        assert_eq!(body["note_id"], 0);

        // Esc after the quote: the note stays reserved (no cancel upstream), and the panel
        // says so and offers to resume it.
        key(&mut app, KeyCode::Esc);
        assert!(app.zk.flow.is_none() && app.zk.open);
        assert!(
            matches!(&app.zk.note, Some((false, t)) if t.contains("[F] resumes")),
            "{:?}",
            app.zk.note
        );
        settle(&mut app, &rx);
        let quoted = state("quoted", 4_000_000);
        *WITHDRAWAL.lock().unwrap() = Some(quoted.clone());
        app.zk.status.withdrawal = quoted.clone();
        assert_eq!(app.zk_fund_label(), "Resume withdrawal");
        // [W] to someone else is refused while reserved.
        key(&mut app, KeyCode::Char('w'));
        typed(&mut app, PAY);
        wait(&mut app, &rx, |a| a.zk.note.is_some());
        assert!(
            matches!(&app.zk.note, Some((false, t)) if t.contains("already reserved")),
            "{:?}",
            app.zk.note
        );
        // [F] quotes the saved destination again; Enter is then the usual approval.
        key(&mut app, KeyCode::Char('f'));
        wait(&mut app, &rx, |a| {
            a.zk.flow.is_some() || a.zk.note.is_some()
        });
        let Some(Flow::Withdraw(q)) = &app.zk.flow else {
            panic!("{:?}", app.zk.note)
        };
        assert_eq!(q.destination.as_deref(), Some(ALICE));
        key(&mut app, KeyCode::Enter);
        authorize(&mut app, &mut engine, false);
        // A reserved top up (to the payment address) resumes as a top up.
        app.zk.status.withdrawal = json!({"phase": "quoted", "destination": PAY});
        assert_eq!(app.zk_fund_label(), "Resume top up");
        *WITHDRAWAL.lock().unwrap() = None;
        app.zk.flow = None;

        let setup_dir = dir.join("mode-fixture");
        app.zkapi_mode = crate::zkapi::ModeState::load(Some(setup_dir));
        app.zkapi_mode.set_enabled(true).unwrap();

        // [M]: upstream's menu moves money with only Enter, so the policy password first.
        key(&mut app, KeyCode::Char('m'));
        assert_eq!(app.zkapi_terminal, None);
        authorize_for(&mut app, &mut engine, false, "open the zkAPI wallet menu");
        assert!(!app.zk.menu_approved && app.zkapi_terminal.is_none());
        key(&mut app, KeyCode::Char('m'));
        let details = authorize_for(&mut app, &mut engine, true, "open the zkAPI wallet menu");
        assert!(
            details.iter().any(|d| d.contains("withdraw")),
            "{details:?}"
        );
        assert!(app.zk.menu_approved && app.zkapi_terminal.is_none());
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.zkapi_terminal, Some(vec!["config", "--menu"]));
        assert!(!app.zk.menu_approved);
        app.zkapi_terminal = None;
        app.zkapi_setup_pending = false;

        // Automatic withdrawal: approved once for the note, with the policy password, and
        // saved privately; in its last week the wallet's start withdraws it, no password.
        settle(&mut app, &rx);
        let wallet_dir = dir.join("wallet-config");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&wallet_dir)
            .unwrap();
        app.models.dir = Some(wallet_dir.clone());
        mock_companion(&dir);
        let now = zkexpiry::now_secs(zkapi_admin::SEPOLIA);
        let note = |expiry: u64| {
            json!({"has_note": true, "note": {"note_id": 4, "current_balance": 4_000_000,
                   "expiry_ts": expiry}})
        };
        *NOTE.lock().unwrap() = note(now + 20 * zkexpiry::DAY);
        app.zk.status.withdrawal =
            json!({"phase": "ready", "note_id": 4, "private_balance": 4_000_000});
        app.zk.status.funding = state("active", 4_000_000);
        app.zk.note = None;
        key(&mut app, KeyCode::Char('a'));
        assert_eq!(app.zk.input.as_ref().map(|i| i.0), Some(Field::AutoTo));
        typed(&mut app, "mallory");
        assert!(matches!(&app.zk.note, Some((false, t)) if t.contains("not an address")));
        key(&mut app, KeyCode::Char('a'));
        typed(&mut app, "alice");
        wait(&mut app, &rx, |a| a.zk.authorizing);
        // Declined: nothing is saved.
        authorize_for(
            &mut app,
            &mut engine,
            false,
            "approve an automatic zkAPI withdrawal",
        );
        assert_eq!(
            Record::load(&wallet_dir).unwrap().and_then(|r| r.auto),
            None
        );
        key(&mut app, KeyCode::Char('a'));
        typed(&mut app, "alice");
        wait(&mut app, &rx, |a| a.zk.authorizing);
        let details = authorize_for(
            &mut app,
            &mut engine,
            true,
            "approve an automatic zkAPI withdrawal",
        );
        assert!(details.contains(&format!("To: {ALICE}")), "{details:?}");
        assert!(
            details
                .iter()
                .any(|d| d.contains("note #4 (now 0.004 ETH)")),
            "{details:?}"
        );
        let saved = Record::load(&wallet_dir).unwrap().unwrap();
        assert_eq!(saved.auto.as_deref(), Some(ALICE));
        assert_eq!(
            (saved.note_id, saved.expiry_ts),
            (4, now + 20 * zkexpiry::DAY)
        );
        let file = wallet_dir.join(crate::zkapi::profile_file_name("zkapi-expiry"));
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // [A] again turns it off.
        key(&mut app, KeyCode::Char('a'));
        assert_eq!(Record::load(&wallet_dir).unwrap().unwrap().auto, None);
        Record {
            auto: Some(ALICE.into()),
            ..saved
        }
        .save(&wallet_dir)
        .unwrap();

        // Day 14 (16 days left): a reminder that names the automatic withdrawal.
        let start = |app: &mut App, expiry: u64| {
            *NOTE.lock().unwrap() = note(expiry);
            app.zk.expiry_checked = false;
            app.zk.record = None;
            app.zk.note = None;
            app.zk.status_at = Some(Instant::now());
            app.zk_tick();
            assert!(app.zk.expiry_checked && app.zk.refreshing);
        };
        settle(&mut app, &rx);
        calls.lock().unwrap().clear();
        start(&mut app, now + 16 * zkexpiry::DAY - 60);
        settle(&mut app, &rx);
        let last = app.log.last().unwrap().1.clone();
        assert!(
            last.contains("expires on") && last.contains("automatically"),
            "{last}"
        );
        assert!(!app.zk.auto_due);
        assert!(!paths(&calls).iter().any(|p| p.contains("quote")));

        // The last week: the start withdraws it, with no password asked.
        start(&mut app, now + 3 * zkexpiry::DAY);
        settle(&mut app, &rx);
        assert!(app.zk.auto_due);
        app.zk_tick();
        wait(&mut app, &rx, |a| {
            a.zk.busy.is_none() && a.zk.note.is_some()
        });
        assert!(
            matches!(&app.zk.note, Some((true, t)) if t.contains(&format!("Withdrawn to {ALICE}"))),
            "{:?}",
            app.zk.note
        );
        let p = paths(&calls);
        assert!(
            p.iter().any(|x| x == "POST /admin/withdrawal/approve"),
            "{p:?}"
        );
        let body = (calls.lock().unwrap().iter())
            .find(|c| c.1 == "/admin/withdrawal/quote")
            .unwrap()
            .2
            .clone();
        assert_eq!(body["destination"], ALICE);
        engine.get_ref().set_nonblocking(true).unwrap();
        let mut extra = String::new();
        assert!(
            engine.read_line(&mut extra).is_err(),
            "no authorize: {extra}"
        );
        engine.get_ref().set_nonblocking(false).unwrap();
        assert!(
            app.log
                .iter()
                .any(|(_, t)| t.contains("automatic withdrawal done"))
        );

        // The last week without an approval: a red warning at each start, and in F7.
        settle(&mut app, &rx);
        Record::clear(&wallet_dir).unwrap();
        calls.lock().unwrap().clear();
        start(&mut app, now + 3 * zkexpiry::DAY);
        settle(&mut app, &rx);
        let (who, last) = app.log.last().unwrap();
        assert!(matches!(who, Who::Error), "{last}");
        assert!(
            last.contains("expires in 3 days") && last.contains("Withdraw it now"),
            "{last}"
        );
        assert!(!app.zk.auto_due);
        assert!(!paths(&calls).iter().any(|p| p.contains("quote")));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 40)).unwrap();
        term.draw(|f| app.draw_zk(f)).unwrap();
        let screen: String = (term.backend().buffer().content.iter())
            .map(|c| c.symbol())
            .collect();
        for want in [
            "Expires",
            "(3 days left)",
            "auto-withdraw off",
            "  Auto-withdraw  ",
        ] {
            assert!(screen.contains(want), "{want} missing:\n{screen}");
        }
        app.models.dir = None;
        *NOTE.lock().unwrap() = Value::Null;

        // The box grows with wrapped rows: long lines never push the key hints or the last
        // error out of it.
        app.zk.note = Some((false, format!("{} END-OF-NOTE", "long error ".repeat(30))));
        app.zk.status.error = Some("x".repeat(200));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 40)).unwrap();
        term.draw(|f| app.draw_zk(f)).unwrap();
        let screen: String = (term.backend().buffer().content.iter())
            .map(|c| c.symbol())
            .collect();
        for want in [
            "END-OF-NOTE",
            "  Restart client  ",
            "  Retry Maximum mode  ",
        ] {
            assert!(screen.contains(want), "{want} missing:\n{screen}");
        }
        // Too short a screen: the hints and the end of the body (the error) stay.
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 14)).unwrap();
        term.draw(|f| app.draw_zk(f)).unwrap();
        let screen: String = (term.backend().buffer().content.iter())
            .map(|c| c.symbol())
            .collect();
        for want in ["END-OF-NOTE", "  Restart client  "] {
            assert!(screen.contains(want), "{want} missing:\n{screen}");
        }
        app.zk.note = None;
        app.zk.status.error = None;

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
