//! `wallet`: the terminal front end of the AI-assisted wallet. The user types; the rule-based
//! mock (`pipeline.rs`) or, for what it doesn't understand, the pipeline child (`helper.rs`,
//! docs/PIPELINE-STDIO.md) turns it into a request; the policy engine daemon checks it and
//! asks back through prompts (approval card, passwords), which open here as modals.
//! Approval cards are drawn only from the engine's resolved fields.

mod helper;
mod models;
mod onboard;
mod panel;
mod pipeline;
mod reply;
mod setup;
mod trace;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use engine_proto::{Admin, Answer, Attachment, Card, FromEngine, Prompt, Query, TagEdit, ToEngine};
use ratatui::Frame;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use serde_json::{Value, json};
use zeroize::{Zeroize, Zeroizing};

use helper::{FromPipe, Helper};
use pipeline::{Cond, Item, Reply};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The pipeline child's trampoline (helper.rs): sandbox, then exec the interpreter.
    if args.first().map(String::as_str) == Some("--sandbox-exec") {
        helper::sandbox_exec(&args[1..]);
    }
    let mode = helper::Mode::detect();
    let mut socket = PathBuf::from(engine_proto::DEFAULT_SOCKET);
    let (mut payer, mut repo) = (None, None);
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => socket = args.next().context("--socket needs a path")?.into(),
            "--payer" => payer = Some(args.next().context("--payer needs a wallet name")?),
            "--pipeline" if mode == helper::Mode::Dev => {
                repo = Some(
                    args.next()
                        .context("--pipeline needs the repo's path")?
                        .into(),
                )
            }
            "--pipeline" => bail!("--pipeline is for dev mode; this wallet runs {INSTALL_NOTE}"),
            "-h" | "--help" => {
                println!(
                    "wallet [--socket PATH] [--payer WALLET] [--pipeline REPO]\n\n{}",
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
    let flowtrace = trace::init(mode == helper::Mode::Dev);
    let (tx, rx) = mpsc::channel();
    let reader = stream.try_clone()?;
    let engine_tx = tx.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            trace::engine_in(&line);
            if let Ok(m) = serde_json::from_str::<FromEngine>(&line) {
                let _ = engine_tx.send(Ev::Engine(Box::new(m)));
            }
        }
        let _ = engine_tx.send(Ev::Closed);
    });
    let mut app = App::new(stream, tx, payer);
    app.launch = Some(helper::Launch::new(mode, repo));
    app.models_start(models::path());
    if let Some(p) = &flowtrace {
        app.say(Who::Note, format!("Flowtrace is on: {}", p.display()));
    }
    app.say(
        Who::Note,
        format!(
            "Connected to {}. Type `help` for examples.",
            socket.display()
        ),
    );
    app.hello();
    let mut terminal = ratatui::init();
    let _ = ratatui::crossterm::execute!(std::io::stdout(), EnableBracketedPaste);
    let result = app.run(&mut terminal, &rx);
    let _ = ratatui::crossterm::execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

const INSTALL_NOTE: &str = "only the pipeline installed under /opt/ef-pipeline";

/// Installed setgid `pe-clients` (D93), the wallet needs that group only to open the socket.
/// Dropping it for good right after means files the user names (`attach`, `add wallet`) are
/// read, and the pipeline child runs, with the user's own groups only. A no-op when not
/// setgid. The child's trampoline calls it again (helper.rs).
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

#[derive(Clone, Copy, PartialEq, Debug)]
enum Who {
    You,
    Wallet,
    /// Model text from the pipeline's `chat` reply: labelled, never on a card.
    Model,
    Error,
    Note,
}

/// What a request was, so its result is shown the right way.
enum Kind {
    Hello,
    /// A `hello` whose `ready` lists the networks (`rpcs`).
    Networks,
    Sql,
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
    /// Shown as indented JSON (`context`, `recent`).
    Json,
    Submit,
    Admin,
    /// The side panel's latest payments, fetched quietly.
    History,
    /// The read behind a plan's `if`: its answer picks the branch.
    Cond(Box<Cond>),
    /// A pipeline child's `query` (its generation and id): the `done` goes back to it only.
    Relay(u64, String),
    /// Onboarding's `query context`, for its example prompts.
    Examples,
}

/// What reaches the event loop.
enum Ev {
    Engine(Box<FromEngine>),
    Closed,
    /// A line from the pipeline child of that generation, or why it was refused.
    Pipe(u64, Result<FromPipe, String>),
    /// That child closed its stdout.
    PipeExit(u64),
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

/// A question from the pipeline (`ui` confirm, choose or fallback). Never an engine prompt:
/// it is answered to the pipeline, and drawn apart from the engine's modals.
struct Ask {
    id: String,
    kind: AskKind,
    sel: usize,
}

enum AskKind {
    Confirm {
        question: String,
        lines: Vec<String>,
    },
    Choose {
        question: String,
        options: Vec<String>,
    },
    Fallback {
        role: String,
        failed: String,
        error: String,
        fallback: String,
    },
}

struct Ready {
    network: String,
    chain_id: u64,
    rpc: String,
    pipeline_reads: bool,
}

/// Attached files the pipeline named for a request: `$docN` handle and file.
type Docs = Vec<(String, Attachment)>;

struct App {
    w: UnixStream,
    n: u32,
    log: Vec<(Who, String)>,
    input: String,
    /// Pasted text, one per `PASTE` mark in `input`.
    pastes: Vec<String>,
    modal: Option<Modal>,
    pending: HashMap<String, Kind>,
    payer: Option<String>,
    ready: Option<Ready>,
    tx: mpsc::Sender<Ev>,
    /// Waiting for the pipeline's answer to a `turn` or `attach`.
    thinking: bool,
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
    /// How to start the pipeline child; None (tests): the mock only.
    launch: Option<helper::Launch>,
    /// The running child, dropped (stdin closed, then killed) before the session dir goes.
    pipe: Option<Helper>,
    epoch: u64,
    /// The user's model settings (`models.json`) and the wallet's questions about them.
    models: setup::ModelState,
    /// Whether it was started once at launch; after that only a message that needs it does.
    pipe_tried: bool,
    /// Why it last couldn't start.
    pipe_error: Option<String>,
    session: Option<helper::Session>,
    /// The model settings sent in `hello` and `config` (PIPELINE-STDIO section 5).
    config: Value,
    /// A new config needs a port the child's sandbox doesn't allow: restart it once the
    /// current turn is answered.
    restart: bool,
    /// The engine's latest `ready`, as sent, for the child's `hello`.
    last_ready: Option<Value>,
    /// The text of the message the pipeline is working on: the mock answers it if the
    /// pipeline stops.
    turn: Option<String>,
    ask: Option<Ask>,
    /// A `ui show` panel: title, text, scroll.
    shown: Option<(String, String, u16)>,
    /// Files the pipeline accepted (`attached`), until a payment stores them or `detach`.
    docs: Docs,
    /// `attach` messages waiting for `attached`: the file each sent.
    attaching: HashMap<String, Attachment>,
    /// Plan requests (as stamped) and the files the pipeline's `attach` map gave them.
    files: Vec<(Value, Docs)>,
    /// The handles riding on the request in flight; dropped from `docs` once it succeeds.
    carried: Vec<String>,
    /// Requests of the current message still open: engine id → their intents.
    intents: HashMap<String, Vec<String>>,
    /// What the engine answered for the current message, for the pipeline's `note`.
    results: Vec<Value>,
    /// Guided onboarding (`onboard.rs`).
    onboard: onboard::Onboarding,
}

/// How often the panel's history is fetched again while idle.
const REFRESH: Duration = Duration::from_secs(30);

/// Marks a paste in the input line (a private-use character nobody types).
const PASTE: char = '\u{E000}';

impl App {
    fn new(w: UnixStream, tx: mpsc::Sender<Ev>, payer: Option<String>) -> App {
        let models = setup::ModelState::new();
        let config = (models.settings.as_ref())
            .map(|s| s.to_config("medium", &json!(payer)))
            .unwrap_or_default();
        App {
            w,
            n: 0,
            log: Vec::new(),
            models,
            input: String::new(),
            pastes: Vec::new(),
            modal: None,
            pending: HashMap::new(),
            config,
            restart: false,
            payer,
            ready: None,
            tx,
            thinking: false,
            panel: true,
            view: panel::View::Card,
            rows: Value::Null,
            scroll: 0,
            refreshed: Instant::now(),
            last_card: None,
            asked: None,
            queue: VecDeque::new(),
            launch: None,
            pipe: None,
            epoch: 0,
            pipe_tried: false,
            pipe_error: None,
            session: None,
            last_ready: None,
            turn: None,
            ask: None,
            shown: None,
            docs: Vec::new(),
            attaching: HashMap::new(),
            files: Vec::new(),
            carried: Vec::new(),
            intents: HashMap::new(),
            results: Vec::new(),
            onboard: Default::default(),
        }
    }

