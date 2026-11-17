//! How the screen is finished for the terminal it is on. `NO_COLOR` (any value, see
//! no-color.org) drops every colour but keeps bold, underline, dim and reverse; what had a
//! coloured ground is drawn reversed, so a banner still stands out. `WALLET_ASCII=1` draws
//! only ASCII, for terminals and screen readers that don't cope with symbols. Both are a
//! last pass over the drawn frame, so every screen follows them.
//!
//! Also: the word under the mouse, for the full-address hover.

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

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
        "▼" | "↓" => "v",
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

/// The last pass over a drawn frame.
pub fn finish(buf: &mut Buffer, look: Look) {
    if look.color && !look.ascii {
        return;
    }
    let area = buf.area;
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let Some(cell) = buf.cell_mut((x, y)) else {
                continue;
            };
            if !look.color {
                let had_ground = !matches!(cell.bg, Color::Reset);
                cell.fg = Color::Reset;
                cell.bg = Color::Reset;
                if had_ground {
                    cell.modifier.insert(Modifier::REVERSED);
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

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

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
