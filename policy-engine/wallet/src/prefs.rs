//! The Preferences card (F6, `/prefs`, the ⚙ tab): every saved choice in one place (D127).
//! ←/→ stage a value and Enter applies it. Engine settings go through their typed commands, so
//! the engine still asks for the policy password; the default wallet holds for this session;
//! the models go to `models.json` and keys to `<provider>.key`, both 0600 (D128). The model
//! never changes anything here: a `preference` intent only opens the card with a value staged
//! (D129), and never a provider URL or a key.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::llm::{self, Role};
use crate::{App, Click};

#[derive(Default)]
pub struct Prefs {
    pub row: usize,
    /// A value picked with ←/→ for `row`, not applied yet.
    pub staged: Option<String>,
    /// A model name, URL or key being typed for `row`; a key is masked and wiped.
    pub typing: Option<Zeroizing<String>>,
    /// `status settings`: the saved batching mode and recurring method.
    pub settings: Value,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row {
    Wallet,
    Batch,
    Recurring,
    Watchdog,
    Reads,
    /// Of the Planner (0) or the Extractor (1).
    Provider(usize),
    Model(usize),
    Key(usize),
    Url(usize),
}

pub const ROWS: [Row; 13] = [
    Row::Wallet,
    Row::Batch,
    Row::Recurring,
    Row::Watchdog,
    Row::Reads,
    Row::Provider(0),
    Row::Model(0),
    Row::Key(0),
    Row::Url(0),
    Row::Provider(1),
    Row::Model(1),
    Row::Key(1),
    Row::Url(1),
];

const SAME: &str = "same as Planner";

impl Row {
    fn label(self) -> &'static str {
        match self {
            Row::Wallet => "Default wallet",
            Row::Batch => "Batching mode",
            Row::Recurring => "Recurring method",
            Row::Watchdog => "Watchdog",
            Row::Reads => "Pipeline reads",
            Row::Provider(_) => "Provider",
            Row::Model(_) => "Model",
            Row::Key(_) => "API key",
            Row::Url(_) => "URL",
        }
    }
}

impl App {
    pub fn open_prefs(&mut self, row: usize) {
        self.prefs = Some(Prefs {
            row: row.min(ROWS.len() - 1),
            ..Prefs::default()
        });
        self.refresh();
    }

    fn role(&self, r: usize) -> Option<&Role> {
        match r {
            0 => Some(&self.models.planner),
            _ => self.models.extractor.as_ref(),
        }
    }

    /// The values ←/→ cycle through; empty for a typed row.
    pub fn choices(&self, row: Row) -> Vec<String> {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        match row {
            Row::Wallet => self.payers.clone(),
            Row::Batch => list(&["ask", "A", "B", "B.1", "B.2"]),
            Row::Recurring => list(&["ask", "7702", "batch_payer"]),
            Row::Watchdog | Row::Reads => list(&["on", "off"]),
            Row::Provider(r) => {
                let names = llm::PROVIDERS.iter().map(|p| p.name.to_string());
                if r == 0 {
                    names.collect()
                } else {
                    std::iter::once(SAME.to_string()).chain(names).collect()
                }
            }
            Row::Model(_) | Row::Key(_) | Row::Url(_) => vec![],
        }
    }

