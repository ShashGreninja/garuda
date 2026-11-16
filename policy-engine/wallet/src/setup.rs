//! The wallet's own model questions, no model involved: the setup wizard (first run, and
//! `setup models`), the remote confirmation (ENGINE-SOCKET section 4) and hidden key entry.
//! Also the `model …` commands and the status-line badge. Settings live in `models.rs`.

use std::collections::VecDeque;
use std::path::PathBuf;

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use serde_json::json;
use zeroize::Zeroizing;

use crate::models::{self, Cmd, Ref, Settings, label};
use crate::{App, Who};

/// The model settings and any open wallet question about them.
pub struct ModelState {
    /// None until the first-run wizard is done: the pipeline isn't started meanwhile.
    pub settings: Option<Settings>,
    /// `models.json`; None (tests): changes are kept in memory only.
    pub file: Option<PathBuf>,
    pub open: Option<Open>,
    /// The file couldn't be read: it is moved to `models.json.bad` before the next save.
    pub bad: bool,
}

impl ModelState {
    pub fn new() -> ModelState {
        ModelState {
            settings: Some(Settings::default()),
            file: None,
            open: None,
            bad: false,
        }
    }
}

pub struct Open {
    pub q: Question,
    flow: Flow,
}

enum Flow {
    Wizard(Box<Wizard>),
    /// A command's change waiting for the remote confirmation; then what to say.
    Consent(Box<Settings>, String),
    Key(String),
}

pub struct Question {
    text: String,
    lines: Vec<String>,
    input: Input,
    note: Option<String>,
    esc: &'static str,
}

enum Input {
    Choose(Vec<String>, usize),
    /// Typed text and the default an empty Enter takes.
    Text(String, String),
    Secret(Zeroizing<String>),
    Confirm,
    Wait,
}

enum Answer {
    Choice(usize),
    Text(String),
    Secret(Zeroizing<String>),
    Yes(bool),
    Cancel,
}

impl Question {
    fn new(text: String, input: Input) -> Question {
        Question {
            text,
            lines: Vec::new(),
            input,
            note: None,
            esc: "cancel",
        }
    }

    fn choose(text: String, options: &[&str], sel: usize) -> Question {
        let o = options.iter().map(|s| s.to_string()).collect();
        Question::new(text, Input::Choose(o, sel))
    }

    fn key(&mut self, k: KeyCode) -> Option<Answer> {
        Some(match (&mut self.input, k) {
            (_, KeyCode::Esc) => Answer::Cancel,
            (Input::Choose(_, sel), KeyCode::Up) => {
                *sel = sel.saturating_sub(1);
                return None;
            }
            (Input::Choose(o, sel), KeyCode::Down) => {
                *sel = (*sel + 1).min(o.len() - 1);
                return None;
            }
            (Input::Choose(_, sel), KeyCode::Enter) => Answer::Choice(*sel),
            (Input::Choose(o, _), KeyCode::Char(c)) => {
                let d = c.to_digit(10)? as usize;
                (1..=o.len())
                    .contains(&d)
                    .then_some(Answer::Choice(d - 1))?
            }
            (Input::Text(t, _), KeyCode::Char(c)) => {
                t.push(c);
                return None;
            }
            (Input::Secret(t), KeyCode::Char(c)) => {
                t.push(c);
                return None;
            }
            (Input::Text(t, _), KeyCode::Backspace) => {
                t.pop();
                return None;
            }
            (Input::Secret(t), KeyCode::Backspace) => {
                t.pop();
                return None;
            }
            (Input::Text(t, d), KeyCode::Enter) => Answer::Text(match t.trim() {
                "" => d.clone(),
                t => t.to_string(),
            }),
            (Input::Secret(t), KeyCode::Enter) => {
                Answer::Secret(std::mem::replace(t, Zeroizing::new(String::new())))
            }
            (Input::Confirm, KeyCode::Char('y' | 'Y')) => Answer::Yes(true),
            (Input::Confirm, KeyCode::Char('n' | 'N')) => Answer::Yes(false),
            _ => return None,
        })
    }

