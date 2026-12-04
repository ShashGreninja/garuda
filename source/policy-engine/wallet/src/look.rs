//! How the screen is finished for the terminal it is on. `NO_COLOR` (any value, see
//! no-color.org) drops every colour but keeps bold, underline, dim and reverse; what had a
//! coloured ground is drawn reversed, so a banner still stands out. `WALLET_ASCII=1` draws
//! only ASCII, for terminals and screen readers that don't cope with symbols. Both are a
//! last pass over the drawn frame, so every screen follows them.
//!
//! Also: the word under the mouse, for the full-address hover.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::ops::Range;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Look {
    pub color: bool,
    pub ascii: bool,
}

impl Look {
    pub fn from_env() -> Look {
        let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
        Look {
            color: !set("NO_COLOR"),
            ascii: std::env::var("WALLET_ASCII").is_ok_and(|v| v == "1"),
        }
    }
}

/// A plain stand-in for a symbol the wallet draws; `?` for anything else outside ASCII.
pub fn ascii(symbol: &str) -> &'static str {
    match symbol {
        "─" | "━" | "═" => "-",
        "│" | "┃" | "║" | "▏" => "|",
        "╭" | "╮" | "╰" | "╯" | "┌" | "┐" | "└" | "┘" | "┏" | "┓" | "┗" | "┛" | "├" | "┤" => {
            "+"
        }
        "•" | "●" | "◆" | "·" => "*",
        "…" => "~",
        "▌" => "_",
        "█" | "▉" | "▊" | "▋" | "▍" | "▎" => "#",
        "░" => ".",
        "▲" | "↑" => "^",
        "▼" | "↓" | "▾" => "v",
        "←" | "‹" => "<",
        "→" | "›" | "▸" => ">",
        "⚠" => "!",
        "⛔" => "X",
        "✓" => "+",
        "✗" => "x",
        "🏷" => "#",
        "📎" => "@",
        "⚙" => "%",
        s if s.starts_with(|c: char| ('\u{2800}'..='\u{28ff}').contains(&c)) => "*",
        _ => "?",
    }
}

// Dark terminal surfaces with a trace of green. The wordmark uses Ownrail's lime and sky.
pub const CANVAS: Color = Color::Rgb(25, 28, 27);
pub const SURFACE: Color = Color::Rgb(35, 41, 38);
pub const FOCUS: Color = Color::Rgb(51, 63, 56);
pub const MUTED: Color = Color::Rgb(169, 183, 176);
pub const SAGE: Color = Color::Rgb(180, 199, 179);
pub const PAPER: Color = Color::Rgb(255, 244, 217);
pub const SKY: Color = Color::Rgb(131, 207, 234);
const BUTTON: Color = Color::Rgb(63, 74, 69);
const BUTTON_HOVER: Color = Color::Rgb(75, 113, 132);
const ACTIVE_BUTTON_HOVER: Color = Color::Rgb(190, 226, 241);
const LIME: Color = Color::Rgb(186, 250, 21);
const AMBER: Color = Color::Rgb(255, 204, 101);
const BERRY: Color = Color::Rgb(189, 51, 98);

fn foreground(color: Color) -> Color {
    match color {
        Color::Black => CANVAS,
        Color::Green | Color::LightGreen => SAGE,
        Color::Cyan | Color::LightCyan | Color::Blue | Color::LightBlue => SKY,
        Color::Red | Color::LightRed | Color::Yellow | Color::LightYellow => AMBER,
        Color::DarkGray | Color::Gray => MUTED,
        Color::Magenta | Color::LightMagenta => SKY,
        Color::Reset | Color::White => PAPER,
        color => color,
    }
}

fn background(color: Color) -> Color {
    match color {
        Color::Reset | Color::Black => CANVAS,
        Color::DarkGray | Color::Gray => SURFACE,
        Color::Green | Color::LightGreen => FOCUS,
        Color::Red | Color::LightRed | Color::Magenta => BERRY,
        other => foreground(other),
    }
}

pub const WORDMARK_WIDTH: u16 = 6 * 5 * 2 + 5 * 2;
pub const WORDMARK_ROWS: u16 = 5;
pub const COMPACT_WORDMARK_WIDTH: u16 = WORDMARK_WIDTH / 2;

/// The launcher's five-row GARUDA mark, including its lime-to-sky treatment.
pub fn wordmark() -> Vec<Line<'static>> {
    wordmark_at_scale(false)
}

/// The same glyphs at one terminal cell per pixel.
pub fn compact_wordmark() -> Vec<Line<'static>> {
    wordmark_at_scale(true)
}

