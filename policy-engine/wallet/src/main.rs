//! `wallet`: the terminal front end of the AI-assisted wallet. The user types; the pipeline
//! (a mock for now, `pipeline.rs`) turns it into a request; the policy engine daemon checks
//! it and asks back through prompts (approval card, passwords), which open here as modals.
//! Approval cards are drawn only from the engine's resolved fields.

#[cfg(test)]
mod eval;
mod llm;
mod panel;
mod pipeline;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use engine_proto::{Admin, Answer, Attachment, Card, FromEngine, Prompt, Query, TagEdit, ToEngine};
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use serde_json::{Value, json};
use zeroize::{Zeroize, Zeroizing};

use pipeline::{Cond, Item, Reply};

fn main() -> Result<()> {
    let mut socket = PathBuf::from(engine_proto::DEFAULT_SOCKET);
    let mut payer = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => socket = args.next().context("--socket needs a path")?.into(),
            "--payer" => payer = Some(args.next().context("--payer needs a wallet name")?),
            "-h" | "--help" => {
                println!(
                    "wallet [--socket PATH] [--payer WALLET]\n\n{}",
                    pipeline::HELP
                );
                return Ok(());
            }
            other => bail!("unknown argument {other:?}; see --help"),
        }
    }
    let stream = UnixStream::connect(&socket).with_context(|| {
        format!(
            "connecting to the policy engine at {} (is `policy-engine daemon` running, and are you in its group?)",
            socket.display()
        )
    })?;
    drop_group()?;
    let (tx, rx) = mpsc::channel();
    let reader = stream.try_clone()?;
    let engine_tx = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            if let Ok(m) = serde_json::from_str::<FromEngine>(&line) {
                let _ = engine_tx.send(Ev::Engine(Box::new(m)));
            }
        }
        let _ = engine_tx.send(Ev::Closed);
    });
    let groq = llm::Llm::from_env();
    let mut app = App::new(stream, tx, payer, groq);
    app.say(
        Who::Note,
        format!(
            "Connected to {}. Type `help` for examples.",
            socket.display()
        ),
    );
    app.hello();
    let mut terminal = ratatui::init();
    let result = app.run(&mut terminal, &rx);
    ratatui::restore();
    result
}