    fn draw(&self, f: &mut Frame) {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let mut l = vec![Line::styled(self.text.clone(), bold)];
        l.extend(self.lines.iter().map(|x| Line::raw(x.clone())));
        let keys = match &self.input {
            Input::Choose(o, sel) => {
                for (i, x) in o.iter().enumerate() {
                    let mark = if i == *sel { "▸" } else { " " };
                    l.push(Line::raw(format!("{mark} {}. {x}", i + 1)));
                }
                "↑/↓ and Enter, or a number"
            }
            Input::Text(t, d) => {
                l.push(Line::raw(format!("> {t}_   (Enter alone: {d})")));
                "Enter next"
            }
            Input::Secret(t) => {
                l.push(Line::raw(format!("> {}_", "•".repeat(t.chars().count()))));
                "typed hidden · Enter next"
            }
            Input::Confirm => "y yes · n no",
            Input::Wait => "waiting for the pipeline",
        };
        if let Some(n) = &self.note {
            l.push(Line::styled(n.clone(), Style::new().fg(Color::Red)));
        }
        l.push(Line::raw(""));
        l.push(Line::styled(
            format!("{keys} · Esc {}", self.esc),
            Style::new().fg(Color::DarkGray),
        ));
        let inner = (f.area().width.saturating_sub(4).min(100).saturating_sub(2) as usize).max(1);
        let rows: usize = l.iter().map(|x| x.width().max(1).div_ceil(inner)).sum();
        let area = crate::centered(f.area(), rows as u16 + 2);
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(l).wrap(Wrap { trim: false }).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Model settings (the wallet asks) ")
                    .border_style(Style::new().fg(Color::Cyan)),
            ),
            area,
        );
    }
}

/// "Prompts for the P-LLM will be sent to openrouter.ai; …": asked once per role.
fn consent(s: &Settings, r: &str) -> Question {
    let mut q = Question::new(
        format!(
            "Prompts for the {} will be sent to {}; names and addresses are masked first. Allow?",
            label(r),
            s.remote_hosts(r)
        ),
        Input::Confirm,
    );
    q.esc = "no";
    q
}