    fn run(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        rx: &mpsc::Receiver<Ev>,
    ) -> Result<()> {
        loop {
            terminal.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(50))? {
                match event::read()? {
                    Event::Key(k) if k.kind == KeyEventKind::Press && !self.key(k)? => {
                        return Ok(());
                    }
                    Event::Paste(text) => self.paste(text),
                    _ => {}
                }
            }
            if self.refreshed.elapsed() >= REFRESH {
                self.refresh();
            }
            while let Ok(ev) = rx.try_recv() {
                self.handle(ev);
            }
        }
    }

    fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::Engine(m) => self.engine(*m),
            Ev::Closed => {
                self.say(Who::Error, "The engine closed the connection.");
                self.modal = None;
            }
            Ev::Pipe(epoch, msg) => self.pipe_event(epoch, msg),
            Ev::PipeExit(epoch) if self.pipe.as_ref().is_some_and(|p| p.epoch == epoch) => {
                let status = self.pipe.as_mut().map(Helper::exit).unwrap_or_default();
                self.pipe_lost(format!("it exited ({status})"));
            }
            Ev::PipeExit(_) => {}
        }
        self.onboard_tick();
    }

    fn say(&mut self, who: Who, text: impl Into<String>) {
        let text = text.into();
        if who != Who::You {
            trace::shown(&format!("{who:?}"), &text);
        }
        self.log.push((who, text));
    }

    fn id(&mut self) -> String {
        self.n += 1;
        format!("w{}", self.n)
    }

    /// Sends one message to the engine; returns its id.
    fn send(&mut self, kind: Kind, msg: impl FnOnce(String) -> ToEngine) -> String {
        let id = self.id();
        self.pending.insert(id.clone(), kind);
        let mut line = engine_proto::line(&msg(id.clone()));
        trace::engine_out(&line);
        if let Err(e) = self.w.write_all(&line) {
            self.say(Who::Error, format!("Could not reach the engine: {e}"));
        }
        line.zeroize();
        id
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
        self.send(Kind::History, |id| ToEngine::Query {
            id,
            query: Query::Log {
                since: None,
                until: None,
                month: None,
                tags: Vec::new(),
                payee: None,
                status: None,
                limit: panel::ROWS,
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
        if self.ask.is_some() {
            self.ask_key(k.code);
            return Ok(true);
        }
        if self.models.open.is_some() {
            self.setup_key(k.code);
            return Ok(true);
        }
        if let Some((_, _, scroll)) = &mut self.shown {
            match k.code {
                KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::Down => *scroll = scroll.saturating_add(1),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::PageDown => *scroll = scroll.saturating_add(10),
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => self.shown = None,
                _ => {}
            }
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
                if self.input.pop() == Some(PASTE) {
                    self.pastes.pop();
                }
            }
            KeyCode::Esc if self.onboard.step.is_some() => self.onboard_stop(),
            KeyCode::Esc => return Ok(false),
            KeyCode::Enter => {
                if matches!(self.input.trim(), "quit" | "exit") {
                    return Ok(false);
                }
                if self.thinking {
                    self.say(Who::Note, "Still waiting for the pipeline…");
                    return Ok(true);
                }
                let shown = self.input_shown();
                let (text, segments) = self.take_input();
                let text = text.trim();
                if !text.is_empty() {
                    self.say(Who::You, hide_urls(shown.trim()));
                    self.asked = Some((now(), text.to_string()));
                    self.message(text, segments);
                    self.onboard_tick();
                }
            }
            _ => {}
        }
        Ok(true)
    }

    /// Bracketed paste: into an open engine prompt's field (a password or a path), else a
    /// paste segment of the next message.
    fn paste(&mut self, text: String) {
        if let Some(m) = &mut self.modal {
            if m.tag_input.is_none() {
                m.input.push_str(text.trim_end_matches(['\r', '\n']));
            }
            return;
        }
        if self.ask.is_none() && self.setup_paste(&text) {
            return;
        }
        if self.ask.is_none() && self.shown.is_none() {
            self.pastes.push(text);
            self.input.push(PASTE);
        }
    }

    /// The input line as drawn: each paste as a short mark.
    fn input_shown(&self) -> String {
        let mut pastes = self.pastes.iter();
        self.input
            .chars()
            .map(|c| match c {
                PASTE => format!(
                    "[pasted {} chars]",
                    pastes.next().map_or(0, |p| p.chars().count())
                ),
                c => c.to_string(),
            })
            .collect()
    }

    /// Empties the input: the text with pastes in place, and its `turn` segments.
    fn take_input(&mut self) -> (String, Vec<Value>) {
        let input = std::mem::take(&mut self.input);
        let mut pastes = std::mem::take(&mut self.pastes).into_iter();
        let (mut text, mut segments) = (String::new(), Vec::new());
        for (i, part) in input.split(PASTE).enumerate() {
            if i > 0 {
                let p = pastes.next().unwrap_or_default();
                text += &p;
                segments.push(json!({"kind": "paste", "text": p}));
            }
            if !part.is_empty() {
                text += part;
                segments.push(json!({"kind": "typed", "text": part}));
            }
        }
        (text, segments)
    }

    /// One message the user sent: the wallet's own commands, then the mock, then the
    /// pipeline for what the mock doesn't understand.
    fn message(&mut self, text: &str, segments: Vec<Value>) {
        self.results.clear();
        if self.onboard_input(text) {
            return;
        }
        if let Some(path) = text.strip_prefix("attach ") {
            return self.attach(path);
        }
        if let Some(what) = text.strip_prefix("panel ") {
            match what.trim() {
                "on" => self.panel = true,
                "off" => self.panel = false,
                "card" => (self.panel, self.view) = (true, panel::View::Card),
                "history" => (self.panel, self.view) = (true, panel::View::History),
                _ => self.say(Who::Error, "panel on, off, card or history"),
            }
            return;
        }
        if text == "detach" {
            self.docs.clear();
            self.say(Who::Note, "no files attached");
            return;
        }
        if let Some(level) = text.strip_prefix("safety ") {
            let level = level.trim().to_lowercase();
            if !matches!(level.as_str(), "easy" | "medium" | "hard") {
                return self.say(Who::Error, "safety easy, medium or hard");
            }
            self.config["safety"] = json!(level);
            if self.pipe.is_some() {
                let id = self.id();
                self.pipe_send(json!({"type": "safety", "id": id, "level": level}));
            }
            return self.say(
                Who::Note,
                format!("document checks: {level}, for files attached from now on"),
            );
        }
        if self.model_command(text) {
            return;
        }
        // Fixed commands never reach a model (D75): passwords, reads, wallets, providers.
        if pipeline::is_command(text) {
            return self.act(pipeline::interpret(text, self.payer.as_deref()));
        }
        let reply = pipeline::interpret(text, self.payer.as_deref());
        let pasted = segments.iter().any(|s| s["kind"] == "paste");
        if !wants_pipeline(text, &reply, pasted, !self.docs.is_empty()) || !self.pipe_ready() {
            return self.act(reply);
        }
        if has_url(text) && self.caps().is_some_and(|(_, web)| !web) {
            self.say(
                Who::Error,
                format!(
                    "The pipeline can't open web pages: Playwright isn't installed ({}).",
                    self.mode().install_hint()
                ),
            );
            return self.act(reply);
        }
        let id = self.id();
        self.turn = Some(text.to_string());
        self.thinking = true;
        let mut turn = json!({"type": "turn", "id": id, "segments": segments});
        if let Some(hint) = self.onboard_hint() {
            turn["hint"] = json!(hint);
        }
        self.pipe_send(turn);
    }

    fn mode(&self) -> helper::Mode {
        self.launch.as_ref().map_or(helper::Mode::Dev, |l| l.mode)
    }

    /// The child's `hello` answer: (document checks, Playwright), once it has come.
    fn caps(&self) -> Option<(bool, bool)> {
        self.pipe.as_ref().and_then(|p| p.caps)
    }

    /// `attach <path>`: the file is copied into the session dir and named to the pipeline,
    /// which checks it (`attached`). Its text never goes into a prompt here.
    fn attach(&mut self, path: &str) {
        let a = match read_attachment(path) {
            Ok(a) if total(&self.docs) + a.content.len() > MAX_ATTACH => {
                return self.say(Who::Error, too_big());
            }
            Ok(a) => a,
            Err(e) => return self.say(Who::Error, format!("{e:#}")),
        };
        if !self.pipe_ready() {
            return self.say(
                Who::Error,
                "Attached files are read by the pipeline, which isn't running.",
            );
        }
        if self.caps().is_some_and(|(documents, _)| !documents) {
            return self.say(
                Who::Error,
                format!(
                    "The pipeline's document checks aren't installed ({}).",
                    self.mode().install_hint()
                ),
            );
        }
        let id = self.id();
        let Some(dir) = self.session.as_ref().map(|s| s.0.clone()) else {
            return;
        };
        let copy = dir.join(format!("{id}-{}", a.filename));
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&copy)
            .and_then(|mut f| f.write_all(&a.content));
        if let Err(e) = written {
            return self.say(Who::Error, format!("copying the file: {e}"));
        }
        self.say(
            Who::Note,
            format!("checking {} with the pipeline…", file_label(&a)),
        );
        self.pipe_send(json!({"type": "attach", "id": id, "path": copy, "name": a.filename}));
        self.attaching.insert(id, a);
        self.thinking = true;
    }

    /// Whether the pipeline child runs, starting it if it doesn't (and can).
    fn pipe_ready(&mut self) -> bool {
        if self.pipe.is_some() {
            return true;
        }
        // Not before the model settings are set (the first-run wizard).
        if self.models.settings.is_none() {
            return false;
        }
        let Some(launch) = &self.launch else {
            return false;
        };
        let Some(ready) = self.last_ready.clone() else {
            return false;
        };
        let session = match &self.session {
            Some(s) => Ok(s.0.clone()),
            None => helper::Session::new().map(|s| {
                let p = s.0.clone();
                self.session = Some(s);
                p
            }),
        };
        let ports = helper::ports(&self.config);
        let mode = launch.mode;
        match session.and_then(|dir| launch.command(&dir, &ports)) {
            Ok(cmd) => {
                if mode == helper::Mode::Dev && helper::landlock_abi() < 1 && !self.pipe_tried {
                    self.say(
                        Who::Error,
                        "This kernel has no Landlock: the pipeline runs without its sandbox.",
                    );
                }
                self.pipe_tried = true;
                let ok = self.adopt(cmd, ready).is_ok();
                if let Some(p) = &mut self.pipe {
                    p.ports = ports;
                }
                ok
            }
            Err(e) => {
                self.pipe_tried = true;
                // Said once per reason; the status line keeps showing it is off.
                let why = format!("The pipeline isn't available: {e:#}. The mock answers.");
                if self.pipe_error.as_ref() != Some(&why) {
                    self.say(Who::Error, why.clone());
                }
                self.pipe_error = Some(why);
                false
            }
        }
    }

    /// Runs `cmd` as the pipeline child and greets it.
    fn adopt(&mut self, cmd: std::process::Command, ready: Value) -> Result<()> {
        if self.session.is_none() {
            self.session = Some(helper::Session::new()?);
        }
        let log = self.session.as_ref().map(|s| s.0.join("pipeline.log"));
        self.epoch += 1;
        let spawned = Helper::spawn(cmd, &log.unwrap_or_default(), self.epoch, self.tx.clone());
        match spawned {
            Ok(h) => self.pipe = Some(h),
            Err(e) => {
                self.say(
                    Who::Error,
                    format!("The pipeline isn't available: {e:#}. The mock answers."),
                );
                return Err(e);
            }
        }
        let id = self.id();
        let mode = self.mode().name();
        let config = self.config.clone();
        self.pipe_send(
            json!({"type": "hello", "id": id, "version": 1, "mode": mode,
            "config": config, "ready": ready}),
        );
        Ok(())
    }

    fn pipe_send(&mut self, msg: Value) {
        if let Some(p) = &mut self.pipe
            && let Err(e) = p.send(msg)
        {
            self.pipe_lost(format!("writing to it failed: {e}"));
        }
    }

    /// The child sent a bad line, died or stopped reading: it is stopped, the user is told,
    /// and the mock answers the message it was working on.
    fn pipe_lost(&mut self, why: String) {
        self.pipe = None;
        self.ask = None;
        self.attaching.clear();
        self.thinking = false;
        let log = self.session.as_ref().map_or(String::new(), |s| {
            format!(" Its log: {}.", s.0.join("pipeline.log").display())
        });
        self.say(
            Who::Error,
            format!(
                "The pipeline stopped: {why}.{log} The mock answers until a message needs the pipeline again."
            ),
        );
        if let Some(text) = self.turn.take() {
            self.act(pipeline::interpret(&text, self.payer.as_deref()));
        }
    }

    /// The final answer to a message with an id: the next one may go out.
    fn pipe_answered(&mut self, re: &str) {
        let Some(p) = &mut self.pipe else { return };
        match p.answered(re) {
            Ok(true) => {}
            Ok(false) => self.pipe_lost(format!("it answered {re:?}, which it wasn't asked")),
            Err(e) => self.pipe_lost(format!("writing to it failed: {e}")),
        }
        if self.restart && !self.thinking {
            self.restart_pipe();
        }
    }

    /// New model settings for the child. A loopback port its sandbox doesn't allow (a local
    /// OpenAI-compatible server) needs new Landlock rules: the child is restarted, after the
    /// current turn, and gets the config in its `hello`.
    fn set_config(&mut self, config: Value) {
        self.config = config;
        let Some(p) = &self.pipe else { return };
        if helper::ports(&self.config)
            .iter()
            .all(|x| p.ports.contains(x))
        {
            let (id, config) = (self.id(), self.config.clone());
            self.pipe_send(json!({"type": "config", "id": id, "config": config}));
        } else if self.thinking {
            self.restart = true;
        } else {
            self.restart_pipe();
        }
    }

    fn restart_pipe(&mut self) {
        self.restart = false;
        self.pipe = None;
        self.say(
            Who::Note,
            "Restarting the pipeline: the new model settings reach another port.",
        );
        self.pipe_ready();
    }

    fn pipe_event(&mut self, epoch: u64, msg: Result<FromPipe, String>) {
        if self.pipe.as_ref().map(|p| p.epoch) != Some(epoch) {
            return;
        }
        let msg = match msg {
            Ok(m) => m,
            Err(e) => return self.pipe_lost(format!("it sent a bad line ({e})")),
        };
        match msg {
            FromPipe::Hello { re, documents, web } => {
                if let Some(p) = &mut self.pipe {
                    p.caps = Some((documents, web));
                }
                self.pipe_answered(&re);
            }
            FromPipe::Say(text) => self.say(Who::Note, text),
            FromPipe::Show { title, text } => {
                self.say(
                    Who::Note,
                    format!("{title} (in a panel: ↑/↓ scroll, Esc closes)"),
                );
                self.shown = Some((title, text, 0));
            }
            FromPipe::Confirm {
                id,
                question,
                lines,
            } => self.ask(id, AskKind::Confirm { question, lines }),
            FromPipe::Choose {
                id,
                question,
                options,
            } => self.ask(id, AskKind::Choose { question, options }),
            FromPipe::Fallback {
                id,
                role,
                failed,
                error,
                fallback,
            } => self.ask(
                id,
                AskKind::Fallback {
                    role,
                    failed,
                    error,
                    fallback,
                },
            ),
            FromPipe::Query { id, query } => self.relay(id, query),
            FromPipe::Reply { re, reply, attach } => {
                self.thinking = false;
                self.turn = None;
                self.pipe_answered(&re);
                self.pipe_reply(&reply, attach);
            }
            FromPipe::Attached { re, handle, band } => {
                self.thinking = false;
                if let Some(a) = self.attaching.remove(&re) {
                    self.say(
                        Who::Note,
                        format!(
                            "attached {} as {handle} (document check: {band})",
                            a.filename
                        ),
                    );
                    self.docs.push((handle, a));
                }
                self.pipe_answered(&re);
            }
            FromPipe::Pong {
                re,
                ok,
                backend,
                model,
                message,
            } => {
                let who = if ok { Who::Note } else { Who::Error };
                self.say(who, format!("{backend} {model}: {message}"));
                self.pipe_answered(&re);
                self.setup_pong(&re, ok);
            }
            FromPipe::Ok { re } => self.pipe_answered(&re),
            FromPipe::Error { re, code, message } => {
                if self.attaching.remove(&re).is_some() || self.turn.take().is_some() {
                    self.thinking = false;
                }
                self.say(Who::Error, format!("{message} ({code})"));
                self.pipe_answered(&re);
                self.setup_pong(&re, false);
            }
        }
    }

    fn ask(&mut self, id: String, kind: AskKind) {
        self.ask = Some(Ask { id, kind, sel: 0 });
    }

    /// A key on the pipeline's question. Only the user's keys answer it.
    fn ask_key(&mut self, key: KeyCode) {
        let Some(a) = &mut self.ask else { return };
        let n = match &a.kind {
            AskKind::Choose { options, .. } => options.len(),
            _ => 0,
        };
        let value = match (&a.kind, key) {
            (AskKind::Confirm { .. }, KeyCode::Char('y' | 'Y')) => json!(true),
            (AskKind::Confirm { .. }, KeyCode::Char('n' | 'N') | KeyCode::Esc) => json!(false),
            (AskKind::Choose { .. }, KeyCode::Up) => {
                a.sel = a.sel.saturating_sub(1);
                return;
            }
            (AskKind::Choose { .. }, KeyCode::Down) => {
                a.sel = (a.sel + 1).min(n.saturating_sub(1));
                return;
            }
            (AskKind::Choose { .. }, KeyCode::Enter) if n > 0 => json!(a.sel),
            (AskKind::Choose { .. }, KeyCode::Char(c))
                if c.to_digit(10)
                    .is_some_and(|d| (1..=n).contains(&(d as usize))) =>
            {
                json!(c.to_digit(10).unwrap_or(1) - 1)
            }
            (AskKind::Choose { .. }, KeyCode::Esc) => Value::Null,
            (AskKind::Fallback { .. }, KeyCode::Char('o' | 'O')) => json!("once"),
            (AskKind::Fallback { .. }, KeyCode::Char('a' | 'A')) => json!("always"),
            (AskKind::Fallback { .. }, KeyCode::Char('n' | 'N') | KeyCode::Esc) => json!("never"),
            _ => return,
        };
        let Some(a) = self.ask.take() else { return };
        self.pipe_send(json!({"type": "answer", "re": a.id, "value": value}));
        // always / never: saved for that role, and a new `config` goes after the turn.
        if let AskKind::Fallback { role, .. } = &a.kind
            && value != "once"
        {
            self.persist_on_fail(role, value == "always");
        }
    }

    /// The pipeline's `query`: forwarded on `engine.sock` under the wallet's own id when it
    /// is one the wallet allows, refused here otherwise.
    fn relay(&mut self, pid: String, query: Value) {
        let allowed = match serde_json::from_value::<Query>(query) {
            Ok(q @ (Query::Context | Query::Schema | Query::Recent { results: false, .. })) => {
                Ok(q)
            }
            Ok(_) => Err(
                "the wallet relays only context, schema and recent (without results)".to_string(),
            ),
            Err(e) => Err(format!("not a query: {e}")),
        };
        match allowed {
            Ok(query) => {
                let epoch = self.epoch;
                self.send(Kind::Relay(epoch, pid), |id| ToEngine::Query { id, query });
            }
            Err(message) => self.pipe_send(
                json!({"type": "done", "re": pid, "ok": false, "code": "refused", "message": message}),
            ),
        }
    }

    /// The pipeline's `reply`: model chat is labelled; requests run through `act()` with the
    /// files its `attach` map names.
    fn pipe_reply(&mut self, reply: &Value, attach: Vec<(usize, Vec<String>)>) {
        let mut files: HashMap<usize, Docs> = HashMap::new();
        for (i, handles) in attach {
            for h in handles {
                match self.docs.iter().find(|(x, _)| *x == h) {
                    Some(d) => files.entry(i).or_default().push(d.clone()),
                    None => self.say(Who::Error, format!("{h} isn't an attached file")),
                }
            }
        }
        match reply::reply(reply, self.payer.as_deref()) {
            Reply::Chat(text) => self.say(Who::Model, text),
            other => self.act_with(other, files),
        }
    }

    fn act(&mut self, reply: Reply) {
        self.act_with(reply, HashMap::new());
    }

    /// Runs a reply. `files`: by request index (depth first), the attached files to send
    /// with it.
    fn act_with(&mut self, reply: Reply, mut files: HashMap<usize, Docs>) {
        match reply {
            Reply::Chat(text) => self.say(Who::Wallet, text),
            Reply::Unknown => self.say(
                Who::Wallet,
                format!("I didn't get that.\n{}", pipeline::HELP),
            ),
            Reply::Submit(mut request) => {
                self.stamp(&mut request, None);
                let f = files.remove(&0).unwrap_or_default();
                self.submit(request, f);
            }
            Reply::Sequence(mut steps) => {
                let n = steps.len();
                let mut intents = Vec::new();
                for (i, s) in steps.iter_mut().enumerate() {
                    self.stamp(&mut s.request, Some((i + 1, n)));
                    let f = files.remove(&i).unwrap_or_default();
                    s.attachments = self.attachments(&s.request, f);
                    intents.push(s.request["intent"].as_str().unwrap_or("?").to_string());
                    self.say(
                        Who::Note,
                        format!("pipeline output {}/{n}: {}", i + 1, shown(&s.request)),
                    );
                }
                let id = self.send(Kind::Submit, |id| ToEngine::Sequence { id, steps });
                self.intents.insert(id, intents);
            }
            Reply::Plan(mut items) => {
                // Meta 201/202 number every request the plan holds, taken branches or not.
                let n = count(&items);
                let mut i = 0;
                self.stamp_all(&mut items, &mut i, n);
                let mut k = 0;
                collect_files(&items, &mut k, &mut files, &mut self.files);
                self.queue.extend(items);
                self.next();
            }
            Reply::Query(query) => {
                let kind = match &query {
                    Query::Sql { sql } => {
                        self.say(Who::Note, format!("SQL: {sql}"));
                        Kind::Sql
                    }
                    Query::Caps => Kind::Caps,
                    Query::Directory => Kind::Directory,
                    Query::Schema => Kind::Sql,
                    Query::Log { .. } | Query::Pending => Kind::Log,
                    Query::Tx { .. } => Kind::Tx,
                    Query::Tags => Kind::Tags,
                    Query::Mandates => Kind::Mandates,
                    Query::Context | Query::Recent { .. } => Kind::Json,
                    Query::Responses { .. } => Kind::Responses,
                };
                let what = serde_json::to_value(&query).unwrap_or_default()["what"].clone();
                let id = self.send(kind, |id| ToEngine::Query { id, query });
                self.intents
                    .insert(id, vec![what.as_str().unwrap_or("query").into()]);
            }
            Reply::Admin(op) => {
                let name = serde_json::to_value(&op).unwrap_or_default()["op"].clone();
                let id = self.send(Kind::Admin, |id| ToEngine::Admin { id, op });
                self.intents
                    .insert(id, vec![name.as_str().unwrap_or("admin").into()]);
            }
            Reply::Networks => {
                self.send(Kind::Networks, |id| ToEngine::Hello {
                    id,
                    version: engine_proto::VERSION,
                });
            }
            Reply::AddWallet { name, path } => match read_keystore(&path) {
                Ok(keystore) => {
                    self.say(
                        Who::Note,
                        format!("Sending the keystore {path} (still encrypted) to the engine."),
                    );
                    let id = self.send(Kind::Admin, |id| ToEngine::Admin {
                        id,
                        op: Admin::PayerAdd { name, keystore },
                    });
                    self.intents.insert(id, vec!["payer_add".into()]);
                }
                Err(e) => self.say(Who::Error, format!("{e:#}")),
            },
        }
    }

    /// One stamped request as a `submit`, its answer shown by its intent.
    fn submit(&mut self, request: Value, files: Docs) {
        let kind = match request["intent"].as_str() {
            Some("insight") => {
                let sql = request["sql"].as_str().unwrap_or_default().to_string();
                self.say(Who::Note, format!("SQL: {sql}"));
                Kind::Sql
            }
            Some("history") => Kind::Log,
            Some("status") => Kind::Status,
            _ => Kind::Submit,
        };
        self.say(Who::Note, format!("pipeline output: {}", shown(&request)));
        let attachments = self.attachments(&request, files);
        let intent = request["intent"].as_str().unwrap_or("?").to_string();
        let id = self.send(kind, |id| ToEngine::Submit {
            id,
            request,
            attachments,
        });
        self.intents.insert(id, vec![intent]);
    }

    /// The envelope the wallet fills in where the pipeline didn't (D91): `requested_at`
    /// (when the user sent the prompt), meta 102 (typed) and 105 (the prompt), and for one
    /// part of several, 200 (the prompt's id), 201 (which part) and 202 (how many). A field
    /// already set is never overwritten.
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
        m.entry("102").or_insert(json!("typed"));
        if !text.is_empty() {
            // The engine refuses a value over 8 KiB; a longer prompt is cut on a char boundary.
            let mut end = text.len().min(8 * 1024);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            m.entry("105").or_insert(json!(&text[..end]));
        }
        if let Some((i, n)) = part {
            m.entry("200").or_insert(json!(format!("{at}-{}", self.n)));
            m.entry("201").or_insert(json!(i));
            m.entry("202").or_insert(json!(n));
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
            Some(Item::Request(r)) => {
                let files = match self.files.iter().position(|(x, _)| *x == r) {
                    Some(at) => self.files.remove(at).1,
                    None => Vec::new(),
                };
                self.submit(r, files);
            }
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
            None => self.files.clear(),
        }
    }

    /// The files to send with `request`: only a `pay` carries files (D79).
    fn attachments(&mut self, request: &Value, files: Docs) -> Vec<Attachment> {
        if files.is_empty() {
            return vec![];
        }
        if request["intent"] != "pay" {
            let names: Vec<&str> = files.iter().map(|(h, _)| h.as_str()).collect();
            self.say(
                Who::Note,
                format!("{} not sent: only a payment stores files", names.join(", ")),
            );
            return vec![];
        }
        files
            .into_iter()
            .map(|(h, a)| {
                self.carried.push(h);
                a
            })
            .collect()
    }

    /// After the current message's last engine answer, the pipeline hears what happened.
    fn note(&mut self) {
        let open = self.pending.values().any(|k| matches!(k, Kind::Cond(_)));
        if open || !self.intents.is_empty() || !self.queue.is_empty() || self.results.is_empty() {
            return;
        }
        let results = std::mem::take(&mut self.results);
        if self.pipe.is_some() {
            self.pipe_send(json!({"type": "note", "results": results}));
        }
    }

    fn engine(&mut self, m: FromEngine) {
        if matches!(m, FromEngine::Ready { .. }) {
            // The child gets every `ready` (in its `hello`, then as `ready`).
            let ready = serde_json::to_value(&m).unwrap_or_default();
            self.last_ready = Some(ready.clone());
            if self.pipe.is_some() {
                self.pipe_send(json!({"type": "ready", "ready": ready}));
            } else if !self.pipe_tried {
                self.pipe_ready();
            }
        }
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
                self.refresh();
                self.maybe_start_onboarding();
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
                self.done(re, ok, code, message, data);
                self.note();
            }
        }
    }

    fn done(&mut self, re: String, ok: bool, code: String, message: String, data: Value) {
        let kind = self.pending.remove(&re);
        if let Some(Kind::Relay(epoch, pid)) = kind {
            // Back to the child that asked, never shown; a newer child didn't ask.
            if self.pipe.as_ref().is_some_and(|p| p.epoch == epoch) {
                self.pipe_send(json!({"type": "done", "re": pid, "ok": ok,
                            "code": code, "message": message, "data": data}));
            }
            return;
        }
        if let Some(Kind::Examples) = kind {
            return self.onboard_examples(ok, &data);
        }
        if let Some(intents) = self.intents.remove(&re) {
            let steps = data["steps"].as_array();
            for (i, intent) in intents.into_iter().enumerate() {
                let c = steps
                    .and_then(|s| s.get(i))
                    .and_then(|s| s["code"].as_str())
                    .unwrap_or(&code);
                self.results.push(json!({"intent": intent, "code": c}));
            }
        }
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
        if !matches!(kind, Some(Kind::History) | None) {
            self.next();
        }
        if let Some(Kind::History) = kind {
            self.rows = if ok { data } else { Value::Null };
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
            self.carried.clear();
            if matches!(kind, Some(Kind::Submit)) {
                self.hello();
            }
            return;
        }
        if matches!(kind, Some(Kind::Submit)) && !self.carried.is_empty() {
            let carried = std::mem::take(&mut self.carried);
            self.docs.retain(|(h, _)| !carried.contains(h));
            self.say(Who::Note, "the attached files were stored with the payment");
        }
        let text = match kind {
            Some(Kind::Sql) => show_rows(&data),
            Some(Kind::Caps) => show_caps(&data),
            Some(Kind::Directory) => show_directory(&data),
            Some(Kind::Log) => show_log(&data),
            Some(Kind::Tx) => show_tx(&data),
            Some(Kind::Tags) => show_tags(&data),
            Some(Kind::Mandates) => show_mandates(&data),
            Some(Kind::Responses) => show_responses(&data),
            Some(Kind::Status) => show_status(&data),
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
            trace::engine_out(&line);
            if let Err(e) = self.w.write_all(&line) {
                self.say(Who::Error, format!("Could not reach the engine: {e}"));
            }
            line.zeroize();
        }
    }

    /// Runs once when the model wizard ends with its settings saved; `first_run` when it
    /// started because there was no `models.json`. Onboarding starts here on a fresh install.
    fn after_wizard(&mut self, _first_run: bool) {
        self.maybe_start_onboarding();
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
                match &self.pipe {
                    None => "mock only (pipeline off)",
                    Some(p) if p.caps.is_none() => "pipeline starting…",
                    Some(_) => "pipeline on",
                },
                if self.thinking { " · thinking…" } else { "" }
            ),
            None => " wallet · connecting…".into(),
        };
        let mut status = vec![Span::raw(status)];
        status.extend(self.model_badge());
        f.render_widget(
            Paragraph::new(Line::from(status)).style(Style::new().fg(Color::Black).bg(Color::Cyan)),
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
                Who::Model => ("ai   ", Style::new().fg(Color::Magenta)),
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
        if let Some((title, text, scroll)) = &self.shown {
            f.render_widget(Clear, body);
            f.render_widget(
                Paragraph::new(text.as_str())
                    .wrap(Wrap { trim: false })
                    .scroll((*scroll, 0))
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(format!(" {title} · ↑/↓ PgUp/PgDn scroll · Esc close "))
                            .border_style(Style::new().fg(Color::Magenta)),
                    ),
                body,
            );
        }
        let typed = self.input_shown();
        f.render_widget(
            Paragraph::new(format!("> {typed}")).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(if self.docs.is_empty() {
                        " Ask (Esc quits · F2 panel · F3 card/history) ".to_string()
                    } else {
                        let names: Vec<String> = (self.docs.iter())
                            .map(|(h, a)| format!("{h} {}", file_label(a)))
                            .collect();
                        format!(" Ask (Esc quits) · 📎 {} ", names.join(", "))
                    }),
            ),
            input,
        );
        if self.modal.is_none() && self.ask.is_none() && self.models.open.is_none() {
            f.set_cursor_position((input.x + 3 + typed.chars().count() as u16, input.y + 1));
        }
        self.draw_setup(f);
        if let Some(a) = &self.ask {
            draw_ask(f, a);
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

/// The pipeline's question, drawn apart from the engine's prompts (magenta, "the pipeline
/// asks"): it is never an approval and never takes a password.
fn draw_ask(f: &mut Frame, a: &Ask) {
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let (title, mut lines, keys) = match &a.kind {
        AskKind::Confirm { question, lines } => {
            let mut l = vec![Line::styled(question.clone(), bold)];
            l.extend(lines.iter().map(|x| Line::raw(format!("• {x}"))));
            (" The pipeline asks ", l, "y yes · n no")
        }
        AskKind::Choose { question, options } => {
            let mut l = vec![Line::styled(question.clone(), bold)];
            for (i, o) in options.iter().enumerate() {
                let mark = if i == a.sel { "▸" } else { " " };
                l.push(Line::raw(format!("{mark} {}. {o}", i + 1)));
            }
            (
                " The pipeline asks ",
                l,
                "↑/↓ and Enter, or a number · Esc none of these",
            )
        }
        AskKind::Fallback {
            role,
            failed,
            error,
            fallback,
        } => (
            " A model failed ",
            vec![
                Line::raw(format!("The {role} model ({failed}) failed: {error}")),
                Line::raw(format!("Use the fallback, {fallback}?")),
            ],
            "o once · a always (saved) · n never (saved)",
        ),
    };
    lines.push(Line::raw(""));
    lines.push(Line::styled(keys, Style::new().fg(Color::DarkGray)));
    let inner = (f.area().width.saturating_sub(4).min(100).saturating_sub(2) as usize).max(1);
    let rows: usize = lines.iter().map(|l| l.width().max(1).div_ceil(inner)).sum();
    let area = centered(f.area(), rows as u16 + 2);
    f.render_widget(Clear, area);
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::new().fg(Color::Magenta)),
        ),
        area,
    );
}

