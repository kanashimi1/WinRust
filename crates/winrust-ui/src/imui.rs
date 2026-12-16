//! Immediate-mode UI on top of [`crate::render`]: one pass per frame, no retained widgets.
//!
//! [`ImState`] is platform-independent (unit-tested on any host); [`ImUi`] draws through
//! [`DoubleBufferedDc`](crate::render::gdi::DoubleBufferedDc) + SDF [`Gfx`](crate::render::gdi::Gfx).
//! Rows, bottom pinning and a `remaining_rect` for embedding a `VirtualList` are included;
//! no heap allocation happens per frame.

use crate::dpi::DpiScale;
use crate::render::gdi::{DoubleBufferedDc, DpiFontCache, FontRole, Gfx};
use crate::theme::{ThemeTokens, rgb};
use crate::widgets::{RectP, TEXT_CENTER_ELLIPSIS, TEXT_LEFT_ELLIPSIS, draw_text_rect};

/// Default corner radius in logical pixels (data-driven once themes carry radii).
const CORNER_RADIUS_LOGICAL: f32 = 8.0;
const DANGER: u32 = rgb(186, 42, 58);
const DANGER_HOVER: u32 = rgb(214, 54, 72);

// Raw message numbers (mirror the `windows_sys` values so hosts without Win32 can test).
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const VK_TAB: u16 = 0x09;
pub const VK_RETURN: u16 = 0x0D;
pub const VK_SPACE: u16 = 0x20;

/// Visual style of [`ImUi::button`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Danger,
}

/// Cross-frame input state of one window's immediate-mode UI.
///
/// Feed it raw window messages with [`ImState::on_message`]; widgets query it through
/// [`ImUi`]. Single-frame flags (click release, key activation, focus move) are cleared
/// by [`ImState::end_frame`], which [`ImUi::end`] calls.
#[derive(Debug, Default, Clone)]
pub struct ImState {
    mouse: (i32, i32),
    mouse_down: bool,
    down_pos: (i32, i32),
    release_pending: bool,
    release_pos: (i32, i32),
    focus: u32,
    advance: i32,
    activate: Option<u32>,
    shift: bool,
    ord: u32,
    count: u32,
}

