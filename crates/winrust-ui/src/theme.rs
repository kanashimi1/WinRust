//! Theme ids and their `COLORREF` token sets.
//!
//! `COLORREF` is the Win32 `0x00BBGGRR` layout; [`rgb`] builds one. `common/style.rs`
//! re-exports this module, so plugins keep their `style::` paths while the tokens live here.
//!
//! The palettes are data, not code: [`ThemeId::tokens`] parses the embedded
//! `themes/<id>.toml` files ([`ThemeTokens::load`]); the compile-time constants remain as
//! snapshot baselines and safe fallbacks.

/// Build a `COLORREF` in the Win32 layout (`0x00BBGGRR`).
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// The channel values of a `COLORREF`, as `(r, g, b)`.
pub const fn rgb_parts(c: u32) -> (u8, u8, u8) {
    (
        (c & 0xFF) as u8,
        ((c >> 8) & 0xFF) as u8,
        ((c >> 16) & 0xFF) as u8,
    )
}

/// Status colours shared by every theme (Apple's dark-mode system green, yellow, red).
pub const GOOD: u32 = rgb(48, 209, 88);
pub const WARN: u32 = rgb(255, 214, 10);
pub const BAD: u32 = rgb(255, 69, 58);

/// The themes a `ThemeTokens` set exists for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeId {
    Ruby,
    Terminal,
    FloatingDock,
    Win98,
}

pub const ALL_THEMES: [ThemeId; 4] = [
    ThemeId::Ruby,
    ThemeId::Terminal,
    ThemeId::FloatingDock,
    ThemeId::Win98,
];

impl ThemeId {
    /// The canonical config name.
    pub fn name(self) -> &'static str {
        match self {
            ThemeId::Ruby => "ruby",
            ThemeId::Terminal => "terminal",
            ThemeId::FloatingDock => "floating-dock",
            ThemeId::Win98 => "win98",
        }
    }
    /// Accepts the canonical names plus legacy aliases (`dock` → `FloatingDock`).
    pub fn parse(s: &str) -> Option<ThemeId> {
        let norm = s.trim().to_ascii_lowercase().replace(['_', ' '], "-");
        match norm.as_str() {
            "ruby" => Some(ThemeId::Ruby),
            "terminal" => Some(ThemeId::Terminal),
            "floating-dock" | "floatingdock" | "dock" => Some(ThemeId::FloatingDock),
            "win98" | "98" => Some(ThemeId::Win98),
            _ => None,
        }
    }
    /// Legacy `Style` name onto the matching theme, if one exists.
    pub fn from_legacy_style(s: &str) -> Option<ThemeId> {
        ThemeId::parse(s)
    }
    pub fn tokens(self) -> ThemeTokens {
        ThemeTokens::load(self)
    }
}

/// The embedded palettes: data files, parsed once per process.
const BUILTIN_THEMES: &[(&str, &str)] = &[
    ("ruby", include_str!("../themes/ruby.toml")),
    ("terminal", include_str!("../themes/terminal.toml")),
    (
        "floating-dock",
        include_str!("../themes/floating-dock.toml"),
    ),
    ("win98", include_str!("../themes/win98.toml")),
];

/// One theme's surface/ink colours, all `COLORREF`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ThemeTokens {
    pub bg: u32,
    pub line: u32,
    pub hover: u32,
    pub active: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub text: u32,
    pub dim: u32,
}

#[derive(serde::Deserialize)]
struct RawPalette {
    #[serde(default)]
    bg: Option<String>,
    #[serde(default)]
    line: Option<String>,
    #[serde(default)]
    hover: Option<String>,
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    accent: Option<String>,
    #[serde(default)]
    on_accent: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    dim: Option<String>,
}