/// Pairs each plan request (depth first, numbered from 0) with the files the `attach` map
/// gave it.
fn collect_files(
    items: &[Item],
    k: &mut usize,
    files: &mut HashMap<usize, Docs>,
    out: &mut Vec<(Value, Docs)>,
) {
    for item in items {
        match item {
            Item::Request(r) => {
                if let Some(f) = files.remove(k) {
                    out.push((r.clone(), f));
                }
                *k += 1;
            }
            Item::If(c) => {
                collect_files(&c.then, k, files, out);
                collect_files(&c.otherwise, k, files, out);
            }
        }
    }
}

/// Mock first (after the fixed commands, which never get here): the pipeline gets what the
/// mock doesn't understand (`Unknown`, or a hint on what to say), and every message with a
/// paste, a URL or attached files.
fn wants_pipeline(text: &str, mock: &Reply, pasted: bool, docs: bool) -> bool {
    matches!(mock, Reply::Chat(_) | Reply::Unknown) || pasted || docs || has_url(text)
}

fn has_url(text: &str) -> bool {
    text.split_whitespace().any(|w| {
        let w = w.to_lowercase();
        w.contains("://") || w.starts_with("www.")
    })
}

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

/// Unix seconds now.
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
fn total(files: &Docs) -> usize {
    files.iter().map(|(_, f)| f.content.len()).sum()
}