/// Installed setgid `pe-clients` (D93), the wallet needs that group only to open the socket.
/// Dropping it for good right after means files the user names (`attach`, `add wallet`) are
/// read, and children (`curl`) run, with the user's own groups only. A no-op when not setgid.
fn drop_group() -> Result<()> {
    // SAFETY: plain syscalls on this process's credentials.
    let (real, effective) = unsafe { (libc::getgid(), libc::getegid()) };
    if real != effective && unsafe { libc::setresgid(real, real, real) } != 0 {
        bail!(
            "could not drop the pe-clients group: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Who {
    You,
    Wallet,
    Error,
    Note,
}

/// What a request was, so its result is shown the right way.
enum Kind {
    Hello,
    /// A `hello` whose `ready` lists the networks (`rpcs`).
    Networks,
    /// The question and SQL when the model wrote it: its rows go back for a short answer.
    Sql(Option<(String, String)>),
    Caps,
    Directory,
    /// History rows (`log`, `pending`).
    Log,
    Tx,
    Tags,
    Mandates,
    /// The engine's latest answers (`responses`, D103).
    Responses,
    /// A `status` read intent.
    Status,
    /// An `activity` read intent: transfers the chain indexer saw.
    Activity,
    /// Shown as indented JSON (`context`, `recent`).
    Json,
    Submit,
    Admin,
    /// Fetched quietly for the model's context.
    Context(Ctx),
    /// The read behind a plan's `if`: its answer picks the branch.
    Cond(Box<Cond>),
}

enum Ctx {
    Directory,
    Schema,
    Tags,
    /// The side panel's latest payments.
    History,
}

/// What reaches the event loop: engine messages and the model's answers.
enum Ev {
    Engine(Box<FromEngine>),
    Closed,
    /// The user's text and the model's raw answer to it.
    Model(String, Result<String, String>),
    /// A short answer from query rows.
    Answer(Result<String, String>),
}

struct Modal {
    id: String,
    prompt: Prompt,
    input: Zeroizing<String>,
    /// `NewPassword`: the first entry, waiting for the repeat.
    first: Option<Zeroizing<String>>,
    /// `KeystoreFile`: the keystores found in `~/.foundry/keystores`, picked by number.
    files: Vec<PathBuf>,
    note: Option<String>,
    /// `Approve`: the user's tag changes, the selected payment, and a tag being typed.
    edits: Vec<TagEdit>,
    sel: usize,
    tag_input: Option<String>,
}

struct Ready {
    network: String,
    chain_id: u64,
    rpc: String,
    pipeline_reads: bool,
}

struct App {
    w: UnixStream,
    n: u32,
    log: Vec<(Who, String)>,
    input: String,
    modal: Option<Modal>,
    pending: HashMap<String, Kind>,
    payer: Option<String>,
    ready: Option<Ready>,
    tx: mpsc::Sender<Ev>,
    /// None: the rule-based mock interprets instead.
    groq: Option<llm::Llm>,
    /// Recent turns sent to the model with each request.
    history: Vec<Value>,
    directory: Value,
    schema: Value,
    tags: Value,
    thinking: bool,
    /// The model already had its one retry for the current prompt's refused read.
    sql_retried: bool,
    /// The user's words and the model's read request last submitted for them: what a retry
    /// after a `bad_request` refusal asks about.
    last_read: Option<(String, String)>,
    /// Attached files: shown to the model (text ones) and sent with the next payment.
    files: Vec<Attachment>,
    /// The files went out with a request; cleared when it succeeds, kept if it doesn't.
    files_sent: bool,
    /// The side panel: shown (when wide enough), which view, its history rows and scroll.
    panel: bool,
    view: panel::View,
    rows: Value,
    scroll: u16,
    refreshed: Instant,
    /// The last approval card and how its request ended (`None` while it runs).
    last_card: Option<(Card, Option<String>)>,
    /// When the user sent the current prompt, and its text: `requested_at` and meta 105.
    asked: Option<(u64, String)>,
    /// The rest of the prompt's plan, sent one item after another.
    queue: VecDeque<Item>,
}

/// How often the panel's history is fetched again while idle.
const REFRESH: Duration = Duration::from_secs(30);

/// Turns of history kept for the model.
const HISTORY: usize = 12;

impl App {
    fn new(
        w: UnixStream,
        tx: mpsc::Sender<Ev>,
        payer: Option<String>,
        groq: Option<llm::Llm>,
    ) -> App {
        App {
            w,
            n: 0,
            log: Vec::new(),
            input: String::new(),
            modal: None,
            pending: HashMap::new(),
            payer,
            ready: None,
            tx,
            groq,
            history: Vec::new(),
            directory: Value::Null,
            schema: Value::Null,
            tags: Value::Null,
            thinking: false,
            sql_retried: false,
            last_read: None,
            files: Vec::new(),
            files_sent: false,
            panel: true,
            view: panel::View::Card,
            rows: Value::Null,
            scroll: 0,
            refreshed: Instant::now(),
            last_card: None,
            asked: None,
            queue: VecDeque::new(),
        }
    }

    fn run(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        rx: &mpsc::Receiver<Ev>,
    ) -> Result<()> {
        loop {
            terminal.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(50))?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
                && !self.key(k)?
            {
                return Ok(());
            }
            if self.refreshed.elapsed() >= REFRESH {
                self.refresh();
            }
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    Ev::Engine(m) => self.engine(*m),
                    Ev::Closed => {
                        self.say(Who::Error, "The engine closed the connection.");
                        self.modal = None;
                    }
                    Ev::Model(text, answer) => self.model_answer(text, answer),
                    Ev::Answer(answer) => {
                        self.thinking = false;
                        match answer {
                            Ok(a) => self.say(Who::Wallet, a),
                            Err(e) => self.say(Who::Error, e),
                        }
                    }
                }
            }
        }
    }

    fn say(&mut self, who: Who, text: impl Into<String>) {
        self.log.push((who, text.into()));
    }

    fn send(&mut self, kind: Kind, msg: impl FnOnce(String) -> ToEngine) {
        self.n += 1;
        let id = format!("w{}", self.n);
        self.pending.insert(id.clone(), kind);
        let mut line = engine_proto::line(&msg(id));
        if let Err(e) = self.w.write_all(&line) {
            self.say(Who::Error, format!("Could not reach the engine: {e}"));
        }
        line.zeroize();
    }

    /// Asks for the panel's latest payments, unless a request is open: the engine would
    /// answer `busy` while it waits at a prompt.
    fn refresh(&mut self) {
        self.refreshed = Instant::now();
        let reads = self.ready.as_ref().is_some_and(|r| r.pipeline_reads);
        if !reads {
            self.rows = Value::Null;
            return;
        }
        if self
            .pending
            .values()
            .any(|k| matches!(k, Kind::Submit | Kind::Admin))
        {
            return;
        }
        self.send(Kind::Context(Ctx::History), |id| ToEngine::Query {
            id,
            query: Query::Log {
                since: None,
                until: None,
                month: None,
                tags: Vec::new(),
                payee: None,
                status: None,
                limit: panel::ROWS,
                direction: None,
            },
        });
    }

    fn hello(&mut self) {
        self.send(Kind::Hello, |id| ToEngine::Hello {
            id,
            version: engine_proto::VERSION,
        });
    }

    /// False to quit.
    fn key(&mut self, k: KeyEvent) -> Result<bool> {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            return Ok(false);
        }
        if self.modal.is_some() {
            self.modal_key(k);
            return Ok(true);
        }
        match k.code {
            KeyCode::F(2) => self.panel = !self.panel,
            KeyCode::F(3) | KeyCode::Tab => {
                self.panel = true;
                self.view = match self.view {
                    panel::View::Card => panel::View::History,
                    panel::View::History => panel::View::Card,
                };
            }
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down => {
                let n = self.rows.as_array().map_or(0, Vec::len);
                self.scroll = (self.scroll + 1).min(n.saturating_sub(1) as u16);
            }
            KeyCode::Char(c) => self.input.push(c),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Esc => return Ok(false),
            KeyCode::Enter => {
                let text = std::mem::take(&mut self.input);
                if matches!(text.trim(), "quit" | "exit") {
                    return Ok(false);
                }
                let text = text.trim();
                if self.thinking {
                    self.input = text.to_string();
                    self.say(Who::Note, "Still waiting for the model…");
                } else if !text.is_empty() {
                    self.say(Who::You, hide_urls(text));
                    self.asked = Some((now(), text.to_string()));
                    if let Some(path) = text.strip_prefix("attach ") {
                        match read_attachment(path) {
                            Ok(a) if total(&self.files) + a.content.len() > MAX_ATTACH => {
                                self.say(Who::Error, too_big())
                            }
                            Ok(a) => {
                                self.say(Who::Note, format!("attached {}", file_label(&a)));
                                self.files.push(a);
                            }
                            Err(e) => self.say(Who::Error, format!("{e:#}")),
                        }
                        return Ok(true);
                    }
                    if let Some(what) = text.strip_prefix("panel ") {
                        match what.trim() {
                            "on" => self.panel = true,
                            "off" => self.panel = false,
                            "card" => (self.panel, self.view) = (true, panel::View::Card),
                            "history" => (self.panel, self.view) = (true, panel::View::History),
                            _ => self.say(Who::Error, "panel on, off, card or history"),
                        }
                        return Ok(true);
                    }
                    if text == "detach" {
                        self.files.clear();
                        self.say(Who::Note, "no files attached");
                        return Ok(true);
                    }
                    match &self.groq {
                        Some(_) if !pipeline::is_command(text) => {
                            self.sql_retried = false;
                            self.ask_model(text)
                        }
                        _ => self.act(pipeline::interpret(text, self.payer.as_deref()), None),
                    }
                }
            }
            _ => {}
        }
        Ok(true)
    }

    /// Sends `text` to the model on a worker thread; the answer arrives as `Ev::Model`.
    fn ask_model(&mut self, text: &str) {
        let Some(groq) = self.groq.clone() else {
            return;
        };
        let mut messages = vec![json!({
            "role": "system",
            "content": llm::system(&self.directory, &self.schema, &self.tags, self.payer.as_deref()),
        })];
        messages.extend(self.history.iter().cloned());
        let mut content = text.to_string();
        for f in &self.files {
            content += &match readable(f) {
                Some(body) => format!("\n\nAttached file {}:\n{body}", f.filename),
                None => format!(
                    "\n\nAttached file {} ({} bytes, not shown)",
                    f.filename,
                    f.content.len()
                ),
            };
        }
        messages.push(json!({"role": "user", "content": content}));
        self.thinking = true;
        let (tx, text) = (self.tx.clone(), text.to_string());
        std::thread::spawn(move || {
            let answer = groq.chat(&messages, true).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Ev::Model(text, answer));
        });
    }

    fn model_answer(&mut self, text: String, answer: Result<String, String>) {
        self.thinking = false;
        let content = match answer {
            Ok(c) => c,
            Err(e) => return self.say(Who::Error, e),
        };
        self.history.push(json!({"role": "user", "content": text}));
        self.history
            .push(json!({"role": "assistant", "content": content}));
        let excess = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..excess);
        self.act(llm::reply(&content, self.payer.as_deref()), Some(text));
    }

    /// `question`: the user's words when the model produced `reply`.
    fn act(&mut self, reply: Reply, question: Option<String>) {
        match reply {
            Reply::Chat(text) => self.say(Who::Wallet, text),
            Reply::Submit(mut request) => {
                self.stamp(&mut request, None);
                self.submit(request, question);
            }
            Reply::Sequence(mut steps) => {
                let n = steps.len();
                for (i, s) in steps.iter_mut().enumerate() {
                    self.stamp(&mut s.request, Some((i + 1, n)));
                    s.attachments = self.files_for(&s.request);
                    self.say(
                        Who::Note,
                        format!("pipeline output {}/{n}: {}", i + 1, shown(&s.request)),
                    );
                }
                self.send(Kind::Submit, |id| ToEngine::Sequence { id, steps });
            }
            Reply::Plan(mut items) => {
                // Meta 201/202 number every request the plan holds, taken branches or not.
                let n = count(&items);
                let mut i = 0;
                self.stamp_all(&mut items, &mut i, n);
                self.queue.extend(items);
                if let Some(Item::Request(first)) = self.queue.front().cloned() {
                    self.queue.pop_front();
                    self.submit(first, question);
                } else {
                    self.next();
                }
            }
            Reply::Query(query) => {
                let kind = match &query {
                    Query::Sql { sql } => {
                        self.say(Who::Note, format!("SQL: {sql}"));
                        Kind::Sql(question.map(|q| (q, sql.clone())))
                    }
                    Query::Caps => Kind::Caps,
                    Query::Directory => Kind::Directory,
                    Query::Schema => Kind::Sql(None),
                    Query::Log { .. } | Query::Pending => Kind::Log,
                    Query::Tx { .. } => Kind::Tx,
                    Query::Tags => Kind::Tags,
                    Query::Mandates => Kind::Mandates,
                    Query::Context | Query::Recent { .. } => Kind::Json,
                    Query::Responses { .. } => Kind::Responses,
                };
                self.send(kind, |id| ToEngine::Query { id, query });
            }
            Reply::Admin(op) => self.send(Kind::Admin, |id| ToEngine::Admin { id, op }),
            Reply::Networks => self.send(Kind::Networks, |id| ToEngine::Hello {
                id,
                version: engine_proto::VERSION,
            }),
            Reply::AddWallet { name, path } => match read_keystore(&path) {
                Ok(keystore) => {
                    self.say(
                        Who::Note,
                        format!("Sending the keystore {path} (still encrypted) to the engine."),
                    );
                    self.send(Kind::Admin, |id| ToEngine::Admin {
                        id,
                        op: Admin::PayerAdd { name, keystore },
                    });
                }
                Err(e) => self.say(Who::Error, format!("{e:#}")),
            },
        }
    }

    /// One stamped request as a `submit`, its answer shown by its intent.
    fn submit(&mut self, request: Value, question: Option<String>) {
        let kind = match request["intent"].as_str() {
            Some("insight") => {
                let sql = request["sql"].as_str().unwrap_or_default().to_string();
                self.say(Who::Note, format!("SQL: {sql}"));
                Kind::Sql(question.clone().map(|q| (q, sql)))
            }
            Some("history") => Kind::Log,
            Some("status") => Kind::Status,
            Some("activity") => Kind::Activity,
            _ => Kind::Submit,
        };
        self.last_read = match (&question, &kind) {
            (Some(q), Kind::Log | Kind::Status | Kind::Activity) => {
                Some((q.clone(), shown(&request)))
            }
            _ => None,
        };
        self.say(Who::Note, format!("pipeline output: {}", shown(&request)));
        let attachments = self.files_for(&request);
        self.send(kind, |id| ToEngine::Submit {
            id,
            request,
            attachments,
        });
    }

    /// The envelope the wallet fills in (D91): `requested_at` (when the user sent the
    /// prompt), meta 102 (typed) and 105 (the prompt), and for one part of several, 200
    /// (the prompt's id), 201 (which part) and 202 (how many).
    fn stamp(&self, request: &mut Value, part: Option<(usize, usize)>) {
        let (at, text) = self.asked.clone().unwrap_or_else(|| (now(), String::new()));
        let Some(o) = request.as_object_mut() else {
            return;
        };
        o.entry("requested_at").or_insert(json!(at));
        let meta = o.entry("meta").or_insert(json!({}));
        let Some(m) = meta.as_object_mut() else {
            return;
        };
        m.insert("102".into(), json!("typed"));
        if !text.is_empty() {
            // The engine refuses a value over 8 KiB; a longer prompt is cut on a char boundary.
            let mut end = text.len().min(8 * 1024);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            m.insert("105".into(), json!(&text[..end]));
        }
        if let Some((i, n)) = part {
            m.insert("200".into(), json!(format!("{at}-{}", self.n)));
            m.insert("201".into(), json!(i));
            m.insert("202".into(), json!(n));
        }
    }

    fn stamp_all(&self, items: &mut [Item], i: &mut usize, n: usize) {
        for item in items {
            match item {
                Item::Request(r) => {
                    *i += 1;
                    self.stamp(r, Some((*i, n)));
                }
                Item::If(c) => {
                    self.stamp_all(&mut c.then, i, n);
                    self.stamp_all(&mut c.otherwise, i, n);
                }
            }
        }
    }

    /// Sends the plan's next item: a request, or the read an `if` needs.
    fn next(&mut self) {
        match self.queue.pop_front() {
            Some(Item::Request(r)) => self.submit(r, None),
            Some(Item::If(c)) => {
                let mut request = c.read.request();
                self.stamp(&mut request, None);
                self.say(
                    Who::Note,
                    format!("checking: is {} {} {}?", c.read.describe(), c.op, c.value),
                );
                self.send(Kind::Cond(c), |id| ToEngine::Submit {
                    id,
                    request,
                    attachments: vec![],
                });
            }
            None => {}
        }
    }

    /// The attached files, for a `pay`; nothing for anything else.
    fn files_for(&mut self, request: &Value) -> Vec<Attachment> {
        if request["intent"] != "pay" || self.files.is_empty() {
            return vec![];
        }
        self.files_sent = true;
        self.files.clone()
    }

    fn engine(&mut self, m: FromEngine) {
        match m {
            FromEngine::Ready {
                network,
                chain_id,
                payers,
                pipeline_reads,
                password_set,
                watchdog,
                rpc,
                networks,
                re,
                ..
            } => {
                if let Some(Kind::Networks) = self.pending.remove(&re) {
                    let text = show_networks(&network, &networks);
                    self.say(Who::Wallet, text);
                }
                if self.payer.is_none() {
                    self.payer = payers.first().cloned();
                }
                if self.ready.is_none() {
                    if payers.is_empty() {
                        self.say(
                            Who::Wallet,
                            "No wallet yet. Add one: add wallet <name> <Foundry keystore file>",
                        );
                    }
                    if !password_set {
                        self.say(
                            Who::Wallet,
                            "No policy password yet. It is set outside the wallet, as the engine \
                             user: sudo -u policy-engine policy-engine password set",
                        );
                    }
                    if !watchdog {
                        self.say(
                            Who::Wallet,
                            "The watchdog is off: you won't be asked about stuck payments. \
                             Turn it on: watchdog on",
                        );
                    }
                }
                self.ready = Some(Ready {
                    network,
                    chain_id,
                    rpc,
                    pipeline_reads,
                });
                // The model's context: refreshed on every `ready` (after each change).
                if self.groq.is_some() && pipeline_reads {
                    self.send(Kind::Context(Ctx::Directory), |id| ToEngine::Query {
                        id,
                        query: Query::Directory,
                    });
                    self.send(Kind::Context(Ctx::Schema), |id| ToEngine::Query {
                        id,
                        query: Query::Schema,
                    });
                    self.send(Kind::Context(Ctx::Tags), |id| ToEngine::Query {
                        id,
                        query: Query::Tags,
                    });
                } else {
                    self.directory = Value::Null;
                    self.schema = Value::Null;
                    self.tags = Value::Null;
                }
                self.refresh();
            }
            FromEngine::Prompt { id, prompt, .. } => {
                if let Prompt::Approve { card, .. } = &prompt {
                    self.last_card = Some((card.clone(), None));
                    // A card waiting for approval is what the panel shows.
                    self.view = panel::View::Card;
                }
                let note = match &prompt {
                    Prompt::Approve { wrong_tries, .. }
                    | Prompt::Password { wrong_tries, .. }
                    | Prompt::KeystorePassword { wrong_tries, .. }
                        if *wrong_tries > 0 =>
                    {
                        Some(format!("Wrong password ({wrong_tries}/3)."))
                    }
                    _ => None,
                };
                let files = match &prompt {
                    Prompt::KeystoreFile { .. } => local_keystores(),
                    _ => Vec::new(),
                };
                self.modal = Some(Modal {
                    id,
                    prompt,
                    input: Zeroizing::new(String::new()),
                    first: None,
                    files,
                    note,
                    edits: Vec::new(),
                    sel: 0,
                    tag_input: None,
                });
            }
            FromEngine::Done {
                re,
                ok,
                code,
                message,
                data,
            } => {
                let kind = self.pending.remove(&re);
                if let Some(Kind::Cond(c)) = kind {
                    // The value stays here: it picks the branch and is shown to the user only.
                    let chosen = if ok {
                        c.read.value(&data)
                    } else {
                        Err(message)
                    }
                    .and_then(|got| c.holds(&got).map(|yes| (got, yes)));
                    match chosen {
                        Ok((got, yes)) => {
                            self.say(
                                Who::Note,
                                format!(
                                    "{} is {got}: {}",
                                    c.read.describe(),
                                    if yes { "yes" } else { "no" }
                                ),
                            );
                            let branch = if yes { c.then } else { c.otherwise };
                            for item in branch.into_iter().rev() {
                                self.queue.push_front(item);
                            }
                            self.next();
                        }
                        Err(why) => {
                            self.queue.clear();
                            self.say(Who::Error, format!("the plan stopped: {why}"));
                        }
                    }
                    return;
                }
                // The plan's next item goes out now the engine is free.
                if !matches!(kind, Some(Kind::Context(_)) | None) {
                    self.next();
                }
                if let Some(Kind::Context(which)) = kind {
                    let data = if ok { data } else { Value::Null };
                    match which {
                        Ctx::Directory => self.directory = data,
                        Ctx::Schema => self.schema = data,
                        Ctx::Tags => self.tags = data,
                        Ctx::History => self.rows = data,
                    }
                    return;
                }
                self.modal = None;
                if let Some((_, outcome @ None)) = &mut self.last_card {
                    *outcome = Some(if ok {
                        message.clone()
                    } else {
                        format!("{message} ({code})")
                    });
                }
                if !ok {
                    // The engine refused the model's read: its SQL didn't run (a name the
                    // schema doesn't have, a syntax error, an aggregate over a LIMIT) or the
                    // request didn't parse (a field the intent doesn't take). Its turn comes
                    // out of the history, so the next answer doesn't copy it, and the model
                    // gets one retry with the engine's error, which names only the model's
                    // own SQL or fields, never a row.
                    let attempt = match &kind {
                        Some(Kind::Sql(Some((question, sql))))
                            if code == "refused" && message.contains("query refused") =>
                        {
                            Some((question.clone(), format!("Your SQL `{sql}`")))
                        }
                        Some(Kind::Log | Kind::Status | Kind::Activity)
                            if code == "bad_request" =>
                        {
                            (self.last_read.take())
                                .map(|(q, out)| (q, format!("Your request {out}")))
                        }
                        _ => None,
                    };
                    if let Some((question, what)) = attempt {
                        let n = self.history.len();
                        if n >= 2 && self.history[n - 1]["role"] == "assistant" {
                            self.history.truncate(n - 2);
                        }
                        if !self.sql_retried && self.groq.is_some() {
                            self.sql_retried = true;
                            let why = message.split(" in SELECT").next().unwrap_or(&message);
                            self.say(
                                Who::Note,
                                format!(
                                    "the engine refused the model's answer ({why}); asking it again"
                                ),
                            );
                            self.ask_model(&llm::retry_prompt(&question, &what, why));
                            return;
                        }
                    }
                    let text = if message.is_empty() {
                        code
                    } else {
                        format!("{message} ({code})")
                    };
                    self.say(Who::Error, text);
                    if let Some(txs) = data.get("txs") {
                        self.say(Who::Wallet, show_txs(txs));
                    }
                    if data.get("steps").is_some() {
                        self.say(Who::Wallet, show_steps(&data["steps"]));
                    }
                    // Kept attached for a retry.
                    self.files_sent = false;
                    if matches!(kind, Some(Kind::Submit)) {
                        self.hello();
                    }
                    return;
                }
                if let (Some(Kind::Sql(Some((question, sql)))), Some(groq)) = (&kind, &self.groq) {
                    let messages = llm::answer_messages(question, sql, &in_eth(&data));
                    let (groq, tx) = (groq.clone(), self.tx.clone());
                    self.thinking = true;
                    std::thread::spawn(move || {
                        let answer = groq.chat(&messages, false).map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Ev::Answer(answer));
                    });
                }
                if matches!(kind, Some(Kind::Submit)) && std::mem::take(&mut self.files_sent) {
                    self.files.clear();
                    self.say(Who::Note, "the attached files were stored with the payment");
                }
                let text = match kind {
                    Some(Kind::Sql(_)) => show_rows(&data),
                    Some(Kind::Caps) => show_caps(&data),
                    Some(Kind::Directory) => show_directory(&data),
                    Some(Kind::Log) => show_log(&data),
                    Some(Kind::Tx) => show_tx(&data),
                    Some(Kind::Tags) => show_tags(&data),
                    Some(Kind::Mandates) => show_mandates(&data),
                    Some(Kind::Responses) => show_responses(&data),
                    Some(Kind::Status) => show_status(&data),
                    Some(Kind::Activity) => show_activity(&data),
                    Some(Kind::Json) => serde_json::to_string_pretty(&data).unwrap_or(message),
                    Some(Kind::Submit) if data.get("txs").is_some() => show_txs(&data["txs"]),
                    Some(Kind::Submit) if data.get("steps").is_some() => show_steps(&data["steps"]),
                    _ => message,
                };
                self.say(Who::Wallet, text);
                if matches!(kind, Some(Kind::Admin | Kind::Submit)) {
                    self.hello();
                }
            }
        }
    }

    fn modal_key(&mut self, k: KeyEvent) {
        let Some(m) = self.modal.as_mut() else { return };
        if let Prompt::Approve { card, .. } = &m.prompt
            && tag_key(m.sel, &mut m.tag_input, &mut m.edits, card, k.code)
        {
            if let (KeyCode::Up | KeyCode::Down, n, None) =
                (k.code, card.payments.len(), &m.tag_input)
            {
                m.sel = match k.code {
                    KeyCode::Up => m.sel.saturating_sub(1),
                    _ => (m.sel + 1).min(n.saturating_sub(1)),
                };
            }
            return;
        }
        let answer = match (&m.prompt, k.code) {
            (Prompt::Confirm { .. }, KeyCode::Char('y' | 'Y')) => Some(Answer::Yes),
            (Prompt::Confirm { .. }, KeyCode::Char('n' | 'N')) => Some(Answer::No),
            (Prompt::Confirm { .. }, _) => None,
            (Prompt::Stuck { .. }, KeyCode::Char(c)) => match c {
                'w' => Some("wait"),
                's' => Some("speed_up"),
                'c' => Some("cancel"),
                'x' => Some("stop"),
                _ => None,
            }
            .map(|choice| Answer::Choice {
                choice: choice.into(),
            }),
            (Prompt::Stuck { .. }, KeyCode::Esc) => Some(Answer::Cancel),
            (Prompt::Stuck { .. }, _) => None,
            (_, KeyCode::Esc) => Some(Answer::Cancel),
            (_, KeyCode::Backspace) => {
                m.input.pop();
                None
            }
            (_, KeyCode::Char(c)) => {
                m.input.push(c);
                None
            }
            (Prompt::KeystoreFile { .. }, KeyCode::Enter) => {
                let typed = m.input.trim().to_string();
                let path = match typed.parse::<usize>() {
                    Ok(n) if (1..=m.files.len()).contains(&n) => {
                        Some(m.files[n - 1].display().to_string())
                    }
                    _ if typed.is_empty() => None,
                    _ => Some(typed),
                };
                match path.map(|p| read_keystore(&p)) {
                    Some(Ok(keystore)) => Some(Answer::Keystore { keystore }),
                    Some(Err(e)) => {
                        m.note = Some(format!("{e:#}"));
                        None
                    }
                    None => {
                        m.note = Some("Type a number from the list or a file's path.".into());
                        None
                    }
                }
            }
            (Prompt::NewPassword, KeyCode::Enter) => match m.first.take() {
                None if m.input.chars().count() < engine_proto::MIN_POLICY_PASSWORD => {
                    m.note = Some(format!(
                        "Use at least {} characters.",
                        engine_proto::MIN_POLICY_PASSWORD
                    ));
                    m.input.zeroize();
                    None
                }
                None => {
                    m.first = Some(std::mem::replace(
                        &mut m.input,
                        Zeroizing::new(String::new()),
                    ));
                    m.note = None;
                    None
                }
                Some(first) if *first == *m.input => Some(Answer::Secret {
                    secret: first.to_string(),
                }),
                Some(_) => {
                    m.note = Some("They didn't match; start again.".into());
                    m.input.zeroize();
                    None
                }
            },
            (Prompt::Approve { .. }, KeyCode::Enter) if !m.edits.is_empty() => {
                Some(Answer::Approve {
                    secret: m.input.to_string(),
                    tags: m.edits.clone(),
                })
            }
            (_, KeyCode::Enter) => Some(Answer::Secret {
                secret: m.input.to_string(),
            }),
            _ => None,
        };
        if let Some(answer) = answer {
            let re = m.id.clone();
            self.modal = None;
            let mut line = engine_proto::line(&ToEngine::Answer {
                id: format!("a{re}"),
                re,
                answer,
            });
            if let Err(e) = self.w.write_all(&line) {
                self.say(Who::Error, format!("Could not reach the engine: {e}"));
            }
            line.zeroize();
        }
    }

    fn draw(&self, f: &mut Frame) {
        let [head, body, input] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(3),
        ])
        .areas(f.area());
        let status = match &self.ready {
            Some(r) => format!(
                " wallet · {} ({}) via {} · paying from {} · pipeline reads {} · {}{}",
                r.network,
                r.chain_id,
                r.rpc,
                self.payer.as_deref().unwrap_or("(no wallet)"),
                if r.pipeline_reads { "on" } else { "off" },
                self.groq
                    .as_ref()
                    .map_or("mock pipeline".into(), |g| format!(
                        "{} {}",
                        g.provider, g.model
                    )),
                if self.thinking { " · thinking…" } else { "" }
            ),
            None => " wallet · connecting…".into(),
        };
        f.render_widget(
            Paragraph::new(status).style(Style::new().fg(Color::Black).bg(Color::Cyan)),
            head,
        );

        let body = if self.panel && f.area().width >= panel::MIN_WIDTH {
            let side = (body.width * 2 / 5).max(panel::MIN_PANEL);
            let [chat, side] =
                Layout::horizontal([Constraint::Fill(1), Constraint::Length(side)]).areas(body);
            let card = match &self.modal {
                Some(Modal {
                    prompt: Prompt::Approve { card, .. },
                    ..
                }) => Some(panel::Shown {
                    card,
                    waiting: true,
                    outcome: None,
                }),
                _ => self.last_card.as_ref().map(|(card, outcome)| panel::Shown {
                    card,
                    waiting: false,
                    outcome: outcome.as_deref(),
                }),
            };
            panel::draw(f, side, self.view, card, &self.rows, self.scroll);
            chat
        } else {
            body
        };
        let width = body.width.saturating_sub(2).max(10) as usize;
        let mut lines: Vec<Line> = Vec::new();
        for (who, text) in &self.log {
            let (prefix, style) = match who {
                Who::You => (
                    "you  ",
                    Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                ),
                Who::Wallet => ("     ", Style::new()),
                Who::Error => ("  !  ", Style::new().fg(Color::Red)),
                Who::Note => ("  ·  ", Style::new().fg(Color::DarkGray)),
            };
            for (i, chunk) in wrap(text, width.saturating_sub(5)).into_iter().enumerate() {
                let p = if i == 0 { prefix } else { "     " };
                lines.push(Line::from(vec![
                    Span::styled(p, style),
                    Span::styled(chunk, style),
                ]));
            }
        }
        let height = body.height.saturating_sub(2) as usize;
        let scroll = lines.len().saturating_sub(height) as u16;
        f.render_widget(
            Paragraph::new(lines)
                .block(Block::default().borders(Borders::ALL))
                .scroll((scroll, 0)),
            body,
        );
        f.render_widget(
            Paragraph::new(format!("> {}", self.input)).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(if self.files.is_empty() {
                        " Ask (Esc quits · F2 panel · F3 card/history) ".to_string()
                    } else {
                        let names: Vec<String> = self.files.iter().map(file_label).collect();
                        format!(" Ask (Esc quits) · 📎 {} ", names.join(", "))
                    }),
            ),
            input,
        );
        if self.modal.is_none() {
            f.set_cursor_position((input.x + 3 + self.input.chars().count() as u16, input.y + 1));
        }
        if let Some(m) = &self.modal {
            self.draw_modal(f, m);
        }
    }

    fn draw_modal(&self, f: &mut Frame, m: &Modal) {
        let (title, mut lines, ask, keys) = match &m.prompt {
            Prompt::Approve { card, .. } => {
                let mut l = card_lines(card, &m.edits, Some(m.sel));
                if let Some(t) = &m.tag_input {
                    l.push(Line::from(vec![
                        Span::styled(
                            "New tag  ",
                            Style::new().add_modifier(Modifier::BOLD).fg(Color::Yellow),
                        ),
                        Span::raw(format!("{t}_")),
                    ]));
                }
                (
                    " Approve payment ",
                    l,
                    format!("Keystore password for {}: ", card.payer_name),
                    if m.tag_input.is_some() {
                        "Enter keep this tag · Esc leave it as it was"
                    } else if card.payments.is_empty() {
                        "Enter approve and sign · Esc decline"
                    } else {
                        "Enter approve and sign · Esc decline · ↑/↓ payment · F4 change tag · F5 link payee to its tag"
                    },
                )
            }
            Prompt::Password {
                reason, details, ..
            } => {
                let mut l = vec![Line::raw(format!(
                    "The policy password is needed: {reason}."
                ))];
                l.extend(details.iter().map(|d| Line::raw(format!("  {d}"))));
                (
                    " Password ",
                    l,
                    "Password: ".into(),
                    "Enter send · Esc cancel",
                )
            }
            Prompt::KeystorePassword { wallet, .. } => (
                " Add wallet ",
                vec![Line::raw(format!(
                    "Type the keystore password of \"{wallet}\" to show which address it holds."
                ))],
                "Keystore password: ".into(),
                "Enter send · Esc cancel",
            ),
            Prompt::KeystoreFile { wallet } => {
                let mut l = vec![Line::raw(format!(
                    "Pick the Foundry keystore file for \"{wallet}\": type its number, or a path."
                ))];
                if m.files.is_empty() {
                    l.push(Line::raw("  (no keystores in ~/.foundry/keystores)"));
                }
                for (i, p) in m.files.iter().enumerate() {
                    l.push(Line::raw(format!("  {}. {}", i + 1, p.display())));
                }
                (
                    " Add wallet ",
                    l,
                    "File: ".into(),
                    "Enter send · Esc cancel",
                )
            }
            Prompt::NewPassword => (
                " Choose the policy password ",
                vec![
                    Line::raw("It guards going over a cap and loosening policy."),
                    Line::raw(format!(
                        "At least {} characters. Nobody can recover it for you.",
                        engine_proto::MIN_POLICY_PASSWORD
                    )),
                ],
                if m.first.is_some() {
                    "Repeat it: "
                } else {
                    "New password: "
                }
                .into(),
                "Enter next · Esc cancel",
            ),
            Prompt::Confirm { lines } => (
                " Confirm ",
                lines
                    .iter()
                    .map(|l| {
                        let mark = if l.needs_password {
                            "  [needs policy password]"
                        } else {
                            ""
                        };
                        Line::raw(format!("• {}{mark}", l.text))
                    })
                    .collect(),
                String::new(),
                "y yes · n no · Esc stop",
            ),
            Prompt::Stuck { lines, .. } => (
                " Payment stuck ",
                lines.iter().map(|l| Line::raw(format!("• {l}"))).collect(),
                String::new(),
                "w wait 3 more blocks · s speed up · c cancel · x stop watching",
            ),
        };
        lines.push(Line::raw(""));
        if !ask.is_empty() {
            // A file path is not a secret: show it as typed.
            let typed = match m.prompt {
                Prompt::KeystoreFile { .. } => m.input.to_string(),
                _ => "•".repeat(m.input.chars().count()),
            };
            lines.push(Line::from(vec![
                Span::styled(ask, Style::new().add_modifier(Modifier::BOLD)),
                Span::raw(typed),
            ]));
        }
        if let Some(note) = &m.note {
            lines.push(Line::styled(note.clone(), Style::new().fg(Color::Red)));
        }
        lines.push(Line::styled(keys, Style::new().fg(Color::DarkGray)));
        // Rows after wrapping, so the key hint at the bottom is never cut off.
        let inner = (f.area().width.saturating_sub(4).min(100).saturating_sub(2) as usize).max(1);
        let rows: usize = lines.iter().map(|l| l.width().max(1).div_ceil(inner)).sum();
        let area = centered(f.area(), rows as u16 + 2);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(title)
                    .border_style(Style::new().fg(Color::Yellow)),
            ),
            area,
        );
    }
}