impl RawPalette {
    fn get(&self, field: &str) -> Result<u32, String> {
        let raw = match field {
            "bg" => self.bg.as_deref(),
            "line" => self.line.as_deref(),
            "hover" => self.hover.as_deref(),
            "active" => self.active.as_deref(),
            "accent" => self.accent.as_deref(),
            "on_accent" => self.on_accent.as_deref(),
            "text" => self.text.as_deref(),
            _ => self.dim.as_deref(),
        };
        let hex = raw.ok_or_else(|| format!("theme color '{field}' is missing"))?;
        parse_hex_colorref(hex).ok_or_else(|| format!("invalid hex color '{hex}' for '{field}'"))
    }
}

/// Parses `#RRGGBB` (with or without `#`) into a `COLORREF`. No byte slicing.
pub fn parse_hex_colorref(raw: &str) -> Option<u32> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    let b = hex.as_bytes();
    match b {
        [r1, r2, g1, g2, b1, b2] => Some(rgb(
            hex_byte(*r1, *r2)?,
            hex_byte(*g1, *g2)?,
            hex_byte(*b1, *b2)?,
        )),
        _ => None,
    }
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

const fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    match (hex_nibble(hi), hex_nibble(lo)) {
        (Some(h), Some(l)) => Some((h << 4) | l),
        _ => None,
    }
}

/// Parses a `themes/*.toml` palette. Every colour is required in embedded files.
pub fn parse_theme_toml(src: &str) -> Result<ThemeTokens, String> {
    let raw: RawPalette = toml::from_str(src).map_err(|e| format!("invalid theme TOML: {e}"))?;
    Ok(ThemeTokens {
        bg: raw.get("bg")?,
        line: raw.get("line")?,
        hover: raw.get("hover")?,
        active: raw.get("active")?,
        accent: raw.get("accent")?,
        on_accent: raw.get("on_accent")?,
        text: raw.get("text")?,
        dim: raw.get("dim")?,
    })
}

fn builtin_tokens(id: ThemeId) -> Result<ThemeTokens, String> {
    let name = id.name();
    let Some((_, src)) = BUILTIN_THEMES.iter().find(|(k, _)| *k == name) else {
        return Err(format!("no embedded theme '{name}'"));
    };
    parse_theme_toml(src)
}

impl ThemeTokens {
    pub const RUBY: ThemeTokens = ThemeTokens {
        bg: rgb(26, 7, 13),
        line: rgb(72, 22, 36),
        hover: rgb(46, 13, 24),
        active: rgb(60, 17, 31),
        accent: rgb(232, 52, 84),
        on_accent: rgb(12, 12, 12),
        text: rgb(252, 238, 241),
        dim: rgb(178, 126, 139),
    };
    pub const TERMINAL: ThemeTokens = ThemeTokens {
        bg: rgb(8, 11, 9),
        line: rgb(30, 48, 35),
        hover: rgb(16, 28, 20),
        active: rgb(22, 38, 27),
        accent: rgb(74, 222, 128),
        on_accent: rgb(8, 11, 9),
        text: rgb(204, 232, 212),
        dim: rgb(98, 132, 108),
    };
    pub const FLOATING_DOCK: ThemeTokens = ThemeTokens {
        bg: rgb(17, 18, 25),
        line: rgb(40, 42, 56),
        hover: rgb(29, 31, 42),
        active: rgb(37, 40, 54),
        accent: rgb(124, 134, 255),
        on_accent: rgb(17, 18, 25),
        text: rgb(240, 241, 246),
        dim: rgb(138, 142, 160),
    };
    pub const WIN98: ThemeTokens = ThemeTokens {
        bg: rgb(192, 192, 192),
        line: rgb(128, 128, 128),
        hover: rgb(212, 208, 200),
        active: rgb(160, 160, 160),
        accent: rgb(0, 0, 128),
        on_accent: rgb(255, 255, 255),
        text: rgb(0, 0, 0),
        dim: rgb(64, 64, 64),
    };

    /// Loads a theme from its embedded `themes/<id>.toml` palette. Falls back to the
    /// compile-time snapshot if the data file ever failed to parse (defence in depth).
    pub fn load(id: ThemeId) -> Self {
        builtin_tokens(id).unwrap_or(match id {
            ThemeId::Ruby => Self::RUBY,
            ThemeId::Terminal => Self::TERMINAL,
            ThemeId::FloatingDock => Self::FLOATING_DOCK,
            ThemeId::Win98 => Self::WIN98,
        })
    }

