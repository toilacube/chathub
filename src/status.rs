//! What a pane shows while its service has no window: turned off, asleep, starting, crashed,
//! open outside Chathub, not installed. The text is in the user's language; the supervisor's
//! messages are English and parsed back into their catalog strings here.

use crate::comp::AppState;
use crate::i18n::{tr, trf};
use crate::model::Service;
use crate::supervisor::State;

/// The pane's button.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Turn the service on in the settings.
    Enable,
    Wake,
    Start,
    /// Start a crashed app again.
    Restart,
    /// Close the copy outside Chathub and start it here.
    TakeOver,
    /// End the clean sign-in (`web::Browser::sign_in`).
    FinishSignIn,
}

/// A web service's pane while another one is signed in to without automation: the browser they
/// share is the sign-in's until it ends.
pub fn paused_for_sign_in(name: &str, signing_in: &str) -> Status {
    Status {
        detail: tr("Web services start again when the sign-in is over."),
        ..status(
            trf("%1 is paused while you sign in to %2.", &[name, signing_in]),
            Some((tr("Finish signing in"), Act::FinishSignIn)),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub text: String,
    /// Smaller text under it (the app's last output after a crash).
    pub detail: String,
    pub button: Option<(String, Act)>,
    /// Still working: shows a quieter overlay.
    pub busy: bool,
}

fn status(text: String, button: Option<(String, Act)>) -> Status {
    Status {
        text,
        detail: String::new(),
        button,
        busy: false,
    }
}

/// The overlay for a service in a pane, or None when its window shows.
pub fn pane_status(svc: &Service, app: Option<&AppState>, has_window: bool) -> Option<Status> {
    let name = svc.spec.name;
    if !svc.enabled {
        return Some(status(
            trf("%1 is turned off in Chathub's settings.", &[name]),
            Some((trf("Start %1", &[name]), Act::Enable)),
        ));
    }
    if svc.sleeping {
        return Some(status(
            trf("%1 is asleep to save memory.", &[name]),
            Some((trf("Wake %1", &[name]), Act::Wake)),
        ));
    }
    if has_window {
        return None;
    }
    if !svc.spec.native {
        return Some(Status {
            busy: true,
            ..status(trf("Starting %1…", &[name]), None)
        });
    }
    let Some(app) = app else {
        return Some(Status {
            busy: true,
            ..status(trf("Starting %1…", &[name]), None)
        });
    };
    Some(match app.state {
        State::Starting => Status {
            busy: true,
            ..status(trf("Starting %1…", &[name]), None)
        },
        State::Running => Status {
            detail: tr("It may be in the tray. Open its window to see it here."),
            ..status(trf("%1 is running without a window.", &[name]), None)
        },
        State::Stopped => status(
            trf("%1 is not running.", &[name]),
            Some((trf("Start %1", &[name]), Act::Start)),
        ),
        State::Missing => status(missing_text(svc.spec.id, name), None),
        State::Elsewhere => elsewhere(name, &app.message),
        State::Crashed => crashed(name, &app.message),
    })
}

fn missing_text(id: &str, name: &str) -> String {
    match id {
        "telegram" => tr(
            "Telegram Desktop is not installed. Get it from telegram.org into ~/.local/share/telegram, or install telegram-desktop.",
        ),
        "slack" => tr(
            "The Slack app is not installed. Unpack slack.com's .deb into ~/.local/share/slack-desktop, or install slack-desktop.",
        ),
        "zalo" => tr("Zalo for Linux is not installed (zalo-linux: bin/install-user)."),
        _ => trf("%1 is not installed.", &[name]),
    }
}

fn elsewhere(name: &str, message: &str) -> Status {
    if message.starts_with("Closing ") {
        return Status {
            busy: true,
            ..status(trf("Closing %1 outside Chathub…", &[name]), None)
        };
    }
    let text = if message.contains("zalo-cli") {
        tr("Zalo is running in the background for zalo-cli.")
    } else if message.ends_with("did not close.") {
        trf(
            "%1 did not close. Quit it outside Chathub, then try again.",
            &[name],
        )
    } else {
        trf("%1 is open outside Chathub.", &[name])
    };
    Status {
        detail: tr(
            "It runs once at a time: opening it here closes it there. It also moves here by itself when you quit it there.",
        ),
        ..status(text, Some((tr("Open in Chathub"), Act::TakeOver)))
    }
}

fn crashed(name: &str, message: &str) -> Status {
    let (head, detail) = message.split_once("\n\n").unwrap_or((message, ""));
    let code = |prefix: &str| {
        head.strip_prefix(prefix)
            .and_then(|r| r.split(')').next())
            .map(str::to_string)
    };
    if let Some(c) = code("It quit (exit ") {
        return Status {
            busy: true,
            ..status(trf("It quit (exit %1); starting it again.", &[&c]), None)
        };
    }
    let text = match code("It keeps quitting (exit ") {
        Some(c) => format!(
            "{} {}",
            trf("%1 stopped working several times in a row.", &[name]),
            trf("It keeps quitting (exit %1).", &[&c])
        ),
        // "Could not start <program>: <error>"
        None => head.to_string(),
    };
    Status {
        text,
        detail: detail.to_string(),
        button: Some((tr("Try again"), Act::Restart)),
        busy: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Model;

    fn app(state: State, message: &str) -> AppState {
        AppState {
            id: "telegram".into(),
            state,
            message: message.into(),
        }
    }

    #[test]
    fn shows_why_a_pane_is_empty() {
        let mut m = Model::new(None);
        let row = m.index_of("telegram").unwrap();
        let svc = m.service(row).clone();
        assert_eq!(
            pane_status(&svc, Some(&app(State::Running, "")), true),
            None
        );
        let s = pane_status(&svc, Some(&app(State::Starting, "")), false).unwrap();
        assert!(s.busy && s.text == "Starting Telegram…");
        let s = pane_status(
            &svc,
            Some(&app(State::Elsewhere, "Telegram is open outside Chathub.")),
            false,
        )
        .unwrap();
        assert_eq!(s.text, "Telegram is open outside Chathub.");
        assert_eq!(s.button, Some(("Open in Chathub".into(), Act::TakeOver)));
        let s = pane_status(
            &svc,
            Some(&app(State::Elsewhere, "Telegram did not close.")),
            false,
        )
        .unwrap();
        assert!(s.text.contains("did not close"));
        let s = pane_status(&svc, Some(&app(State::Missing, "")), false).unwrap();
        assert!(s.text.starts_with("Telegram Desktop is not installed") && s.button.is_none());
        let s = pane_status(&svc, Some(&app(State::Stopped, "")), false).unwrap();
        assert_eq!(s.button, Some(("Start Telegram".into(), Act::Start)));

        m.set_enabled(row, false);
        let s = pane_status(m.service(row), None, false).unwrap();
        assert_eq!(s.button.map(|b| b.1), Some(Act::Enable));
    }

    #[test]
    fn explains_a_crash() {
        let svc = Model::new(None).service(2).clone();
        let s = pane_status(
            &svc,
            Some(&app(
                State::Crashed,
                "It keeps quitting (exit 3).\n\nline one\nline two",
            )),
            false,
        )
        .unwrap();
        assert_eq!(
            s.text,
            "Telegram stopped working several times in a row. It keeps quitting (exit 3)."
        );
        assert_eq!(s.detail, "line one\nline two");
        assert_eq!(s.button, Some(("Try again".into(), Act::Restart)));
        let s = pane_status(
            &svc,
            Some(&app(State::Crashed, "It quit (exit 1); starting it again.")),
            false,
        )
        .unwrap();
        assert!(s.busy && s.text == "It quit (exit 1); starting it again.");
        let s = pane_status(
            &svc,
            Some(&app(State::Crashed, "Could not start /x: not found")),
            false,
        )
        .unwrap();
        assert_eq!(s.text, "Could not start /x: not found");
    }

    #[test]
    fn web_and_sleeping_services() {
        let mut m = Model::new(None);
        let row = m.index_of("messenger").unwrap();
        let s = pane_status(m.service(row), None, false).unwrap();
        assert!(s.busy && s.text == "Starting Messenger…");
        assert_eq!(pane_status(m.service(row), None, true), None);
        m.set_current(0);
        m.sleep(row);
        let s = pane_status(m.service(row), None, false).unwrap();
        assert_eq!(s.button.map(|b| b.1), Some(Act::Wake));
    }
}
