//! The Home screen: the balance, today's and the last 7 days' payments, a 7-day chart and
//! spending by tag. Its numbers come from fixed read-only queries the wallet writes itself
//! (`stats_sql`, `days_sql`, `tags_sql`), never from the model, and need pipeline reads.
//! Every bar also prints its value as text, so nothing is shown by length or colour alone.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Bar, BarChart, BarGroup, Block, BorderType, Borders, Paragraph, Wrap};
use serde_json::Value;

use crate::fmt;

/// Payments that count as spent: the same rule the model is given for `insight`.
const SPENT: &str = "status IN ('sent','confirmed')";

/// `AND <col> = '<payer>'`: only the default wallet's payments, or every wallet's when there
/// is none. The name is quoted SQL-style, so a quote in it can't end the string.
fn of(payer: Option<&str>, col: &str) -> String {
    payer.map_or_else(String::new, |p| {
        format!(" AND {col} = '{}'", p.replace('\'', "''"))
    })
}

/// Pending this long counts as stuck, as the engine's `pending` marks it (D142).
const STUCK_SECS: u64 = 180;

/// One row: payments and ETH (in gwei) today, in the last 7 days, and in the 7 days before;
/// then how many payments are stuck (pending over `STUCK_SECS`, watchdog on or off).
pub fn stats_sql(chain_id: u64, payer: Option<&str>) -> String {
    format!(
        "SELECT \
         COUNT(CASE WHEN occurred_at >= unixepoch('now','start of day') THEN 1 END) AS today_n, \
         COALESCE(SUM(CASE WHEN occurred_at >= unixepoch('now','start of day') THEN amount_gwei END), 0) AS today_gwei, \
         COUNT(CASE WHEN occurred_at >= unixepoch('now','-7 days') THEN 1 END) AS week_n, \
         COALESCE(SUM(CASE WHEN occurred_at >= unixepoch('now','-7 days') THEN amount_gwei END), 0) AS week_gwei, \
         COALESCE(SUM(CASE WHEN occurred_at < unixepoch('now','-7 days') THEN amount_gwei END), 0) AS prev_gwei, \
         (SELECT COUNT(*) FROM transactions WHERE status = 'pending' AND chain_id = {chain_id}{who} \
         AND created_at <= unixepoch('now') - {STUCK_SECS}) AS stuck_n \
         FROM transactions WHERE {SPENT} AND chain_id = {chain_id}{who} \
         AND occurred_at >= unixepoch('now','-14 days')",
        who = of(payer, "payer_wallet_name")
    )
}

/// ETH (gwei) and payments per UTC day, for today and the 6 days before.
pub fn days_sql(chain_id: u64, payer: Option<&str>) -> String {
    format!(
        "SELECT date(occurred_at, 'unixepoch') AS day, COALESCE(SUM(amount_gwei), 0) AS sent_gwei, \
         COUNT(*) AS n FROM transactions WHERE {SPENT} AND chain_id = {chain_id}{} \
         AND occurred_at >= unixepoch('now','-6 days','start of day') GROUP BY day ORDER BY day",
        of(payer, "payer_wallet_name")
    )
}

/// The tags spent on most in the last 7 days.
pub fn tags_sql(chain_id: u64, payer: Option<&str>) -> String {
    format!(
        "SELECT tt.tag_id AS tag, COALESCE(SUM(t.amount_gwei), 0) AS sent_gwei \
         FROM transactions t JOIN transaction_tags tt ON tt.tx_id = t.tx_id \
         WHERE t.{SPENT} AND t.chain_id = {chain_id}{} \
         AND t.occurred_at >= unixepoch('now','-7 days') \
         GROUP BY tt.tag_id ORDER BY sent_gwei DESC LIMIT 6",
        of(payer, "t.payer_wallet_name")
    )
}

/// A query answer's rows.
fn rows(v: &Value) -> &[Value] {
    v["rows"].as_array().map(Vec::as_slice).unwrap_or_default()
}

/// A cell as a whole number (counts and gwei are integers).
fn int(v: &Value) -> u128 {
    v.as_u64()
        .map(u128::from)
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0)
}

/// Gwei as rounded ETH text.
pub fn eth(gwei: u128) -> String {
    let g = i64::try_from(gwei).unwrap_or(i64::MAX);
    format!("{} ETH", fmt::eth(&crate::gwei_to_eth(g)))
}