/// Unix seconds now.
/// The requests a plan holds, in every branch.
fn count(items: &[Item]) -> usize {
    items
        .iter()
        .map(|i| match i {
            Item::Request(_) => 1,
            Item::If(c) => count(&c.then) + count(&c.otherwise),
        })
        .sum()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A request for the chat log: the JSON without its meta (the prompt is already there).
fn shown(request: &Value) -> String {
    let mut r = request.clone();
    if let Some(o) = r.as_object_mut() {
        o.remove("meta");
        o.remove("requested_at");
    }
    r.to_string()
}

/// The tag keys on an approval card; true when the key was one of them. F4 types a new tag
/// for the selected payment (Enter keeps it, Esc drops it); F5 links the payee to its tag.
fn tag_key(
    sel: usize,
    input: &mut Option<String>,
    edits: &mut Vec<TagEdit>,
    card: &Card,
    key: KeyCode,
) -> bool {
    let Some(p) = card.payments.get(sel) else {
        return false;
    };
    let current = |edits: &[TagEdit]| {
        (edits.iter().find(|e| e.payment == sel)).map_or(p.tag.clone(), |e| e.tag.clone())
    };
    let set = |edits: &mut Vec<TagEdit>, tag: String, link: bool| {
        edits.retain(|e| e.payment != sel);
        edits.push(TagEdit {
            payment: sel,
            tag,
            link,
        });
    };
    let linked = |edits: &[TagEdit]| edits.iter().any(|e| e.payment == sel && e.link);
    match (input.as_mut(), key) {
        (Some(t), KeyCode::Char(c)) => t.push(c.to_ascii_lowercase()),
        (Some(t), KeyCode::Backspace) => {
            t.pop();
        }
        (Some(_), KeyCode::Esc) => *input = None,
        (Some(t), KeyCode::Enter) => {
            let tag = t.trim().to_string();
            if !tag.is_empty() {
                let link = linked(edits);
                set(edits, tag, link);
            }
            *input = None;
        }
        (Some(_), _) => {}
        (None, KeyCode::F(4)) => *input = Some(String::new()),
        (None, KeyCode::F(5)) => {
            let (tag, link) = (current(edits), !linked(edits));
            set(edits, tag, link);
        }
        (None, KeyCode::Up | KeyCode::Down) => {}
        _ => return false,
    }
    true
}

/// The approval card. Every value comes from the engine's resolved data, except the tag
/// changes the user is making (`edits`); `sel` marks the payment those keys act on.
fn card_lines(c: &Card, edits: &[TagEdit], sel: Option<usize>) -> Vec<Line<'static>> {
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let row =
        |k: &str, v: String| Line::from(vec![Span::styled(format!("{k:<9}"), bold), Span::raw(v)]);
    let mut l = vec![
        row("Network", format!("{} (chain {})", c.network, c.chain_id)),
        row("From", format!("{}  {}", c.payer_name, c.payer_address)),
        row("Balance", format!("{} ETH", c.balance_eth)),
    ];
    for (i, p) in c.payments.iter().enumerate() {
        let who = match (&p.payee_name, p.saved) {
            (Some(n), true) => format!("{n} (saved)"),
            (Some(n), false) => format!("{n} (NOT SAVED)"),
            (None, _) => "a new address (NOT SAVED)".into(),
        };
        l.push(Line::raw(""));
        l.push(row("To", who));
        l.push(row("", p.payee_address.clone()));
        l.push(row("Amount", format!("{} ETH", p.amount_eth)));
        let cap = |c: &Option<String>| c.as_ref().map_or("none".into(), |c| format!("{c} ETH"));
        l.push(row(
            "Caps",
            format!(
                "per payment {} · weekly {} · this week {} ETH",
                cap(&p.tx_cap_eth),
                cap(&p.weekly_cap_eth),
                p.week_total_eth
            ),
        ));
        if p.over_cap {
            l.push(Line::styled(
                "         OVER CAP: allowed with the policy password",
                Style::new().fg(Color::Red),
            ));
        }
        let mut tag = match edits.iter().find(|e| e.payment == i) {
            Some(e) if e.tag != p.tag => format!(
                "{}{} (your change)",
                e.tag,
                if c.tags.contains(&e.tag) { "" } else { ", new" }
            ),
            _ => format!(
                "{}{} ({})",
                p.tag,
                if p.tag_is_new { ", new" } else { "" },
                p.tag_source
            ),
        };
        if let Some(s) = &p.suggested_tag {
            tag += &format!(" · suggested: {s}");
        }
        if edits.iter().any(|e| e.payment == i && e.link) {
            tag += " · link payee";
        }
        let mark = if sel == Some(i) && c.payments.len() > 1 {
            "Tag ▸"
        } else {
            "Tag"
        };
        l.push(row(mark, tag));
    }
    l.push(Line::raw(""));
    for n in &c.notes {
        l.push(row("How", n.clone()));
    }
    if !c.payments.is_empty() && sel.is_some() {
        l.push(row("Tags", c.tags.join(", ")));
    }
    for f in &c.files {
        l.push(row("File", f.clone()));
    }
    l.push(row(
        "Total",
        format!("{} ETH + gas up to {} ETH", c.total_eth, c.max_fee_eth),
    ));
    l
}