#[derive(Clone)]
enum Q {
    /// Role, and the fallback instead of the primary.
    Backend(&'static str, bool),
    Model(&'static str, bool),
    Endpoint(&'static str, bool),
    Url(String),
    Key(String),
    OnFail(&'static str),
    Consent(&'static str),
    /// A model didn't answer its test: keep or change.
    Keep,
}

enum Next {
    Ask(Question),
    Ping,
    Save,
    Cancel,
}

/// The wizard: a queue of questions; each answer edits `draft` and may queue more.
pub struct Wizard {
    draft: Settings,
    prev: Option<Settings>,
    first_run: bool,
    queue: VecDeque<Q>,
    cur: Q,
    /// Endpoints whose URL and key were asked this round.
    seen: Vec<String>,
    consents_asked: bool,
    note: Option<String>,
    waiting: Vec<String>,
    failed: bool,
}

impl Wizard {
    fn new(draft: Settings, prev: Option<Settings>, first_run: bool) -> Wizard {
        let mut w = Wizard {
            draft,
            prev,
            first_run,
            queue: VecDeque::new(),
            cur: Q::Keep,
            seen: Vec::new(),
            consents_asked: false,
            note: None,
            waiting: Vec::new(),
            failed: false,
        };
        w.restart();
        w
    }

    fn restart(&mut self) {
        self.queue = models::ROLES
            .into_iter()
            .flat_map(|r| [Q::Backend(r, false), Q::Backend(r, true)])
            .collect();
        self.seen.clear();
        self.consents_asked = false;
        self.draft.remote_ok.clear();
    }

    fn next(&mut self) -> Next {
        if !self.consents_asked && self.queue.is_empty() {
            self.consents_asked = true;
            self.queue = (models::ROLES.into_iter())
                .filter(|r| self.draft.is_remote(r))
                .map(Q::Consent)
                .collect();
        }
        match self.queue.pop_front() {
            Some(q) => {
                self.cur = q;
                let mut q = self.question();
                q.note = self.note.take();
                Next::Ask(q)
            }
            None => Next::Ping,
        }
    }

    fn slot(&mut self, r: &str, fallback: bool) -> &mut Ref {
        let role = self.draft.role_mut(r).expect("a role");
        match fallback {
            false => &mut role.primary,
            true => role.fallback.get_or_insert_with(|| default_ref(r, false)),
        }
    }

    fn question(&self) -> Question {
        let what =
            |r: &str, fb: bool| format!("{} {}", label(r), if fb { "fallback" } else { "primary" });
        let text = |t: String, d: String| Question::new(t, Input::Text(String::new(), d));
        let role = |r: &str| self.draft.role(r).expect("a role");
        let get = |r: &str, fb: bool| {
            let x = role(r);
            if fb {
                x.fallback.clone()
            } else {
                Some(x.primary.clone())
            }
        };
        let mut q = match &self.cur {
            Q::Backend(r, false) => {
                let mut q = Question::choose(
                    format!("{}: where does its model run?", what(r, false)),
                    &[
                        "local: Ollama on this machine",
                        "remote: an OpenAI-compatible endpoint (OpenRouter, Groq, ...)",
                    ],
                    usize::from(role(r).primary.endpoint.is_some()),
                );
                q.lines.push(if *r == "pllm" {
                    "The P-LLM plans what each message asks for.".into()
                } else {
                    "The Q-LLM reads attached files and web pages.".into()
                });
                q
            }
            Q::Backend(r, true) => Question::choose(
                format!("{}: used when the primary fails", what(r, true)),
                &["none", "local", "remote"],
                match &role(r).fallback {
                    None => 0,
                    Some(Ref { endpoint: None, .. }) => 1,
                    Some(_) => 2,
                },
            ),
            Q::Model(r, fb) => text(
                format!("{} model name", what(r, *fb)),
                get(r, *fb).map(|x| x.model).unwrap_or_default(),
            ),
            Q::Endpoint(r, fb) => text(
                format!("{}: a name for its remote endpoint", what(r, *fb)),
                get(r, *fb)
                    .and_then(|x| x.endpoint)
                    .unwrap_or_else(|| "openrouter".into()),
            ),
            Q::Url(n) => text(
                format!("Base URL of {n} (https://, or http:// to this machine)"),
                self.draft
                    .remote
                    .get(n)
                    .map_or(models::OPENROUTER.into(), |e| e.base_url.clone()),
            ),
            Q::Key(n) => {
                let set = self.draft.remote.get(n).is_some_and(|e| !e.key.is_empty());
                let mut q = Question::new(
                    format!("API key for {n}"),
                    Input::Secret(Zeroizing::new(String::new())),
                );
                q.lines.push(if set {
                    "Enter alone keeps the key already set.".into()
                } else {
                    "Enter alone: no key (a local server takes any).".into()
                });
                q
            }
            Q::OnFail(r) => Question::choose(
                format!("When the {} primary fails:", label(r)),
                &[
                    "ask me each time",
                    "use the fallback without asking",
                    "report the failure",
                ],
                ["ask", "auto", "off"]
                    .iter()
                    .position(|x| *x == role(r).on_fail)
                    .unwrap_or(0),
            ),
            Q::Consent(r) => consent(&self.draft, r),
            Q::Keep => Question::choose(
                "Not every model answered its test. Keep these settings?".into(),
                &["keep and save them", "change them"],
                0,
            ),
        };
        q.esc = if self.first_run {
            "later (the mock answers until `setup models`)"
        } else {
            "stop (nothing changes)"
        };
        q
    }

    fn answer(&mut self, a: Answer) -> Next {
        match (&self.cur, &a) {
            (_, Answer::Cancel) => return Next::Cancel,
            (Q::Keep, Answer::Choice(0)) => return Next::Save,
            (Q::Keep, _) => self.restart(),
            (Q::Consent(_), Answer::Yes(false)) => {
                self.note = Some("Not allowed: choose again.".into());
                self.restart();
            }
            _ => {
                if let Err(e) = self.apply(a) {
                    let mut q = self.question();
                    q.note = Some(e);
                    return Next::Ask(q);
                }
            }
        }
        self.next()
    }

    fn apply(&mut self, a: Answer) -> Result<(), String> {
        match (self.cur.clone(), a) {
            (Q::Backend(r, false), Answer::Choice(i)) => {
                let p = &mut self.draft.role_mut(r).expect("a role").primary;
                if p.endpoint.is_some() != (i == 1) {
                    *p = default_ref(r, i == 1);
                }
                self.queue.push_front(Q::Model(r, false));
            }
            (Q::Backend(r, true), Answer::Choice(i)) => {
                let role = self.draft.role_mut(r).expect("a role");
                if i == 0 {
                    role.fallback = None;
                    return Ok(());
                }
                if role.fallback.as_ref().map(|f| f.endpoint.is_some()) != Some(i == 2) {
                    role.fallback = Some(default_ref(r, i == 2));
                }
                self.queue.push_front(Q::OnFail(r));
                self.queue.push_front(Q::Model(r, true));
            }
            (Q::Model(r, fb), Answer::Text(m)) => {
                models::model_ok(&m)?;
                let x = self.slot(r, fb);
                x.model = m;
                if x.endpoint.is_some() {
                    self.queue.push_front(Q::Endpoint(r, fb));
                }
            }
            (Q::Endpoint(r, fb), Answer::Text(n)) => {
                models::name_ok(&n)?;
                self.slot(r, fb).endpoint = Some(n.clone());
                if !self.seen.contains(&n) {
                    self.seen.push(n.clone());
                    self.queue.push_front(Q::Key(n.clone()));
                    self.queue.push_front(Q::Url(n));
                }
            }
            (Q::Url(n), Answer::Text(u)) => {
                let u = models::url(&u, "the URL", false)?;
                let e = self.draft.remote.entry(n).or_insert(models::Endpoint {
                    base_url: String::new(),
                    key: Zeroizing::new(String::new()),
                    timeout: 90.0,
                });
                e.base_url = u;
            }
            (Q::Key(n), Answer::Secret(k)) => {
                if let (false, Some(e)) = (k.trim().is_empty(), self.draft.remote.get_mut(&n)) {
                    e.key = Zeroizing::new(k.trim().to_string());
                }
            }
            (Q::OnFail(r), Answer::Choice(i)) => {
                self.draft.role_mut(r).expect("a role").on_fail = ["ask", "auto", "off"][i].into();
            }
            (Q::Consent(r), Answer::Yes(true)) => self.draft.remote_ok.push(r.into()),
            _ => {}
        }
        Ok(())
    }

    /// Every test answered.
    fn tested(&mut self) -> Next {
        if self.failed {
            self.cur = Q::Keep;
            Next::Ask(self.question())
        } else {
            Next::Save
        }
    }
}

fn default_ref(r: &str, remote: bool) -> Ref {
    Ref {
        model: models::default_model(r, remote),
        endpoint: remote.then(|| "openrouter".into()),
    }
}

impl App {
    /// At startup: the saved settings, or the wizard when there are none (or they're bad).
    pub(crate) fn models_start(&mut self, file: Option<PathBuf>) {
        let Some(f) = file else {
            return self.say(
                Who::Error,
                "Neither XDG_CONFIG_HOME nor HOME is set: model settings won't be saved.",
            );
        };
        self.models.file = Some(f.clone());
        match models::load(&f) {
            Ok(Some(s)) => {
                self.models.settings = Some(s);
                self.send_models();
                return;
            }
            Ok(None) => {}
            Err(e) => {
                self.say(
                    Who::Error,
                    format!("{e:#}. It is kept as models.json.bad when new settings are saved."),
                );
                self.models.bad = true;
            }
        }
        self.models.settings = None;
        self.start_wizard();
    }

    /// Whether the model settings are in place and no wizard is open. For onboarding (MVP04).
    pub(crate) fn wizard_done(&self) -> bool {
        self.models.settings.is_some()
            && !matches!(
                self.models.open,
                Some(Open {
                    flow: Flow::Wizard(_),
                    ..
                })
            )
    }

    fn start_wizard(&mut self) {
        let prev = self.models.settings.clone();
        let first = prev.is_none();
        let draft = prev.clone().unwrap_or_else(Settings::from_env);
        let mut w = Box::new(Wizard::new(draft, prev, first));
        self.say(
            Who::Note,
            "Model setup: which models plan your messages and read your files.",
        );
        let next = w.next();
        self.wizard_step(w, next);
    }

    fn wizard_step(&mut self, mut w: Box<Wizard>, next: Next) {
        match next {
            Next::Ask(q) => {
                self.models.open = Some(Open {
                    q,
                    flow: Flow::Wizard(w),
                })
            }
            Next::Ping => {
                // Tried with the pipeline before saving: it gets the draft now.
                self.models.settings = Some(w.draft.clone());
                self.send_models();
                w.waiting = self.ping(None, false);
                let fallbacks = models::ROLES
                    .into_iter()
                    .any(|r| (w.draft.role(r)).is_some_and(|x| x.fallback.is_some()));
                if fallbacks && !w.waiting.is_empty() {
                    w.waiting.extend(self.ping(None, true));
                }
                w.failed = false;
                if w.waiting.is_empty() {
                    w.failed = true;
                    let next = w.tested();
                    return self.wizard_step(w, next);
                }
                let mut q = Question::new(
                    "Testing each model with one short call…".into(),
                    Input::Wait,
                );
                q.esc = "stop (nothing changes)";
                self.models.open = Some(Open {
                    q,
                    flow: Flow::Wizard(w),
                });
            }
            Next::Save => {
                if self.commit(w.draft.clone(), "Model settings saved.".into()) {
                    self.after_wizard(w.first_run);
                }
            }
            Next::Cancel => {
                if self.models.settings != w.prev {
                    self.models.settings = w.prev.clone();
                    match w.prev {
                        Some(_) => self.send_models(),
                        // The pipeline started for the test goes until setup is done.
                        None => self.pipe = None,
                    }
                }
                self.say(
                    Who::Note,
                    if w.first_run {
                        "Model setup postponed: the mock answers until you finish `setup models`."
                    } else {
                        "Model settings unchanged."
                    },
                );
            }
        }
    }

    /// A key while a wallet question is open.
    pub(crate) fn setup_key(&mut self, k: KeyCode) {
        let Some(open) = &mut self.models.open else {
            return;
        };
        let Some(a) = open.q.key(k) else { return };
        let Some(open) = self.models.open.take() else {
            return;
        };
        match (open.flow, a) {
            (Flow::Wizard(mut w), a) => {
                let next = w.answer(a);
                self.wizard_step(w, next);
            }
            (Flow::Consent(mut s, done), Answer::Yes(true)) => {
                if let Some(r) = s.unconfirmed().first() {
                    s.remote_ok.push(r.to_string());
                }
                self.commit(*s, done);
            }
            (Flow::Consent(..), _) => self.say(Who::Note, "Not changed: no remote model."),
            (Flow::Key(name), Answer::Secret(key)) => {
                let Some(mut s) = self.models.settings.clone() else {
                    return;
                };
                if let Some(e) = s.remote.get_mut(&name) {
                    e.key = Zeroizing::new(key.trim().to_string());
                }
                let state = if key.trim().is_empty() {
                    "removed"
                } else {
                    "set"
                };
                self.commit(s, format!("remote {name}: key {state}"));
            }
            (Flow::Key(_), _) => self.say(Who::Note, "The key is unchanged."),
        }
    }

    /// A paste into an open text or key question. True when one took it.
    pub(crate) fn setup_paste(&mut self, text: &str) -> bool {
        let Some(open) = &mut self.models.open else {
            return false;
        };
        let text = text.trim_end_matches(['\r', '\n']);
        match &mut open.q.input {
            Input::Text(t, _) => t.push_str(text),
            Input::Secret(t) => t.push_str(text),
            _ => {}
        }
        true
    }

    /// The pipeline answered a `ping` (or refused it): the wizard's test goes on.
    pub(crate) fn setup_pong(&mut self, re: &str, ok: bool) {
        let Some(Open {
            flow: Flow::Wizard(w),
            ..
        }) = &mut self.models.open
        else {
            return;
        };
        let Some(i) = w.waiting.iter().position(|x| x == re) else {
            return;
        };
        w.waiting.remove(i);
        w.failed |= !ok;
        if !w.waiting.is_empty() {
            return;
        }
        if let Some(Open {
            flow: Flow::Wizard(mut w),
            ..
        }) = self.models.open.take()
        {
            let next = w.tested();
            self.wizard_step(w, next);
        }
    }

    /// `model …` and `setup models`. False when `text` is neither.
    pub(crate) fn model_command(&mut self, text: &str) -> bool {
        let Some(cmd) = models::parse(text) else {
            return false;
        };
        let cmd = match cmd {
            Ok(c) => c,
            Err(usage) => {
                self.say(Who::Error, usage);
                return true;
            }
        };
        if cmd == Cmd::Setup {
            self.start_wizard();
            return true;
        }
        let Some(mut s) = self.models.settings.clone() else {
            self.say(Who::Error, "Finish `setup models` first.");
            return true;
        };
        match cmd {
            Cmd::Show => {
                let file = self
                    .models
                    .file
                    .as_ref()
                    .map_or("kept in memory only".into(), |f| {
                        format!("saved in {}", f.display())
                    });
                self.say(Who::Wallet, format!("{}\n{file}", s.describe()));
            }
            Cmd::Ping(role, fallback) => {
                self.ping(role, fallback);
            }
            Cmd::Key(name) if !s.remote.contains_key(&name) => self.say(
                Who::Error,
                format!("No remote endpoint {name}: model remote {name} url <https-url> first."),
            ),
            Cmd::Key(name) => {
                let mut q = Question::new(
                    format!("API key for {name} (Enter alone removes it)"),
                    Input::Secret(Zeroizing::new(String::new())),
                );
                q.esc = "keep the key as it is";
                self.models.open = Some(Open {
                    q,
                    flow: Flow::Key(name),
                });
            }
            other => match s.apply(other) {
                Ok(done) => {
                    self.commit(s, done);
                }
                Err(e) => self.say(Who::Error, e),
            },
        }
        true
    }

    /// Validates, asks the remote confirmation if a role needs it, saves, sends `config`.
    fn commit(&mut self, mut s: Settings, done: String) -> bool {
        // Consent goes with the last remote model of a role: going back asks again.
        let still: Vec<String> = (s.remote_ok.iter())
            .filter(|r| s.is_remote(r))
            .cloned()
            .collect();
        s.remote_ok = still;
        if let Err(e) = s.check() {
            self.say(Who::Error, format!("Not saved: {e}"));
            return false;
        }
        if let Some(r) = s.unconfirmed().first() {
            let q = consent(&s, r);
            self.models.open = Some(Open {
                q,
                flow: Flow::Consent(Box::new(s), done),
            });
            return false;
        }
        if let Some(f) = self.models.file.clone() {
            if self.models.bad {
                let _ = std::fs::rename(&f, f.with_extension("json.bad"));
                self.models.bad = false;
            }
            if let Err(e) = s.save(&f) {
                self.say(Who::Error, format!("{e:#}"));
                return false;
            }
        }
        self.models.settings = Some(s);
        self.send_models();
        self.say(Who::Note, done);
        true
    }

    /// The settings as `config`, to the child (restarted if it needs another port).
    fn send_models(&mut self) {
        let Some(s) = &self.models.settings else {
            return;
        };
        let safety = self.config["safety"].as_str().unwrap_or("medium");
        let c = s.to_config(safety, &self.config["default_payer"]);
        self.set_config(c);
    }

    /// A `ui fallback` answered always (`auto`) or never (`off`): saved for that role.
    pub(crate) fn persist_on_fail(&mut self, role: &str, auto: bool) {
        let Some(mut s) = self.models.settings.clone() else {
            return;
        };
        let Some(r) = s.role_mut(role) else { return };
        r.on_fail = if auto { "auto" } else { "off" }.into();
        let done = format!(
            "{} on_fail saved: {}",
            label(role),
            if auto { "auto" } else { "off" }
        );
        self.commit(s, done);
    }

    /// Sends `ping` for the role (both when None), primary or fallback. Returns the ids.
    fn ping(&mut self, role: Option<&'static str>, fallback: bool) -> Vec<String> {
        let Some(s) = &self.models.settings else {
            return Vec::new();
        };
        let roles: Vec<&str> = (models::ROLES.into_iter())
            .filter(|r| role.is_none_or(|x| x == *r))
            .filter(|r| !fallback || s.role(r).is_some_and(|x| x.fallback.is_some()))
            .collect();
        if roles.is_empty() {
            self.say(Who::Note, "No fallback is set.");
            return Vec::new();
        }
        if !self.pipe_ready() {
            self.say(
                Who::Error,
                "The pipeline isn't running, so no model can be tested.",
            );
            return Vec::new();
        }
        let which = if fallback { "fallback" } else { "primary" };
        let mut ids = Vec::new();
        for r in roles {
            self.say(Who::Note, format!("testing the {} {which}…", label(r)));
            let id = self.id();
            self.pipe_send(json!({"type": "ping", "id": id, "role": r, "which": which}));
            ids.push(id);
        }
        ids
    }

    /// The status line's model part: red where a role may go remote.
    pub(crate) fn model_badge(&self) -> Vec<Span<'static>> {
        let Some(s) = &self.models.settings else {
            return vec![Span::raw(" · models: not set (setup models)")];
        };
        models::ROLES
            .into_iter()
            .map(|r| {
                let (text, remote) = s.badge(r);
                let style = if remote {
                    Style::new().fg(Color::White).bg(Color::Red)
                } else {
                    Style::new()
                };
                Span::styled(format!(" · {text}"), style)
            })
            .collect()
    }

    pub(crate) fn draw_setup(&self, f: &mut Frame) {
        if let Some(o) = &self.models.open {
            o.q.draw(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ev;
    use ratatui::crossterm::event::KeyEvent;
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;
    use std::time::Duration;

    fn app() -> (App, mpsc::Receiver<Ev>, BufReader<UnixStream>, PathBuf) {
        let (w, engine) = UnixStream::pair().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(w, tx, Some("savings".into()));
        let dir = std::env::temp_dir().join(format!(
            "wallet-setup-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        app.models.file = Some(dir.join("wallet/models.json"));
        (app, rx, BufReader::new(engine), dir)
    }

    fn rand_suffix() -> u32 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    }

    fn with_fake(app: &mut App) {
        let mut cmd = std::process::Command::new("python3");
        cmd.arg("-I").arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fake_pipeline.py"
        ));
        app.adopt(cmd, json!({"type": "ready", "network": "anvil"}))
            .unwrap();
        // Its sandbox would allow these: config changes don't restart it.
        app.pipe.as_mut().unwrap().ports = vec![443, 8787, 11434];
    }

    fn pump(app: &mut App, rx: &mpsc::Receiver<Ev>, done: impl Fn(&App) -> bool) {
        while !done(app) {
            let ev = rx
                .recv_timeout(Duration::from_secs(20))
                .expect("the fake pipeline went quiet");
            app.handle(ev);
        }
    }

    fn keys(app: &mut App, keys: &str) {
        for c in keys.chars() {
            let k = match c {
                '\n' => KeyCode::Enter,
                '↓' => KeyCode::Down,
                c => KeyCode::Char(c),
            };
            app.key(KeyEvent::from(k)).unwrap();
        }
    }

    fn typed(app: &mut App, text: &str) {
        app.input = text.into();
        app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
    }

    fn logged(app: &App, text: &str) -> bool {
        app.log.iter().any(|(_, t)| t.contains(text))
    }

    fn asking(app: &App, text: &str) -> bool {
        app.models
            .open
            .as_ref()
            .is_some_and(|o| o.q.text.contains(text))
    }

    /// The first run: no file, so the wizard opens and the pipeline waits; scripted keys
    /// pick a local P-LLM with a remote fallback and a local Q-LLM, allow the remote, the
    /// fake pipeline answers both pings, and the settings are saved and sent.
    #[test]
    fn the_wizard_sets_up_the_models() {
        let (mut app, rx, _engine, dir) = app();
        let file = app.models.file.clone();
        app.models_start(file.clone());
        assert!(app.models.settings.is_none() && !app.wizard_done());
        assert!(!app.pipe_ready(), "no pipeline before the models are set");
        assert!(asking(&app, "P-LLM primary"));
        // A fresh engine answered before the wizard ended: onboarding waits for it.
        app.last_ready = Some(json!({"password_set": false, "payers": []}));
        app.maybe_start_onboarding();
        assert_eq!(
            app.onboard.step, None,
            "no onboarding while the wizard is open"
        );
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let screen: String = (t.backend().buffer().content().iter())
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("the wallet asks") && screen.contains("models: not set"));
        // P-LLM: local, model "qwen-test"; fallback remote, default model, endpoint
        // openrouter, default URL, a key; on_fail ask.
        keys(&mut app, "1qwen-test\n3\n\n\nsk-or-TOPSECRET\n1");
        // Q-LLM: local, default model, no fallback.
        keys(&mut app, "1\n1");
        assert!(asking(
            &app,
            "Prompts for the P-LLM will be sent to openrouter.ai"
        ));
        keys(&mut app, "n");
        assert!(asking(&app, "P-LLM primary"), "refused: back to the start");
        // Again with the answers as defaults, then allowed.
        keys(&mut app, "\n\n\n\n\n\n\n\n\n\n\n");
        assert!(asking(&app, "Prompts for the P-LLM"));
        with_fake(&mut app);
        keys(&mut app, "y");
        assert!(asking(&app, "Testing"));
        pump(&mut app, &rx, |a| a.models.open.is_none());
        assert!(app.wizard_done());
        assert!(logged(&app, "Model settings saved."));
        assert!(
            app.onboard.step.is_some(),
            "the wizard hands over to onboarding"
        );
        let s = models::load(file.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(s.pllm.primary.model, "qwen-test");
        assert_eq!(
            s.pllm.fallback.as_ref().unwrap().endpoint.as_deref(),
            Some("openrouter")
        );
        assert_eq!(s.pllm.on_fail, "ask");
        assert_eq!(s.remote["openrouter"].key.as_str(), "sk-or-TOPSECRET");
        assert_eq!(s.remote_ok, ["pllm"]);
        assert!(s.qllm.fallback.is_none());
        assert_eq!(app.config["pllm"]["primary"]["model"], "qwen-test");
        assert!(!app.log.iter().any(|(_, t)| t.contains("TOPSECRET")));
        // Both pings went to the fake and were answered.
        assert!(logged(&app, "local qwen-test: fine"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A model that fails its test: keep or change.
    #[test]
    fn a_failed_test_asks_keep_or_change() {
        let (mut app, rx, _engine, dir) = app();
        with_fake(&mut app);
        typed(&mut app, "setup models");
        keys(&mut app, "1bad-model\n1");
        keys(&mut app, "1\n1");
        pump(&mut app, &rx, |a| asking(a, "Keep these settings?"));
        keys(&mut app, "1");
        assert!(logged(&app, "Model settings saved."));
        assert_eq!(
            app.models.settings.as_ref().unwrap().pllm.primary.model,
            "bad-model"
        );
        // Esc on a rerun changes nothing.
        typed(&mut app, "setup models");
        app.key(KeyEvent::from(KeyCode::Esc)).unwrap();
        assert!(logged(&app, "Model settings unchanged."));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `model …` commands: a remote role is asked about first; refusing changes nothing.
    /// The key is typed hidden. `ui fallback` always/never is saved.
    #[test]
    fn commands_confirm_remote_and_save() {
        let (mut app, rx, _engine, dir) = app();
        with_fake(&mut app);
        let file = app.models.file.clone().unwrap();
        typed(&mut app, "model qllm remote:m");
        assert!(logged(&app, "isn't set"));
        typed(
            &mut app,
            "model remote openrouter url https://openrouter.ai/api/v1",
        );
        typed(&mut app, "model remote openrouter key");
        keys(&mut app, "sk-HIDDEN\n");
        assert_eq!(
            models::load(&file).unwrap().unwrap().remote["openrouter"]
                .key
                .as_str(),
            "sk-HIDDEN"
        );
        typed(&mut app, "model qllm remote:meta/x");
        assert!(asking(
            &app,
            "Prompts for the Q-LLM will be sent to openrouter.ai"
        ));
        keys(&mut app, "n");
        assert!(logged(&app, "Not changed"));
        assert!(
            models::load(&file)
                .unwrap()
                .unwrap()
                .qllm
                .primary
                .endpoint
                .is_none()
        );
        typed(&mut app, "model qllm remote:meta/x");
        keys(&mut app, "y");
        let s = models::load(&file).unwrap().unwrap();
        assert_eq!(s.qllm.primary.model, "meta/x");
        assert_eq!(s.remote_ok, ["qllm"]);
        assert_eq!(app.config["qllm"]["primary"]["backend"], "remote");
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 20)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let screen: String = t
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("qLLM: remote openrouter"), "{screen}");
        // Back to local: the consent goes with it.
        typed(&mut app, "model qllm local:qwen2.5:7b");
        assert!(models::load(&file).unwrap().unwrap().remote_ok.is_empty());
        typed(&mut app, "model");
        assert!(logged(&app, "key set") && !logged(&app, "sk-HIDDEN"));
        typed(&mut app, "model pllm fallback local:small");
        typed(&mut app, "model pllm on_fail ask");
        app.persist_on_fail("pllm", true);
        assert_eq!(models::load(&file).unwrap().unwrap().pllm.on_fail, "auto");
        typed(&mut app, "model ping pllm fallback");
        pump(&mut app, &rx, |a| logged(a, "local small: fine"));
        typed(&mut app, "model local host http://10.0.0.1:11434");
        assert!(logged(&app, "must be http://127.0.0.1"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_bad_file_is_kept_aside() {
        let (mut app, _rx, _engine, dir) = app();
        let file = app.models.file.clone().unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, r#"{"pllm": {}, "qllm": {}}"#).unwrap();
        app.models_start(Some(file.clone()));
        assert!(app.models.settings.is_none() && asking(&app, "P-LLM primary"));
        keys(&mut app, "1\n1");
        keys(&mut app, "1\n1");
        // No pipeline here: the test can't run, so keep them.
        assert!(asking(&app, "Keep these settings?"));
        keys(&mut app, "1");
        assert!(file.with_extension("json.bad").exists());
        assert!(models::load(&file).unwrap().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
