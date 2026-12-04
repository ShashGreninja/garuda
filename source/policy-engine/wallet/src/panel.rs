//! The side panel: the approval card (the open one, or the last one with its outcome) or
//! the latest payments. It only shows; prompts still open as modals, so a card waiting
//! for approval can never be hidden, and passwords are typed only in the modal.

use engine_proto::Card;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Padding, Paragraph};
use serde_json::Value;

/// Narrower than this, the panel is hidden and the chat gets the whole width.
pub const MIN_WIDTH: u16 = 100;
/// How many payments the history view asks for.
pub const ROWS: u32 = 20;

/// Separate the panel from the navigation above and the conversation beside it.
pub fn columns(area: Rect) -> (Rect, Option<Rect>) {
    const TOP_GAP: u16 = 1;
    if area.width < MIN_WIDTH || area.height < TOP_GAP + 4 {
        return (area, None);
    }
    let width = (area.width / 4).clamp(28, 40);
    let [chat, _, side] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(2),
        Constraint::Length(width),
    ])
    .areas(area);
    (
        chat,
        Some(Rect {
            y: side.y + TOP_GAP,
            height: side.height - TOP_GAP,
            ..side
        }),
    )
}

pub struct Drawn {
    pub tabs: [(Rect, View); 2],
    pub scroll_limit: u16,
}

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
    details: &mut Vec<(Rect, String)>,
) -> Drawn {
    let inner_width = area.width.saturating_sub(4);
    let (note, lines, tips) = match view {
        View::Card => card_view(card, inner_width),
        View::History => (String::new(), history_lines(rows), Vec::new()),
    };
    // The caller makes the tabs clickable (F3 also flips).
    let card = crate::look::button("Card", view == View::Card, inner_width);
    let history = crate::look::button("History", view == View::History, inner_width);
    let tab_widths = (card.width() as u16, history.width() as u16);
    let mut title = Line::from(vec![Span::raw(" "), card, Span::raw(" "), history]);
    let note = Span::styled(note, Style::new().fg(Color::DarkGray));
    if title.width() + note.width() <= area.width.saturating_sub(2) as usize {
        title.spans.push(note);
    }
    let (lines, _, tips) = crate::look::wrap_details(&lines, &tips, inner_width);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .padding(Padding::new(1, 1, 1, 0))
        .title(title);
    let inner = block.inner(area);
    let scroll_limit = lines
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    let scroll = scroll.min(scroll_limit);
    if scroll_limit > 0 {
        block = block.title_bottom(Line::raw(" Scroll ").right_aligned());
    }
    let tabs = [
        (Rect::new(inner.x, area.y, tab_widths.0, 1), View::Card),
        (
            Rect::new(inner.x + tab_widths.0 + 1, area.y, tab_widths.1, 1),
            View::History,
        ),
    ];
    f.render_widget(block, area);
    f.render_widget(Paragraph::new(lines.clone()).scroll((scroll, 0)), inner);
    details.extend(crate::look::tip_regions(
        f,
        inner,
        &lines,
        &tips,
        false,
        scroll as usize,
    ));
    Drawn { tabs, scroll_limit }
}

fn card_view(
    card: Option<Shown<'_>>,
    width: u16,
) -> (String, Vec<Line<'static>>, Vec<crate::look::Tip>) {
    let Some(s) = card else {
        return (
            String::new(),
            vec![Line::styled(
                "No payment to show yet.",
                Style::new().fg(Color::DarkGray),
            )],
            Vec::new(),
        );
    };
    let display = crate::card_display(s.card, &[], None, true, width);
    let mut lines = display.lines;
    let mut tips = display.tips;
    for (row, line) in lines.iter_mut().enumerate() {
        if line.width() > width as usize
            && let Some(span) = line.spans.last_mut()
            && crate::fmt::ids(&span.content).next() == Some(span.content.as_ref())
        {
            let exact = span.content.to_string();
            let shown = crate::fmt::short_addr(&exact);
            span.content = shown.clone().into();
            if let Some(tip) = tips.iter_mut().find(|tip| tip.row == row) {
                tip.shown = shown;
            }
        }
    }
    tips.sort_by_key(|tip| tip.row);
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
        tips,
    )
}