fn centered(r: Rect, height: u16) -> Rect {
    let w = r.width.saturating_sub(4).min(100);
    let h = height.min(r.height);
    Rect::new(r.x + (r.width - w) / 2, r.y + (r.height - h) / 2, w, h)
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let chars: Vec<char> = line.chars().collect();
        if chars.is_empty() {
            out.push(String::new());
        }
        for chunk in chars.chunks(width.max(1)) {
            out.push(chunk.iter().collect());
        }
    }
    out
}

/// Everything attached at once: under the socket's 1 MiB line once base64-encoded.
// ponytail: one-line transfer; a chunked upload if bigger files are ever needed.
const MAX_ATTACH: usize = 512 * 1024;
/// Text files up to this size go to the model with the request.
const MAX_MODEL_TEXT: usize = 64 * 1024;

fn total(files: &[Attachment]) -> usize {
    files.iter().map(|f| f.content.len()).sum()
}

fn too_big() -> String {
    format!("attachments are limited to {} KB in all", MAX_ATTACH / 1024)
}

fn file_label(a: &Attachment) -> String {
    format!("{} {} KB", a.filename, a.content.len().div_ceil(1024))
}

/// The text the model may read: .txt, .csv, .md and .json files that are UTF-8 and small.
fn readable(a: &Attachment) -> Option<&str> {
    let ext = a.filename.rsplit_once('.')?.1.to_ascii_lowercase();
    if !matches!(ext.as_str(), "txt" | "csv" | "md" | "json") || a.content.len() > MAX_MODEL_TEXT {
        return None;
    }
    std::str::from_utf8(&a.content).ok()
}