/// The network as a badge: green for the local test chain, yellow for public testnets, red
/// for anything else (which the engine never pins). The words say it too.
pub fn badge(network: &str) -> (String, Color) {
    match network {
        "anvil" => ("● LOCAL · test funds".into(), Color::Green),
        "sepolia" | "ephemery" | "hoodi" => (format!("● TESTNET · {network}"), Color::Yellow),
        other => (format!("▲ UNKNOWN NETWORK · {other}"), Color::Red),
    }
}

/// The last 7 UTC days, oldest first: (weekday label, YYYY-MM-DD).
pub fn last_days(now: u64) -> Vec<(&'static str, String)> {
    const NAMES: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let today = (now / 86_400) as i64;
    (0..7)
        .rev()
        .map(|back| {
            let d = today - back;
            (NAMES[(d.rem_euclid(7)) as usize], civil(d))
        })
        .collect()
}

/// Days since 1970-01-01 as YYYY-MM-DD (Howard Hinnant's `civil_from_days`).
pub(crate) fn civil(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The 7 days with what was spent on each (0 for a day with no payments).
pub fn per_day(days: &Value, now: u64) -> Vec<(&'static str, u128)> {
    last_days(now)
        .into_iter()
        .map(|(name, date)| {
            let sent = (rows(days).iter())
                .find(|r| r[0].as_str() == Some(date.as_str()))
                .map_or(0, |r| int(&r[1]));
            (name, sent)
        })
        .collect()
}

/// Spending by tag, largest first.
pub fn per_tag(tags: &Value) -> Vec<(String, u128)> {
    (rows(tags).iter())
        .map(|r| (format!("#{}", r[0].as_str().unwrap_or("?")), int(&r[1])))
        .collect()
}

/// Text bars: `label  ██████▌     0.05 ETH`, the longest `width` cells wide.
pub fn bars(items: &[(String, u128)], width: usize) -> Vec<String> {
    const PARTS: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let max = items.iter().map(|(_, v)| *v).max().unwrap_or(0).max(1);
    let label = items
        .iter()
        .map(|(l, _)| l.chars().count())
        .max()
        .unwrap_or(0);
    items
        .iter()
        .map(|(l, v)| {
            let eighths = (v * width as u128 * 8 / max) as usize;
            let bar = "█".repeat(eighths / 8) + PARTS[eighths % 8];
            let pad = width + 1 - bar.chars().count().min(width + 1);
            format!("{l:<label$}  {bar}{}{}", " ".repeat(pad), eth(*v))
        })
        .collect()
}

/// The spending charts as chat text (`/chart`).
pub fn chart_text(days: &Value, tags: &Value, now: u64) -> String {
    let week: Vec<(String, u128)> = (per_day(days, now).into_iter())
        .map(|(n, v)| (n.to_string(), v))
        .collect();
    let mut out = vec!["Spent per day, last 7 days (UTC)".to_string()];
    out.extend(bars(&week, 24));
    let tags = per_tag(tags);
    if !tags.is_empty() {
        out.push(String::new());
        out.push("Spent by tag, last 7 days".into());
        out.extend(bars(&tags, 24));
    }
    out.join("\n")
}

/// What the Home screen shows.
pub struct Home<'a> {
    pub payer: Option<&'a str>,
    /// The paying wallet's exact balance, if known.
    pub balance: Option<&'a str>,
    pub reads: bool,
    pub stats: &'a Value,
    pub days: &'a Value,
    pub tags: &'a Value,
    pub rows: &'a Value,
    /// The `mandates` answer.
    pub mandates: &'a Value,
    /// The latest chat lines.
    pub chat: Vec<Line<'static>>,
    pub now: u64,
    /// `getting_started`: drawn on top while any item is left.
    pub start: Vec<(bool, String)>,
}

/// The Getting started list (D136): each step, whether it is done, and how to do it. Fixed
/// text, no model involved. `models`: why the models can't run yet; `ready`: the engine's
/// last `ready`; `directory`: `query directory` (Null while reads are off, so payees aren't
/// listed).
pub fn getting_started(
    models: Result<(), String>,
    ready: Option<&Value>,
    directory: &Value,
) -> Vec<(bool, String)> {
    let mut out = vec![match models {
        Ok(()) => (true, "Models: set (F6 to change)".to_string()),
        Err(e) => (
            false,
            format!(
                "Models ({e}): F6 → Planner: ←/→ picks the provider, Enter types the model and \
                 API key. Until then, /help lists the commands you can type."
            ),
        ),
    }];
    let Some(r) = ready else { return out };
    out.push(if r["password_set"] == true {
        (true, "Policy password: set".into())
    } else {
        (
            false,
            "Policy password: set it in another terminal with `policy-engine password set` \
             (`onboard` shows the exact command)"
                .into(),
        )
    });
    out.push(if r["payers"].as_array().is_some_and(|p| !p.is_empty()) {
        (true, "A wallet: added".into())
    } else {
        (
            false,
            "A wallet: `add wallet <name> <keystore file>` (make one with `cast wallet new`)"
                .into(),
        )
    });
    if let Some(p) = directory["payees"].as_array() {
        out.push(if p.is_empty() {
            (
                false,
                "Payees: say who you pay, e.g. `alice is 0x…` or `bob is bob.eth`".into(),
            )
        } else {
            (true, "Payees: saved".into())
        });
    }
    let net = r["network"].as_str().unwrap_or("?");
    out.push((
        true,
        format!("Network: {net} (use /network <name> to switch)"),
    ));
    out
}