    /// What a row is set to now, as its choices spell it.
    pub fn current(&self, row: Row) -> String {
        let reads = self.ready.as_ref().is_some_and(|r| r.pipeline_reads);
        let s = |k: &str| {
            let p = self.prefs.as_ref().map(|p| &p.settings[k]);
            match p.and_then(Value::as_str) {
                Some(v) => v.to_string(),
                None if reads => "…".into(),
                None => "? (shown once reads are on)".into(),
            }
        };
        // The Extractor's rows show the Planner's while it is the same.
        let role = |r: usize| self.role(r).or(self.role(0));
        let on = |b: bool| if b { "on" } else { "off" }.to_string();
        match row {
            Row::Wallet => self.payer.clone().unwrap_or_else(|| "none yet".into()),
            Row::Batch => s("batch_mode"),
            Row::Recurring => s("recurring_method"),
            Row::Watchdog => self.ready.as_ref().map_or("…".into(), |r| on(r.watchdog)),
            Row::Reads => (self.ready.as_ref()).map_or("…".into(), |r| on(r.pipeline_reads)),
            Row::Provider(r) => self.role(r).map_or(SAME.into(), |x| x.provider.clone()),
            Row::Model(r) => role(r).map_or(String::new(), |x| x.model.clone()),
            Row::Url(r) => role(r).map_or(String::new(), |x| match llm::provider(&x.provider) {
                Some(p) if !p.url.is_empty() => p.url.to_string(),
                _ => x.url.clone(),
            }),
            Row::Key(r) => {
                let Some(x) = role(r) else {
                    return String::new();
                };
                let Some(p) = llm::provider(&x.provider) else {
                    return String::new();
                };
                match (
                    p.env,
                    self.config.as_deref().and_then(|d| llm::key(d, p.name)),
                ) {
                    (None, _) => "not needed (local)".into(),
                    (Some(env), Some(_)) if std::env::var(env).is_ok() => format!("✓ from ${env}"),
                    (Some(_), Some(_)) => "✓ saved".into(),
                    (Some(_), None) if p.name == "custom" => "none (optional)".into(),
                    (Some(_), None) => "missing · Enter to type it".into(),
                }
            }
        }
    }