/// `attach <path>`: a typed, pasted or dragged path (quotes and `~/` are fine).
fn read_attachment(path: &str) -> Result<Attachment> {
    let path = expand(path.trim().trim_matches(|c| c == '\'' || c == '"'))?;
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("not a file name")?
        .to_string();
    let len = std::fs::metadata(&path)
        .with_context(|| format!("reading {}", path.display()))?
        .len();
    if len as usize > MAX_ATTACH {
        bail!("{} is {} KB; {}", filename, len / 1024, too_big());
    }
    let content = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    Ok(Attachment { filename, content })
}

fn expand(path: &str) -> Result<PathBuf> {
    Ok(match path.strip_prefix("~/") {
        Some(rest) => {
            PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(rest)
        }
        None => PathBuf::from(path),
    })
}

/// The files in `~/.foundry/keystores`, sorted, for the `KeystoreFile` picker.
fn local_keystores() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let dir = PathBuf::from(home).join(".foundry/keystores");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    files.truncate(32);
    files
}

fn read_keystore(path: &str) -> Result<Value> {
    let path = expand(path)?;
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes)
        .with_context(|| format!("{} is not a keystore file", path.display()))
}

/// Exact: whole gwei to ETH with up to 9 decimals.
fn gwei_to_eth(g: i64) -> String {
    let (sign, g) = if g < 0 {
        ("-", g.unsigned_abs())
    } else {
        ("", g as u64)
    };
    let frac = format!("{:09}", g % 1_000_000_000);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        format!("{sign}{}", g / 1_000_000_000)
    } else {
        format!("{sign}{}.{frac}", g / 1_000_000_000)
    }
}

