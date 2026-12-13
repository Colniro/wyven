//! Error cards: a failure that must not be missed (saving, opening, deleting) shows as a card
//! above the status bar instead of only as status text. It goes after a few seconds, on a
//! click, or with the next one.

use std::time::{Duration, Instant};

use wyven_render::{Attrs, Buffer, Family, FontSystem, Metrics, RoundRect, Shaping, TextBlock, Wrap};

use crate::editor::{FontMetrics, Rect};
use crate::theme::Theme;

/// How long a card stays.
pub const SHOW_TIME: Duration = Duration::from_secs(8);
/// The widest a card gets, in cells.
const MAX_CELLS: f32 = 60.0;

pub struct Alert {
    buffer: Buffer,
    since: Option<Instant>,
    /// Where it was drawn last (for clicks).
    drawn: std::cell::Cell<Rect>,
    width: f32,
}

impl Alert {
    pub fn new(fs: &mut FontSystem, ui: FontMetrics) -> Self {
        let mut buffer = Buffer::new(fs, Metrics::new(ui.size, ui.line_h));
        buffer.set_wrap(Wrap::WordOrGlyph);
        Self { buffer, since: None, drawn: std::cell::Cell::new(Rect::default()), width: 0.0 }
    }

    /// Shows `msg` (replacing a card that is still there).
    pub fn show(&mut self, fs: &mut FontSystem, ui: FontMetrics, family: &str, theme: &Theme, msg: &str) {
        self.buffer.set_metrics(Metrics::new(ui.size, ui.line_h));
        self.buffer.set_size(Some(MAX_CELLS * ui.cell_w), None);
        let attrs = Attrs::new().family(Family::Name(family));
        self.buffer.set_rich_text(
            [("⚠  ", attrs.clone().color(theme.error.to_glyphon())), (msg, attrs.clone().color(theme.panel_text.to_glyphon()))],
            &attrs,
            Shaping::Advanced,
            None,
        );
        self.buffer.shape_until_scroll(fs, false);
        self.width = self.buffer.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
        self.since = Some(Instant::now());
    }

    /// When the card appeared (for its entrance).
    pub fn since(&self) -> Option<Instant> {
        self.since
    }

    pub fn visible(&self) -> bool {
        self.since.is_some_and(|t| t.elapsed() < SHOW_TIME)
    }

    /// When the card has to go (to wake the event loop).
    pub fn due(&self) -> Option<Instant> {
        self.since.map(|t| t + SHOW_TIME)
    }

    pub fn hide(&mut self) {
        self.since = None;
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let r = self.drawn.get();
        self.visible() && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
    }

    /// Draws the card at the right, its bottom edge at `bottom`.
    pub fn draw<'a>(
        &'a self,
        theme: &Theme,
        ui: FontMetrics,
        right: f32,
        bottom: f32,
        scale: f32,
        lift: f32,
        cards: &mut Vec<RoundRect>,
        text: &mut Vec<TextBlock<'a>>,
    ) {
        if !self.visible() {
            return;
        }
        // `lift`: still on its way up (its entrance), in pixels below its place.
        let bottom = bottom + lift;
        let lines = self.buffer.layout_runs().count().max(1) as f32;
        let pad = (ui.cell_w * 1.5).round();
        let w = (self.width + 2.0 * pad).round();
        let h = (lines * ui.line_h + 2.0 * pad * 0.8).round();
        let x = (right - w - 12.0 * scale).round();
        let y = (bottom - h - 10.0 * scale).round();
        let r = (8.0 * scale).round();
        let shadow = wyven_render::Rgba(0, 0, 0, if theme.dark { 0x99 } else { 0x40 });
        cards.push(RoundRect::shadow(x, y, w, h, shadow, r, (14.0 * scale).round()));
        cards.push(RoundRect::new(x, y, w, h, theme.error.with_alpha(0xC0), r));
        cards.push(RoundRect::new(x + 1.0, y + 1.0, w - 2.0, h - 2.0, theme.popup_bg, r - 1.0));
        cards.push(RoundRect::new(x + 1.0, y + r, (3.0 * scale).round(), h - 2.0 * r, theme.error, 1.5 * scale));
        text.push(TextBlock { buffer: &self.buffer, x: x + pad, y: y + pad * 0.8, color: theme.panel_text, clip: None });
        self.drawn.set(Rect { x, y, w, h });
    }
}