fn tile<'a>(title: &'a str, lines: Vec<Line<'a>>) -> Paragraph<'a> {
    Paragraph::new(lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .title(Span::styled(
                format!(" {title} "),
                Style::new().add_modifier(Modifier::BOLD),
            )),
    )
}

/// One line per mandate: who, how much and how often, how far along, and when next.
pub fn mandate_lines(v: &Value) -> Vec<Line<'static>> {
    let list = v["mandates"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if list.is_empty() {
        return vec![dim(
            "No mandates. Try: /recurring every week pay vinay 0.01 4 times",
        )];
    }
    list.iter()
        .map(|m| {
            let s = |k: &str| m[k].as_str().unwrap_or("-").to_string();
            let who = m["payee"]
                .as_str()
                .map_or_else(|| fmt::short_addr(&s("payee_address")), str::to_string);
            // The status in words only when it isn't the usual one; the dot's colour repeats it.
            let status = s("status");
            let (colour, word) = match status.as_str() {
                "active" => (Color::Green, String::new()),
                "paused" => (Color::Yellow, " paused".into()),
                _ => (Color::DarkGray, format!(" {status}")),
            };
            Line::from(vec![
                Span::styled("● ", Style::new().fg(colour)),
                Span::raw(format!(
                    "#{} {who} {} ETH/{} · {}/{} · next {}{word}",
                    m["id"],
                    fmt::eth(&s("amount_eth")),
                    s("every"),
                    m["paid"].as_u64().map_or("?".into(), |p| p.to_string()),
                    m["count"],
                    s("next_due"),
                )),
            ])
        })
        .collect()
}

fn big(text: String) -> Line<'static> {
    Line::styled(text, Style::new().add_modifier(Modifier::BOLD))
}

fn dim(text: impl Into<String>) -> Line<'static> {
    Line::styled(text.into(), Style::new().fg(Color::DarkGray))
}

