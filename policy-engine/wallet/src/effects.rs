//! Short colour transitions on the wallet's controls and panel borders.

use std::time::{Duration, Instant};

use ratatui::{
    buffer::Buffer,
    layout::{Margin, Rect},
    style::Color,
};
use tachyonfx::{CellFilter, ColorSpace, Effect, Interpolation, fx};

use crate::{Click, look};

const TYPING_LAP: Duration = Duration::from_millis(950);
const TYPING_HOLD: Duration = Duration::from_millis(850);
const TYPING_FADE: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(crate) struct Effects {
    hover: Fade<(Rect, Click)>,
    border: Fade<&'static str>,
    typing: Option<Typing>,
}

impl Effects {
    pub(crate) fn running(&self) -> bool {
        self.hover.animation.is_some() || self.border.animation.is_some() || self.typing.is_some()
    }

    pub(crate) fn typed(&mut self, now: Instant) {
        if let Some(typing) = &mut self.typing
            && !typing.expired(now)
        {
            typing.last_edit = now;
        } else {
            self.typing = Some(Typing {
                started: now,
                last_edit: now,
            });
        }
    }

    pub(crate) fn draw(
        &mut self,
        buf: &mut Buffer,
        now: Instant,
        color: bool,
        hover: Option<(Rect, Click)>,
        popup: Option<(&'static str, Rect)>,
        composer: Option<Rect>,
    ) {
        if !color {
            *self = Self::default();
            if let Some((area, _)) = hover {
                look::hover_button(buf, area, false);
            }
            return;
        }

        self.hover.select(hover, now, |(area, _)| {
            let cell = &buf[(area.x, area.y)];
            fx::fade_from(cell.fg, cell.bg, (180, Interpolation::SineOut))
                .with_color_space(ColorSpace::Rgb)
        });
        if let Some((area, _)) = hover {
            look::hover_button(buf, area, true);
            self.hover.draw(buf, area, now);
        }

        self.border.select(popup.map(|(kind, _)| kind), now, |_| {
            fx::fade_from_fg(look::SKY, (320, Interpolation::SineOut))
                .with_color_space(ColorSpace::Rgb)
                .with_filter(CellFilter::AllOf(vec![
                    CellFilter::Outer(Margin::new(1, 1)),
                    CellFilter::eval_cell(|cell| {
                        cell.fg == look::MUTED && is_outline(cell.symbol())
                    }),
                ]))
        });
        if let Some((_, area)) = popup {
            self.border.draw(buf, area, now);
        }
        if let (Some(typing), Some(area)) = (&self.typing, composer)
            && !typing.expired(now)
        {
            typing.draw(buf, area, now);
        } else {
            self.typing = None;
        }
    }
}

fn is_outline(symbol: &str) -> bool {
    matches!(symbol, "╭" | "╮" | "╰" | "╯" | "─" | "│")
}

struct Typing {
    started: Instant,
    last_edit: Instant,
}

impl Typing {
    fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_edit) >= TYPING_HOLD + TYPING_FADE
    }

    fn draw(&self, buf: &mut Buffer, area: Rect, now: Instant) {
        let area = area.intersection(buf.area);
        if area.width < 2 || area.height < 2 {
            return;
        }
        let top = area.top();
        let bottom = area.bottom() - 1;
        let left = area.left();
        let right = area.right() - 1;
        let perimeter = 2.0 * (f32::from(area.width) + f32::from(area.height) - 2.0);
        let head = (now.saturating_duration_since(self.started).as_secs_f32()
            / TYPING_LAP.as_secs_f32())
        .fract();
        let fading = now
            .saturating_duration_since(self.last_edit)
            .saturating_sub(TYPING_HOLD);
        let opacity = 1.0 - (fading.as_secs_f32() / TYPING_FADE.as_secs_f32()).min(1.0);
        let bright = Color::Rgb(216, 245, 255);
        let positions = (left..=right)
            .map(|x| (x, bottom))
            .chain((top + 1..bottom).rev().map(|y| (right, y)))
            .chain((left..=right).rev().map(|x| (x, top)))
            .chain((top + 1..bottom).map(|y| (left, y)));
        for (index, position) in positions.enumerate() {
            let cell = &mut buf[position];
            if is_outline(cell.symbol()) {
                let distance = (head - index as f32 / perimeter).rem_euclid(1.0);
                let glow = (1.0 - distance / 0.22).max(0.0);
                let blue = ColorSpace::Rgb.lerp(&look::SKY, &bright, glow);
                cell.fg = ColorSpace::Rgb.lerp(&look::PAPER, &blue, opacity);
            }
        }
    }
}

struct Fade<T> {
    target: Option<T>,
    animation: Option<(Instant, Effect)>,
}

impl<T> Default for Fade<T> {
    fn default() -> Self {
        Self {
            target: None,
            animation: None,
        }
    }
}

impl<T: PartialEq> Fade<T> {
    fn select(&mut self, target: Option<T>, now: Instant, make: impl FnOnce(&T) -> Effect) {
        if self.target != target {
            self.animation = target.as_ref().map(|id| (now, make(id)));
            self.target = target;
        }
    }

    fn draw(&mut self, buf: &mut Buffer, area: Rect, now: Instant) {
        if let Some((last, effect)) = &mut self.animation {
            effect.process(now.saturating_duration_since(*last), buf, area);
            *last = now;
            if effect.done() {
                self.animation = None;
            }
        }
    }
}
