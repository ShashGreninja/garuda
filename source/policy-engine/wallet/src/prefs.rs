//! The F6 overview and its payment and model cards. Only an explicit user action applies
//! a preference, and the daemon still owns confirmation and password checks for its settings.

use std::borrow::Cow;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::models::{self, Role};
use crate::{App, Click, Ev, look};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Privacy {
    Regular,
    Enhanced,
    Maximum,
}

impl Privacy {
    const ALL: [Self; 3] = [Self::Regular, Self::Enhanced, Self::Maximum];

    fn label(self) -> &'static str {
        match self {
            Self::Regular => "Regular",
            Self::Enhanced => "Enhanced",
            Self::Maximum => "Maximum",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Self::Regular => "Connect directly to providers and the network.",
            Self::Enhanced => "Use Tor for chain traffic and remote model calls.",
            Self::Maximum => "Use Tor for chain traffic and zkAPI over Tor for remote models.",
        }
    }

    pub fn from_settings(zkapi: bool, chain_tor: bool, model_tor: bool) -> Self {
        if zkapi {
            Self::Maximum
        } else if chain_tor || model_tor {
            Self::Enhanced
        } else {
            Self::Regular
        }
    }

    pub fn max_with_tor(self) -> Self {
        if self == Self::Maximum {
            self
        } else {
            Self::Enhanced
        }
    }

    pub fn tor(self) -> bool {
        self != Self::Regular
    }
}

pub(crate) const DOCUMENT_FILTERING_FILE: &str = "document-filtering.json";
pub(crate) const DOCUMENT_FILTERING_ROW: usize = 1;
const ASSISTANT_READS_ROW: usize = 2;
const PLANNER_ROW: usize = 3;
const EXTRACTOR_ROW: usize = 4;
const PAYMENT_PREFERENCES_ROW: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DocumentFiltering {
    Regular,
    #[default]
    Enhanced,
    Maximum,
}

impl DocumentFiltering {
    const ALL: [Self; 3] = [Self::Regular, Self::Enhanced, Self::Maximum];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Regular => "Regular",
            Self::Enhanced => "Enhanced",
            Self::Maximum => "Maximum",
        }
    }

    pub(crate) fn level(self) -> &'static str {
        match self {
            Self::Regular => "easy",
            Self::Enhanced => "medium",
            Self::Maximum => "hard",
        }
    }

    pub(crate) fn from_level(level: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.level() == level)
    }

    pub(crate) fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.label().eq_ignore_ascii_case(label))
    }

    fn help(self) -> &'static str {
        match self {
            Self::Regular => {
                "Reports suspicious content without asking. Blocks on strong warning signs."
            }
            Self::Enhanced => "May ask before using the remaining content.",
            Self::Maximum => "Blocks suspicious content at a lower threshold.",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Overview,
    Payments,
}

#[derive(Default)]
pub struct Prefs {
    page: Page,
    row: usize,
    staged: Option<String>,
    pub settings: Value,
    model: Option<ModelDraft>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Provider,
    Local,
    Url,
    Model,
    Key,
    Review,
}

struct ModelDraft {
    role: usize,
    value: Role,
    step: Step,
    pick: usize,
    text: Zeroizing<String>,
    key: Zeroizing<String>,
    local_id: Option<String>,
    installed: Vec<String>,
    manual: bool,
    private: bool,
    note: Option<String>,
}

const PAYMENT: [&str; 6] = [
    "Batching",
    "Recurring payments",
    "Stuck-payment alerts",
    "Speed-up fee limit",
    "Unsaved payees",
    "Waiting period for new payees",
];
const PAYMENT_OPTIONS: [&[(&str, &str)]; PAYMENT.len()] = [
    &[
        ("ask", "Ask each time"),
        ("A", "Send payments separately"),
        ("B", "One batch · all succeed or all fail"),
        (
            "B.1",
            "Batch in groups · each group succeeds or fails together",
        ),
        (
            "B.2",
            "Batch in groups · failed payments are refunded individually",
        ),
    ],
    &[
        ("ask", "Ask each time"),
        ("7702", "Smart-account schedule (EIP-7702)"),
        (
            "batch_payer",
            "Fund a contract for scheduled payments (BatchPayer)",
        ),
    ],
    &[
        ("on", "On · ask when a payment gets stuck"),
        ("off", "Off · skip prompts for stuck payments"),
    ],
    &[
        ("economy", "2× the original maximum fee"),
        ("normal", "4× the original maximum fee"),
        ("express", "8× the original maximum fee"),
    ],
    &[
        ("allow", "Allow payments to unsaved payees"),
        ("password", "Require the policy password"),
        ("block", "Pay saved payees only"),
    ],
    &[
        ("0", "Off"),
        ("1", "1 hour"),
        ("6", "6 hours"),
        ("24", "24 hours"),
        ("48", "48 hours"),
        ("168", "7 days"),
    ],
];

impl App {
    pub fn open_prefs(&mut self, row: usize) {
        self.popup_scroll.set(None);
        self.prefs = Some(Prefs {
            row: row.min(PAYMENT_PREFERENCES_ROW),
            ..Prefs::default()
        });
        self.refresh();
    }

    pub(crate) fn document_filtering(&self) -> DocumentFiltering {
        self.config["safety"]
            .as_str()
            .and_then(DocumentFiltering::from_level)
            .unwrap_or_default()
    }

