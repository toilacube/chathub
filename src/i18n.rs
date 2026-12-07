//! Translations. The language is the one Omarchy uses (the first line of
//! `~/.config/omarchy/language`); only Vietnamese has a catalog, and anything else is English.
//! The catalog is `i18n/vi.json` (English text to Vietnamese). A string missing from it shows in
//! English.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

const CATALOG: &str = include_str!("../i18n/vi.json");

static STRINGS: OnceLock<HashMap<String, String>> = OnceLock::new();

/// One registry code on the first line ("vi", "pt-BR"); anything else, or no file, is English.
pub fn read_language(path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return "en".into();
    };
    let code = text.lines().next().unwrap_or("").trim();
    let (lang, region) = code.split_once('-').unwrap_or((code, ""));
    let lang_ok = (2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase());
    let region_ok =
        region.is_empty() || (region.len() == 2 && region.bytes().all(|b| b.is_ascii_alphabetic()));
    if lang_ok && region_ok && !code.ends_with('-') {
        code.to_string()
    } else {
        "en".into()
    }
}

pub fn catalog(language: &str) -> HashMap<String, String> {
    if language != "vi" {
        return HashMap::new();
    }
    let mut out = HashMap::new();
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(CATALOG) {
        for (k, v) in map {
            // Plural forms: the "other" form serves every count in Vietnamese.
            let s = v
                .as_str()
                .map(str::to_string)
                .or_else(|| v["other"].as_str().map(str::to_string));
            if let Some(s) = s {
                out.insert(k, s);
            }
        }
    }
    out
}

/// Picks the language once, at start (CHATHUB_LANGUAGE overrides it, for tests).
pub fn init() {
    let lang = std::env::var("CHATHUB_LANGUAGE")
        .ok()
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_default();
            read_language(&Path::new(&home).join(".config/omarchy/language"))
        });
    let _ = STRINGS.set(catalog(&lang));
}

/// The text in the user's language.
pub fn tr(english: &str) -> String {
    STRINGS
        .get()
        .and_then(|m| m.get(english))
        .cloned()
        .unwrap_or_else(|| english.to_string())
}

/// `tr` with `%1`, `%2`... replaced, as Qt's `arg()`.
pub fn trf(english: &str, args: &[&str]) -> String {
    let mut s = tr(english);
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("%{}", i + 1), a);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_english() {
        let dir = crate::testutil::tempdir("i18n");
        assert_eq!(read_language(&dir.join("language")), "en");
        std::fs::write(dir.join("language"), "vi\n").unwrap();
        assert_eq!(read_language(&dir.join("language")), "vi");
        std::fs::write(dir.join("language"), "pt-BR").unwrap();
        assert_eq!(read_language(&dir.join("language")), "pt-BR");
        std::fs::write(dir.join("language"), "../etc").unwrap();
        assert_eq!(read_language(&dir.join("language")), "en");
        assert!(catalog("en").is_empty());
        assert_eq!(
            catalog("vi").get("Settings").map(String::as_str),
            Some("Cài đặt")
        );
    }

    /// Every `tr("...")` / `trf("...")` string in the Rust sources has a Vietnamese entry.
    #[test]
    fn vietnamese_catalog_covers_every_string() {
        let vi = catalog("vi");
        let mut missing = Vec::new();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(&src).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "rs")
                || path.file_name().is_some_and(|n| n == "i18n.rs")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for call in ["tr(", "trf("] {
                let mut rest = text.as_str();
                while let Some(i) = rest.find(call) {
                    // Not a call of some other `..tr(` function.
                    let before = rest[..i].chars().last();
                    rest = &rest[i + call.len()..];
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    // A string, maybe on the next line (rustfmt puts a long one there).
                    let Some(literal) = rest.trim_start().strip_prefix('"') else {
                        continue;
                    };
                    rest = literal;
                    let mut s = String::new();
                    let mut chars = rest.chars();
                    while let Some(c) = chars.next() {
                        match c {
                            '\\' => s.push(chars.next().unwrap_or('\\')),
                            '"' => break,
                            c => s.push(c),
                        }
                    }
                    if !vi.contains_key(&s) {
                        missing.push(format!(
                            "{}: {s}",
                            path.file_name().unwrap().to_string_lossy()
                        ));
                    }
                }
            }
        }
        assert!(
            missing.is_empty(),
            "missing Vietnamese:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn fills_in_arguments() {
        assert_eq!(trf("%1 of %2", &["a", "b"]), "a of b");
    }
}
