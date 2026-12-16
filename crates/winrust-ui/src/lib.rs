//! winrust-ui: the shared Win32 UI engine for the WinRust installer and plugins.
//!
//! Layers, bottom up:
//! - [`dpi`]: logical/physical pixel types and Per-Monitor V2 awareness;
//! - [`text`]: UTF-16 stack strings and char-wise ellipsis (no byte slicing, ever);
//! - [`theme`]: theme ids and `COLORREF` token sets;
//! - [`render`] (Windows): RAII GDI objects, DPI font cache, double buffering, icon cache;
//! - [`window`] (Windows): a minimal `WindowHandler` trait over a classic message loop;
//! - [`widgets`]: VirtualList, TextInput, Button, ModeCard, ToggleRow on top of all of it.
//!
//! The pure logic (hit testing, list ranges, text editing) is platform independent and unit
//! tested on any host; only the GDI/User32 glue is `#[cfg(windows)]`.

// windows-sys handles (HWND/HDC/HFONT/HICON) are opaque IDs passed by value to FFI; the
// `not_unsafe_ptr_arg_deref` deref-heuristic misfires on every wrapper that forwards one.
#![cfg_attr(windows, allow(clippy::not_unsafe_ptr_arg_deref))]

pub mod dpi;
pub mod imui;
#[cfg(windows)]
pub mod render;
pub mod text;
pub mod theme;
pub mod widgets;
#[cfg(windows)]
pub mod window;

/// The recommended import surface for immediate-mode windows.
pub mod prelude {
    #[cfg(windows)]
    pub use crate::imui::ImUi;
    pub use crate::imui::{ButtonVariant, ImState};
    #[cfg(windows)]
    pub use crate::render::gdi::{DoubleBufferedDc, DpiFontCache};
    pub use crate::theme::{ThemeId, ThemeTokens, rgb};
}