    /// Mix two `COLORREF`s: `t = 0` gives `a`, `t = 1` gives `b` (per channel).
    pub fn mix(a: u32, b: u32, t: f32) -> u32 {
        let t = t.clamp(0.0, 1.0);
        let (ar, ag, ab) = rgb_parts(a);
        let (br, bg_, bb) = rgb_parts(b);
        let f =
            |x: u8, y: u8| -> u32 { (x as f32 + (y as f32 - x as f32) * t).round() as u32 & 0xFF };
        rgb(f(ar, br) as u8, f(ag, bg_) as u8, f(ab, bb) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_layout_is_bbggrr() {
        assert_eq!(rgb(255, 0, 0), 0x0000FF);
        assert_eq!(rgb(0, 0, 255), 0xFF0000);
        assert_eq!(rgb_parts(rgb(10, 132, 255)), (10, 132, 255));
    }

    #[test]
    fn parse_accepts_canonical_and_legacy() {
        assert_eq!(ThemeId::parse("ruby"), Some(ThemeId::Ruby));
        assert_eq!(ThemeId::parse("Floating Dock"), Some(ThemeId::FloatingDock));
        assert_eq!(ThemeId::parse("dock"), Some(ThemeId::FloatingDock));
        assert_eq!(ThemeId::parse("WIN98"), Some(ThemeId::Win98));
        assert_eq!(ThemeId::parse("nope"), None);
    }

    #[test]
    fn mix_interpolates_channels() {
        let mid = ThemeTokens::mix(rgb(0, 0, 0), rgb(255, 255, 255), 0.5);
        let (r, g, b) = rgb_parts(mid);
        assert_eq!((r, g, b), (128, 128, 128));
        assert_eq!(
            ThemeTokens::mix(rgb(1, 2, 3), rgb(250, 250, 250), 0.0),
            rgb(1, 2, 3)
        );
        assert_eq!(
            ThemeTokens::mix(rgb(1, 2, 3), rgb(250, 250, 250), 2.0),
            rgb(250, 250, 250)
        );
    }

    #[test]
    fn hex_parse_accepts_hash_and_rejects_garbage() {
        assert_eq!(parse_hex_colorref("#E83454"), Some(rgb(0xE8, 0x34, 0x54)));
        assert_eq!(parse_hex_colorref("1A070D"), Some(rgb(0x1A, 0x07, 0x0D)));
        assert_eq!(parse_hex_colorref("#ZZZZZZ"), None);
        assert_eq!(parse_hex_colorref("#12345"), None);
        assert_eq!(parse_hex_colorref("кириллица"), None);
    }

    /// Snapshot guard: the TOML data files must reproduce the previous compile-time
    /// palettes exactly, so switching to themes-as-data is a zero-visual-diff refactor.
    #[test]
    fn every_theme_loads_from_toml_matching_previous_values() {
        assert_eq!(ThemeTokens::load(ThemeId::Ruby), ThemeTokens::RUBY);
        assert_eq!(ThemeTokens::load(ThemeId::Terminal), ThemeTokens::TERMINAL);
        assert_eq!(
            ThemeTokens::load(ThemeId::FloatingDock),
            ThemeTokens::FLOATING_DOCK
        );
        assert_eq!(ThemeTokens::load(ThemeId::Win98), ThemeTokens::WIN98);
        assert_eq!(ThemeId::Ruby.tokens(), ThemeTokens::RUBY);
    }

    #[test]
    fn toml_parse_reports_missing_and_bad_fields() {
        assert!(parse_theme_toml("bg = \"#FFFFFF\"\n").is_err());
        assert!(parse_theme_toml("bg = \"nope\"\n").is_err());
        let full = BUILTIN_THEMES.iter().find(|(k, _)| *k == "ruby").unwrap().1;
        assert!(parse_theme_toml(full).is_ok());
    }
}