/// Draws Home and returns the boxes it drew, for the mouse to select within.
pub fn draw(f: &mut Frame, area: Rect, h: &Home<'_>) -> [Rect; 8] {
    let area = if h.start.iter().all(|(done, _)| *done) {
        area
    } else {
        let lines: Vec<Line> = (h.start.iter())
            .map(|(done, text)| {
                let (mark, colour) = if *done {
                    ("✓ ", Color::Green)
                } else {
                    ("✗ ", Color::Red)
                };
                Line::from(vec![
                    Span::styled(mark, Style::new().fg(colour)),
                    Span::raw(text.clone()),
                ])
            })
            .collect();
        // Room for each item, and for one wrapped line each on a narrow screen.
        let rows = (2 * lines.len() as u16 + 2).min(area.height / 2);
        let [top, rest] =
            Layout::vertical([Constraint::Length(rows), Constraint::Min(0)]).areas(area);
        f.render_widget(tile("Getting started", lines), top);
        rest
    };
    let [tiles, charts, lists, chat] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Length(8),
        Constraint::Min(7),
        Constraint::Length(5),
    ])
    .areas(area);
    let [recent, mandates] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(lists);
    let [t1, t2, t3] = Layout::horizontal([Constraint::Fill(1); 3]).areas(tiles);
    let no_reads = || vec![dim("Use /allow reads to see this.")];

    let balance = match (h.payer, h.balance) {
        (None, _) => vec![dim("No wallet yet: add wallet <name>")],
        (Some(p), Some(b)) => vec![big(format!("{} ETH", fmt::eth(b))), dim(p.to_string())],
        (Some(p), None) if h.reads => vec![big("…".into()), dim(p.to_string())],
        (Some(_), None) => no_reads(),
    };
    f.render_widget(tile("Balance", balance), t1);

    let s = rows(h.stats).first();
    let count = |k: usize| s.map_or(0, |r| int(&r[k]));
    let payments = |n: u128| format!("{n} payment{}", if n == 1 { "" } else { "s" });
    let (today, week) = if !h.reads || s.is_none() {
        (no_reads(), no_reads())
    } else {
        let (now_w, prev) = (count(3), count(4));
        let change = match now_w.cmp(&prev) {
            _ if prev == 0 => dim("nothing the week before"),
            std::cmp::Ordering::Greater => {
                dim(format!("▲ +{} on the week before", eth(now_w - prev)))
            }
            std::cmp::Ordering::Less => dim(format!("▼ -{} on the week before", eth(prev - now_w))),
            std::cmp::Ordering::Equal => dim("same as the week before"),
        };
        let mut today = vec![
            big(format!("{} sent", eth(count(1)))),
            dim(payments(count(0))),
        ];
        // Shown whether or not the watchdog is on (D142).
        if count(5) > 0 {
            today.push(Line::from(Span::styled(
                format!("⚠ {} stuck: /pending", payments(count(5))),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
        }
        (
            today,
            vec![
                big(format!("{} sent", eth(now_w))),
                dim(payments(count(2))),
                change,
            ],
        )
    };
    f.render_widget(tile("Today", today), t2);
    f.render_widget(tile("Last 7 days", week), t3);

    let [by_day, by_tag] =
        Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)]).areas(charts);
    let day_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(" Spent per day (UTC) ");
    if h.reads {
        let week = per_day(h.days, h.now);
        let total: u128 = week.iter().map(|(_, v)| v).sum();
        let busiest = week.iter().max_by_key(|(_, v)| *v).filter(|(_, v)| *v > 0);
        let inner = day_block.inner(by_day);
        f.render_widget(day_block, by_day);
        let [plot, caption] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(inner);
        let width = (plot.width / 7).saturating_sub(1).max(3);
        let list: Vec<Bar> = week
            .iter()
            .map(|(name, v)| {
                Bar::default()
                    // Micro-ETH keeps small payments visible in a u64.
                    .value(u64::try_from(*v / 1_000).unwrap_or(u64::MAX))
                    .text_value(if *v == 0 {
                        String::new()
                    } else {
                        fmt::eth(&crate::gwei_to_eth(*v as i64))
                    })
                    .label(Line::from(*name))
            })
            .collect();
        f.render_widget(
            BarChart::default()
                .data(BarGroup::default().bars(&list))
                .bar_width(width)
                .bar_gap(1)
                .bar_style(Style::new().fg(Color::Cyan))
                .value_style(Style::new().fg(Color::Black).bg(Color::Cyan)),
            plot,
        );
        let said = match busiest {
            Some((d, v)) => format!("{} in all · most on {d}: {}", eth(total), eth(*v)),
            None => "No payments in the last 7 days.".into(),
        };
        f.render_widget(Paragraph::new(dim(said)), caption);
    } else {
        f.render_widget(Paragraph::new(no_reads()).block(day_block), by_day);
    }

    let tags = per_tag(h.tags);
    let tag_lines: Vec<Line> = if !h.reads {
        no_reads()
    } else if tags.is_empty() {
        vec![dim("No tagged payments in the last 7 days.")]
    } else {
        let w = (by_tag.width as usize).saturating_sub(30).clamp(4, 20);
        bars(&tags, w).into_iter().map(Line::raw).collect()
    };
    f.render_widget(tile("By tag, last 7 days", tag_lines), by_tag);

    // Only the default wallet's payments and mandates.
    let mine = |v: &Value, k: &str| match (v.as_array(), h.payer) {
        (Some(l), Some(p)) => Value::Array(l.iter().filter(|r| r[k] == p).cloned().collect()),
        _ => v.clone(),
    };
    let mut latest = crate::panel::history_lines(&mine(h.rows, "payerWalletName"));
    latest.truncate(recent.height.saturating_sub(2) as usize);
    f.render_widget(tile("Latest payments", latest), recent);
    let list = if h.reads {
        mandate_lines(&serde_json::json!({"mandates": mine(&h.mandates["mandates"], "payer")}))
    } else {
        no_reads()
    };
    f.render_widget(tile("Mandates", list), mandates);
    f.render_widget(
        tile("Chat · Enter or Alt+→ to open it", h.chat.clone()),
        chat,
    );
    [t1, t2, t3, by_day, by_tag, recent, mandates, chat]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 2026-11-15 12:00 UTC, a Sunday.
    const NOW: u64 = 1_794_744_000;

    #[test]
    fn days_and_weekdays() {
        let d = last_days(NOW);
        assert_eq!(d.len(), 7);
        assert_eq!(d[6], ("Sun", "2026-11-15".to_string()));
        assert_eq!(d[0], ("Mon", "2026-11-09".to_string()));
        assert_eq!(civil(0), "1970-01-01");
        assert_eq!(civil(-1), "1969-12-31");
    }

    #[test]
    fn missing_days_are_zero_and_bars_print_values() {
        let days = json!({"columns": ["day", "sent_gwei", "n"],
                          "rows": [["2026-11-14", 30_000_000, 2], ["2026-11-15", 10_000_000, 1]]});
        let week = per_day(&days, NOW);
        assert_eq!(week[5], ("Sat", 30_000_000));
        assert_eq!(week[6], ("Sun", 10_000_000));
        assert_eq!(week[0].1, 0);
        let b = bars(
            &[("#rent".into(), 30_000_000), ("#food".into(), 10_000_000)],
            8,
        );
        assert_eq!(b[0], "#rent  ████████ 0.03 ETH");
        assert_eq!(b[1], "#food  ██▋      0.01 ETH");
        let text = chart_text(&days, &json!({"rows": [["rent", 30_000_000]]}), NOW);
        assert!(text.contains("Sat  ") && text.contains("#rent"), "{text}");
    }

    #[test]
    fn badges_say_what_network_it_is() {
        assert_eq!(badge("anvil").1, Color::Green);
        assert!(badge("sepolia").0.contains("TESTNET"));
        assert_eq!(badge("mainnet").1, Color::Red);
    }

    #[test]
    fn getting_started_lists_what_is_left() {
        let fresh = json!({"password_set": false, "payers": [], "network": "sepolia"});
        let l = getting_started(
            Err("no openrouter API key".into()),
            Some(&fresh),
            &Value::Null,
        );
        assert_eq!(
            l.iter().map(|x| x.0).collect::<Vec<_>>(),
            [false, false, false, true]
        );
        assert!(l[0].1.contains("no openrouter API key") && l[0].1.contains("F6"));
        assert!(l[3].1.contains("sepolia"));
        let set = json!({"password_set": true, "payers": ["savings"], "network": "anvil"});
        let l = getting_started(Ok(()), Some(&set), &json!({"payees": [{"name": "alice"}]}));
        assert!(l.iter().all(|x| x.0), "{l:?}");
        let l = getting_started(Ok(()), Some(&set), &json!({"payees": []}));
        assert!(!l[3].0, "no payees yet");
        assert_eq!(getting_started(Ok(()), None, &Value::Null).len(), 1);
    }

    #[test]
    fn home_draws_with_and_without_reads() {
        let stats = json!({"rows": [[1, 10_000_000, 3, 50_000_000, 20_000_000]]});
        let mandates = json!({"mandates": [{"id": 1000001, "payee": "vinay", "amount_eth": "0.01",
            "every": "week", "count": 4, "paid": 1, "status": "active", "next_due": "2026-11-20",
            "payer": "savings"}, {"id": 1000002, "payee": "rahul", "payer": "travel"}]});
        let screen = |reads: bool| {
            let mut t =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
            let h = Home {
                payer: Some("savings"),
                balance: Some("12.3456789"),
                reads,
                stats: &stats,
                days: &Value::Null,
                tags: &Value::Null,
                rows: &Value::Null,
                mandates: &mandates,
                chat: vec![],
                now: NOW,
                start: vec![],
            };
            t.draw(|f| {
                draw(f, f.area(), &h);
            })
            .unwrap();
            let b = t.backend().buffer().clone();
            b.content().iter().map(|c| c.symbol()).collect::<String>()
        };
        let s = screen(true);
        assert!(
            s.contains("12.345679 ETH") && s.contains("0.01 ETH sent"),
            "{s}"
        );
        assert!(s.contains("▲ +0.03 ETH on the week before"), "{s}");
        assert!(
            s.contains("● #1000001 vinay 0.01 ETH/week · 1/4 · next") && s.contains("2026-11-20"),
            "{s}"
        );
        assert!(!s.contains("#1000002"), "another wallet's mandate: {s}");
        assert!(screen(false).contains("allow reads"));
    }

    #[test]
    fn home_queries_only_the_default_wallet() {
        let q = stats_sql(1, Some("travel"));
        assert!(q.contains("AND payer_wallet_name = 'travel'"), "{q}");
        assert!(tags_sql(1, Some("o'x")).contains("t.payer_wallet_name = 'o''x'"));
        assert!(!days_sql(1, None).contains("payer_wallet_name"));
    }
}
