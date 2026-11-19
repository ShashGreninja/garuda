//! The Preferences card (F6, `/prefs`, the ⚙ tab): every saved choice in one place (D127).
//! ←/→ stage a value and Enter applies it. Engine settings go through their typed commands, so
//! the engine still asks for the policy password; the default wallet holds for this session;
//! the pipeline's models go through the `model` commands (`setup.rs`, D111), which save
//! `models.json` and ask before a role goes remote. The model never changes anything here: a
//! `preference` intent only opens the card with a value staged (D129), never a URL or a key.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::models::Ref;
use crate::{App, Click};

#[derive(Default)]
pub struct Prefs {
    pub row: usize,
    /// A value picked with ←/→ for `row`, not applied yet.
    pub staged: Option<String>,
    /// A model being typed for `row`.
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
    /// How far a speed-up or cancel may raise the fee (D139).
    SpeedupLimit,
    Reads,
    /// The Planner's (0, P-LLM) or the Extractor's (1, Q-LLM) model.
    Model(usize),
    /// Whether the Extractor uses the Planner's model.
    Same,
    /// The model wizard: endpoints, keys, fallbacks.
    Setup,
}

pub const ROWS: [Row; 10] = [
    Row::Wallet,
    Row::Batch,
    Row::Recurring,
    Row::Watchdog,
    Row::SpeedupLimit,
    Row::Reads,
    Row::Model(0),
    Row::Same,
    Row::Model(1),
    Row::Setup,
];

const SAME: &str = "same as Planner";
const OWN: &str = "its own";
const ROLE: [&str; 2] = ["pllm", "qllm"];

/// A model as the `model` command writes it: `local:<m>` or `remote:<endpoint>:<m>`.
fn spec(r: &Ref) -> String {
    match &r.endpoint {
        None => format!("local:{}", r.model),
        Some(e) => format!("remote:{e}:{}", r.model),
    }
}

