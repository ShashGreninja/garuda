//! The prompt box: a small multi-line editor with a cursor, and the prompts sent before.
//! Up on the first line (Down on the last) walks through them, keeping what was being
//! typed. History lives in memory only: prompts can name addresses and amounts.

/// Prompts kept for Up/Down.
const KEPT: usize = 100;

#[derive(Default)]
pub struct Editor {
    buf: Vec<char>,
    /// The cursor, as an index into `buf` (0..=len).
    cur: usize,
    history: Vec<String>,
    /// Which past prompt is shown, 0 being the newest; None while editing the draft.
    back: Option<usize>,
    /// What was being typed when Up first went into the history.
    draft: Vec<char>,
}

impl Editor {
    pub fn text(&self) -> String {
        self.buf.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn at_end(&self) -> bool {
        self.cur == self.buf.len()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.cur = 0;
        self.back = None;
    }

    /// The text for sending: it goes into the history and the box empties.
    pub fn take(&mut self) -> String {
        let text = self.text();
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
            let excess = self.history.len().saturating_sub(KEPT);
            self.history.drain(..excess);
        }
        self.clear();
        self.draft.clear();
        text
    }

    fn edited(&mut self) {
        // An edited past prompt is the new draft.
        self.back = None;
    }

    pub fn insert(&mut self, c: char) {
        self.buf.insert(self.cur, c);
        self.cur += 1;
        self.edited();
    }

    pub fn newline(&mut self) {
        self.insert('\n');
    }

    /// The char removed, and how many of the same char come before it.
    pub fn backspace(&mut self) -> Option<(char, usize)> {
        if self.cur == 0 {
            return None;
        }
        self.cur -= 1;
        self.remove_at_cursor()
    }

    /// The char removed, and how many of the same char come before it.
    pub fn delete(&mut self) -> Option<(char, usize)> {
        if self.cur >= self.buf.len() {
            return None;
        }
        self.remove_at_cursor()
    }

    fn remove_at_cursor(&mut self) -> Option<(char, usize)> {
        let c = self.buf.remove(self.cur);
        let before = self.buf[..self.cur].iter().filter(|x| **x == c).count();
        self.edited();
        Some((c, before))
    }

    pub fn left(&mut self) {
        self.cur = self.cur.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cur = (self.cur + 1).min(self.buf.len());
    }

    fn line_start(&self, at: usize) -> usize {
        self.buf[..at]
            .iter()
            .rposition(|c| *c == '\n')
            .map_or(0, |i| i + 1)
    }

    fn line_end(&self, at: usize) -> usize {
        self.buf[at..]
            .iter()
            .position(|c| *c == '\n')
            .map_or(self.buf.len(), |i| at + i)
    }

    pub fn home(&mut self) {
        self.cur = self.line_start(self.cur);
    }

    pub fn end(&mut self) {
        self.cur = self.line_end(self.cur);
    }

    pub fn word_left(&mut self) {
        while self.cur > 0 && self.buf[self.cur - 1].is_whitespace() {
            self.cur -= 1;
        }
        while self.cur > 0 && !self.buf[self.cur - 1].is_whitespace() {
            self.cur -= 1;
        }
    }

    pub fn word_right(&mut self) {
        let n = self.buf.len();
        while self.cur < n && !self.buf[self.cur].is_whitespace() {
            self.cur += 1;
        }
        while self.cur < n && self.buf[self.cur].is_whitespace() {
            self.cur += 1;
        }
    }

    /// Up a line, or on the first line, an older prompt.
    pub fn up(&mut self) {
        let start = self.line_start(self.cur);
        if start == 0 {
            return self.older();
        }
        let col = self.cur - start;
        let prev = self.line_start(start - 1);
        self.cur = (prev + col).min(start - 1);
    }

    /// Down a line, or on the last line, a newer prompt (and then the draft).
    pub fn down(&mut self) {
        let end = self.line_end(self.cur);
        if end == self.buf.len() {
            return self.newer();
        }
        let col = self.cur - self.line_start(self.cur);
        self.cur = (end + 1 + col).min(self.line_end(end + 1));
    }

    /// Replaces what is typed (a completed command), cursor at the end.
    pub fn set(&mut self, text: &str) {
        self.load(text);
        self.edited();
    }

    fn load(&mut self, text: &str) {
        self.buf = text.chars().collect();
        self.cur = self.buf.len();
    }