    /// Why a typed row can't be edited now.
    fn locked(&self, row: Row) -> Option<&'static str> {
        match row {
            Row::Model(1) | Row::Key(1) | Row::Url(1) if self.role(1).is_none() => {
                Some("The Extractor uses the Planner's model. Pick a provider for it first.")
            }
            Row::Url(r) if self.role(r).is_some_and(|x| x.provider != "custom") => {
                Some("Only the custom provider takes a URL.")
            }
            Row::Key(r) if self.role(r).is_some_and(|x| x.provider == "ollama") => {
                Some("Ollama runs on this machine and needs no key.")
            }
            _ => None,
        }
    }

    /// A `preference` from the model (D129): opens the card on that row with the value picked
    /// (or typed, for a model name), so the user applies it with Enter or leaves it with Esc.
    pub fn stage_pref(&mut self, name: &str, value: &str) {
        let row = match name {
            "default_wallet" => Row::Wallet,
            "batch_mode" => Row::Batch,
            "recurring_method" => Row::Recurring,
            "watchdog" => Row::Watchdog,
            "reads" => Row::Reads,
            "planner_provider" => Row::Provider(0),
            "extractor_provider" => Row::Provider(1),
            "planner_model" => Row::Model(0),
            "extractor_model" => Row::Model(1),
            _ => return,
        };
        let i = ROWS.iter().position(|r| *r == row).unwrap_or(0);
        self.open_prefs(i);
        let list = self.choices(row);
        let what = row.label().to_lowercase();
        let say = if list.is_empty() {
            match self.locked(row) {
                Some(why) => why.to_string(),
                None => {
                    if let Some(p) = self.prefs.as_mut() {
                        p.typing = Some(Zeroizing::new(value.into()));
                    }
                    format!(
                        "Preferences: the model is typed in as {value}. Enter saves it, Esc leaves it."
                    )
                }
            }
        } else {
            let same = |c: &String| c.eq_ignore_ascii_case(value) || (value == "same" && c == SAME);
            match list.iter().find(|c| same(c)) {
                Some(c) if c.eq_ignore_ascii_case(&self.current(row)) => {
                    format!("Your {what} is already {c}.")
                }
                Some(c) => {
                    if let Some(p) = self.prefs.as_mut() {
                        p.staged = Some(c.clone());
                    }
                    format!("Preferences: {what} → {c}. Press Enter to apply it, Esc to leave it.")
                }
                None => format!(
                    "{value:?} isn't a {what}. The choices: {}.",
                    list.join(", ")
                ),
            }
        };
        self.say(crate::Who::Wallet, say);
    }

    /// A key while the card is open. False to quit.
    pub fn prefs_key(&mut self, k: KeyEvent) -> bool {
        let Some(p) = self.prefs.as_mut() else {
            return true;
        };
        let row = ROWS[p.row];
        if let Some(t) = p.typing.as_mut() {
            match k.code {
                KeyCode::Char(c) => t.push(c),
                KeyCode::Backspace => {
                    t.pop();
                }
                KeyCode::Esc => p.typing = None,
                KeyCode::Enter => {
                    let text = p.typing.take().unwrap_or_default();
                    self.apply_text(row, text.trim());
                }
                _ => {}
            }
            return true;
        }
        match k.code {
            KeyCode::Esc | KeyCode::F(6) => self.prefs = None,
            KeyCode::Up | KeyCode::Down => {
                p.row = if k.code == KeyCode::Up {
                    p.row.saturating_sub(1)
                } else {
                    (p.row + 1).min(ROWS.len() - 1)
                };
                p.staged = None;
            }
            KeyCode::Left | KeyCode::Right => {
                let list = self.choices(row);
                if list.is_empty() {
                    return true;
                }
                let p = self.prefs.as_ref().map(|p| p.staged.clone());
                let from = p.flatten().unwrap_or_else(|| self.current(row));
                let at = list.iter().position(|c| c.eq_ignore_ascii_case(&from));
                let n = list.len();
                let next = match (at, k.code) {
                    (Some(i), KeyCode::Left) => (i + n - 1) % n,
                    (Some(i), _) => (i + 1) % n,
                    (None, _) => 0,
                };
                let pick = list[next].clone();
                let same = pick.eq_ignore_ascii_case(&self.current(row));
                if let Some(p) = self.prefs.as_mut() {
                    p.staged = (!same).then_some(pick);
                }
            }
            KeyCode::Enter => {
                if !self.choices(row).is_empty() {
                    let staged = self.prefs.as_mut().and_then(|p| p.staged.take());
                    return match staged {
                        Some(v) => self.apply(row, &v),
                        None => {
                            self.flash("Pick a new value with ← →, then Enter.");
                            true
                        }
                    };
                }
                if let Some(why) = self.locked(row) {
                    self.flash(why);
                    return true;
                }
                // A key starts empty; a model name or URL starts from what it is.
                let start = match row {
                    Row::Key(_) => String::new(),
                    _ => self.current(row),
                };
                if let Some(p) = self.prefs.as_mut() {
                    p.typing = Some(Zeroizing::new(start));
                }
            }
            _ => {}
        }
        true
    }

    /// Applies a picked value. False to quit.
    pub fn apply(&mut self, row: Row, v: &str) -> bool {
        let on = v == "on";
        match row {
            Row::Wallet => self.set_payer(v),
            Row::Batch => return self.run_command(&format!("batch mode {v}")),
            Row::Recurring => return self.run_command(&format!("recurring method {v}")),
            Row::Watchdog => return self.run_command(&format!("watchdog {v}")),
            Row::Reads => {
                return self.run_command(if on { "allow reads" } else { "deny reads" });
            }
            Row::Provider(r) => {
                let role = llm::provider(v).map(Role::of);
                match (r, role) {
                    (0, Some(role)) => self.models.planner = role,
                    (0, None) => return true,
                    (_, role) => self.models.extractor = role,
                }
                self.save_models();
            }
            Row::Model(_) | Row::Key(_) | Row::Url(_) => self.apply_text(row, v),
        }
        true
    }

    fn apply_text(&mut self, row: Row, text: &str) {
        let r = match row {
            Row::Model(r) | Row::Key(r) | Row::Url(r) => r,
            _ => return,
        };
        let Some(role) = self.role(r).cloned() else {
            return;
        };
        match row {
            Row::Key(_) => {
                let saved = (self.config.as_deref())
                    .ok_or_else(|| anyhow::anyhow!("no HOME"))
                    .and_then(|d| llm::save_key(d, &role.provider, text));
                match saved {
                    Ok(()) => {
                        self.apply_models();
                        self.flash(format!("{} key saved.", role.provider));
                    }
                    Err(e) => self.flash(format!("Not saved: {e:#}")),
                }
                return;
            }
            Row::Url(_) if !llm::url_ok(text) => {
                self.flash("Not saved: the URL must be https:// (or http:// to localhost).");
                return;
            }
            Row::Model(_) if text.is_empty() => {
                self.flash("Not saved: a model needs a name.");
                return;
            }
            _ => {}
        }
        let target = if r == 0 {
            Some(&mut self.models.planner)
        } else {
            self.models.extractor.as_mut()
        };
        if let Some(t) = target {
            match row {
                Row::Url(_) => t.url = text.into(),
                _ => t.model = text.into(),
            }
        }
        self.save_models();
    }

    fn save_models(&mut self) {
        let saved = (self.config.as_deref())
            .ok_or_else(|| anyhow::anyhow!("no HOME"))
            .and_then(|d| self.models.save(d));
        self.apply_models();
        match (saved, &self.model_errs) {
            (Err(e), _) => self.flash(format!("Not saved: {e:#}")),
            (Ok(()), [Some(e), _]) => self.flash(format!("Saved, but the Planner can't run: {e}.")),
            (Ok(()), [_, Some(e)]) => {
                self.flash(format!("Saved, but the Extractor can't run: {e}."))
            }
            (Ok(()), _) => self.flash("Saved."),
        }
    }

    /// The card, centred, with its rows clickable.
    pub fn draw_prefs(&self, f: &mut Frame, p: &Prefs) {
        let dim = Style::new().fg(Color::DarkGray);
        let head = |t: &str, err: Option<&String>| {
            let mut spans = vec![Span::styled(
                t.to_string(),
                Style::new().add_modifier(Modifier::BOLD),
            )];
            if let Some(e) = err {
                spans.push(Span::styled(
                    format!("  ⚠ {e}"),
                    Style::new().fg(Color::Red),
                ));
            }
            Line::from(spans)
        };
        let mut lines = Vec::new();
        let mut at = Vec::new();
        for (i, row) in ROWS.into_iter().enumerate() {
            match i {
                0 => lines.push(head(" Wallet and payments", None)),
                5 => lines.push(head(
                    " Planner · reads your words, writes requests",
                    self.model_errs[0].as_ref(),
                )),
                9 => lines.push(head(
                    " Extractor · answers from your data",
                    self.model_errs[1].as_ref(),
                )),
                _ => {}
            }
            let here = i == p.row;
            let mut value = vec![];
            match (&p.typing, &p.staged) {
                (Some(t), _) if here => {
                    let shown = match row {
                        Row::Key(_) => "•".repeat(t.chars().count()),
                        _ => t.to_string(),
                    };
                    value.push(Span::styled(
                        format!("{shown}▏"),
                        Style::new().fg(Color::Yellow),
                    ));
                    value.push(Span::styled("  Enter save · Esc cancel", dim));
                }
                (_, Some(s)) if here => {
                    value.push(Span::styled(
                        format!("‹ {s} ›"),
                        Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    ));
                    value.push(Span::styled("  Enter apply", dim));
                }
                _ => {
                    let v = self.current(row);
                    let style = if self.locked(row).is_some() {
                        dim
                    } else {
                        Style::new()
                    };
                    let arrows = !self.choices(row).is_empty() && here;
                    value.push(Span::styled(
                        if arrows { format!("‹ {v} ›") } else { v },
                        style,
                    ));
                }
            }
            let label = Span::styled(
                format!("   {:<17}", row.label()),
                if here {
                    Style::new().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new()
                },
            );
            at.push(lines.len());
            lines.push(Line::from([vec![label, Span::raw(" ")], value].concat()));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            " ↑↓ move · ←→ change · Enter apply or type · Esc close",
            dim,
        ));
        let area = f.area();
        let (w, h) = (
            68.min(area.width),
            (lines.len() as u16 + 2).min(area.height),
        );
        let area = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        {
            let mut hits = self.hits.borrow_mut();
            for (i, y) in at.into_iter().enumerate() {
                let r = Rect::new(area.x + 1, area.y + 1 + y as u16, w.saturating_sub(2), 1);
                hits.targets.push((r.intersection(area), Click::Pref(i)));
            }
        }
        f.render_widget(Clear, area);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .title(" Preferences · F6 "),
            ),
            area,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Ready, Screen};
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixStream;

    fn press(app: &mut App, code: KeyCode) {
        app.key(KeyEvent::from(code)).unwrap();
    }

    #[test]
    fn the_card_changes_each_preference() {
        let (w, engine) = UnixStream::pair().unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(w, tx, Some("savings".into()), None);
        let dir = std::env::temp_dir().join(format!("wallet-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        app.config = Some(dir.clone());
        app.models = llm::Models {
            planner: Role::of(llm::provider("openrouter").unwrap()),
            extractor: None,
        };
        app.payers = vec!["savings".into(), "travel".into()];
        app.nav.go(Screen::Chat);
        app.ready = Some(Ready {
            network: "anvil".into(),
            chain_id: 31337,
            rpc: "local".into(),
            pipeline_reads: false,
            watchdog: true,
        });
        let draw = |app: &App| {
            let mut t =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
            t.draw(|f| app.draw(f)).unwrap();
            (t.backend().buffer().content().iter())
                .map(|c| c.symbol())
                .collect::<String>()
        };

        press(&mut app, KeyCode::F(6));
        let s = draw(&app);
        assert!(s.contains("Preferences") && s.contains("Extractor"), "{s}");
        assert!(s.contains("same as Planner"), "{s}");

        // The default wallet: → stages the next one, Enter applies it.
        press(&mut app, KeyCode::Right);
        assert_eq!(
            app.prefs.as_ref().unwrap().staged.as_deref(),
            Some("travel")
        );
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.payer.as_deref(), Some("travel"));

        // An engine setting runs its typed command: the engine asks for the password.
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Enter);
        let mut line = String::new();
        BufReader::new(&engine).read_line(&mut line).unwrap();
        assert!(
            line.contains("batch_mode") && line.contains("ASK"),
            "{line}"
        );
        assert!(app.prefs.is_some(), "the card stays open");

        // The Planner's key is typed masked and saved 0600; a URL is only for `custom`.
        for _ in 0..6 {
            press(&mut app, KeyCode::Down);
        }
        assert_eq!(ROWS[app.prefs.as_ref().unwrap().row], Row::Key(0));
        press(&mut app, KeyCode::Enter);
        for c in "sk-or-1".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        let s = draw(&app);
        assert!(s.contains("•••••••") && !s.contains("sk-or-1"), "{s}");
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            std::fs::read_to_string(dir.join("openrouter.key")).unwrap(),
            "sk-or-1"
        );
        assert!(app.planner.is_some(), "{:?}", app.model_errs);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Enter);
        assert!(app.prefs.as_ref().unwrap().typing.is_none());

        // The Extractor gets its own provider; the model is saved in models.json.
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.models.extractor.as_ref().unwrap().provider, "ollama");
        assert_eq!(llm::Models::load(&dir), app.models);
        assert!(app.extractor.is_some());

        press(&mut app, KeyCode::Esc);
        assert!(app.prefs.is_none());

        // The model's `preference` opens the card with the value picked; nothing changes
        // until Enter.
        app.stage_pref("recurring_method", "batch_payer");
        let p = app.prefs.as_ref().unwrap();
        assert_eq!(
            (ROWS[p.row], p.staged.as_deref()),
            (Row::Recurring, Some("batch_payer"))
        );
        press(&mut app, KeyCode::Esc);
        app.stage_pref("extractor_provider", "same");
        assert_eq!(app.prefs.as_ref().unwrap().staged.as_deref(), Some(SAME));
        assert!(app.models.extractor.is_some());
        press(&mut app, KeyCode::Enter);
        assert!(app.models.extractor.is_none());
        app.stage_pref("default_wallet", "nope");
        assert!(app.log.last().unwrap().1.contains("isn't a default wallet"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
