//! A small INI file in QSettings' layout: top-level keys under `[General]`, one `[group]` per
//! service. Values are kept as strings; the model parses them. Every change is written at once,
//! as `QSettings::sync()` did, through a temporary file and a rename so a crash never leaves half a
//! file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const GENERAL: &str = "General";

#[derive(Debug, Default)]
pub struct Ini {
    path: Option<PathBuf>,
    groups: BTreeMap<String, BTreeMap<String, String>>,
}

impl Ini {
    /// Reads `path` (a missing or unreadable file is empty) and writes there from now on.
    pub fn open(path: &Path) -> Self {
        let mut ini = Ini {
            path: Some(path.to_path_buf()),
            groups: BTreeMap::new(),
        };
        if let Ok(text) = std::fs::read_to_string(path) {
            ini.parse(&text);
        }
        ini
    }

    /// An INI that is never written (for a model without a settings file).
    pub fn memory() -> Self {
        Ini::default()
    }

    fn parse(&mut self, text: &str) {
        let mut group = GENERAL.to_string();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                group = name.trim().to_string();
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                self.groups
                    .entry(group.clone())
                    .or_default()
                    .insert(k.trim().to_string(), unquote(v.trim()));
            }
        }
    }

    /// `key` is `name` for a top-level value or `group/name`.
    pub fn get(&self, key: &str) -> Option<&str> {
        let (group, name) = split(key);
        self.groups
            .get(group)
            .and_then(|g| g.get(name))
            .map(String::as_str)
    }

    pub fn bool(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            Some("true") | Some("1") => true,
            Some("false") | Some("0") => false,
            _ => default,
        }
    }

    pub fn f64(&self, key: &str, default: f64) -> f64 {
        self.get(key)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    }

    pub fn set(&mut self, key: &str, value: impl ToString) {
        let (group, name) = split(key);
        let value = value.to_string();
        let slot = self.groups.entry(group.to_string()).or_default();
        if slot.get(name) == Some(&value) {
            return;
        }
        slot.insert(name.to_string(), value);
        self.save();
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        // [General] first, as QSettings writes it.
        let order = self
            .groups
            .keys()
            .filter(|g| *g == GENERAL)
            .chain(self.groups.keys().filter(|g| *g != GENERAL));
        for group in order {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("[{group}]\n"));
            for (k, v) in &self.groups[group] {
                out.push_str(&format!("{k}={}\n", quote(v)));
            }
        }
        out
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("ini.tmp");
        let result = std::fs::write(&tmp, self.to_text()).and_then(|_| std::fs::rename(&tmp, path));
        if let Err(e) = result {
            eprintln!("[settings] cannot write {}: {e}", path.display());
        }
    }
}

fn split(key: &str) -> (&str, &str) {
    key.split_once('/').unwrap_or((GENERAL, key))
}

fn quote(v: &str) -> String {
    if v.is_empty() || v.contains([';', '#', '=', '"']) || v.trim() != v {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        v.to_string()
    }
}

fn unquote(v: &str) -> String {
    match v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        Some(inner) => {
            let mut out = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        None => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_groups_and_quoted_values() {
        let dir = tempdir();
        let path = dir.join("settings.ini");
        {
            let mut ini = Ini::open(&path);
            ini.set("current", "slack");
            ini.set("slack/zoom", 1.2);
            ini.set("slack/notifications", false);
            ini.set("odd", " a=b; \"c\" ");
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("[General]\n"), "{text}");
        let ini = Ini::open(&path);
        assert_eq!(ini.get("current"), Some("slack"));
        assert_eq!(ini.f64("slack/zoom", 1.0), 1.2);
        assert!(!ini.bool("slack/notifications", true));
        assert!(ini.bool("zalo/notifications", true));
        assert_eq!(ini.get("odd"), Some(" a=b; \"c\" "));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reads_what_qsettings_wrote() {
        let mut ini = Ini::memory();
        ini.parse("[General]\ncurrent=telegram\nsplitRatio=0.8\n\n[whatsapp]\nhibernate=true\n");
        assert_eq!(ini.get("current"), Some("telegram"));
        assert_eq!(ini.f64("splitRatio", 0.5), 0.8);
        assert!(ini.bool("whatsapp/hibernate", false));
        assert_eq!(ini.f64("missing", 0.5), 0.5);
    }

    pub(crate) fn tempdir() -> PathBuf {
        crate::testutil::tempdir("ini")
    }
}