impl Row {
    fn label(self) -> &'static str {
        match self {
            Row::Wallet => "Default wallet",
            Row::Batch => "Batching mode",
            Row::Recurring => "Recurring method",
            Row::Watchdog => "Watchdog",
            Row::SpeedupLimit => "Speed-up limit",
            Row::Reads => "Pipeline reads",
            Row::Model(0) => "Planner",
            Row::Model(_) => "Extractor",
            Row::Same => "Extractor uses",
            Row::Setup => "Model setup",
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

    /// The primary model of the Planner (0) or the Extractor (1).
    fn primary(&self, r: usize) -> Option<&Ref> {
        let s = self.models.settings.as_ref()?;
        s.role(ROLE[r]).map(|x| &x.primary)
    }

    fn same(&self) -> bool {
        self.primary(0).is_some() && self.primary(0) == self.primary(1)
    }

    /// The values ←/→ cycle through; empty for a typed row.
    pub fn choices(&self, row: Row) -> Vec<String> {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
        match row {
            Row::Wallet => self.payers.clone(),
            Row::Batch => list(&["ask", "A", "B", "B.1", "B.2"]),
            Row::Recurring => list(&["ask", "7702", "batch_payer"]),
            Row::Watchdog | Row::Reads => list(&["on", "off"]),
            Row::SpeedupLimit => list(&["economy", "normal", "express"]),
            Row::Same => list(&[SAME, OWN]),
            Row::Model(_) | Row::Setup => vec![],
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
        let on = |b: bool| if b { "on" } else { "off" }.to_string();
        match row {
            Row::Wallet => self.payer.clone().unwrap_or_else(|| "none yet".into()),
            Row::Batch => s("batch_mode"),
            Row::Recurring => s("recurring_method"),
            Row::Watchdog => self.ready.as_ref().map_or("…".into(), |r| on(r.watchdog)),
            Row::SpeedupLimit => s("speedup_limit"),
            Row::Reads => (self.ready.as_ref()).map_or("…".into(), |r| on(r.pipeline_reads)),
            Row::Model(r) => self.primary(r).map_or("not set up yet".into(), spec),
            Row::Same if self.same() => SAME.into(),
            Row::Same => OWN.into(),
            Row::Setup => "endpoints, keys, fallbacks · Enter".into(),
        }
    }

    /// Why a typed row can't be edited now.
    fn locked(&self, row: Row) -> Option<&'static str> {
        match row {
            Row::Model(_) | Row::Same if self.models.settings.is_none() => {
                Some("No model settings yet: Enter on Model setup.")
            }
            Row::Model(1) if self.same() => {
                Some("The Extractor uses the Planner's model. Switch it to its own first.")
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
            "speedup_limit" => Row::SpeedupLimit,
            "reads" => Row::Reads,
            "planner_model" => Row::Model(0),
            "extractor_model" if value == "same" => Row::Same,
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
                if row == Row::Setup {
                    self.prefs = None;
                    return self.run_command("setup models");
                }
                // A model starts from what it is.
                let start = self.current(row);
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
            Row::SpeedupLimit => return self.run_command(&format!("speedup limit {v}")),
            Row::Reads => {
                return self.run_command(if on { "allow reads" } else { "deny reads" });
            }
            Row::Same if v == SAME => {
                let Some(p) = self.primary(0).map(spec) else {
                    return true;
                };
                return self.run_command(&format!("model qllm {p}"));
            }
            Row::Same => {
                // Nothing changes until the Extractor gets a model of its own.
                if let Some(p) = self.prefs.as_mut() {
                    p.row = ROWS.iter().position(|r| *r == Row::Model(1)).unwrap_or(0);
                    p.typing = Some(Zeroizing::new(String::new()));
                }
                self.flash(
                    "Type the Extractor's model: local:<model> or remote:<endpoint>:<model>.",
                );
            }
            Row::Model(_) | Row::Setup => self.apply_text(row, v),
        }
        true
    }

    /// A typed model, through the `model` command: it checks it, asks before a role goes
    /// remote, saves `models.json` and tells the pipeline.
    fn apply_text(&mut self, row: Row, text: &str) {
        let Row::Model(r) = row else { return };
        if text.is_empty() {
            return self.flash("Not saved: a model needs a name.");
        }
        let spec = if text.starts_with("local:") || text.starts_with("remote:") {
            text.to_string()
        } else {
            format!("local:{text}")
        };
        self.run_command(&format!("model {} {spec}", ROLE[r]));
    }

    /// The card, centred, with its rows clickable.
    pub fn draw_prefs(&self, f: &mut Frame, p: &Prefs) {
        let dim = Style::new().fg(Color::DarkGray);
        let head = |t: &str, err: Option<&str>| {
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
                    " Models · Planner writes requests, Extractor reads data",
                    self.pipe_error.as_deref().filter(|_| self.pipe.is_none()),
                )),
                _ => {}
            }
            let here = i == p.row;
            let mut value = vec![];
            match (&p.typing, &p.staged) {
                (Some(t), _) if here => {
                    value.push(Span::styled(
                        format!("{}▏", t.as_str()),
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
        let mut app = App::new(w, tx, Some("savings".into()));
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
        let crate::ToEngine::Submit { request, .. } = serde_json::from_str(&line).unwrap() else {
            panic!("{line}")
        };
        assert_eq!(
            (&request["intent"], &request["batch_mode"]),
            (&serde_json::json!("preferences"), &serde_json::json!("ask"))
        );
        assert!(app.prefs.is_some(), "the card stays open");

        // The Planner's model goes through `model pllm`; the Extractor follows it while it
        // is "same as Planner".
        let qllm = |app: &App| {
            let s = app.models.settings.as_ref().unwrap();
            spec(&s.role("qllm").unwrap().primary)
        };
        // Past the recurring method, watchdog, speed-up limit (D139) and reads rows.
        for _ in 0..5 {
            press(&mut app, KeyCode::Down);
        }
        assert_eq!(ROWS[app.prefs.as_ref().unwrap().row], Row::Model(0));
        assert_eq!(app.current(Row::Same), SAME);
        press(&mut app, KeyCode::Enter);
        app.prefs.as_mut().unwrap().typing = Some(Zeroizing::new(String::new()));
        for c in "llama3.1".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.current(Row::Model(0)), "local:llama3.1");
        assert_eq!(app.current(Row::Same), OWN, "the Extractor kept its model");

        // "same as Planner" copies it; the Extractor's own row is locked meanwhile.
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Right);
        assert_eq!(app.prefs.as_ref().unwrap().staged.as_deref(), Some(SAME));
        press(&mut app, KeyCode::Enter);
        assert_eq!(qllm(&app), "local:llama3.1");
        assert!(app.locked(Row::Model(1)).is_some());

        // "its own" moves to the Extractor's row, typing.
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Enter);
        assert_eq!(ROWS[app.prefs.as_ref().unwrap().row], Row::Model(1));
        for c in "qwen2.5:3b".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(qllm(&app), "local:qwen2.5:3b");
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
        app.stage_pref("extractor_model", "same");
        assert_eq!(app.prefs.as_ref().unwrap().staged.as_deref(), Some(SAME));
        assert_eq!(qllm(&app), "local:qwen2.5:3b");
        press(&mut app, KeyCode::Enter);
        assert_eq!(qllm(&app), "local:llama3.1");
        app.stage_pref("default_wallet", "nope");
        assert!(app.log.last().unwrap().1.contains("isn't a default wallet"));
    }
}
