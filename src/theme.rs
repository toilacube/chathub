//! The accent colour of the desktop's theme (Omarchy's `theme/colors.toml`), so Chathub's
//! highlights match the rest of the desktop; Omarchy's yellow without one.

use std::path::Path;

pub const FALLBACK: &str = "#FFD60A";

/// The `accent = "#rrggbb"` line of `<dir>/theme/colors.toml`.
pub fn read_accent(dir: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(dir.join("theme/colors.toml")) else {
        return FALLBACK.into();
    };
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("accent") else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let v = value.trim().trim_matches(|c| c == '"' || c == '\'');
        let v = v.split_whitespace().next().unwrap_or("");
        if v.len() == 7 && v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
            return v.to_string();
        }
    }
    FALLBACK.into()
}

/// "#rrggbb" as [r, g, b, a] in 0..1; black for anything else.
pub fn rgba(hex: &str) -> [f32; 4] {
    let h = hex.trim_start_matches('#');
    if h.len() != 6 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f32 / 255.0;
    [c(0), c(2), c(4), 1.0]
}

/// Black or white, whichever reads on the colour (WCAG relative luminance).
pub fn foreground_is_dark(hex: &str) -> bool {
    let [r, g, b, _] = rgba(hex);
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b) > 0.179
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back() {
        let dir = crate::testutil::tempdir("theme");
        assert_eq!(read_accent(&dir), "#FFD60A");
        assert!(foreground_is_dark("#FFD60A"));
    }

    #[test]
    fn reads_accent() {
        let dir = crate::testutil::tempdir("theme");
        std::fs::create_dir_all(dir.join("theme")).unwrap();
        std::fs::write(
            dir.join("theme/colors.toml"),
            "foreground = \"#ffffff\"\naccent = \"#112233\"\n",
        )
        .unwrap();
        assert_eq!(read_accent(&dir), "#112233");
        assert!(!foreground_is_dark("#112233"));
        assert_eq!(rgba("#ff0000"), [1.0, 0.0, 0.0, 1.0]);
    }
}
