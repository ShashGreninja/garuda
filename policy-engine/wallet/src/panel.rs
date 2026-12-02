//! The side panel: the approval card (the open one, or the last one with its outcome) or
//! the latest payments. It only shows; prompts still open as modals, so a card waiting
//! for approval can never be hidden, and passwords are typed only in the modal.

use engine_proto::Card;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Wrap};
use serde_json::Value;

/// Narrower than this, the panel is hidden and the chat gets the whole width.
pub const MIN_WIDTH: u16 = 100;
/// The panel is at least this wide, so a card's indented address (9 + 42) fits a line.
pub const MIN_PANEL: u16 = 53;
/// How many payments the history view asks for.
pub const ROWS: u32 = 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Card,
    History,
}

/// The card to show: the one waiting for approval, else the last one and how it ended.
pub struct Shown<'a> {
    pub card: &'a Card,
    pub waiting: bool,
    pub outcome: Option<&'a str>,
}

pub fn draw(
    f: &mut Frame,
    area: Rect,
    view: View,
    card: Option<Shown<'_>>,
    rows: &Value,
    scroll: u16,
) -> [(Rect, View); 2] {
    let (note, lines) = match view {
        View::Card => card_view(card),
        View::History => (String::new(), history_lines(rows)),
    };
    // Two tabs, the shown one highlighted; the caller makes them clickable (F3 also flips).
    let tab = |v: View, name: &'static str| {
        let style = if v == view {
            Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::new().fg(Color::DarkGray)
        };
        Span::styled(name, style)
    };
    let title = Line::from(vec![
        tab(View::Card, " Card "),
        Span::raw(" "),
        tab(View::History, " History "),
        Span::styled(note, Style::new().fg(Color::DarkGray)),
    ]);
    let tabs = [
        (Rect::new(area.x + 1, area.y, 6, 1), View::Card),
        (Rect::new(area.x + 8, area.y, 9, 1), View::History),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .title(title),
            )
            .wrap(Wrap { trim: false })
            .scroll((if view == View::History { scroll } else { 0 }, 0)),
        area,
    );
    tabs
}

fn card_view(card: Option<Shown<'_>>) -> (String, Vec<Line<'static>>) {
    let Some(s) = card else {
        return (
            String::new(),
            vec![Line::styled(
                "No card yet. A payment's card shows here.",
                Style::new().fg(Color::DarkGray),
            )],
        );
    };
    // Shortened here like the chat (hover shows them in full); the approval popup keeps
    // every address whole.
    let mut lines: Vec<Line<'static>> = crate::card_lines(s.card, &[], None)
        .into_iter()
        .map(|mut l| {
            for s in &mut l.spans {
                s.content = crate::fmt::shorten_all(&s.content).into();
            }
            l
        })
        .collect();
    lines.push(Line::raw(""));
    let status = if s.waiting {
        Line::styled(
            "Waiting for your approval",
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        )
    } else {
        Line::from(vec![
            Span::styled("Outcome  ", Style::new().add_modifier(Modifier::BOLD)),
            Span::raw(s.outcome.unwrap_or("in progress").to_string()),
        ])
    };
    lines.push(status);
    (
        if s.waiting {
            " waiting ".into()
        } else {
            " last ".into()
        },
        lines,
    )
}