    pub(crate) fn change_document_filtering(&mut self, mode: DocumentFiltering) {
        if self.thinking {
            return self.flash("Finish the current request before changing filtering.");
        }
        let level = serde_json::json!(mode.level());
        if let Some(dir) = self.models.dir.as_deref()
            && let Err(error) =
                crate::zkapi::write_private_json(dir, DOCUMENT_FILTERING_FILE, &level)
        {
            return self.flash(format!("Could not save filtering. {error}"));
        }
        self.config["safety"] = level;
        if self.pipe.is_some() {
            let id = self.id();
            self.pipe_send(serde_json::json!({"type": "safety", "id": id, "level": mode.level()}));
        }
        self.flash(if self.models.dir.is_some() {
            format!("Filtering set to {}.", mode.label())
        } else {
            format!("Filtering set to {} for this session.", mode.label())
        });
    }

    pub(crate) fn privacy(&self) -> Privacy {
        Privacy::from_settings(
            self.zkapi_mode.enabled(),
            self.ready.as_ref().is_some_and(|ready| ready.tor),
            self.models.models.tor,
        )
    }

    pub(crate) fn chain_privacy_pending(&self) -> bool {
        self.privacy().tor() && self.ready.as_ref().is_some_and(|ready| !ready.tor)
    }