fn wordmark_at_scale(compact: bool) -> Vec<Line<'static>> {
    let (pixel, space) = if compact {
        ("█", " ")
    } else {
        ("██", "  ")
    };
    let glyphs = [
        [".####", "#....", "#..##", "#...#", ".####"],
        [".###.", "#...#", "#####", "#...#", "#...#"],
        ["####.", "#...#", "####.", "#..#.", "#...#"],
        ["#...#", "#...#", "#...#", "#...#", ".###."],
        ["####.", "#...#", "#...#", "#...#", "####."],
    ];
    let colors = [
        LIME,
        LIME,
        Color::Rgb(159, 232, 106),
        Color::Rgb(143, 220, 174),
        SKY,
    ];
    (0..usize::from(WORDMARK_ROWS))
        .map(|row| {
            let text = [0, 1, 2, 3, 4, 1]
                .map(|letter| glyphs[letter][row].replace('#', pixel).replace('.', space))
                .join(space);
            Line::from(Span::styled(
                text,
                ratatui::style::Style::new().fg(colors[row]),
            ))
        })
        .collect()
}

/// The last pass over a drawn frame.
pub fn finish(buf: &mut Buffer, look: Look) {
    let area = buf.area;
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let Some(cell) = buf.cell_mut((x, y)) else {
                continue;
            };
            if look.color {
                cell.fg = if cell.fg == Color::Black
                    && matches!(
                        cell.bg,
                        Color::Green
                            | Color::LightGreen
                            | Color::Red
                            | Color::LightRed
                            | Color::Magenta
                    ) {
                    PAPER
                } else {
                    foreground(cell.fg)
                };
                cell.bg = background(cell.bg);
            } else {
                let had_ground = !matches!(cell.bg, Color::Reset | SURFACE);
                let active_button = cell.bg == SAGE && cell.fg == CANVAS;
                cell.fg = Color::Reset;
                cell.bg = Color::Reset;
                if had_ground {
                    cell.modifier.insert(Modifier::REVERSED);
                }
                if active_button {
                    cell.modifier.insert(Modifier::UNDERLINED);
                }
            }
            if look.ascii && !cell.symbol().is_ascii() {
                let plain = ascii(cell.symbol());
                cell.set_symbol(plain);
            }
        }
    }
}

/// The word under (x, y): the run of non-blank symbols around it, without the brackets,
/// quotes and punctuation that sit next to an address.
pub fn word_at(buf: &Buffer, x: u16, y: u16) -> String {
    let area = buf.area;
    if !(area.left()..area.right()).contains(&x) || !(area.top()..area.bottom()).contains(&y) {
        return String::new();
    }
    let blank = |x: u16| buf[(x, y)].symbol().trim().is_empty() || buf[(x, y)].symbol() == "│";
    if blank(x) {
        return String::new();
    }
    let (mut from, mut to) = (x, x);
    while from > area.left() && !blank(from - 1) {
        from -= 1;
    }
    while to + 1 < area.right() && !blank(to + 1) {
        to += 1;
    }
    let word: String = (from..=to).map(|x| buf[(x, y)].symbol()).collect();
    word.trim_matches(|c: char| "()[]{}\"',.;:".contains(c))
        .to_string()
}

/// Clip display cells with an ellipsis, including wide terminal glyphs.
pub fn clip(value: &str, width: usize) -> String {
    if Span::raw(value).width() <= width {
        return value.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut left = width - 1;
    let text = Span::raw(value);
    for g in text.styled_graphemes(Style::new()) {
        let cells = Span::raw(g.symbol).width();
        if cells > left {
            break;
        }
        out.push_str(g.symbol);
        left -= cells;
    }
    out.push('…');
    out
}

pub fn button_style(active: bool) -> Style {
    Style::new()
        .fg(if active { CANVAS } else { PAPER })
        .bg(if active { SAGE } else { BUTTON })
        .add_modifier(Modifier::BOLD)
}

pub fn button(label: &str, active: bool, width: u16) -> Span<'static> {
    let width = usize::from(width);
    let text = if width >= 5 {
        format!("  {}  ", clip(label, width - 4))
    } else {
        clip(label, width)
    };
    Span::styled(text, button_style(active))
}