/// One line per payment, newest first. Payments of one batch share a hash, so the ones
/// after the first are marked as part of it. Pending is yellow, sent green, the rest red.
pub fn history_lines(rows: &Value) -> Vec<Line<'static>> {
    let Some(rows) = rows.as_array() else {
        return vec![Line::styled(
            "Wallet history is unavailable.",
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

/// A width-aware history table for a chat that can be resized or share space with the panel.
pub fn history_chat(
    rows: &Value,
    limit: Option<usize>,
    width: usize,
) -> (Vec<Line<'static>>, Vec<crate::look::Tip>) {
    use crate::{fmt, look};
    let all = rows.as_array().map(Vec::as_slice).unwrap_or_default();
    let count = all.len().min(limit.unwrap_or(all.len()));
    if count == 0 {
        return (vec![Line::raw("No payments match.")], Vec::new());
    }
    let title = limit
        .filter(|n| all.len() >= *n)
        .map_or_else(|| "Payments".into(), |n| format!("Last {n} payments"));
    let mut lines = vec![Line::styled(
        look::clip(&title, width),
        Style::new().fg(look::SKY).add_modifier(Modifier::BOLD),
    )];
    let mut tips = Vec::new();
    let gap = if width >= 45 { 2 } else { 1 };
    let date = if width >= 45 {
        10
    } else if width >= 28 {
        5
    } else {
        0
    };
    let amount = if width >= 94 {
        16
    } else if width >= 45 {
        12
    } else {
        width.min(9)
    };
    let status = if width >= 45 {
        9
    } else if width >= 28 {
        7
    } else {
        0
    };
    let fee = if width >= 61 { 10 } else { 0 };
    let tags = if width >= 100 {
        18
    } else if width >= 79 {
        14
    } else {
        0
    };
    let hash = if width >= 94 { 11 } else { 0 };
    let used: usize = [date, amount, status, fee, tags, hash]
        .into_iter()
        .filter(|&cells| cells != 0)
        .map(|cells| cells + gap)
        .sum();
    let party = width.saturating_sub(used).min(24);
    let widths = [date, party, amount, status, fee, tags, hash];
    let mut columns = [0; 7];
    for i in 1..columns.len() {
        columns[i] = columns[i - 1] + widths[i - 1] + if widths[i - 1] == 0 { 0 } else { gap };
    }
    let align = |i: usize, value: &str| {
        let clipped = look::clip(value, widths[i]);
        let padding = widths[i].saturating_sub(Span::raw(&clipped).width());
        if matches!(i, 2 | 4) {
            (clipped, padding, 0)
        } else {
            (clipped, 0, padding)
        }
    };
    let grid = |values: [&str; 7], styles: [Style; 7], fill: Style| {
        let mut spans = Vec::new();
        for (i, value) in values.into_iter().enumerate() {
            if widths[i] == 0 {
                continue;
            }
            if !spans.is_empty() {
                spans.push(Span::styled(" ".repeat(gap), fill));
            }
            let (shown, left, right) = align(i, value);
            spans.push(Span::styled(
                format!("{}{shown}{}", " ".repeat(left), " ".repeat(right)),
                fill.patch(styles[i]),
            ));
        }
        Line::from(spans)
    };
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let muted = Style::new().fg(look::MUTED);
    let plain = Style::new();
    let shaded = Style::new().bg(look::SURFACE);
    let party_label = match party {
        12.. => "Counterparty",
        9..=11 => "To / From",
        4..=8 => "Name",
        _ => "To",
    };
    lines.push(grid(
        [
            if date == 10 { "UTC date" } else { "UTC" },
            party_label,
            "Amount",
            "Status",
            "Fee (ETH)",
            "Tags",
            "Tx",
        ],
        [bold; 7],
        shaded,
    ));
    for (index, r) in all[..count].iter().rev().enumerate() {
        let field = |k: &str| r[k].as_str().unwrap_or("—");
        let timestamp = field("occurredUtc");
        let day = timestamp.split(['T', ' ']).next().unwrap_or("—");
        let day = if date == 5 {
            day.get(5..).unwrap_or(day)
        } else {
            day
        };
        let (name, address, direction) = if r["source"] == "chain" {
            let direction = match r["direction"].as_str() {
                Some("in") => "In ",
                Some("out") => "Out ",
                _ => "Self ",
            };
            (
                r["counterpartyName"].as_str(),
                field("counterpartyAddress"),
                direction,
            )
        } else {
            (r["payeeName"].as_str(), field("payeeAddress"), "")
        };
        let short_address = fmt::short_addr(address);
        let counterparty = format!("{direction}{}", name.unwrap_or(&short_address));
        let amount_display = field("amountDisplay");
        let quantity = amount_display.rsplit_once(' ').map_or_else(
            || amount_display.to_string(),
            |(n, unit)| format!("{} {unit}", fmt::truncate_decimal(n, 4)),
        );
        let exact_fee = r["gasCostWei"]
            .as_str()
            .and_then(|wei| wei.parse().ok())
            .map(fmt::wei_to_eth);
        let compact_fee = exact_fee
            .as_deref()
            .map_or_else(|| "—".into(), |n| fmt::truncate_decimal(n, 6));
        let state = if r["stuck"] == true {
            "Stuck"
        } else {
            field("status")
        };
        let state_style = match state {
            "sent" | "confirmed" => Style::new().fg(look::SAGE),
            "pending" | "Stuck" => Style::new().fg(Color::Yellow),
            "—" => muted,
            _ => Style::new().fg(Color::Red),
        };
        let tags = r["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|tag| format!("#{tag}"))
            .collect::<Vec<_>>()
            .join(" ");
        let tx = field("txHash");
        let short_tx = fmt::short_addr(tx);
        let mut track = |i: usize, value: &str, exact: &str| {
            let (shown, left, _) = align(i, value);
            if !shown.is_empty() && shown != exact {
                tips.push(look::Tip {
                    row: lines.len(),
                    shown,
                    exact: exact.to_string(),
                    column: Some(columns[i] + left),
                });
            }
        };
        track(0, day, timestamp);
        track(
            1,
            &counterparty,
            name.map_or(address, |_| counterparty.as_str()),
        );
        track(2, &quantity, amount_display);
        track(3, state, state);
        if let Some(exact) = exact_fee {
            track(4, &compact_fee, &format!("{exact} ETH"));
        }
        track(5, &tags, &tags);
        track(6, &short_tx, tx);
        lines.push(grid(
            [
                day,
                &counterparty,
                &quantity,
                state,
                &compact_fee,
                &tags,
                &short_tx,
            ],
            [muted, plain, bold, state_style, muted, muted, muted],
            if index % 2 == 0 { plain } else { shaded },
        ));
    }
    (lines, tips)
}

#[cfg(test)]
mod tests {
    use super::*;

    // regression: policy engine D210
    #[test]
    fn history_fits_the_chat_and_exposes_the_exact_fee() {
        let rows = serde_json::json!([{
            "payeeName": "a very long recipient name",
            "status": "confirmed", "amountDisplay": "0.012345678 ETH",
            "gasCostWei": "31500000000001", "occurredUtc": "2026-12-04T09:01:01Z"
        }]);
        for width in [25, 40, 61, 105] {
            let (lines, tips) = history_chat(&rows, None, width);
            assert_eq!(lines.len(), 3);
            assert!(lines.iter().all(|line| line.width() <= width));
            assert_eq!(
                tips.iter()
                    .any(|tip| tip.exact == "0.000031500000000001 ETH"),
                width >= 61
            );
        }
    }

    // regression: policy-engine D216
    #[test]
    fn history_keeps_dates_whole_and_aligns_values_across_rows() {
        let rows = serde_json::json!([
            {
                "occurredUtc": "2026-12-04 12:00:00",
                "payeeName": "parth",
                "amountDisplay": "0.03 ETH",
                "status": "sent",
                "tags": ["subscriptions"],
                "gasCostWei": "12500000000000",
                "txHash": "0xaabb1234567890abcdef1234567890abcdef1234567890abcdef12345678ccdd"
            },
            {
                "occurredUtc": "2026-12-03T12:30:00Z",
                "payeeName": "anshika",
                "amountDisplay": "12.5 USDT",
                "status": "pending",
                "gasCostWei": "1000000000000"
            }
        ]);
        for width in [12, 28, 36, 61, 94, 110, 160] {
            let (lines, tips) = history_chat(&rows, None, width);
            assert_eq!(lines.len(), 4);
            assert!(lines.iter().all(|line| line.width() <= width));
            if width >= 28 {
                let date = if width >= 45 { "2026-12-04" } else { "12-04" };
                assert!(lines[3].to_string().starts_with(date));
                assert!(tips.iter().any(|tip| tip.exact == "2026-12-04 12:00:00"));
            }
        }
        let (lines, tips) = history_chat(&rows, None, 110);
        let first = lines[2].to_string();
        let second = lines[3].to_string();
        assert!(first.starts_with("2026-12-03  anshika"));
        assert!(second.contains("#subscriptions"));
        let end_of = |line: &str, needle: &str| line.find(needle).unwrap() + needle.len();
        assert_eq!(end_of(&first, "12.5 USDT"), end_of(&second, "0.03 ETH"));
        assert!(
            lines[2]
                .spans
                .iter()
                .any(|span| span.style.fg == Some(Color::Yellow))
        );
        assert!(
            lines[3]
                .spans
                .iter()
                .all(|span| span.style.bg == Some(crate::look::SURFACE))
        );
        let fee = tips
            .iter()
            .find(|tip| tip.exact == "0.0000125 ETH")
            .unwrap();
        assert_eq!(fee.column, second.find("0.000012"));
        assert!(tips.iter().any(|tip| tip.exact.starts_with("0xaabb1234")));
    }

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    // regression: policy-engine D215
    #[test]
    fn the_tabs_and_text_are_inset_below_the_navigation() {
        let mut t = Terminal::new(TestBackend::new(MIN_WIDTH, 22)).unwrap();
        let body = Rect::new(0, 1, MIN_WIDTH, 20);
        let (_, side) = columns(body);
        let side = side.unwrap();
        let mut tabs = None;
        t.draw(|f| {
            let drawn = draw(f, side, View::Card, None, &Value::Null, 0, &mut Vec::new());
            tabs = Some(drawn.tabs);
        })
        .unwrap();
        let buf = t.backend().buffer();
        assert_eq!(side.y, body.y + 1);
        assert_eq!(side.bottom(), body.bottom());
        assert!((side.left()..side.right()).all(|x| buf[(x, body.y)].symbol() == " "));
        for ((rect, _), label) in tabs.unwrap().into_iter().zip(["Card", "History"]) {
            assert_eq!(rect.y, side.y);
            assert!(crate::find_text(buf, rect, label).is_some());
        }
        let text = crate::find_text(buf, side, "No payment to show yet.").unwrap();
        assert_eq!((text.x, text.y), (side.x + 2, side.y + 2));
    }

    fn text(rows: &Value, view: View, card: Option<Shown<'_>>) -> String {
        let mut t = Terminal::new(TestBackend::new(60, 14)).unwrap();
        t.draw(|f| {
            draw(f, f.area(), view, card, rows, 0, &mut Vec::new());
        })
        .unwrap();
        let buf = t.backend().buffer().clone();
        buf.content().iter().map(|c| c.symbol()).collect()
    }

    #[test]
    fn a_narrow_card_reveals_the_recipient_address_and_scrolls_to_the_outcome() {
        let address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8";
        let card = Card {
            network: "anvil".into(),
            chain_id: 31337,
            payer_name: "savings".into(),
            payer_address: "0xabc".into(),
            balance_eth: "10".into(),
            payments: vec![
                serde_json::from_value(json!({
                    "payee_name": "vinay", "payee_address": address,
                    "saved": true, "amount_eth": "0.01", "tx_cap_eth": null,
                    "weekly_cap_eth": null, "week_total_eth": "0.01", "over_cap": false
                }))
                .unwrap(),
            ],
            total_eth: "0.01".into(),
            max_fee_eth: "0.0001".into(),
            tokens: vec![],
            tags: vec![],
            files: vec![],
            notes: vec![],
            simulation: Vec::new(),
            signer: None,
            speed: None,
        };
        let shown = || Shown {
            card: &card,
            waiting: false,
            outcome: Some("confirmed"),
        };
        let mut terminal = Terminal::new(TestBackend::new(33, 10)).unwrap();
        let mut detail = Vec::new();
        let mut limit = 0;
        terminal
            .draw(|frame| {
                let drawn = draw(
                    frame,
                    frame.area(),
                    View::Card,
                    Some(shown()),
                    &Value::Null,
                    1,
                    &mut detail,
                );
                limit = drawn.scroll_limit;
            })
            .unwrap();
        assert!(limit > 0);
        assert!(detail.iter().any(|(_, value)| value == address));
        terminal
            .draw(|frame| {
                draw(
                    frame,
                    frame.area(),
                    View::Card,
                    Some(shown()),
                    &Value::Null,
                    limit,
                    &mut Vec::new(),
                );
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("Outcome  confirmed"), "{screen}");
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
        assert!(text(&Value::Null, View::History, None).contains("Wallet history is unavailable"));
        assert!(text(&Value::Null, View::Card, None).contains("No payment to show yet."));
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
            simulation: Vec::new(),
            signer: None,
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