fn too_big() -> String {
    format!("attachments are limited to {} KB in all", MAX_ATTACH / 1024)
}

fn file_label(a: &Attachment) -> String {
    format!("{} {} KB", a.filename, a.content.len().div_ceil(1024))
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

/// Query rows as a table. `*_gwei` columns are shown in ETH.
fn show_rows(data: &Value) -> String {
    let cols: Vec<&str> = data["columns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let gwei: Vec<bool> = cols.iter().map(|c| c.ends_with("_gwei")).collect();
    let mut table: Vec<Vec<String>> = vec![
        cols.iter()
            .map(|c| {
                c.strip_suffix("_gwei")
                    .map_or(c.to_string(), |b| format!("{b}_eth"))
            })
            .collect(),
    ];
    for r in data["rows"].as_array().into_iter().flatten() {
        let r = r.as_array().cloned().unwrap_or_default();
        table.push(
            r.iter()
                .enumerate()
                .map(|(i, v)| cell(v, gwei.get(i) == Some(&true)))
                .collect(),
        );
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
                "{}  {}{gas}{}",
                r["occurredUtc"].as_str().unwrap_or("-"),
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
        assert_eq!(a.content, b"payee,amount\nrahul,2\n");
        let big = dir.join("big.bin");
        std::fs::write(&big, vec![0u8; MAX_ATTACH + 1]).unwrap();
        assert!(read_attachment(big.to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    /// The panel follows the engine: an approval card shows as waiting, then with its
    /// outcome; the history comes from a quiet `log` query sent once reads are on, and is
    /// not asked for while a request is open (the engine would answer `busy`).
    fn the_panel_follows_the_engine() {
        let (w, engine) = UnixStream::pair().unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(w, tx, None);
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
        app.act(Reply::Submit(json!({"intent": "pay"})));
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
        let t = show_rows(
            &json!({"columns": ["total_gwei", "n"], "rows": [[10_000_000, 1]], "truncated": false}),
        );
        assert!(t.starts_with("total_eth") && t.contains("0.01"), "{t}");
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

    /// The engine's end of the socket, as a fake engine: what the wallet sent.
    pub(crate) fn sent(engine: &mut BufReader<UnixStream>) -> ToEngine {
        let mut line = String::new();
        engine.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    pub(crate) fn done_ok(re: String, data: Value) -> FromEngine {
        FromEngine::Done {
            re,
            ok: true,
            code: "ok".into(),
            message: "done".into(),
            data,
        }
    }

    /// A wallet with the fake pipeline (tests/fake_pipeline.py) as its child.
    pub(crate) fn with_fake() -> (App, mpsc::Receiver<Ev>, BufReader<UnixStream>) {
        let (w, engine) = UnixStream::pair().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(w, tx, Some("savings".into()));
        adopt_fake(&mut app);
        (app, rx, BufReader::new(engine))
    }

    fn adopt_fake(app: &mut App) {
        let mut cmd = std::process::Command::new("python3");
        cmd.arg("-I").arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fake_pipeline.py"
        ));
        app.adopt(cmd, json!({"type": "ready", "network": "anvil"}))
            .unwrap();
    }

    /// Handles events until `done` holds.
    pub(crate) fn pump(app: &mut App, rx: &mpsc::Receiver<Ev>, done: impl Fn(&App) -> bool) {
        while !done(app) {
            let ev = rx
                .recv_timeout(Duration::from_secs(20))
                .expect("the fake pipeline went quiet");
            app.handle(ev);
        }
    }

    pub(crate) fn logged(app: &App, who: Who, text: &str) -> bool {
        app.log.iter().any(|(w, t)| *w == who && t.contains(text))
    }

    pub(crate) fn type_in(app: &mut App, text: &str) {
        app.input = text.into();
        app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
    }

    #[test]
    fn the_trace_records_what_crosses_each_pipe_without_the_typed_text() {
        let file =
            std::env::temp_dir().join(format!("flowtrace-test-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&file);
        trace::init_at(file.clone()).expect("a new trace file");
        let (mut app, rx, _engine) = with_fake();
        pump(&mut app, &rx, |a| a.caps().is_some());
        type_in(&mut app, "confirm it");
        pump(&mut app, &rx, |a| a.ask.is_some());
        let text = std::fs::read_to_string(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(text.contains("wallet → pipeline (hello)"), "{text}");
        assert!(text.contains("pipeline → wallet (hello)"), "{text}");
        assert!(text.contains("wallet → pipeline (turn)"), "{text}");
        assert!(text.contains("wallet → engine"), "{text}");
        assert!(
            text.contains("fake stage event"),
            "FT lines on stderr reach the trace: {text}"
        );
        assert!(
            !text.contains("\"text\":\"confirm it\""),
            "a turn's text is the ingest event's to log"
        );
    }

    #[test]
    fn the_pipeline_child_speaks_the_protocol() {
        let (mut app, rx, mut engine) = with_fake();
        // hello: mode, config and the engine's ready went out; the answer says what's installed.
        pump(&mut app, &rx, |a| a.caps().is_some());
        assert!(logged(
            &app,
            Who::Note,
            "hello mode dev safety medium ready ready"
        ));
        assert_eq!(app.caps(), Some((true, false)));

        // A confirm, answered by the user's key only.
        type_in(&mut app, "confirm it");
        assert!(app.thinking);
        pump(&mut app, &rx, |a| a.ask.is_some());
        app.key(KeyEvent::from(KeyCode::Char('x'))).unwrap();
        assert!(app.ask.is_some(), "other keys don't answer");
        app.key(KeyEvent::from(KeyCode::Char('y'))).unwrap();
        pump(&mut app, &rx, |a| logged(a, Who::Model, "confirmed true"));
        assert!(!app.thinking);

        // A choose: ↓ then Enter picks the second option.
        type_in(&mut app, "please choose");
        pump(&mut app, &rx, |a| a.ask.is_some());
        app.key(KeyEvent::from(KeyCode::Down)).unwrap();
        app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
        pump(&mut app, &rx, |a| logged(a, Who::Model, "chose 1"));

        // A relayed query: on the socket under the wallet's own id, the done goes back.
        type_in(&mut app, "context please");
        pump(&mut app, &rx, |a| {
            a.pending.values().any(|k| matches!(k, Kind::Relay(..)))
        });
        let ToEngine::Query {
            id,
            query: Query::Context,
        } = sent(&mut engine)
        else {
            panic!("expected the relayed context query")
        };
        assert!(id.starts_with('w'));
        app.engine(done_ok(id, json!({"payees": ["vinay"]})));
        pump(&mut app, &rx, |a| {
            logged(a, Who::Model, r#"context True ok {"payees": ["vinay"]}"#)
        });
        assert!(
            !logged(&app, Who::Wallet, "vinay"),
            "a relayed answer isn't shown"
        );

        // A query outside the allow-list is refused here; nothing reaches the engine.
        type_in(&mut app, "sql please");
        pump(&mut app, &rx, |a| logged(a, Who::Model, "sql refused"));

        // A pasted part travels as a paste segment.
        app.input = "look at ".into();
        app.paste("some pasted text".into());
        assert_eq!(app.input_shown(), "look at [pasted 16 chars]");
        app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
        pump(&mut app, &rx, |a| {
            logged(a, Who::Model, r#"segments ["typed", "paste"]"#)
        });

        // `show` opens a panel the user closes.
        type_in(&mut app, "show it");
        pump(&mut app, &rx, |a| logged(a, Who::Model, "shown"));
        assert_eq!(
            app.shown.as_ref().map(|s| s.1.as_str()),
            Some("line 1\nline 2")
        );
        app.key(KeyEvent::from(KeyCode::Esc)).unwrap();
        assert!(app.shown.is_none());

        // Something the mock understands goes straight to the engine; then the pipeline
        // hears how it ended (`note`).
        type_in(&mut app, "pay vinay 0.01");
        let ToEngine::Submit { id, request, .. } = sent(&mut engine) else {
            panic!("expected the mock's submit")
        };
        assert_eq!(request["payees"], json!(["vinay"]));
        app.engine(done_ok(id, json!({"txs": []})));
        assert!(
            matches!(sent(&mut engine), ToEngine::Hello { .. }),
            "a refresh"
        );
        pump(&mut app, &rx, |a| {
            logged(a, Who::Note, r#"note [{"intent": "pay", "code": "ok"}]"#)
        });

        // `safety` goes to the child and into the config.
        type_in(&mut app, "safety hard");
        assert_eq!(app.config["safety"], "hard");

        // attach: copied into the session dir, named to the pipeline, then the reply's
        // attach map puts the bytes on the payment. Fields the pipeline set are kept.
        let file = app
            .session
            .as_ref()
            .unwrap()
            .0
            .join("../wallet-test-invoice.csv");
        std::fs::write(&file, "payee,amount\nvinay,0.01\n").unwrap();
        type_in(&mut app, &format!("attach {}", file.display()));
        pump(&mut app, &rx, |a| a.docs.len() == 1);
        assert!(logged(
            &app,
            Who::Note,
            "read 24 bytes of wallet-test-invoice.csv"
        ));
        std::fs::remove_file(&file).unwrap();
        type_in(&mut app, "pay the invoice");
        pump(&mut app, &rx, |a| !a.thinking);
        let ToEngine::Submit {
            id,
            request,
            attachments,
        } = sent(&mut engine)
        else {
            panic!("expected the pipeline's submit")
        };
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].content, b"payee,amount\nvinay,0.01\n");
        assert_eq!(request["requested_at"], 123);
        assert_eq!(request["meta"]["105"], "pipeline text");
        assert_eq!(request["meta"]["102"], "typed");
        assert_eq!(request["payer"], "savings");
        app.engine(done_ok(id, json!({"txs": []})));
        assert!(app.docs.is_empty(), "stored with the payment");

        // A bad line: the child is stopped, the user told, the mock answers.
        type_in(&mut app, "bad line");
        pump(&mut app, &rx, |a| a.pipe.is_none());
        assert!(logged(&app, Who::Error, "bad line (not JSON"));
        assert!(logged(&app, Who::Wallet, "I didn't get that"));
        assert!(!app.thinking);

        // Without a launcher (tests) it isn't restarted: the mock answers alone.
        type_in(&mut app, "anything at all");
        assert!(app.pipe.is_none() && !app.thinking);

        // Oversize line, and death.
        adopt_fake(&mut app);
        type_in(&mut app, "big line");
        pump(&mut app, &rx, |a| a.pipe.is_none());
        assert!(logged(&app, Who::Error, "a line over 1 MiB"));
        adopt_fake(&mut app);
        type_in(&mut app, "die now");
        pump(&mut app, &rx, |a| a.pipe.is_none());
        assert!(logged(&app, Who::Error, "it exited (exit status: 3)"));
        let dir = app.session.as_ref().unwrap().0.clone();
        assert!(dir.join("pipeline.log").exists());
        drop(app);
        assert!(!dir.exists(), "the session dir goes with the wallet");
    }

    #[test]
    fn mock_first_routing() {
        let route = |text: &str, pasted: bool, docs: bool| {
            wants_pipeline(
                text,
                &pipeline::interpret(text, Some("savings")),
                pasted,
                docs,
            )
        };
        for (text, pasted, docs, pipe) in [
            ("pay vinay 0.01", false, false, false),
            ("status", false, false, false),
            ("how much did I spend this week", false, false, false),
            ("send vinay a hundredth of an eth", false, false, true),
            ("pay vinay", false, false, true), // a hint: the pipeline may do better
            ("pay vinay 0.01", true, false, true),
            ("pay vinay 0.01", false, true, true),
            (
                "pay what https://example.com/invoice says",
                false,
                false,
                true,
            ),
            ("read www.example.com", false, false, true),
        ] {
            assert_eq!(route(text, pasted, docs), pipe, "{text}");
        }
        // Fixed commands never get that far, even with a URL (it may hold an API key).
        assert!(pipeline::is_command("rpc add sepolia mine https://x/KEY"));
    }

    #[test]
    fn stamping_fills_only_what_is_missing() {
        let (w, _engine) = UnixStream::pair().unwrap();
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(w, tx, None);
        app.asked = Some((1000, "pay vinay".into()));
        let mut set = json!({"intent": "pay", "requested_at": 5,
            "meta": {"102": "pasted", "105": "theirs", "200": "g", "201": 9, "202": 9}});
        let before = set.clone();
        app.stamp(&mut set, Some((1, 2)));
        assert_eq!(set, before);
        let mut bare = json!({"intent": "pay"});
        app.stamp(&mut bare, Some((1, 2)));
        assert_eq!(bare["requested_at"], 1000);
        assert_eq!(
            (
                &bare["meta"]["102"],
                &bare["meta"]["105"],
                &bare["meta"]["201"]
            ),
            (&json!("typed"), &json!("pay vinay"), &json!(1))
        );
    }

    /// Each `reply` shape runs through `act()`: chat is labelled, a request is a submit,
    /// steps a sequence, a plan one submit at a time with its `if` read first.
    #[test]
    fn reply_shapes_run_through_act() {
        let (w, engine) = UnixStream::pair().unwrap();
        let mut engine = BufReader::new(engine);
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(w, tx, Some("savings".into()));
        app.pipe_reply(&json!({"chat": "hello there"}), vec![]);
        assert!(logged(&app, Who::Model, "hello there"));

        let pay = json!({"intent": "pay", "payees": ["vinay"], "amounts": ["0.01"]});
        app.pipe_reply(&pay, vec![]);
        let ToEngine::Submit { id, request, .. } = sent(&mut engine) else {
            panic!()
        };
        assert_eq!(request["payer"], "savings");
        app.engine(done_ok(id, Value::Null));
        assert!(
            matches!(sent(&mut engine), ToEngine::Hello { .. }),
            "a refresh"
        );

        app.pipe_reply(&json!({"steps": [{"intent": "status"}, pay]}), vec![]);
        let ToEngine::Sequence { id, steps } = sent(&mut engine) else {
            panic!()
        };
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1].request["meta"]["202"], 2);
        app.engine(done_ok(id, Value::Null));
        let _ = sent(&mut engine); // hello

        app.pipe_reply(
            &json!({"plan": [{"if": {"read": "balance", "wallet": null, "op": ">", "value": "1"},
                "then": [pay], "else": []}]}),
            vec![],
        );
        let ToEngine::Submit { id, request, .. } = sent(&mut engine) else {
            panic!()
        };
        assert_eq!(request["intent"], "status");
        app.engine(done_ok(
            id,
            json!({"wallets": [{"name": "savings", "balance_eth": "2"}]}),
        ));
        let ToEngine::Submit { request, .. } = sent(&mut engine) else {
            panic!()
        };
        assert_eq!(request["intent"], "pay");
        assert_eq!(request["meta"]["201"], 1);
    }
}