/// A choice with a long value uses a single button that can occupy several rows.
pub fn choice(label: &str, active: bool, width: u16) -> Vec<Line<'static>> {
    let style = button_style(active);
    if width < 6 || Span::raw(label).width() + 4 <= width as usize {
        return vec![Line::from(button(label, active, width))];
    }
    let inner = width - 4;
    wrap_line(&Line::raw(label), inner, 0)
        .into_iter()
        .map(|line| {
            let pad = " ".repeat(inner as usize - line.width());
            Line::styled(format!("  {line}{pad}  "), style)
        })
        .collect()
}

pub fn hover_button(buf: &mut Buffer, rect: Rect, color: bool) {
    let rect = rect.intersection(buf.area);
    for y in rect.top()..rect.bottom() {
        for x in rect.left()..rect.right() {
            let cell = &mut buf[(x, y)];
            if color {
                cell.bg = if cell.bg == SAGE {
                    ACTIVE_BUTTON_HOVER
                } else {
                    BUTTON_HOVER
                };
            } else {
                cell.modifier.insert(Modifier::UNDERLINED);
            }
        }
    }
}

/// Buttons move to a new row as a unit. Each rectangle is relative to the first row.
pub fn buttons<T: Copy>(
    width: u16,
    items: impl IntoIterator<Item = (T, impl AsRef<str>, bool)>,
) -> (Vec<Line<'static>>, Vec<(Rect, T)>) {
    let mut lines = Vec::new();
    let mut targets = Vec::new();
    let mut line = Line::default();
    if width == 0 {
        return (lines, targets);
    }
    for (action, label, active) in items {
        let span = button(label.as_ref(), active, width);
        let cells = span.width() as u16;
        let used = line.width() as u16;
        if used > 0 && used.saturating_add(1).saturating_add(cells) > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.spans.is_empty() {
            line.spans.push(Span::raw(" "));
        }
        targets.push((
            Rect::new(line.width() as u16, lines.len() as u16, cells, 1),
            action,
        ));
        line.spans.push(span);
    }
    if !line.spans.is_empty() {
        lines.push(line);
    }
    (lines, targets)
}

/// A wrapped row retains the original cell range so hover targets can follow a value
/// even when it occupies more than one screen row.
struct Wrapped {
    line: Line<'static>,
    source: Range<usize>,
    indent: usize,
}

fn wrap_row(line: &Line<'_>, width: u16, prefix: usize) -> Vec<Wrapped> {
    let width = usize::from(width).max(1);
    let indent = if prefix + 4 <= width { prefix } else { 0 };
    let glyphs: Vec<_> = line
        .styled_graphemes(Style::new())
        .map(|g| {
            let width = Span::raw(g.symbol).width();
            (g, width)
        })
        .collect();
    let mut rows = Vec::new();
    let (mut from, mut source) = (0, 0);
    while from < glyphs.len() {
        let padding = if rows.is_empty() { 0 } else { indent };
        let mut end = from;
        let mut cells = 0;
        let mut space = None;
        while let Some((g, w)) = glyphs.get(end) {
            if source + cells >= prefix && g.symbol.chars().all(char::is_whitespace) {
                space = Some((end, cells));
            }
            if padding + cells + w > width {
                break;
            }
            cells += w;
            end += 1;
        }
        if end < glyphs.len()
            && let Some((at, before)) = space.filter(|(at, _)| *at > from)
        {
            (end, cells) = (at, before);
        }
        // A wide glyph cannot fit in a single-cell viewport.
        if end == from {
            source += glyphs[from].1;
            from += 1;
            continue;
        }
        let mut spans = Vec::new();
        if padding > 0 {
            spans.push(Span::raw(" ".repeat(padding)));
        }
        for (g, _) in &glyphs[from..end] {
            if let Some(span) = spans.last_mut().filter(|s| s.style == g.style) {
                span.content.to_mut().push_str(g.symbol);
            } else {
                spans.push(Span::styled(g.symbol.to_owned(), g.style));
            }
        }
        rows.push(Wrapped {
            line: Line::from(spans),
            source: source..source + cells,
            indent: padding,
        });
        source += cells;
        from = end;
        while let Some((_, w)) = glyphs
            .get(from)
            .filter(|(g, _)| g.symbol.chars().all(char::is_whitespace))
        {
            source += w;
            from += 1;
        }
    }
    if rows.is_empty() {
        rows.push(Wrapped {
            line: Line::default(),
            source: 0..0,
            indent: 0,
        });
    }
    rows
}