    fn older(&mut self) {
        let next = self.back.map_or(0, |b| b + 1);
        if next >= self.history.len() {
            return;
        }
        if self.back.is_none() {
            self.draft = std::mem::take(&mut self.buf);
        }
        let text = self.history[self.history.len() - 1 - next].clone();
        self.load(&text);
        self.back = Some(next);
    }

    fn newer(&mut self) {
        match self.back {
            None => {}
            Some(0) => {
                self.buf = std::mem::take(&mut self.draft);
                self.cur = self.buf.len();
                self.back = None;
            }
            Some(b) => {
                let text = self.history[self.history.len() - b].clone();
                self.load(&text);
                self.back = Some(b - 1);
            }
        }
    }

    /// A click at (`row`, `col`) of the text laid out at `width`: the cursor goes to the
    /// nearest spot on that row, or to the end below the text.
    // ponytail: lays the text out once per spot, O(n²); a prompt box is short.
    pub fn click(&mut self, width: usize, row: usize, col: usize) {
        let mut best = self.buf.len();
        for i in 0..=self.buf.len() {
            self.cur = i;
            let (_, (r, c)) = self.layout(width);
            if r > row {
                break;
            }
            if r == row && c <= col {
                best = i;
            }
        }
        self.cur = best;
    }

    /// The text cut into rows of at most `width` characters, and the cursor's (row, column).
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut rows = vec![String::new()];
        let (mut col, mut at) = (0, (0, 0));
        for (i, c) in self.buf.iter().enumerate() {
            if i == self.cur {
                at = (rows.len() - 1, col);
            }
            if *c == '\n' {
                rows.push(String::new());
                col = 0;
                continue;
            }
            if col == width {
                rows.push(String::new());
                col = 0;
                if i == self.cur {
                    at = (rows.len() - 1, 0);
                }
            }
            rows.last_mut().expect("never empty").push(*c);
            col += 1;
        }
        if self.cur == self.buf.len() {
            if col == width {
                rows.push(String::new());
                col = 0;
            }
            at = (rows.len() - 1, col);
        }
        (rows, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Editor {
        let mut e = Editor::default();
        for c in s.chars() {
            e.insert(c);
        }
        e
    }

    #[test]
    fn a_click_puts_the_cursor_there() {
        let mut e = typed("ab\ncdef");
        e.click(10, 0, 1);
        e.insert('X');
        assert_eq!(e.text(), "aXb\ncdef");
        e.click(10, 1, 99);
        e.insert('!');
        assert_eq!(e.text(), "aXb\ncdef!", "past the end of a row: its end");
        e.click(2, 2, 1);
        e.insert('?');
        assert_eq!(e.text(), "aXb\nc?def!", "a wrapped row: aX|b|cd|ef!");
    }

    #[test]
    fn the_cursor_moves_and_edits_in_place() {
        let mut e = typed("pay vina 0.01");
        e.word_left();
        e.word_left();
        e.word_right();
        e.left();
        e.insert('y');
        assert_eq!(e.text(), "pay vinay 0.01");
        e.home();
        e.delete();
        e.insert('P');
        e.end();
        e.backspace();
        assert_eq!(e.text(), "Pay vinay 0.0");
    }

    #[test]
    fn newlines_and_line_moves() {
        let mut e = typed("first");
        e.newline();
        for c in "second line".chars() {
            e.insert(c);
        }
        assert_eq!(e.text(), "first\nsecond line");
        e.up();
        assert_eq!(e.cur, 5); // end of "first", the shorter line
        e.down();
        assert_eq!(e.cur, 11);
        let (rows, at) = e.layout(4);
        assert_eq!(rows, ["firs", "t", "seco", "nd l", "ine"]);
        assert_eq!(at, (3, 1));
    }

    #[test]
    fn up_and_down_recall_prompts_and_keep_the_draft() {
        let mut e = typed("caps");
        e.take();
        for c in "history 7d".chars() {
            e.insert(c);
        }
        e.take();
        for c in "half typed".chars() {
            e.insert(c);
        }
        e.up();
        assert_eq!(e.text(), "history 7d");
        e.up();
        assert_eq!(e.text(), "caps");
        e.up();
        assert_eq!(e.text(), "caps");
        e.down();
        e.down();
        assert_eq!(e.text(), "half typed");
        // The same prompt twice in a row is kept once.
        e.clear();
        for c in "caps".chars() {
            e.insert(c);
        }
        e.take();
        e.take();
        assert_eq!(e.history, ["caps", "history 7d", "caps"]);
    }
}