impl ImState {
    /// Returns `true` when the message changed visual state (caller should repaint).
    pub fn on_message(&mut self, msg: u32, wparam: usize, lparam: isize) -> bool {
        match msg {
            WM_MOUSEMOVE => {
                let pos = Self::point(lparam);
                if pos != self.mouse {
                    self.mouse = pos;
                    return true;
                }
                false
            }
            WM_LBUTTONDOWN => {
                self.mouse = Self::point(lparam);
                self.mouse_down = true;
                self.down_pos = self.mouse;
                self.release_pending = false;
                true
            }
            WM_LBUTTONUP => {
                self.mouse = Self::point(lparam);
                if self.mouse_down {
                    self.release_pending = true;
                    self.release_pos = self.mouse;
                }
                self.mouse_down = false;
                true
            }
            WM_KEYDOWN => {
                let vk = (wparam & 0xFFFF) as u16;
                match vk {
                    VK_TAB => {
                        self.advance += if self.shift { -1 } else { 1 };
                        true
                    }
                    VK_SPACE | VK_RETURN if self.count > 0 => {
                        self.activate = Some(self.focus.min(self.count - 1));
                        true
                    }
                    VK_SPACE | VK_RETURN => false,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Shift modifier for the next `WM_KEYDOWN` (read `GetKeyState(VK_SHIFT)` on Windows).
    pub fn set_shift(&mut self, on: bool) {
        self.shift = on;
    }

    /// Drops keyboard focus and pending single-frame state.
    pub fn reset_focus(&mut self) {
        self.focus = 0;
        self.advance = 0;
        self.activate = None;
    }

    /// Clears per-frame flags and applies pending Tab moves (wrap-around).
    pub fn end_frame(&mut self) {
        if self.advance != 0 && self.count > 0 {
            let n = self.count as i32;
            self.focus = (self.focus as i32 + self.advance).rem_euclid(n) as u32;
        }
        self.advance = 0;
        self.activate = None;
        self.release_pending = false;
        self.count = self.ord;
        self.ord = 0;
    }

    /// Next widget ordinal (call once per widget, in paint order).
    pub fn ordinal(&mut self) -> u32 {
        let o = self.ord;
        self.ord += 1;
        o
    }

    /// True when the pointer is inside `rc`.
    pub fn hovered(&self, rc: RectP) -> bool {
        rc.contains(crate::widgets::PtP {
            x: self.mouse.0,
            y: self.mouse.1,
        })
    }

    /// True while the button is held down with the pointer inside `rc`.
    pub fn pressed(&self, rc: RectP) -> bool {
        self.mouse_down && self.hovered(rc)
    }

    /// True exactly on the frame where press and release both happened inside `rc`.
    pub fn clicked(&self, rc: RectP) -> bool {
        let inside = |p: (i32, i32)| rc.contains(crate::widgets::PtP { x: p.0, y: p.1 });
        self.release_pending && inside(self.down_pos) && inside(self.release_pos)
    }

    /// True when the keyboard activation (Space/Enter) targets this ordinal.
    pub fn activated(&self, ordinal: u32) -> bool {
        self.activate == Some(ordinal)
    }

    /// True when this ordinal owns the focus ring.
    pub fn focused(&self, ordinal: u32) -> bool {
        self.focus == ordinal
    }

    /// A click moves keyboard focus to the clicked widget.
    pub fn steal_focus(&mut self, ordinal: u32) {
        self.focus = ordinal;
    }

    fn point(lparam: isize) -> (i32, i32) {
        let raw = lparam as usize;
        let x = (raw & 0xFFFF) as u16 as i16 as i32;
        let y = ((raw >> 16) & 0xFFFF) as u16 as i16 as i32;
        (x, y)
    }
}

struct RowCtx {
    x: i32,
    col_w: i32,
    cols_left: u32,
    h: i32,
}

/// One frame's draw context. `begin` clears to the theme background, `end` releases the frame.
pub struct ImUi<'a> {
    state: &'a mut ImState,
    dc: &'a DoubleBufferedDc,
    gfx: Option<Gfx>,
    theme: &'a ThemeTokens,
    fonts: &'a mut DpiFontCache,
    scale: DpiScale,
    client: RectP,
    cursor_y: i32,
    pin_top: Option<i32>,
    row: Option<RowCtx>,
}

impl<'a> ImUi<'a> {
    pub fn begin(
        state: &'a mut ImState,
        dc: &'a DoubleBufferedDc,
        client: RectP,
        theme: &'a ThemeTokens,
        fonts: &'a mut DpiFontCache,
        scale: DpiScale,
    ) -> Self {
        let ui = Self {
            state,
            dc,
            gfx: Gfx::from_dc(dc.dc()),
            theme,
            fonts,
            scale,
            client,
            cursor_y: client.top,
            pin_top: None,
            row: None,
        };
        if let Some(gfx) = ui.gfx.as_ref() {
            gfx.fill(client, theme.bg);
        }
        ui
    }

    pub fn end(&mut self) {
        self.state.end_frame();
    }

    /// Page head in the `Head` font.
    pub fn heading(&mut self, text: &str) {
        let rc = self.alloc_rect(self.px(26.0));
        let hdc = self.dc.dc();
        let _font = self.fonts.font_for(hdc, FontRole::Head, self.scale);
        draw_text_rect(hdc, rc, text, self.theme.text, TEXT_LEFT_ELLIPSIS);
    }

    /// Returns `true` exactly once per click (or Space/Enter on the focused one).
    pub fn button(&mut self, label: &str, variant: ButtonVariant) -> bool {
        let rc = self.alloc_rect(self.px(34.0));
        let ordinal = self.state.ordinal();
        let hovered = self.state.hovered(rc);
        let pressed = self.state.pressed(rc);
        let focused = self.state.focused(ordinal);
        let clicked = self.state.clicked(rc) || self.state.activated(ordinal);
        if clicked {
            self.state.steal_focus(ordinal);
        }

        let (fill, text) = match variant {
            ButtonVariant::Primary => {
                let fill = if pressed {
                    self.theme.accent
                } else if hovered {
                    ThemeTokens::mix(self.theme.accent, self.theme.text, 0.2)
                } else {
                    self.theme.accent
                };
                (fill, self.theme.on_accent)
            }
            ButtonVariant::Danger => {
                let fill = if pressed { DANGER_HOVER } else { DANGER };
                (fill, rgb(255, 255, 255))
            }
        };
        let line = if focused { self.theme.text } else { fill };
        let radius = self.radius();
        let accent = self.theme.accent;

        if let Some(gfx) = self.gfx.as_ref() {
            if focused {
                let outer = rc.inset(-2, -2);
                gfx.round_box(outer, radius + 2.0, fill, accent);
            }
            gfx.round_box(rc, radius, fill, line);
        }

        let hdc = self.dc.dc();
        let _font = self.fonts.font_for(hdc, FontRole::Ui, self.scale);
        draw_text_rect(hdc, rc.inset(8, 0), label, text, TEXT_CENTER_ELLIPSIS);
        clicked
    }

    /// Selection card: `true` once per click. `recommended` shows the accent strip.
    pub fn card(&mut self, title: &str, sub: &str, selected: bool, recommended: bool) -> bool {
        let rc = self.alloc_rect(self.px(54.0));
        let ordinal = self.state.ordinal();
        let hovered = self.state.hovered(rc);
        let focused = self.state.focused(ordinal);
        let clicked = self.state.clicked(rc) || self.state.activated(ordinal);
        if clicked {
            self.state.steal_focus(ordinal);
        }

        let fill = if selected {
            self.theme.active
        } else if hovered {
            self.theme.hover
        } else {
            self.theme.bg
        };
        let line = if focused || selected {
            self.theme.accent
        } else {
            self.theme.line
        };

        let radius = self.radius();
        let strip_w = self.px(4.0).max(2);
        let inset_y = self.px(6.0).max(2);
        let strip_x0 = rc.left + self.px(3.0).max(1);
        let accent = self.theme.accent;
        if let Some(gfx) = self.gfx.as_ref() {
            gfx.round_box(rc, radius, fill, line);
            if recommended || hovered || focused {
                let strip = RectP {
                    left: strip_x0,
                    top: rc.top + inset_y,
                    right: strip_x0 + strip_w,
                    bottom: rc.bottom - inset_y,
                };
                gfx.fill_round_argb(strip, strip_w as f32 * 0.5, Gfx::argb(accent, 255));
            }
        }

        let hdc = self.dc.dc();
        {
            let _font = self.fonts.font_for(hdc, FontRole::Ui, self.scale);
            draw_text_rect(
                hdc,
                RectP {
                    left: rc.left + self.px(16.0),
                    top: rc.top + self.px(8.0),
                    right: rc.right - self.px(16.0),
                    bottom: rc.top + self.px(28.0),
                },
                title,
                self.theme.text,
                TEXT_LEFT_ELLIPSIS,
            );
        }
        {
            let _font = self.fonts.font_for(hdc, FontRole::Ui, self.scale);
            draw_text_rect(
                hdc,
                RectP {
                    left: rc.left + self.px(16.0),
                    top: rc.top + self.px(28.0),
                    right: rc.right - self.px(16.0),
                    bottom: rc.bottom - self.px(6.0),
                },
                sub,
                self.theme.dim,
                TEXT_LEFT_ELLIPSIS,
            );
        }
        clicked
    }

    /// Toggle row; flips `checked` on activation and returns the new state change.
    pub fn toggle(&mut self, title: &str, desc: &str, checked: &mut bool) -> bool {
        let rc = self.alloc_rect(self.px(44.0));
        let ordinal = self.state.ordinal();
        let hovered = self.state.hovered(rc);
        let focused = self.state.focused(ordinal);
        let clicked = self.state.clicked(rc) || self.state.activated(ordinal);
        if clicked {
            *checked = !*checked;
            self.state.steal_focus(ordinal);
        }

        let fill = if hovered && !self.state.pressed(rc) {
            self.theme.hover
        } else {
            self.theme.bg
        };
        let line = if focused {
            self.theme.accent
        } else {
            self.theme.line
        };

        let radius = self.radius();
        let pad = self.px(12.0);
        let tw = self.px(36.0);
        let th = self.px(20.0);
        let inset = self.px(3.0).max(2);
        let accent = self.theme.accent;
        let bg = self.theme.bg;
        let line_c = self.theme.line;
        let mid_y = (rc.top + rc.bottom) / 2;
        let track = RectP {
            left: (rc.right - pad - tw).max(rc.left + pad),
            top: mid_y - th / 2,
            right: rc.right - pad,
            bottom: mid_y + th / 2,
        };
        let track_r = (track.bottom - track.top) as f32 * 0.5;
        let knob = (track.bottom - track.top - inset * 2).max(4);
        let kx = if *checked {
            track.right - inset - knob
        } else {
            track.left + inset
        };
        let cx = kx as f32 + knob as f32 * 0.5;
        let cy = (track.top + inset) as f32 + knob as f32 * 0.5;
        if let Some(gfx) = self.gfx.as_ref() {
            gfx.round_box(rc, radius, fill, line);
            let (track_fill, track_line) = if *checked {
                (accent, accent)
            } else {
                (bg, line_c)
            };
            gfx.round_box(track, track_r, track_fill, track_line);
            gfx.fill_circle_argb(
                cx,
                cy,
                knob as f32 * 0.5,
                Gfx::argb(rgb(255, 255, 255), 255),
            );
        }

        let text_r = (rc.right - self.px(60.0)).max(rc.left + self.px(12.0));
        let hdc = self.dc.dc();
        {
            let _font = self.fonts.font_for(hdc, FontRole::Ui, self.scale);
            draw_text_rect(
                hdc,
                RectP {
                    left: rc.left + self.px(12.0),
                    top: rc.top + self.px(6.0),
                    right: text_r,
                    bottom: rc.top + self.px(24.0),
                },
                title,
                self.theme.text,
                TEXT_LEFT_ELLIPSIS,
            );
        }
        {
            let _font = self.fonts.font_for(hdc, FontRole::Ui, self.scale);
            draw_text_rect(
                hdc,
                RectP {
                    left: rc.left + self.px(12.0),
                    top: rc.top + self.px(24.0),
                    right: text_r,
                    bottom: rc.bottom - self.px(4.0),
                },
                desc,
                self.theme.dim,
                TEXT_LEFT_ELLIPSIS,
            );
        }
        clicked
    }

    /// `cols` side-by-side slots of `height` logical px; widgets inside use the next slot.
    pub fn row(&mut self, cols: u32, height: f32, f: impl FnOnce(&mut Self)) {
        let gap = self.px(8.0);
        let cols = cols.max(1);
        let w = self.client.right - self.client.left;
        let cols = cols.max(1);
        let col_w = (w - gap * (cols as i32 - 1)) / cols as i32;
        self.row = Some(RowCtx {
            x: self.client.left,
            col_w,
            cols_left: cols,
            h: self.px(height),
        });
        f(self);
        if let Some(row) = self.row.take() {
            // The closure did not consume every slot; still advance past the row.
            self.cursor_y += row.h + gap;
        }
    }

    /// Empty vertical space in logical px.
    pub fn spacer(&mut self, height: f32) {
        self.cursor_y += self.px(height);
    }

    /// Moves the cursor to a bottom-docked band of `height` logical px for the next widgets.
    pub fn pin_bottom(&mut self, height: f32) {
        self.pin_top = Some(self.client.bottom - self.px(height));
        self.cursor_y = self.pin_top.unwrap_or(self.client.bottom);
    }

    /// Space left between the cursor and the pinned bottom (or the client edge).
    pub fn remaining_rect(&self) -> RectP {
        let top = self.cursor_y;
        let bottom = (self.pin_top.unwrap_or(self.client.bottom) - self.px(4.0)).max(top);
        RectP {
            left: self.client.left,
            top,
            right: self.client.right,
            bottom,
        }
    }

    fn alloc_rect(&mut self, h: i32) -> RectP {
        let gap = self.px(8.0);
        if let Some(ref mut row) = self.row {
            let rc = RectP {
                left: row.x,
                top: self.cursor_y,
                right: row.x + row.col_w,
                bottom: self.cursor_y + row.h,
            };
            row.x = rc.right + gap;
            row.cols_left -= 1;
            if row.cols_left == 0 {
                self.cursor_y += row.h + gap;
                self.row = None;
            }
            rc
        } else {
            let rc = RectP {
                left: self.client.left,
                top: self.cursor_y,
                right: self.client.right,
                bottom: self.cursor_y + h,
            };
            self.cursor_y = rc.bottom + gap;
            rc
        }
    }

    fn px(&self, v: f32) -> i32 {
        self.scale.to_physical(crate::dpi::LogicalPx(v)).0
    }

    fn radius(&self) -> f32 {
        self.scale
            .to_physical(crate::dpi::LogicalPx(CORNER_RADIUS_LOGICAL))
            .0 as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One simulated paint pass: `widgets` widgets register, then the frame closes.
    fn paint_frame(s: &mut ImState, widgets: u32) {
        for _ in 0..widgets {
            s.ordinal();
        }
        s.end_frame();
    }

    #[test]
    fn tab_moves_focus_forward_and_shift_tab_back_with_wrap() {
        let mut s = ImState::default();
        paint_frame(&mut s, 3);
        assert!(s.focused(0));

        s.on_message(WM_KEYDOWN, usize::from(VK_TAB), 0);
        paint_frame(&mut s, 3);
        assert!(s.focused(1));

        s.on_message(WM_KEYDOWN, usize::from(VK_TAB), 0);
        paint_frame(&mut s, 3);
        assert!(s.focused(2));

        // Wrap around at the last widget.
        s.on_message(WM_KEYDOWN, usize::from(VK_TAB), 0);
        paint_frame(&mut s, 3);
        assert!(s.focused(0));

        s.set_shift(true);
        s.on_message(WM_KEYDOWN, usize::from(VK_TAB), 0);
        paint_frame(&mut s, 3);
        assert!(s.focused(2), "Shift+Tab must move focus backwards");
        s.set_shift(false);
    }

    #[test]
    fn click_requires_press_and_release_inside_the_rect() {
        let mut s = ImState::default();
        paint_frame(&mut s, 1);

        let rc = RectP {
            left: 0,
            top: 0,
            right: 50,
            bottom: 30,
        };
        s.on_message(WM_MOUSEMOVE, 0, lp(10, 10));
        s.on_message(WM_LBUTTONDOWN, 0, lp(10, 10));
        s.on_message(WM_LBUTTONUP, 0, lp(12, 12));
        assert!(s.clicked(rc), "press+release inside must click");
        s.end_frame();
        assert!(!s.clicked(rc), "click flags must reset after the frame");

        // Press inside, release outside: no click.
        s.on_message(WM_LBUTTONDOWN, 0, lp(10, 10));
        s.on_message(WM_LBUTTONUP, 0, lp(400, 400));
        assert!(!s.clicked(rc));
        paint_frame(&mut s, 1);
    }

    #[test]
    fn space_activates_the_focused_ordinal_for_one_frame() {
        let mut s = ImState::default();
        paint_frame(&mut s, 2);

        s.on_message(WM_KEYDOWN, usize::from(VK_SPACE), 0);
        assert!(s.activated(0));
        assert!(!s.activated(1));
        paint_frame(&mut s, 2);
        assert!(!s.activated(0), "activation must be single-frame");
    }

    #[test]
    fn focus_move_is_single_frame_and_reset_focus_clears() {
        let mut s = ImState::default();
        paint_frame(&mut s, 2);
        s.on_message(WM_KEYDOWN, usize::from(VK_TAB), 0);
        s.end_frame();
        assert!(s.focused(1));
        paint_frame(&mut s, 2); // no pending advance
        assert!(s.focused(1));

        s.reset_focus();
        assert!(s.focused(0));
        assert!(!s.activated(0));
    }

    fn lp(x: i32, y: i32) -> isize {
        ((y as u16 as usize) << 16 | (x as u16 as usize)) as isize
    }
}