fn cell(v: &Value, gwei: bool) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) if gwei => n.as_i64().map_or(n.to_string(), gwei_to_eth),
        other => other.to_string(),
    }
}

/// Exact: whole wei (an integer, or its decimal text) to ETH with up to 18 decimals. A sum
/// SQLite did in floating point is rounded to 18 decimals.
fn wei_to_eth(v: &Value) -> Option<String> {
    let text = match v {
        Value::Number(n) if n.is_f64() => {
            return n.as_f64().map(|f| {
                let s = format!("{:.18}", f / 1e18);
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            });
        }
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_string(),
        _ => return None,
    };
    let (neg, digits) = match text.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, text.as_str()),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let padded = format!("{digits:0>19}");
    let (whole, frac) = padded.split_at(padded.len() - 18);
    let whole = whole.trim_start_matches('0');
    let frac = frac.trim_end_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let sign = if neg { "-" } else { "" };
    Some(if frac.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{frac}")
    })
}

/// The rows with every `*_gwei` and `*_wei` column turned into exact ETH strings (`*_eth`),
/// the way the table shows them, so the model never does the division itself (it got 2 ETH
/// as 0.002, and read a gas total in wei out as wei).
fn in_eth(data: &Value) -> Value {
    let mut out = data.clone();
    // 1 for gwei, 2 for wei, 0 for neither.
    let unit: Vec<u8> = data["columns"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| match c.as_str() {
            Some(c) if c.ends_with("_gwei") => 1,
            Some(c) if c.ends_with("_wei") => 2,
            _ => 0,
        })
        .collect();
    if let Some(cols) = out["columns"].as_array_mut() {
        for c in cols.iter_mut() {
            let s = c.as_str().unwrap_or_default();
            if let Some(base) = s.strip_suffix("_gwei").or_else(|| s.strip_suffix("_wei")) {
                *c = json!(format!("{base}_eth"));
            }
        }
    }
    for row in out["rows"].as_array_mut().into_iter().flatten() {
        for (i, v) in row.as_array_mut().into_iter().flatten().enumerate() {
            match unit.get(i) {
                Some(1) => *v = json!(cell(v, true)),
                Some(2) => {
                    if let Some(e) = wei_to_eth(v) {
                        *v = json!(e);
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Query rows as a table. `*_gwei` columns are shown in ETH.
fn show_rows(data: &Value) -> String {
    let data = &in_eth(data);
    let cols: Vec<&str> = data["columns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut table: Vec<Vec<String>> = vec![cols.iter().map(|c| c.to_string()).collect()];
    for r in data["rows"].as_array().into_iter().flatten() {
        let r = r.as_array().cloned().unwrap_or_default();
        table.push(r.iter().map(|v| cell(v, false)).collect());
    }
    if table.len() == 1 {
        return "No rows.".into();
    }
    let widths: Vec<usize> = (0..cols.len())
        .map(|i| {
            table
                .iter()
                .map(|r| r.get(i).map_or(0, |c| c.chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out: Vec<String> = table
        .iter()
        .map(|r| {
            r.iter()
                .enumerate()
                .map(|(i, c)| format!("{c:<w$}", w = widths[i]))
                .collect::<Vec<_>>()
                .join("  ")
        })
        .collect();
    if data["truncated"] == Value::Bool(true) {
        out.push("(only the first rows)".into());
    }
    out.join("\n")
}

fn show_caps(data: &Value) -> String {
    let rows: Vec<String> = data["payees"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let s = |k: &str| p[k].as_str().map_or("none".into(), |v| format!("{v} ETH"));
            format!(
                "{}: per payment {}, weekly {}, paid this week {}, left {}",
                p["name"].as_str().unwrap_or("?"),
                s("tx_cap_eth"),
                s("weekly_cap_eth"),
                s("week_total_eth"),
                s("weekly_left_eth")
            )
        })
        .collect();
    if rows.is_empty() {
        "No saved payees.".into()
    } else {
        rows.join("\n")
    }
}

fn show_directory(data: &Value) -> String {
    let list = |k: &str| -> Vec<String> {
        data[k]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                format!(
                    "  {}  {}",
                    p["name"].as_str().unwrap_or("?"),
                    p["address"].as_str().unwrap_or("?")
                )
            })
            .collect()
    };
    let mut out = vec!["Wallets:".to_string()];
    out.extend(list("payers"));
    out.push("Payees:".into());
    out.extend(list("payees"));
    out.join("\n")
}

/// History rows from `log` / `pending`, newest first.
fn show_log(rows: &Value) -> String {
    let lines: Vec<String> = (rows.as_array().into_iter().flatten())
        .map(|r| {
            // Gas in ETH: wei / 1e9 is whole gwei, which reads exactly.
            let gas = (r["gasCostWei"].as_str())
                .and_then(|w| w.parse::<u128>().ok())
                .and_then(|w| i64::try_from(w / 1_000_000_000).ok())
                .map_or(String::new(), |g| format!("  gas {} ETH", gwei_to_eth(g)));
            format!(
                "{}  {}{}{gas}{}",
                r["occurredUtc"].as_str().unwrap_or("-"),
                if r["source"] == "chain" {
                    "[chain] "
                } else {
                    ""
                },
                r["summary"].as_str().unwrap_or("-"),
                r["txHash"]
                    .as_str()
                    .map_or(String::new(), |h| format!("  tx {h}"))
            )
        })
        .collect();
    if lines.is_empty() {
        "No payments match.".into()
    } else {
        lines.join("\n")
    }
}

/// One payment, its attachments' names, and what the chain answered: the receipt and any
/// node errors, in the engine's own words (D103).
fn show_tx(data: &Value) -> String {
    let mut out = show_log(&json!([data["transaction"]]));
    for a in data["attachments"].as_array().into_iter().flatten() {
        out += &format!(
            "\n  file {} ({}, {} bytes)",
            a["filename"].as_str().unwrap_or("?"),
            a["filetype"].as_str().unwrap_or("?"),
            a["size"]
        );
    }
    let receipt: Vec<&str> = (data["receipt"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    if !receipt.is_empty() {
        out += "\n  Receipt:";
        for l in receipt {
            out += &format!("\n    {l}");
        }
    }
    let errors: Vec<&str> = (data["node_errors"].as_array().into_iter().flatten())
        .filter_map(|e| e["line"].as_str())
        .collect();
    if !errors.is_empty() {
        out += "\n  The node said:";
        for l in errors {
            out += &format!("\n    {l}");
        }
    }
    out
}

/// The engine's latest answers, newest first: when, what kind of request, and its outcome.
fn show_responses(data: &Value) -> String {
    let rows = data.as_array().map(Vec::as_slice).unwrap_or_default();
    if rows.is_empty() {
        return "No responses recorded yet.".into();
    }
    let mut out = String::from("The engine's latest answers, newest first:");
    for r in rows {
        let outcome = match r["ok"].as_bool() {
            Some(true) => "ok",
            _ => r["code"].as_str().unwrap_or("?"),
        };
        out += &format!(
            "\n  {} UTC  {:<8} {:<14} {}{}",
            r["at_utc"].as_str().unwrap_or("?"),
            r["kind"].as_str().unwrap_or("?"),
            outcome,
            r["message"].as_str().unwrap_or_default(),
            if r["truncated"].as_bool() == Some(true) {
                " (its data was too large to keep)"
            } else {
                ""
            }
        );
    }
    out
}

/// Recurring payments: what each pays, how far along it is, and what its payee can take now.
/// Each pinned network with its providers, the active one and each one's pick marked.
fn show_networks(active: &str, networks: &[engine_proto::NetworkRpcs]) -> String {
    let mut out = String::from("Networks (* active) and their RPC providers (* in use):");
    for n in networks {
        let rpcs: Vec<String> = n
            .rpcs
            .iter()
            .map(|r| {
                if *r == n.rpc {
                    format!("*{r}")
                } else {
                    r.clone()
                }
            })
            .collect();
        let mark = if n.name == active { "*" } else { " " };
        out += &format!("\n {mark}{:<9} {}", n.name, rpcs.join(", "));
    }
    out
}

/// What the user typed, with every URL cut to `scheme://host` before it is shown: an RPC
/// URL may hold an API key.
fn hide_urls(text: &str) -> String {
    text.split(' ')
        .map(|w| match w.split_once("://") {
            Some((scheme, rest)) => {
                let host = rest.split(['/', '?', '#']).next().unwrap_or("");
                format!("{scheme}://{}", host.rsplit('@').next().unwrap_or(host))
            }
            None => w.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn show_mandates(data: &Value) -> String {
    let lines: Vec<String> = data["mandates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let s = |k: &str| m[k].as_str().unwrap_or("-").to_string();
            let paid = m["paid"].as_u64().map_or("?".into(), |p| p.to_string());
            let due = if m["method"] == "batch_payer" {
                "due now (paid from the deposit)"
            } else {
                "collectable now"
            };
            format!(
                "#{} {} -> {}  {} ETH {}  paid {paid}/{}  {}  next {}  {due} {} ETH",
                m["id"],
                s("payer"),
                m["payee"]
                    .as_str()
                    .map_or(s("payee_address"), str::to_string),
                s("amount_eth"),
                s("every"),
                m["count"],
                s("status"),
                s("next_due"),
                s("collectable_eth"),
            )
        })
        .collect();
    let mut lines = lines;
    for d in data["deposits"].as_array().into_iter().flatten() {
        let s = |k: &str| d[k].as_str().unwrap_or("-").to_string();
        lines.push(format!(
            "deposit {} ETH in {} (still to pay {} ETH); executor {} has {} ETH for gas",
            s("deposit_eth"),
            s("contract"),
            s("owed_eth"),
            s("executor"),
            s("executor_gas_eth")
        ));
        for w in d["warnings"].as_array().into_iter().flatten() {
            lines.push(format!("  warning: {}", w.as_str().unwrap_or_default()));
        }
    }
    if lines.is_empty() {
        "No recurring payments.".into()
    } else {
        lines.join("\n")
    }
}

/// A `status` answer, section by section, reusing the other reads' layouts.
fn show_status(data: &Value) -> String {
    let Some(sections) = data.as_object() else {
        return data.to_string();
    };
    sections
        .iter()
        .map(|(k, v)| {
            let body = match k.as_str() {
                "caps" => show_caps(v),
                "tags" => show_tags(v),
                "pending" => show_log(v),
                "mandates" => show_mandates(&json!({"mandates": v, "deposits": []})),
                "requests" => show_requests(v),
                "wallets" => (v.as_array().into_iter().flatten())
                    .map(|w| {
                        format!(
                            "{}  {}  {} ETH",
                            w["name"].as_str().unwrap_or("?"),
                            w["address"].as_str().unwrap_or("?"),
                            w["balance_eth"].as_str().unwrap_or("?")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => v.to_string(),
            };
            format!("{k}:\n{body}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The `requests` section: one line per payment request, its link while it is open.
/// `activity` rows: the engine's fixed-template summary, when, and the hash. The rows come
/// from the chain indexer; the summary says which ones the engine's history lacks.
fn show_activity(data: &Value) -> String {
    let mut out: Vec<String> = Vec::new();
    if let Some(w) = data["warning"].as_str() {
        out.push(format!("Note: {w}"));
    }
    for r in data["rows"].as_array().into_iter().flatten() {
        let mark = match r["direction"].as_str() {
            Some("in") => "<-",
            Some("out") => "->",
            _ => "<>",
        };
        let block = r["block"]
            .as_u64()
            .map_or(String::new(), |b| format!("  block {b}"));
        out.push(format!(
            "{mark} {}{block}  tx {}",
            r["summary"].as_str().unwrap_or("-"),
            r["tx_hash"].as_str().unwrap_or("-")
        ));
    }
    if out.iter().all(|l| l.starts_with("Note:")) {
        out.push("No transfers match.".into());
    }
    let rows = data["rows"].as_array().map_or(0, Vec::len);
    let mut tail = format!(
        "{rows} shown from the Ephemery indexer (block {}); {} not in the engine's history",
        data["indexer"]["indexed_block"], data["unsynced"]
    );
    if data["truncated"] == true {
        tail.push_str("; more with `last <n>`");
    }
    out.push(tail);
    for m in data["requests_matched"].as_array().into_iter().flatten() {
        out.push(format!(
            "Payment request #{} looks paid by tx {}; if so: mark request {} paid",
            m["id"],
            m["tx_hash"].as_str().unwrap_or("?"),
            m["id"]
        ));
    }
    out.join("\n")
}

fn show_requests(data: &Value) -> String {
    let s = |r: &Value, k: &str| r[k].as_str().unwrap_or("?").to_string();
    let lines: Vec<String> = (data.as_array().into_iter().flatten())
        .map(|r| {
            let who = r["counterparty_name"]
                .as_str()
                .map_or_else(|| s(r, "counterparty_address"), str::to_string);
            let tail = match r["status"].as_str() {
                Some("pending") => format!("waiting  {}", s(r, "uri")),
                other => other.unwrap_or("?").to_string(),
            };
            format!(
                "#{}  {who}  {} ETH into {}  {tail}",
                r["id"],
                s(r, "amount_eth"),
                s(r, "wallet")
            )
        })
        .collect();
    if lines.is_empty() {
        "No payment requests.".into()
    } else {
        lines.join("\n")
    }
}

fn show_tags(data: &Value) -> String {
    let lines: Vec<String> = data
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            format!(
                "{} ({} payments){}",
                t["tagId"].as_str().unwrap_or("?"),
                t["txCount"],
                if t["isActive"] == Value::Bool(false) {
                    ", removed"
                } else {
                    ""
                }
            )
        })
        .collect();
    lines.join("\n")
}

/// What each step of a sequence did.
fn show_steps(steps: &Value) -> String {
    steps
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, s)| {
            let mut line = format!(
                "{}. {} ({})",
                i + 1,
                s["message"].as_str().unwrap_or(""),
                s["code"].as_str().unwrap_or("?")
            );
            if let Some(txs) = s["data"].get("txs") {
                line += &format!("\n{}", show_txs(txs));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn show_txs(txs: &Value) -> String {
    txs.as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            format!(
                "{}{}",
                t["summary"].as_str().map_or_else(
                    || format!(
                        "{} to {}",
                        t["status"].as_str().unwrap_or("?"),
                        t["payee_address"].as_str().unwrap_or("?")
                    ),
                    str::to_string
                ),
                t["tx_hash"]
                    .as_str()
                    .map_or(String::new(), |h| format!("  tx {h}"))
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn attachments_are_read_and_bounded() {
        let dir = std::env::temp_dir().join(format!("wallet-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let small = dir.join("invoice.csv");
        std::fs::write(&small, "payee,amount\nrahul,2\n").unwrap();
        let a = read_attachment(&format!("'{}'", small.display())).unwrap();
        assert_eq!(a.filename, "invoice.csv");
        assert_eq!(readable(&a), Some("payee,amount\nrahul,2\n"));
        let big = dir.join("big.bin");
        std::fs::write(&big, vec![0u8; MAX_ATTACH + 1]).unwrap();
        assert!(read_attachment(big.to_str().unwrap()).is_err());
        assert_eq!(
            readable(
                &read_attachment(small.to_str().unwrap())
                    .map(|mut a| {
                        a.filename = "x.pdf".into();
                        a
                    })
                    .unwrap()
            ),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    /// The panel follows the engine: an approval card shows as waiting, then with its
    /// outcome; the history comes from a quiet `log` query sent once reads are on, and is
    /// not asked for while a request is open (the engine would answer `busy`).
    fn the_panel_follows_the_engine() {
        let (w, engine) = UnixStream::pair().unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(w, tx, None, None);
        let mut sent = BufReader::new(engine);
        let mut next = || {
            let mut line = String::new();
            sent.read_line(&mut line).unwrap();
            serde_json::from_str::<ToEngine>(&line).unwrap()
        };
        let ready = |reads: bool| FromEngine::Ready {
            re: "w0".into(),
            version: engine_proto::VERSION,
            network: "anvil".into(),
            chain_id: 31337,
            payers: vec!["savings".into()],
            password_set: true,
            pipeline_reads: reads,
            watchdog: true,
            rpc: "local".into(),
            networks: Vec::new(),
        };
        app.engine(ready(false));
        assert!(app.pending.is_empty(), "reads off: nothing asked");
        app.engine(ready(true));
        let ToEngine::Query {
            id,
            query: Query::Log { limit, .. },
        } = next()
        else {
            panic!("expected the history query");
        };
        assert_eq!(limit, panel::ROWS);
        let rows = json!([{"status": "sent", "payeeName": "vinay", "amountDisplay": "0.01 ETH",
            "occurredUtc": "2026-11-12T10:00:00Z", "txHash": "0xa"}]);
        app.engine(FromEngine::Done {
            re: id,
            ok: true,
            code: "ok".into(),
            message: String::new(),
            data: rows.clone(),
        });
        assert_eq!(app.rows, rows);
        assert!(app.log.is_empty(), "the panel's query is quiet");

        // A payment: no history query while it is open; its card is kept with the outcome.
        app.act(Reply::Submit(json!({"intent": "pay"})), None);
        let ToEngine::Submit { id, .. } = next() else {
            panic!("expected the submit")
        };
        app.refresh();
        assert_eq!(app.pending.len(), 1, "no query while a request is open");
        let card = Card {
            network: "anvil".into(),
            chain_id: 31337,
            payer_name: "savings".into(),
            payer_address: "0xabc".into(),
            balance_eth: "1".into(),
            payments: Vec::new(),
            total_eth: "0.01".into(),
            max_fee_eth: "0.0001".into(),
            tags: Vec::new(),
            files: Vec::new(),
            notes: Vec::new(),
        };
        app.view = panel::View::History;
        app.engine(FromEngine::Prompt {
            id: "p1".into(),
            re: id.clone(),
            prompt: Prompt::Approve {
                card: card.clone(),
                wrong_tries: 0,
            },
        });
        assert_eq!(app.last_card, Some((card.clone(), None)));
        assert_eq!(
            app.view,
            panel::View::Card,
            "a waiting card brings the card view"
        );
        app.engine(FromEngine::Done {
            re: id,
            ok: false,
            code: "declined".into(),
            message: "the user declined the payment".into(),
            data: Value::Null,
        });
        assert_eq!(
            app.last_card,
            Some((
                card,
                Some("the user declined the payment (declined)".into())
            ))
        );

        // Toggles: typed and keys.
        app.input = "panel history".into();
        app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
        assert_eq!((app.panel, app.view), (true, panel::View::History));
        app.key(KeyEvent::from(KeyCode::F(2))).unwrap();
        assert!(!app.panel);
        app.key(KeyEvent::from(KeyCode::Tab)).unwrap();
        assert_eq!((app.panel, app.view), (true, panel::View::Card));

        // Drawn beside the chat when wide enough, hidden when narrow.
        let screen = |app: &App, w: u16| {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 30)).unwrap();
            t.draw(|f| app.draw(f)).unwrap();
            let b = t.backend().buffer().clone();
            b.content().iter().map(|c| c.symbol()).collect::<String>()
        };
        let wide = screen(&app, 120);
        assert!(
            wide.contains("Last card") && wide.contains("Outcome  the user declined"),
            "{wide}"
        );
        assert!(!screen(&app, 80).contains("Last card"));
        app.view = panel::View::History;
        assert!(screen(&app, 120).contains("vinay 0.01 ETH"));
    }

    #[test]
    fn gwei_is_shown_exactly_in_eth() {
        assert_eq!(gwei_to_eth(10_000_000), "0.01");
        assert_eq!(gwei_to_eth(1_000_000_001), "1.000000001");
        assert_eq!(gwei_to_eth(0), "0");
        assert_eq!(
            wei_to_eth(&json!("84000000000000")).as_deref(),
            Some("0.000084")
        );
        assert_eq!(
            wei_to_eth(&json!(1_500_000_000_000_000_000u64)).as_deref(),
            Some("1.5")
        );
        assert_eq!(
            wei_to_eth(&json!("500000000000000000000")).as_deref(),
            Some("500")
        );
        assert_eq!(
            wei_to_eth(&json!("-7")).as_deref(),
            Some("-0.000000000000000007")
        );
        assert_eq!(wei_to_eth(&json!("abc")), None);
        let shown = in_eth(&json!({"columns": ["gas_wei", "spent_gwei", "n"],
                                    "rows": [["21000000000000", 2_100_000, 3]]}));
        assert_eq!(shown["columns"], json!(["gas_eth", "spent_eth", "n"]));
        assert_eq!(shown["rows"][0], json!(["0.000021", "0.0021", 3]));
        let t = show_rows(
            &json!({"columns": ["total_gwei", "n"], "rows": [[10_000_000, 1]], "truncated": false}),
        );
        assert!(t.starts_with("total_eth") && t.contains("0.01"), "{t}");
        assert_eq!(
            in_eth(&json!({"columns": ["rent_gwei", "n"], "rows": [[2_000_000_000i64, 1]]})),
            json!({"columns": ["rent_eth", "n"], "rows": [["2", 1]]})
        );
    }

    #[test]
    fn typed_urls_are_cut_to_the_host() {
        assert_eq!(
            hide_urls("rpc add sepolia mine https://u:PW@x.example/v3/KEY?k=1"),
            "rpc add sepolia mine https://x.example"
        );
        assert_eq!(hide_urls("pay vinay 0.01"), "pay vinay 0.01");
        let nets = vec![engine_proto::NetworkRpcs {
            name: "anvil".into(),
            rpc: "local".into(),
            rpcs: vec!["local".into(), "mine".into()],
        }];
        assert!(show_networks("anvil", &nets).contains("*anvil     *local, mine"));
    }
}
