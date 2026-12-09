//! Chathub's keyboard shortcuts. A native app gets every other key, so only a few keys belong
//! to Chathub there (`Action::always`); over a web service all of them do, as in the Qt app.

use rune::{Key, KeyEvent};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Ctrl+1 … 9: the n-th enabled service (1-based).
    Open(usize),
    /// Ctrl+Tab / Ctrl+Shift+Tab.
    Step(i32),
    ToggleSplit,
    Reload,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    DoNotDisturb,
    LightMode,
    Settings,
    Hide,
    Quit,
    Help,
}

impl Action {
    /// Whether the shortcut stays Chathub's while a native app has the keyboard. Zooming in and
    /// out does (Zalo has no zoom of its own); Ctrl+0 stays the app's (Telegram's Saved
    /// Messages), so a zoomed app goes back to 100% by steps or in Settings.
    pub fn always(self) -> bool {
        matches!(
            self,
            Action::Open(_)
                | Action::Step(_)
                | Action::ZoomIn
                | Action::ZoomOut
                | Action::Hide
                | Action::Quit
                | Action::Help
        )
    }
}

/// The shortcut `ev` is, if any.
pub fn action(ev: &KeyEvent) -> Option<Action> {
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    let shift = ev.mods.shift;
    match &ev.key {
        Key::Function(1) if !ctrl => Some(Action::Help),
        Key::Tab if ctrl => Some(Action::Step(if shift { -1 } else { 1 })),
        Key::Command(c) => command(*c, shift),
        // Some paths report a Ctrl chord as the typed text with `ctrl` set.
        Key::Text(t) if ctrl => {
            let mut chars = t.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            command(c.to_ascii_lowercase(), shift)
        }
        _ => None,
    }
}

fn command(c: char, shift: bool) -> Option<Action> {
    Some(match c {
        '1'..='9' if !shift => Action::Open(c as usize - '0' as usize),
        '\\' | '|' => Action::ToggleSplit,
        'r' if !shift => Action::Reload,
        '=' | '+' => Action::ZoomIn,
        '-' | '_' if !shift || c == '_' => Action::ZoomOut,
        '0' if !shift => Action::ZoomReset,
        'd' if shift => Action::DoNotDisturb,
        'l' if shift => Action::LightMode,
        ',' if !shift => Action::Settings,
        'w' if !shift => Action::Hide,
        'q' if !shift => Action::Quit,
        _ => return None,
    })
}

/// The next zoom step up or down (the Qt app's steps), or 1.0 for a reset.
pub fn zoom_step(zoom: f64, action: Action) -> f64 {
    const STEPS: [f64; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 2.0, 3.0];
    match action {
        Action::ZoomIn => STEPS
            .iter()
            .copied()
            .find(|&s| s > zoom + 1e-6)
            .unwrap_or(3.0),
        Action::ZoomOut => STEPS
            .iter()
            .rev()
            .copied()
            .find(|&s| s < zoom - 1e-6)
            .unwrap_or(0.5),
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn key(key: Key, ctrl: bool, shift: bool) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods {
                ctrl,
                cmd: ctrl,
                shift,
                ..Mods::default()
            },
        }
    }

    #[test]
    fn reads_the_shortcuts() {
        assert_eq!(
            action(&key(Key::Command('3'), true, false)),
            Some(Action::Open(3))
        );
        assert_eq!(action(&key(Key::Tab, true, false)), Some(Action::Step(1)));
        assert_eq!(action(&key(Key::Tab, true, true)), Some(Action::Step(-1)));
        assert_eq!(
            action(&key(Key::Command('\\'), true, false)),
            Some(Action::ToggleSplit)
        );
        assert_eq!(
            action(&key(Key::Command('d'), true, true)),
            Some(Action::DoNotDisturb)
        );
        assert_eq!(
            action(&key(Key::Command('l'), true, true)),
            Some(Action::LightMode)
        );
        assert_eq!(
            action(&key(Key::Command(','), true, false)),
            Some(Action::Settings)
        );
        assert_eq!(
            action(&key(Key::Command('='), true, false)),
            Some(Action::ZoomIn)
        );
        assert_eq!(
            action(&key(Key::Command('+'), true, true)),
            Some(Action::ZoomIn)
        );
        assert_eq!(
            action(&key(Key::Command('-'), true, false)),
            Some(Action::ZoomOut)
        );
        assert_eq!(
            action(&key(Key::Command('0'), true, false)),
            Some(Action::ZoomReset)
        );
        assert_eq!(
            action(&key(Key::Text("W".into()), true, false)),
            Some(Action::Hide)
        );
        assert_eq!(
            action(&key(Key::Function(1), false, false)),
            Some(Action::Help)
        );
    }

    #[test]
    fn leaves_other_keys_to_the_app() {
        assert_eq!(action(&key(Key::Text("d".into()), false, false)), None);
        assert_eq!(action(&key(Key::Command('d'), true, false)), None);
        assert_eq!(action(&key(Key::Command('c'), true, false)), None);
        assert_eq!(action(&key(Key::Tab, false, false)), None);
        assert_eq!(action(&key(Key::Command('1'), true, true)), None);
        // Over a native app only these stay Chathub's.
        assert!(Action::Open(1).always() && Action::Quit.always() && Action::Help.always());
        assert!(!Action::Reload.always() && !Action::Settings.always());
        // Zalo has no zoom of its own; Ctrl+0 stays Telegram's Saved Messages.
        assert!(Action::ZoomIn.always() && Action::ZoomOut.always() && !Action::ZoomReset.always());
    }

    #[test]
    fn steps_the_zoom() {
        assert_eq!(zoom_step(1.0, Action::ZoomIn), 1.1);
        assert_eq!(zoom_step(1.0, Action::ZoomOut), 0.9);
        assert_eq!(zoom_step(3.0, Action::ZoomIn), 3.0);
        assert_eq!(zoom_step(0.5, Action::ZoomOut), 0.5);
        assert_eq!(zoom_step(1.04, Action::ZoomIn), 1.1);
        assert_eq!(zoom_step(2.0, Action::ZoomReset), 1.0);
    }
}