/// Lay out a label and value, or a bullet, with its continuation aligned to the value.
pub fn wrap_line(line: &Line<'_>, width: u16, prefix: usize) -> Vec<Line<'static>> {
    wrap_row(line, width, prefix)
        .into_iter()
        .map(|r| r.line)
        .collect()
}

/// Padded label spans and bullet markers reserve their column on continuation lines.
pub fn prefix(line: &Line<'_>) -> usize {
    let Some(first) = line.spans.first() else {
        return 0;
    };
    if line.spans.len() > 1 && first.content.ends_with(' ') {
        return first.width();
    }
    let text = first.content.as_ref();
    let leading = text.len() - text.trim_start_matches(' ').len();
    if text[leading..].starts_with("• ") {
        leading + 2
    } else {
        leading
    }
}

pub fn wrap_lines(lines: &[Line<'_>], width: u16) -> Vec<Line<'static>> {
    lines
        .iter()
        .flat_map(|line| wrap_line(line, width, prefix(line)))
        .collect()
}

/// Lay out card details and remap their exact-value targets to the visible cell ranges.
pub fn wrap_details(
    lines: &[Line<'_>],
    tips: &[Tip],
    width: u16,
) -> (Vec<Line<'static>>, Vec<Range<usize>>, Vec<Tip>) {
    let mut output = Vec::new();
    let mut ranges = Vec::new();
    let mut mapped = Vec::new();
    let mut tips = tips.iter().peekable();
    for (i, line) in lines.iter().enumerate() {
        let start = output.len();
        let rows = wrap_row(line, width, prefix(line));
        while let Some(tip) = tips.next_if(|tip| tip.row == i) {
            let col = tip.column.unwrap_or_else(|| prefix(line));
            let end = col + Span::raw(&tip.shown).width();
            for (row, wrapped) in rows.iter().enumerate() {
                let from = col.max(wrapped.source.start);
                let to = end.min(wrapped.source.end);
                if from < to {
                    mapped.push(Tip {
                        row: start + row,
                        shown: " ".repeat(to - from),
                        exact: tip.exact.clone(),
                        column: Some(wrapped.indent + from - wrapped.source.start),
                    });
                }
            }
        }
        output.extend(rows.into_iter().map(|r| r.line));
        ranges.push(start..output.len());
    }
    mapped.sort_by_key(|tip| tip.row);
    (output, ranges, mapped)
}

pub fn contains(area: Rect, mouse: Option<(u16, u16)>) -> bool {
    mouse.is_some_and(|(x, y)| area.contains(Position::new(x, y)))
}

/// Text hidden behind a compact value on one display line.
pub struct Tip {
    pub row: usize,
    pub shown: String,
    pub exact: String,
    pub column: Option<usize>,
}

/// Find each value on the rows the renderer used for that line. Measure wrapping with
/// Ratatui so a long address above a value cannot shift its hitbox onto a different row.
pub fn tip_regions(
    f: &mut ratatui::Frame<'_>,
    area: ratatui::layout::Rect,
    lines: &[Line<'_>],
    tips: &[Tip],
    wrap: bool,
    scroll: usize,
) -> Vec<(ratatui::layout::Rect, String)> {
    use ratatui::layout::Rect;
    use ratatui::widgets::{Paragraph, Wrap};
    if area.is_empty() || tips.is_empty() {
        return Vec::new();
    }
    let mut top = 0usize;
    let mut tips = tips.iter().peekable();
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let height = if wrap {
            Paragraph::new(line.clone())
                .wrap(Wrap { trim: false })
                .line_count(area.width)
                .max(1)
        } else {
            1
        };
        let start = top.saturating_sub(scroll);
        let end = (top + height)
            .saturating_sub(scroll)
            .min(area.height as usize);
        let mut search = Rect::new(
            area.x,
            area.y + start.min(area.height as usize) as u16,
            area.width,
            end.saturating_sub(start) as u16,
        );
        while tips.peek().is_some_and(|tip| tip.row == i) {
            let Some(tip) = tips.next() else { break };
            let hit = match tip.column {
                Some(col) if !search.is_empty() && height == 1 => {
                    let start = area.x.saturating_add(col as u16);
                    let width = Span::raw(tip.shown.as_str()).width() as u16;
                    Some(Rect::new(start, search.y, width, 1).intersection(area))
                }
                _ => crate::find_text(f.buffer_mut(), search, &tip.shown),
            };
            if let Some(hit) = hit {
                hits.push((hit, tip.exact.clone()));
                if search.height == 1 {
                    let right = search.right();
                    search.x = hit.right();
                    search.width = right.saturating_sub(search.x);
                }
            }
        }
        top += height;
        if tips.peek().is_none() || top >= scroll + area.height as usize {
            break;
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    // regression: policy-engine D211
    #[test]
    fn wrapped_values_use_their_column_and_keep_exact_hover_on_each_row() {
        let line = Line::from(vec![
            Span::styled("To       ", Style::new().add_modifier(Modifier::BOLD)),
            Span::raw("木木木木木木木木"),
        ]);
        let (lines, _, tips) = wrap_details(
            &[line],
            &[Tip {
                row: 0,
                shown: "木木木木木木木木".into(),
                exact: "exact recipient".into(),
                column: None,
            }],
            15,
        );
        let rows: Vec<_> = lines.iter().map(Line::to_string).collect();
        assert_eq!(
            rows,
            ["To       木木木", "         木木木", "         木木"]
        );
        assert_eq!(
            tips.iter()
                .map(|t| (t.row, t.column, t.shown.len()))
                .collect::<Vec<_>>(),
            [(0, Some(9), 6), (1, Some(9), 6), (2, Some(9), 4)]
        );
        assert!(tips.iter().all(|t| t.exact == "exact recipient"));

        let bullet = Line::raw("• One two three four");
        let rows = wrap_lines(&[bullet], 12);
        assert_eq!(rows[0].to_string(), "• One two");
        assert_eq!(rows[1].to_string(), "  three four");
    }

    #[test]
    fn button_rectangles_follow_the_whole_button_onto_the_next_row() {
        let (lines, hits) = buttons(18, [(0, "Wait", false), (1, "Stop watching", true)]);
        assert_eq!(
            hits,
            [(Rect::new(0, 0, 8, 1), 0), (Rect::new(0, 1, 17, 1), 1)]
        );
        assert_eq!(lines[0].to_string(), "  Wait  ");
        assert_eq!(lines[1].to_string(), "  Stop watching  ");
        let fill = lines[1].spans[0].style.bg;
        assert_eq!(fill, Some(SAGE));
        let rows = choice("Fund a contract for recurring payments", false, 22);
        for row in &rows {
            assert_eq!(row.width(), 22);
            let text = row.to_string();
            assert!(text.starts_with("  ") && text.ends_with("  "));
        }
        use ratatui::widgets::Widget;
        let mut buf = Buffer::empty(Rect::new(0, 0, 22, rows.len() as u16));
        ratatui::widgets::Paragraph::new(rows).render(buf.area, &mut buf);
        assert!(buf.content().iter().all(|cell| cell.bg == BUTTON));
    }

    #[test]
    fn the_palette_keeps_brand_lime_out_of_regular_controls() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        buf.set_string(1, 0, "a", Style::new().bg(Color::DarkGray));
        buf.set_string(2, 0, "b", Style::new().fg(Color::Black).bg(Color::Green));
        buf.set_string(3, 0, "c", Style::new().fg(Color::Green));
        finish(
            &mut buf,
            Look {
                color: true,
                ascii: false,
            },
        );

        assert_eq!(buf[(0, 0)].bg, CANVAS);
        assert_eq!(buf[(1, 0)].bg, SURFACE);
        assert_eq!((buf[(2, 0)].fg, buf[(2, 0)].bg), (PAPER, FOCUS));
        assert_eq!(buf[(3, 0)].fg, SAGE);
        assert_eq!(wordmark()[0].spans[0].style.fg, Some(LIME));
    }

    #[test]
    fn plain_terminals_get_plain_symbols_and_no_colour() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 1));
        buf.set_string(
            0,
            0,
            "╭ ⚠ 0xC511…37f7",
            Style::new().fg(Color::Black).bg(Color::Red),
        );
        finish(
            &mut buf,
            Look {
                color: false,
                ascii: true,
            },
        );
        let text: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(text.starts_with("+ ! 0xC511~37f7"), "{text}");
        let c = &buf[(0, 0)];
        assert_eq!((c.fg, c.bg), (Color::Reset, Color::Reset));
        assert!(
            c.modifier.contains(Modifier::REVERSED),
            "a coloured ground reads as reversed"
        );
        assert_eq!(ascii("⠙"), "*");
        assert_eq!(ascii("ü"), "?");
    }

    #[test]
    fn the_word_under_the_mouse() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        buf.set_string(0, 0, "│ vinay (0xC511…37f7), sent", Style::new());
        assert_eq!(word_at(&buf, 12, 0), "0xC511…37f7");
        assert_eq!(word_at(&buf, 3, 0), "vinay");
        assert_eq!(word_at(&buf, 1, 0), "");
        assert_eq!(word_at(&buf, 99, 0), "");
    }
}