/// One line per payment, newest first. Payments of one batch share a hash, so the ones
/// after the first are marked as part of it. Pending is yellow, sent green, the rest red.
pub fn history_lines(rows: &Value) -> Vec<Line<'static>> {
    let Some(rows) = rows.as_array() else {
        return vec![Line::styled(
            "Pipeline reads are off. Type `allow reads` to see payments here.",
            Style::new().fg(Color::DarkGray),
        )];
    };
    if rows.is_empty() {
        return vec![Line::styled(
            "No payments yet.",
            Style::new().fg(Color::DarkGray),
        )];
    }
    let s = |r: &Value, k: &str| r[k].as_str().unwrap_or("-").to_string();
    let mut prev: Option<&str> = None;
    rows.iter()
        .map(|r| {
            let status = s(r, "status");
            let color = match status.as_str() {
                "pending" => Color::Yellow,
                "sent" | "confirmed" => Color::Green,
                _ => Color::Red,
            };
            let hash = r["txHash"].as_str();
            let same = hash.is_some() && hash == prev;
            prev = hash;
            // A transfer from the chain indexer (D147): which way, and the other side.
            let who = if r["source"] == "chain" {
                let other = r["counterpartyName"].as_str().map_or_else(
                    || crate::fmt::short_addr(&s(r, "counterpartyAddress")),
                    str::to_string,
                );
                match r["direction"].as_str() {
                    Some("in") => format!("in from {other}"),
                    Some("out") => format!("out to {other}"),
                    _ => format!("{} to itself", s(r, "wallet")),
                }
            } else {
                r["payeeName"].as_str().map_or_else(
                    || crate::fmt::short_addr(&s(r, "payeeAddress")),
                    str::to_string,
                )
            };
            let date = s(r, "occurredUtc").chars().take(10).collect::<String>();
            Line::from(vec![
                Span::styled(format!("{status:<9}"), Style::new().fg(color)),
                Span::raw(format!(
                    "{}{who} {}  {date}",
                    if same { "└ " } else { "" },
                    crate::fmt::eth_text(&s(r, "amountDisplay"))
                )),
            ])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    fn text(rows: &Value, view: View, card: Option<Shown<'_>>) -> String {
        let mut t = Terminal::new(TestBackend::new(60, 14)).unwrap();
        t.draw(|f| {
            draw(f, f.area(), view, card, rows, 0);
        })
        .unwrap();
        let buf = t.backend().buffer().clone();
        buf.content().iter().map(|c| c.symbol()).collect()
    }

    #[test]
    fn history_marks_status_and_batches() {
        let rows = json!([
            {"status": "pending", "payeeName": "vinay", "amountDisplay": "0.01 ETH",
             "occurredUtc": "2026-11-12T10:00:00Z", "txHash": "0xa"},
            {"status": "sent", "payeeName": "rahul", "amountDisplay": "0.02 ETH",
             "occurredUtc": "2026-11-12T09:00:00Z", "txHash": "0xb"},
            {"status": "sent", "payeeName": null, "payeeAddress": "0x1234567890abcdef1234",
             "amountDisplay": "0.03 ETH", "occurredUtc": "2026-11-12T09:00:00Z", "txHash": "0xb"},
        ]);
        let lines = history_lines(&rows);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Yellow));
        assert_eq!(lines[1].spans[0].style.fg, Some(Color::Green));
        let third: String = lines[2].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(third.contains("└ 0x1234…1234 0.03 ETH"), "{third}");
        let screen = text(&rows, View::History, None);
        assert!(screen.contains("History"), "{screen}");
        assert!(screen.contains("vinay 0.01 ETH  2026-11-12"), "{screen}");
    }

    #[test]
    fn chain_rows_say_which_way_and_who() {
        let rows = json!([
            {"status": "confirmed", "source": "chain", "direction": "in", "counterpartyName": "rahul",
             "payeeName": "savings", "amountDisplay": "0.1 ETH", "occurredUtc": "2026-11-15 10:00:00",
             "txHash": "0x01"},
            {"status": "confirmed", "source": "chain", "direction": "out",
             "counterpartyAddress": "0x3333333333333333333333333333333333333333",
             "amountDisplay": "0.5 ETH", "occurredUtc": "2026-11-15 11:00:00", "txHash": "0x02"}
        ]);
        let screen = text(&rows, View::History, None);
        assert!(screen.contains("in from rahul 0.1 ETH"), "{screen}");
        assert!(screen.contains("out to 0x3333…3333 0.5 ETH"), "{screen}");
    }

    #[test]
    fn reads_off_and_no_card_say_so() {
        assert!(text(&Value::Null, View::History, None).contains("allow reads"));
        assert!(text(&Value::Null, View::Card, None).contains("No card yet"));
    }

    #[test]
    fn a_card_shows_waiting_or_its_outcome() {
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
            tokens: Vec::new(),
            speed: None,
        };
        let waiting = Shown {
            card: &card,
            waiting: true,
            outcome: None,
        };
        let s = text(&Value::Null, View::Card, Some(waiting));
        assert!(s.contains("Waiting for your approval"), "{s}");
        let done = Shown {
            card: &card,
            waiting: false,
            outcome: Some("sent 1 payment(s)"),
        };
        let s = text(&Value::Null, View::Card, Some(done));
        assert!(s.contains("Outcome  sent 1 payment(s)"), "{s}");
    }
}