    fn payment_value(&self, row: usize) -> Cow<'_, str> {
        let settings = self.prefs.as_ref().map(|p| &p.settings);
        let text = |key: &str, default| settings.and_then(|s| s[key].as_str()).unwrap_or(default);
        match row {
            0 => text("batch_mode", "ask"),
            1 => text("recurring_method", "ask"),
            2 if self.ready.as_ref().is_some_and(|r| !r.watchdog) => "off",
            2 => "on",
            3 => text("speedup_limit", "normal"),
            4 => text("unsaved_payees", ""),
            5 => {
                return settings
                    .and_then(|s| s["payee_cooloff_hours"].as_u64())
                    .map_or(Cow::Borrowed(""), |hours| Cow::Owned(hours.to_string()));
            }
            _ => "",
        }
        .into()
    }

    fn overview_len(&self) -> usize {
        PAYMENT_PREFERENCES_ROW + 1 + usize::from(self.privacy() == Privacy::Maximum)
    }

    fn pref_choices(&self, page: Page, row: usize) -> Vec<&'static str> {
        match (page, row) {
            (Page::Payments, row) => PAYMENT_OPTIONS[row]
                .iter()
                .map(|(value, _)| *value)
                .collect(),
            (Page::Overview, 0) => Privacy::ALL.iter().map(|p| p.label()).collect(),
            (Page::Overview, DOCUMENT_FILTERING_ROW) => {
                DocumentFiltering::ALL.iter().map(|m| m.label()).collect()
            }
            (Page::Overview, ASSISTANT_READS_ROW) => vec!["On", "Off"],
            (Page::Overview, PLANNER_ROW | EXTRACTOR_ROW) => vec!["Local", "Remote"],
            _ => Vec::new(),
        }
    }

    fn overview_value(&self, row: usize) -> &str {
        match row {
            0 => self.privacy().label(),
            DOCUMENT_FILTERING_ROW => self.document_filtering().label(),
            ASSISTANT_READS_ROW if self.assistant_reads => "On",
            ASSISTANT_READS_ROW => "Off",
            PLANNER_ROW | EXTRACTOR_ROW if self.model_role(row - PLANNER_ROW).is_remote() => {
                "Remote"
            }
            PLANNER_ROW | EXTRACTOR_ROW => "Local",
            _ => "",
        }
    }

    fn model_role(&self, role: usize) -> &Role {
        self.models
            .models
            .role(role)
            .unwrap_or(&self.models.models.planner)
    }

    pub fn stage_pref(&mut self, name: &str, value: &str) {
        if let Some(row) = [
            "batch_mode",
            "recurring_method",
            "watchdog",
            "speedup_limit",
            "unsaved_payees",
            "payee_cooloff_hours",
        ]
        .iter()
        .position(|key| *key == name)
            && let Some((code, _)) = PAYMENT_OPTIONS[row]
                .iter()
                .find(|(code, _)| code.eq_ignore_ascii_case(value))
        {
            self.open_prefs(0);
            if let Some(p) = &mut self.prefs {
                p.page = Page::Payments;
                p.row = row;
                p.staged = Some((*code).into());
            }
            return;
        }
        match name {
            "default_wallet" => {
                if let Some(index) = self
                    .payers
                    .iter()
                    .position(|payer| payer.eq_ignore_ascii_case(value))
                {
                    self.menu = Some((crate::Menu::Wallet, index));
                }
            }
            "planner_provider" | "extractor_provider" | "planner_model" | "extractor_model" => {
                let role = usize::from(name.starts_with("extractor"));
                let provider = models::provider(value).filter(|_| name.ends_with("provider"));
                let remote = provider
                    .map_or_else(|| self.model_role(role).is_remote(), |p| p.name != "ollama");
                self.open_prefs(PLANNER_ROW + role);
                self.open_model(role, remote);
                if let Some(model) = self.prefs.as_mut().and_then(|p| p.model.as_mut()) {
                    if let Some(provider) = provider
                        && model.step == Step::Provider
                        && let Some(i) = remote_providers().position(|p| p.name == provider.name)
                    {
                        model.pick = i;
                    } else if name.ends_with("model") && value.chars().count() <= 200 {
                        model.step = if remote { Step::Model } else { Step::Local };
                        model.manual = !remote;
                        model.text = Zeroizing::new(value.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    pub fn prefs_pick(&mut self, row: usize, index: usize) {
        let Some(page) = self.prefs.as_ref().map(|p| p.page) else {
            return;
        };
        let choices = self.pref_choices(page, row);
        if let Some(value) = choices.get(index)
            && let Some(p) = &mut self.prefs
        {
            p.row = row;
            p.staged = Some((*value).into());
        }
    }

    pub fn prefs_click(&mut self, row: Option<usize>) {
        let Some(p) = self.prefs.as_mut() else { return };
        if let Some(model) = p.model.as_mut() {
            if let Some(row) = row {
                model.pick = row;
                self.model_key(KeyCode::Enter);
            }
            return;
        }
        if let Some(row) = row {
            if p.row != row {
                p.row = row;
                p.staged = None;
            }
            self.prefs_key(KeyEvent::from(KeyCode::Enter));
        } else {
            self.prefs = None;
        }
    }

    pub fn prefs_paste(&mut self, text: &str) {
        if let Some(m) = self.prefs.as_mut().and_then(|p| p.model.as_mut())
            && (matches!(m.step, Step::Url | Step::Model | Step::Key)
                || m.step == Step::Local && m.manual)
        {
            let left = 1024usize.saturating_sub(m.text.len());
            m.text.extend(text.trim().chars().take(left));
        }
    }

    pub fn prefs_key(&mut self, key: KeyEvent) -> bool {
        if matches!(key.code, KeyCode::Up | KeyCode::Down | KeyCode::Esc) {
            self.popup_scroll.set(None);
        }
        let Some(p) = self.prefs.as_ref() else {
            return true;
        };
        if p.model.is_some() {
            self.model_key(key.code);
            return true;
        }
        let (page, row) = (p.page, p.row);
        let current = if page == Page::Payments {
            self.payment_value(row).into_owned()
        } else {
            self.overview_value(row).to_owned()
        };
        let limit = if page == Page::Payments {
            PAYMENT.len()
        } else {
            self.overview_len()
        };
        let choices = self.pref_choices(page, row);
        let Some(p) = self.prefs.as_mut() else {
            return true;
        };
        match key.code {
            KeyCode::F(6) => self.prefs = None,
            KeyCode::F(7) => {
                self.prefs = None;
                self.zk_open();
            }
            KeyCode::Esc if page == Page::Payments => {
                p.page = Page::Overview;
                p.row = PAYMENT_PREFERENCES_ROW;
                p.staged = None;
            }
            KeyCode::Esc => self.prefs = None,
            KeyCode::Up | KeyCode::Down => {
                p.row = if key.code == KeyCode::Up {
                    row.saturating_sub(1)
                } else {
                    (row + 1).min(limit - 1)
                };
                p.staged = None;
            }
            KeyCode::Left | KeyCode::Right if !choices.is_empty() => {
                let picked = p.staged.as_deref().unwrap_or(&current);
                let index = choices.iter().position(|v| *v == picked).unwrap_or(0);
                let next = if key.code == KeyCode::Left {
                    index + choices.len() - 1
                } else {
                    index + 1
                };
                p.staged = Some(choices[next % choices.len()].into());
            }
            KeyCode::Enter => {
                let value = p.staged.take();
                match (page, row, value) {
                    (Page::Payments, row, Some(v)) => {
                        let command = [
                            "batch mode",
                            "recurring method",
                            "watchdog",
                            "speedup limit",
                            "unsaved payees",
                            "payee cooloff",
                        ][row];
                        return self.run_command(&format!("{command} {v}"));
                    }
                    (Page::Overview, 0, Some(v)) => {
                        if let Some(mode) = Privacy::ALL.into_iter().find(|p| p.label() == v) {
                            self.request_privacy(mode);
                        }
                    }
                    (Page::Overview, DOCUMENT_FILTERING_ROW, Some(v)) => {
                        if let Some(mode) = DocumentFiltering::from_label(&v) {
                            self.change_document_filtering(mode);
                        }
                    }
                    (Page::Overview, ASSISTANT_READS_ROW, v) => {
                        self.change_assistant_reads(v.map_or(!self.assistant_reads, |v| v == "On"))
                    }
                    (Page::Overview, PLANNER_ROW | EXTRACTOR_ROW, v) => {
                        let role = row - PLANNER_ROW;
                        let remote =
                            v.map_or_else(|| self.model_role(role).is_remote(), |v| v == "Remote");
                        self.open_model(role, remote);
                    }
                    (Page::Overview, PAYMENT_PREFERENCES_ROW, _) => {
                        p.page = Page::Payments;
                        p.row = 0;
                        self.refresh();
                    }
                    (Page::Overview, _, _) if row > PAYMENT_PREFERENCES_ROW => {
                        self.prefs = None;
                        self.zk_open();
                    }
                    _ => self.flash("Choose a value with Left or Right, then press Enter."),
                }
            }
            _ => {}
        }
        true
    }

    fn open_model(&mut self, role: usize, remote: bool) {
        let current = self.model_role(role);
        let value = if current.is_remote() == remote {
            current.clone()
        } else {
            Role::of(models::provider(if remote { "openrouter" } else { "ollama" }).unwrap())
        };
        let private = remote && self.privacy() == Privacy::Maximum;
        let step = if !remote {
            Step::Local
        } else if private {
            Step::Model
        } else {
            Step::Provider
        };
        let pick = remote_providers()
            .position(|p| p.name == value.provider)
            .unwrap_or(0);
        let local_id = (!remote).then(|| self.id());
        let draft = ModelDraft {
            role,
            step,
            pick,
            private,
            local_id: local_id.clone(),
            value,
            text: Zeroizing::new(String::new()),
            key: Zeroizing::new(String::new()),
            installed: Vec::new(),
            manual: false,
            note: None,
        };
        if let Some(p) = &mut self.prefs {
            p.model = Some(draft);
        }
        if let Some(id) = local_id {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let names = discover_local_models();
                let _ = tx.send(Ev::Ollama(id, names));
            });
        } else if private && let Some(m) = self.prefs.as_mut().and_then(|p| p.model.as_mut()) {
            m.text = Zeroizing::new(m.value.model.clone());
        }
    }

    pub fn prefs_local_models(&mut self, id: &str, mut names: Vec<String>) {
        if let Some(m) = self.prefs.as_mut().and_then(|p| p.model.as_mut())
            && m.local_id.as_deref() == Some(id)
        {
            m.local_id = None;
            names.sort();
            names.dedup();
            m.pick = names.iter().position(|n| *n == m.value.model).unwrap_or(0);
            m.installed = names;
            if m.installed.is_empty() && m.step == Step::Local && !m.manual {
                m.manual = true;
                m.text = Zeroizing::new(m.value.model.clone());
                m.note = Some("No installed models found. Enter an Ollama model name.".into());
            }
        }
    }

    fn model_key(&mut self, key: KeyCode) {
        let Some(mut draft) = self.prefs.as_mut().and_then(|p| p.model.take()) else {
            return;
        };
        if matches!(key, KeyCode::Esc | KeyCode::F(6)) {
            return;
        }
        let finished = match draft.step {
            Step::Provider => {
                let count = remote_providers().count();
                if let KeyCode::Up | KeyCode::Down = key {
                    move_pick(&mut draft.pick, key, count);
                } else if key == KeyCode::Enter
                    && let Some(provider) = remote_providers().nth(draft.pick)
                {
                    if draft.value.provider != provider.name {
                        draft.value = Role::of(provider);
                    }
                    if provider.name == "custom" {
                        draft.step = Step::Url;
                        draft.text = Zeroizing::new(draft.value.url.clone());
                    } else {
                        draft.step = Step::Model;
                        draft.text = Zeroizing::new(draft.value.model.clone());
                    }
                }
                false
            }
            Step::Local if !draft.manual => {
                if let KeyCode::Up | KeyCode::Down = key {
                    move_pick(&mut draft.pick, key, draft.installed.len() + 1);
                } else if key == KeyCode::Enter {
                    if let Some(name) = draft.installed.get(draft.pick) {
                        draft.value.model = name.clone();
                        draft.step = Step::Review;
                    } else {
                        draft.manual = true;
                        draft.text = Zeroizing::new(draft.value.model.clone());
                    }
                }
                false
            }
            Step::Review if key == KeyCode::Enter => match self.save_model_draft(&draft) {
                Ok(()) => true,
                Err(error) => {
                    draft.note = Some(format!("Could not save: {error}"));
                    false
                }
            },
            Step::Review => false,
            _ if key == KeyCode::Enter => {
                let text = std::mem::take(&mut draft.text);
                let value = text.trim();
                draft.note = None;
                match draft.step {
                    Step::Url => match models::url(
                        value.trim_end_matches("/chat/completions"),
                        "the URL",
                        false,
                    ) {
                        Ok(url) => {
                            draft.value.url = url;
                            draft.step = Step::Model;
                            draft.text = Zeroizing::new(draft.value.model.clone());
                        }
                        Err(error) => draft.note = Some(error),
                    },
                    Step::Local | Step::Model
                        if value.is_empty() || value.chars().count() > 200 =>
                    {
                        draft.note =
                            Some("Enter a model name between 1 and 200 characters.".into());
                    }
                    Step::Local | Step::Model => {
                        draft.value.model = value.into();
                        draft.step = if draft.value.is_remote() && !draft.private {
                            Step::Key
                        } else {
                            Step::Review
                        };
                    }
                    Step::Key => {
                        let saved = self
                            .models
                            .dir
                            .as_deref()
                            .and_then(|dir| models::key(dir, &draft.value.provider))
                            .is_some();
                        if value.is_empty() && !saved && draft.value.provider != "custom" {
                            draft.note = Some("This provider requires an API key.".into());
                        } else if !value.is_empty() && !models::key_ok(value) {
                            draft.note = Some("Enter a valid API key.".into());
                        } else {
                            draft.key = Zeroizing::new(value.to_string());
                            draft.step = Step::Review;
                        }
                    }
                    _ => {}
                }
                if draft.note.is_some() {
                    draft.text = text;
                }
                false
            }
            _ => {
                match key {
                    KeyCode::Char(c) if draft.text.len() < 1024 => draft.text.push(c),
                    KeyCode::Backspace => {
                        draft.text.pop();
                    }
                    _ => {}
                }
                false
            }
        };
        if !finished && let Some(p) = &mut self.prefs {
            p.model = Some(draft);
        }
    }

    fn save_model_draft(&mut self, m: &ModelDraft) -> anyhow::Result<()> {
        let dir = self
            .models
            .dir
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("Wallet config directory is unavailable"))?;
        let mut next = self.models.models.clone();
        if next.extractor.is_none() {
            next.extractor = Some(next.planner.clone());
        }
        if m.role == 0 {
            next.planner = m.value.clone();
        } else {
            next.extractor = Some(m.value.clone());
        }
        let key_path = dir.join(format!("{}.key", m.value.provider));
        let original_key = if m.key.is_empty() {
            None
        } else {
            let original = match std::fs::read(&key_path) {
                Ok(bytes) => Some(Zeroizing::new(bytes)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            models::save_key(dir, &m.value.provider, &m.key)?;
            Some(original)
        };
        let old = std::mem::replace(&mut self.models.models, next);
        if let Err(error) = self.save_models() {
            self.models.models = old;
            let restore = match original_key {
                Some(Some(bytes)) => models::write_private(&key_path, &bytes),
                Some(None) => std::fs::remove_file(key_path).map_err(Into::into),
                None => Ok(()),
            };
            restore.map_err(|restore| {
                anyhow::anyhow!("{error}. Could not restore the saved API key: {restore}")
            })?;
            return Err(anyhow::anyhow!(error));
        }
        self.flash("Model settings saved.");
        Ok(())
    }

    pub fn draw_prefs(&self, f: &mut Frame, p: &Prefs) {
        if let Some(m) = &p.model {
            return self.draw_model(f, m);
        }
        let components = (p.page == Page::Overview
            && self.privacy() == Privacy::Maximum
            && self.zkapi_server.is_none())
        .then(|| crate::server_manager::component_status().display());
        let title = match p.page {
            Page::Overview => " Preferences ",
            Page::Payments => " Payment preferences ",
        };
        let width = crate::centered(f.area(), 0).width.min(78);
        let inner = width.saturating_sub(4);
        let mut lines = Vec::new();
        let mut actions = Vec::new();
        let mut selected = 0;
        let count = if p.page == Page::Overview {
            self.overview_len()
        } else {
            PAYMENT.len()
        };
        for row in 0..count {
            let staged = (row == p.row).then_some(p.staged.as_deref()).flatten();
            let saved_payment;
            let payment_help;
            let (label, value, help) = match p.page {
                Page::Overview => {
                    let value = staged.unwrap_or_else(|| self.overview_value(row));
                    let privacy = Privacy::ALL
                        .into_iter()
                        .find(|p| p.label() == value)
                        .unwrap_or(self.privacy());
                    match row {
                        0 => ("Privacy mode", value, privacy.help()),
                        DOCUMENT_FILTERING_ROW => (
                            "Document filtering",
                            value,
                            DocumentFiltering::from_label(value)
                                .unwrap_or_default()
                                .help(),
                        ),
                        ASSISTANT_READS_ROW => (
                            "Let the assistant read wallet data",
                            value,
                            "Allows balances, spending caps, and payment history.",
                        ),
                        PLANNER_ROW => ("Planner", value, "Interprets your requests."),
                        EXTRACTOR_ROW => ("Extractor", value, "Reads attached files and data."),
                        PAYMENT_PREFERENCES_ROW => ("Payment preferences", "Open ›", ""),
                        _ => (
                            "zkAPI setup and status",
                            if self.zkapi_server.is_some() {
                                "Ready ›"
                            } else {
                                "Setup or retry ›"
                            },
                            components.as_deref().unwrap_or(""),
                        ),
                    }
                }
                Page::Payments => {
                    saved_payment = self.payment_value(row);
                    let v = staged.unwrap_or(&saved_payment);
                    let option = PAYMENT_OPTIONS[row].iter().find(|(code, _)| *code == v);
                    payment_help = match (row, option, v) {
                        (5, None, "") | (4, None, "") => "Waiting for the saved setting.".into(),
                        (5, None, hours) => format!("Currently set to {hours} hours."),
                        (5, Some(_), _) => {
                            "Payments during this period require the policy password.".into()
                        }
                        _ => String::new(),
                    };
                    (
                        PAYMENT[row],
                        option.map_or(v, |(_, name)| *name),
                        payment_help.as_str(),
                    )
                }
            };
            let label_style = Style::new()
                .fg(if row == p.row { look::SKY } else { look::PAPER })
                .add_modifier(Modifier::BOLD);
            let choices = self.pref_choices(p.page, row);
            if choices.is_empty() {
                let action = look::button(label, row == p.row, inner);
                actions.push((
                    Rect::new(0, lines.len() as u16, action.width() as u16, 1),
                    Click::Pref(row),
                ));
                lines.push(Line::from(action));
            } else {
                lines.extend(look::wrap_line(&Line::styled(label, label_style), inner, 0));
                let options = choices.iter().enumerate().map(|(i, code)| {
                    let name = if p.page == Page::Payments {
                        PAYMENT_OPTIONS[row][i].1
                    } else {
                        code
                    };
                    (Click::PrefChoice(row, i), name, value == name)
                });
                if p.page == Page::Payments {
                    for (click, name, on) in options {
                        for part in look::choice(name, on, inner) {
                            actions.push((
                                Rect::new(0, lines.len() as u16, part.width() as u16, 1),
                                click,
                            ));
                            lines.push(part);
                        }
                    }
                } else {
                    let (buttons, targets) = look::buttons(inner, options);
                    actions.extend(targets.into_iter().map(|(mut area, click)| {
                        area.y += lines.len() as u16;
                        (area, click)
                    }));
                    lines.extend(buttons);
                }
            }
            if !help.is_empty() {
                lines.extend(look::wrap_line(
                    &Line::styled(format!("  {help}"), Style::new().fg(look::MUTED)),
                    inner,
                    2,
                ));
            }
            if row == p.row {
                selected = lines.len();
            }
            lines.push(Line::raw(""));
        }
        lines.pop();
        let action = match (p.page, p.row, &p.staged) {
            (Page::Overview, PLANNER_ROW | EXTRACTOR_ROW, _) => Some("Configure model"),
            (_, _, Some(_)) => Some("Apply selection"),
            _ => None,
        };
        let back = if p.page == Page::Payments {
            "Back"
        } else {
            "Close"
        };
        let keys = action
            .into_iter()
            .map(|label| (label, KeyCode::Enter))
            .chain([(back, KeyCode::Esc)])
            .collect::<Vec<_>>();
        draw_choices(
            f,
            self,
            title,
            &lines,
            &actions,
            &keys,
            ("preferences", width, selected),
        );
    }

    fn draw_model(&self, f: &mut Frame, m: &ModelDraft) {
        let title = format!(" {} setup ", models::ROLE_NAMES[m.role]);
        let width = crate::centered(f.area(), 0).width.min(78);
        let inner = width.saturating_sub(4);
        let mut lines = Vec::new();
        let mut actions = Vec::new();
        let mut selected = 0;
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(look::MUTED);
        let mut add_choice = |i, label: &str| {
            for line in look::choice(label, i == m.pick, inner) {
                actions.push((
                    Rect::new(0, lines.len() as u16, line.width() as u16, 1),
                    Click::Pref(i),
                ));
                lines.push(line);
            }
            if i == m.pick {
                selected = lines.len();
            }
        };
        let next = match m.step {
            Step::Provider => {
                for (i, provider) in remote_providers().enumerate() {
                    add_choice(i, provider.name);
                }
                None
            }
            Step::Local if !m.manual => {
                for (i, model) in m.installed.iter().enumerate() {
                    add_choice(i, model);
                }
                add_choice(m.installed.len(), "Enter a model name");
                if m.local_id.is_some() {
                    lines.push(Line::styled("Looking for installed Ollama models…", dim));
                }
                None
            }
            Step::Review => {
                let provider = models::provider(&m.value.provider);
                let values = if m.private {
                    vec![
                        ("Provider", "zkAPI over Tor".to_string()),
                        ("Model", m.value.model.clone()),
                    ]
                } else if m.value.is_remote() {
                    let saved = self
                        .models
                        .dir
                        .as_deref()
                        .and_then(|dir| models::key(dir, &m.value.provider))
                        .is_some();
                    let url = provider
                        .filter(|p| !p.url.is_empty())
                        .map_or(m.value.url.as_str(), |p| p.url);
                    vec![
                        ("Provider", m.value.provider.clone()),
                        ("Model", m.value.model.clone()),
                        ("URL", crate::hide_urls(url)),
                        (
                            "API key",
                            if !m.key.is_empty() || saved {
                                "••••••••"
                            } else {
                                "Optional · empty"
                            }
                            .into(),
                        ),
                    ]
                } else {
                    vec![("Model", format!("{} (Ollama)", m.value.model))]
                };
                for (label, value) in values {
                    lines.push(Line::from(vec![
                        Span::styled(format!("{label:<10}"), bold),
                        Span::raw(value),
                    ]));
                }
                Some("Save model settings")
            }
            step => {
                let label = match step {
                    Step::Url => "Provider URL",
                    Step::Key => "API key",
                    _ => "Model name",
                };
                let input = if step == Step::Key {
                    "•".repeat(m.text.chars().count().min(inner as usize))
                } else {
                    m.text.to_string()
                };
                lines.push(Line::styled(label, bold));
                lines.push(Line::styled(
                    format!(" {}▌ ", crate::input_tail(&input, inner.saturating_sub(3))),
                    Style::new().bg(look::FOCUS),
                ));
                if step == Step::Key {
                    lines.push(Line::styled("Leave empty to keep a saved key.", dim));
                }
                Some("Continue")
            }
        };
        if let Some(note) = &m.note {
            lines.push(Line::styled(
                note.clone(),
                Style::new().fg(COLOR_FOR_WARNING),
            ));
        }
        let keys = next
            .into_iter()
            .map(|label| (label, KeyCode::Enter))
            .chain([("Cancel", KeyCode::Esc)])
            .collect::<Vec<_>>();
        let lines = if actions.is_empty() {
            look::wrap_lines(&lines, inner)
        } else {
            lines
        };
        let body = draw_choices(
            f,
            self,
            &title,
            &lines,
            &actions,
            &keys,
            ("model", width, selected),
        );
        if next == Some("Continue")
            && let Some(caret) = crate::find_text(f.buffer_mut(), body, "▌")
        {
            f.set_cursor_position((caret.x, caret.y));
        }
    }
}

const COLOR_FOR_WARNING: ratatui::style::Color = ratatui::style::Color::Yellow;

fn remote_providers() -> impl Iterator<Item = &'static models::Provider> {
    models::PROVIDERS.iter().filter(|p| p.name != "ollama")
}

fn move_pick(pick: &mut usize, key: KeyCode, count: usize) {
    *pick = if key == KeyCode::Up {
        pick.saturating_sub(1)
    } else {
        (*pick + 1).min(count.saturating_sub(1))
    };
}

fn draw_choices(
    f: &mut Frame,
    app: &App,
    title: &str,
    lines: &[Line<'_>],
    actions: &[(Rect, Click)],
    keys: &[(&str, KeyCode)],
    (kind, width, selected): (&'static str, u16, usize),
) -> Rect {
    let mut controls = crate::key_buttons(width.saturating_sub(4), keys);
    let screen_height = f.area().height as usize;
    if !controls.0.is_empty() && screen_height > controls.0.len() + 3 {
        // Keep the gap with the footer so it stays visible while the settings scroll.
        controls.0.insert(0, Line::default());
        for (area, _) in &mut controls.1 {
            area.y += 1;
        }
        if screen_height > lines.len() + controls.0.len() + 2 {
            controls.0.push(Line::default());
        }
    }
    let visible = f.area().height.saturating_sub(controls.0.len() as u16 + 2) as usize;
    let offset = app.popup_offset(kind, selected.saturating_sub(visible));
    let mut hits = app.hits.borrow_mut();
    let (body, scroll) =
        crate::draw_popup(f, &mut hits, title, lines, &controls, (kind, width, offset));
    hits.buttons(
        body,
        actions.iter().filter_map(|&(mut r, click)| {
            r.y = (r.y as usize).checked_sub(scroll)? as u16;
            Some((r, click))
        }),
    );
    body
}

fn discover_local_models() -> Vec<String> {
    let Ok(output) = std::process::Command::new("curl")
        .args([
            "--disable",
            "--noproxy",
            "*",
            "--max-time",
            "2",
            "--max-filesize",
            "1048576",
            "--fail",
            "--silent",
        ])
        .arg(format!("{}/api/tags", models::local_host()))
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let data: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| model["name"].as_str())
        .filter(|name| {
            !name.is_empty() && name.chars().count() <= 200 && !name.chars().any(char::is_control)
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    fn app(tag: &str) -> (App, UnixStream, PathBuf) {
        let (wallet, engine) = UnixStream::pair().unwrap();
        engine
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let (tx, _) = std::sync::mpsc::channel();
        let mut app = App::new(wallet, tx, None);
        let dir =
            std::env::temp_dir().join(format!("wallet-preferences-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        app.models.dir = Some(dir.clone());
        app.models.saved = false;
        (app, engine, dir)
    }

    fn press(app: &mut App, key: KeyCode) {
        assert!(app.prefs_key(KeyEvent::from(key)));
    }

    #[test]
    fn document_filtering_button_commands_and_saved_preference_agree() {
        use ratatui::{Terminal, backend::TestBackend};

        let (mut app, _, dir) = app("document-filtering");
        let mut terminal = Terminal::new(TestBackend::new(48, 26)).unwrap();
        let check_footer = |app: &App, terminal: &mut Terminal<TestBackend>, label, shortcuts| {
            terminal.draw(|f| app.draw(f)).unwrap();
            let hits = app.hits.borrow();
            let target = |click| hits.targets.iter().find(|(_, c)| *c == click).unwrap().0;
            let filtering = target(Click::DocumentFiltering);
            let help = target(Click::Help);
            assert_eq!(filtering.y, hits.input.bottom());
            assert_eq!(filtering.y, help.y);
            assert!(filtering.right() < help.x);
            let buf = terminal.backend().buffer();
            assert!(crate::find_text(buf, filtering, label).is_some());
            assert!(crate::find_text(buf, help, shortcuts).is_some());
            filtering
        };
        let mut narrow = Terminal::new(TestBackend::new(36, 26)).unwrap();
        check_footer(&app, &mut narrow, "Filtering · Enhanced", "Keys");
        let status = check_footer(
            &app,
            &mut terminal,
            "Filtering · Enhanced",
            "Keyboard shortcuts",
        );
        app.click(status.x, status.y);
        assert_eq!(app.prefs.as_ref().unwrap().row, DOCUMENT_FILTERING_ROW);
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        let y = |label| crate::find_text(buf, buf.area, label).unwrap().y;
        assert!(y("Privacy mode") < y("Document filtering"));
        assert!(y("Document filtering") < y("Let the assistant read wallet data"));
        press(&mut app, KeyCode::Right);
        assert_eq!(app.document_filtering(), DocumentFiltering::Enhanced);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.pipeline_config()["safety"], "hard");
        press(&mut app, KeyCode::Esc);

        for (command, level) in [
            ("/filter regular", "easy"),
            ("/filter ENHANCED", "medium"),
            ("/filter maximum", "hard"),
            ("/filter high", "hard"),
        ] {
            for c in command.chars() {
                app.key(KeyEvent::from(KeyCode::Char(c))).unwrap();
            }
            app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
            assert_eq!(app.pipeline_config()["safety"], level);
        }
        check_footer(
            &app,
            &mut terminal,
            "Filtering · Maximum",
            "Keyboard shortcuts",
        );
        for c in "/filter".chars() {
            app.key(KeyEvent::from(KeyCode::Char(c))).unwrap();
        }
        app.key(KeyEvent::from(KeyCode::Enter)).unwrap();
        assert_eq!(app.prefs.as_ref().unwrap().row, DOCUMENT_FILTERING_ROW);

        let (wallet, _engine) = UnixStream::pair().unwrap();
        let (tx, _) = std::sync::mpsc::channel();
        let mut reopened = App::new(wallet, tx, None);
        reopened.models_start(Some(dir.clone()));
        assert_eq!(reopened.document_filtering(), DocumentFiltering::Maximum);
        assert_eq!(reopened.pipeline_config()["safety"], "hard");
        std::fs::remove_dir_all(dir).unwrap();
    }

    // regression: policy-engine D217
    #[test]
    fn preferences_actions_keep_a_margin_even_when_the_body_scrolls() {
        use ratatui::{Terminal, backend::TestBackend};

        let (mut app, _, _) = app("footer-margin");
        app.open_prefs(0);
        app.models.models.tor = false;
        app.prefs_pick(0, 1);
        app.popup_scroll.set(Some(("preferences", usize::MAX)));
        for height in [19, 30] {
            let mut terminal = Terminal::new(TestBackend::new(100, height)).unwrap();
            terminal.draw(|f| app.draw(f)).unwrap();
            let hits = app.hits.borrow();
            let target = |click| hits.targets.iter().find(|(_, c)| *c == click).unwrap().0;
            let payments = target(Click::Pref(PAYMENT_PREFERENCES_ROW));
            let apply = target(Click::Key(KeyCode::Enter));
            assert_eq!(payments.x, apply.x);
            assert_eq!(payments.y + 2, apply.y);
            let buf = terminal.backend().buffer();
            assert!((apply.x..apply.right()).all(|x| buf[(x, apply.y - 1)].symbol() == " "));
            assert!(crate::find_text(buf, apply, "Apply selection").is_some());
        }
    }

    // regression: policy-engine D214
    #[test]
    fn zkapi_button_is_visible_only_in_maximum_privacy() {
        use ratatui::{Terminal, backend::TestBackend};

        let (mut app, _, dir) = app("zkapi-button");
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let button = |app: &App, terminal: &mut Terminal<TestBackend>| {
            terminal.draw(|f| app.draw(f)).unwrap();
            app.hits.borrow().targets.iter().any(|(area, click)| {
                *click == Click::Key(KeyCode::F(7))
                    && crate::find_text(terminal.backend().buffer(), *area, "zkAPI").is_some()
            })
        };

        app.models.models.tor = false;
        assert_eq!(app.privacy(), Privacy::Regular);
        assert!(!button(&app, &mut terminal));

        app.models.models.tor = true;
        assert_eq!(app.privacy(), Privacy::Enhanced);
        assert!(!button(&app, &mut terminal));

        app.zkapi_mode = crate::zkapi::ModeState::load(Some(dir.clone()));
        app.zkapi_mode.set_enabled(true).unwrap();
        assert_eq!(app.privacy(), Privacy::Maximum);
        assert!(app.zkapi_server.is_none());
        assert!(button(&app, &mut terminal));

        app.zkapi_mode.set_enabled(false).unwrap();
        assert!(!button(&app, &mut terminal));
        std::fs::remove_dir_all(dir).unwrap();
    }

    // regression: policy engine D210
    #[test]
    fn remote_wizard_masks_and_saves_only_on_confirmation() {
        let (mut app, _, dir) = app("remote");
        app.open_prefs(PLANNER_ROW);
        assert!(app.prefs.as_ref().unwrap().model.is_none());
        for key in [KeyCode::Enter, KeyCode::Enter, KeyCode::Enter] {
            press(&mut app, key);
        }
        assert_eq!(
            app.prefs.as_ref().unwrap().model.as_ref().unwrap().step,
            Step::Key
        );
        app.prefs_paste("test-model-key");
        press(&mut app, KeyCode::Enter);
        assert!(!dir.join("openrouter.key").exists());
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(78, 20)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            text.contains("API key") && !text.contains("test-model-key"),
            "{text}"
        );
        press(&mut app, KeyCode::Esc);
        assert!(!dir.join("openrouter.key").exists());
        for key in [KeyCode::Enter, KeyCode::Enter, KeyCode::Enter] {
            press(&mut app, key);
        }
        app.prefs_paste("test-model-key");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            std::fs::read_to_string(dir.join("openrouter.key")).unwrap(),
            "test-model-key"
        );
        assert!(
            !std::fs::read_to_string(dir.join("models.json"))
                .unwrap()
                .contains("test-model-key")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_setup_can_select_a_discovered_model_independently() {
        let (mut app, _, dir) = app("local");
        let planner = app.models.models.planner.clone();
        app.open_prefs(EXTRACTOR_ROW);
        press(&mut app, KeyCode::Enter);
        let id = app
            .prefs
            .as_ref()
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .local_id
            .clone()
            .unwrap();
        app.prefs_local_models(&id, vec!["different:latest".into()]);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.models.models.extractor.as_ref().unwrap().model,
            "different:latest"
        );
        assert_eq!(app.models.models.planner, planner);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn payment_card_uses_existing_engine_preferences() {
        let (mut app, engine, _) = app("payments");
        app.stage_pref("batch_mode", "B");
        assert_eq!(app.prefs.as_ref().unwrap().page, Page::Payments);
        press(&mut app, KeyCode::Enter);
        let line = BufReader::new(engine).lines().next().unwrap().unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["request"]["intent"], "preferences");
        assert_eq!(request["request"]["batch_mode"], "B");
    }

    // regression: policy engine D206, D207
    #[test]
    fn payment_card_preserves_payee_policy_settings() {
        for (key, choice, expected) in [
            ("unsaved_payees", "password", serde_json::json!("password")),
            ("payee_cooloff_hours", "24", serde_json::json!(24)),
        ] {
            let (mut app, engine, _) = app(key);
            app.stage_pref(key, choice);
            let prefs = app.prefs.as_mut().unwrap();
            prefs.settings =
                serde_json::json!({"unsaved_payees": "block", "payee_cooloff_hours": 12});
            let row = prefs.row;
            assert_eq!(
                app.payment_value(row),
                if row == 4 { "block" } else { "12" }
            );
            press(&mut app, KeyCode::Enter);
            let line = BufReader::new(engine).lines().next().unwrap().unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["request"]["intent"], "preferences");
            assert_eq!(request["request"][key], expected);
        }
    }

    // regression: policy engine D210
    #[test]
    fn assistant_reads_switch_persists_without_changing_engine_access() {
        let (mut app, _, dir) = app("reads");
        app.last_ready =
            Some(serde_json::json!({"payers":["savings"],"network":"anvil","pipeline_reads":true}));
        app.payer = Some("savings".into());
        assert_eq!(app.assistant_ready().unwrap()["payers"][0], "savings");
        app.change_assistant_reads(false);
        assert_eq!(
            app.assistant_ready().unwrap()["payers"],
            serde_json::json!([])
        );
        assert_eq!(app.last_ready.as_ref().unwrap()["pipeline_reads"], true);
        assert_eq!(
            app.pipeline_config()["default_payer"],
            serde_json::Value::Null
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("assistant-reads.json")).unwrap(),
            "false"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_and_installer_privacy_precedence() {
        assert_eq!(
            Privacy::from_settings(false, false, false),
            Privacy::Regular
        );
        assert_eq!(
            Privacy::from_settings(false, true, false),
            Privacy::Enhanced
        );
        assert_eq!(
            Privacy::from_settings(false, false, true),
            Privacy::Enhanced
        );
        assert_eq!(Privacy::from_settings(true, false, false), Privacy::Maximum);
        assert_eq!(Privacy::from_settings(true, true, true), Privacy::Maximum);
    }
}
