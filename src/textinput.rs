//! The apps' text fields and the desktop's input method (fcitx5 and the like): the
//! text-input protocols, served by the compositor.
//!
//! - v3 (`zwp_text_input_v3`): Chromium (the web services), Slack, Telegram, foot.
//! - v1 (`zwp_text_input_v1`): Zalo's Electron 22 (Chromium spoke v1 up to 148).
//!
//! Chathub's own window takes the input method from the desktop (Rune's `on_ime`) while the app
//! with the keyboard has a text field on, with the candidate window at that field's caret, and
//! hands the app what it composes: the preedit to draw at the caret, then the committed text.
//! Plain keys still reach the app as keys. Offsets are UTF-8 bytes, as Rune and both protocols
//! count them.
//!
//! Smithay's own text-input module serves only an input method running inside the compositor,
//! so these are Chathub's.

use std::sync::Mutex;

use smithay::reexports::wayland_protocols::wp::text_input::zv1::server::{
    zwp_text_input_manager_v1::{self, ZwpTextInputManagerV1},
    zwp_text_input_v1::{self, ZwpTextInputV1},
};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, Weak,
};

use crate::comp::Hub;

/// A caret rectangle in the surface's coordinates.
pub type Rect = (i32, i32, i32, i32);

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct V3State {
    enabled: bool,
    rect: Option<Rect>,
}

/// One app's `zwp_text_input_v3`.
#[derive(Default)]
pub struct V3 {
    /// What the app set since its last commit, and what its last commit applied.
    pending: V3State,
    current: V3State,
    /// Its commits so far: `done` answers with this (Chromium sends its next state only then).
    commits: u32,
    /// The surface it was told it has the keyboard on.
    entered: Option<Weak<WlSurface>>,
    preedit: bool,
}

/// One app's `zwp_text_input_v1`.
#[derive(Default)]
pub struct V1 {
    /// The surface the app turned it on for (`activate`).
    surface: Option<Weak<WlSurface>>,
    /// Whether that surface's app has the keyboard (and was sent `enter`).
    entered: bool,
    rect: Option<Rect>,
    /// The app's last `commit_state` serial, which every event carries.
    serial: u32,
    preedit: bool,
}

/// The text field the input method serves now.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub surface: WlSurface,
    pub rect: Option<Rect>,
}

#[derive(Default)]
pub struct TextInputs {
    v3: Vec<ZwpTextInputV3>,
    v1: Vec<ZwpTextInputV1>,
    /// The surface with the keyboard.
    focus: Option<WlSurface>,
}

fn client_of(r: &impl Resource) -> Option<ClientId> {
    r.client().map(|c| c.id())
}

fn alive(w: &Option<Weak<WlSurface>>) -> Option<WlSurface> {
    w.as_ref().and_then(|w| w.upgrade().ok())
}

impl TextInputs {
    pub fn globals(dh: &DisplayHandle) {
        dh.create_global::<Hub, ZwpTextInputManagerV3, ()>(1, ());
        dh.create_global::<Hub, ZwpTextInputManagerV1, ()>(1, ());
    }

    /// The keyboard moved to `surface` (or to none): the text inputs of the app that lost it
    /// leave, those of the app that has it enter.
    pub fn set_focus(&mut self, surface: Option<&WlSurface>) {
        self.focus = surface.cloned();
        let client = surface.and_then(client_of);
        for ti in &self.v3 {
            let d = ti.data::<Mutex<V3>>().unwrap();
            let mut d = d.lock().unwrap();
            let entered = alive(&d.entered);
            if entered.as_ref() == surface {
                continue;
            }
            if let Some(old) = entered {
                ti.leave(&old);
            }
            // Left: off until the app turns it on again for the new surface.
            d.entered = None;
            d.current = V3State::default();
            d.pending = V3State::default();
            d.preedit = false;
            if let Some(s) = surface.filter(|_| client.is_some() && client_of(ti) == client) {
                ti.enter(s);
                d.entered = Some(s.downgrade());
            }
        }
        for ti in &self.v1 {
            let d = ti.data::<Mutex<V1>>().unwrap();
            let mut d = d.lock().unwrap();
            let Some(on) = alive(&d.surface) else {
                continue;
            };
            // The window it was activated on: another window of the same app has its own field.
            let should = surface == Some(&on);
            if should != d.entered {
                d.entered = should;
                d.preedit = false;
                if should {
                    ti.enter(&on);
                } else {
                    ti.leave();
                }
            }
        }
    }

    /// The field the input method types into: the keyboard's app's v3 that is on, else its
    /// activated v1.
    pub fn field(&self) -> Option<Field> {
        let focus = self.focus.as_ref()?;
        for ti in &self.v3 {
            let d = ti.data::<Mutex<V3>>().unwrap().lock().unwrap();
            if d.current.enabled && alive(&d.entered).as_ref() == Some(focus) {
                return Some(Field {
                    surface: focus.clone(),
                    rect: d.current.rect,
                });
            }
        }
        for ti in self.v1.iter().rev() {
            let d = ti.data::<Mutex<V1>>().unwrap().lock().unwrap();
            if d.entered
                && let Some(surface) = alive(&d.surface)
            {
                return Some(Field {
                    surface,
                    rect: d.rect,
                });
            }
        }
        None
    }

    /// What the input method composes so far, with its caret (a byte range in it); empty ends it.
    pub fn preedit(&self, text: &str, cursor: Option<(usize, usize)>) {
        let (a, b) = cursor.unwrap_or((text.len(), text.len()));
        self.send(|ti| match ti {
            Ti::V3(ti, d) => {
                if text.is_empty() && !d.preedit {
                    return;
                }
                if !text.is_empty() {
                    ti.preedit_string(Some(text.to_string()), a as i32, b as i32);
                }
                // A done without a preedit clears the one shown.
                ti.done(d.commits);
                d.preedit = !text.is_empty();
            }
            Ti::V1(ti, d) => {
                if text.is_empty() && !d.preedit {
                    return;
                }
                if !text.is_empty() {
                    ti.preedit_styling(
                        0,
                        text.len() as u32,
                        zwp_text_input_v1::PreeditStyle::Underline,
                    );
                    ti.preedit_cursor(b as i32);
                }
                ti.preedit_string(d.serial, text.to_string(), text.to_string());
                d.preedit = !text.is_empty();
            }
        });
    }

    /// Text the input method committed: it replaces the preedit.
    pub fn commit(&self, text: &str) {
        self.send(|ti| match ti {
            Ti::V3(ti, d) => {
                ti.commit_string(Some(text.to_string()));
                ti.done(d.commits);
                d.preedit = false;
            }
            Ti::V1(ti, d) => {
                ti.commit_string(d.serial, text.to_string());
                d.preedit = false;
            }
        });
    }

    fn send(&self, f: impl FnOnce(Ti<'_>)) {
        let Some(field) = self.field() else {
            return;
        };
        let client = client_of(&field.surface);
        for ti in &self.v3 {
            let mut d = ti.data::<Mutex<V3>>().unwrap().lock().unwrap();
            if d.current.enabled
                && alive(&d.entered).as_ref() == Some(&field.surface)
                && client_of(ti) == client
            {
                return f(Ti::V3(ti, &mut d));
            }
        }
        for ti in self.v1.iter().rev() {
            let mut d = ti.data::<Mutex<V1>>().unwrap().lock().unwrap();
            if d.entered && alive(&d.surface).as_ref() == Some(&field.surface) {
                return f(Ti::V1(ti, &mut d));
            }
        }
    }

    fn forget(&mut self, id: &ObjectId) {
        self.v3.retain(|t| t.id() != *id);
        self.v1.retain(|t| t.id() != *id);
    }
}

enum Ti<'a> {
    V3(&'a ZwpTextInputV3, &'a mut V3),
    V1(&'a ZwpTextInputV1, &'a mut V1),
}

// ---- v3 ----

impl GlobalDispatch<ZwpTextInputManagerV3, ()> for Hub {
    fn bind(
        _: &mut Hub,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwpTextInputManagerV3>,
        _: &(),
        init: &mut DataInit<'_, Hub>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwpTextInputManagerV3, ()> for Hub {
    fn request(
        hub: &mut Hub,
        _: &Client,
        _: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Hub>,
    ) {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            let ti = init.init(id, Mutex::new(V3::default()));
            let tis = hub.text_inputs();
            // The app may already have the keyboard.
            if let Some(focus) = tis.focus.clone().filter(|f| client_of(f) == client_of(&ti)) {
                ti.enter(&focus);
                ti.data::<Mutex<V3>>().unwrap().lock().unwrap().entered = Some(focus.downgrade());
            }
            tis.v3.push(ti);
        }
    }
}

impl Dispatch<ZwpTextInputV3, Mutex<V3>> for Hub {
    fn request(
        hub: &mut Hub,
        _: &Client,
        _: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        data: &Mutex<V3>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Hub>,
    ) {
        use zwp_text_input_v3::Request;
        let mut d = data.lock().unwrap();
        match request {
            Request::Enable => {
                // Enable resets the state to its defaults, then applies what follows.
                d.pending = V3State {
                    enabled: true,
                    rect: None,
                };
            }
            Request::Disable => d.pending.enabled = false,
            Request::SetCursorRectangle {
                x,
                y,
                width,
                height,
            } => d.pending.rect = Some((x, y, width, height)),
            Request::Commit => {
                d.commits = d.commits.wrapping_add(1);
                let was = d.current;
                d.current = d.pending;
                if !d.current.enabled {
                    d.preedit = false;
                }
                if was != d.current {
                    drop(d);
                    hub.text_input_changed();
                }
            }
            _ => {}
        }
    }

    fn destroyed(hub: &mut Hub, _: ClientId, ti: &ZwpTextInputV3, _: &Mutex<V3>) {
        hub.text_inputs().forget(&ti.id());
        hub.text_input_changed();
    }
}

// ---- v1 ----

impl GlobalDispatch<ZwpTextInputManagerV1, ()> for Hub {
    fn bind(
        _: &mut Hub,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwpTextInputManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Hub>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwpTextInputManagerV1, ()> for Hub {
    fn request(
        hub: &mut Hub,
        _: &Client,
        _: &ZwpTextInputManagerV1,
        request: zwp_text_input_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Hub>,
    ) {
        if let zwp_text_input_manager_v1::Request::CreateTextInput { id } = request {
            let ti = init.init(id, Mutex::new(V1::default()));
            hub.text_inputs().v1.push(ti);
        }
    }
}

impl Dispatch<ZwpTextInputV1, Mutex<V1>> for Hub {
    fn request(
        hub: &mut Hub,
        _: &Client,
        ti: &ZwpTextInputV1,
        request: zwp_text_input_v1::Request,
        data: &Mutex<V1>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Hub>,
    ) {
        use zwp_text_input_v1::Request;
        let mut d = data.lock().unwrap();
        match request {
            Request::Activate { surface, .. } => {
                if d.entered && alive(&d.surface).is_some_and(|old| old != surface) {
                    ti.leave();
                }
                d.entered = hub.text_inputs().focus.as_ref() == Some(&surface);
                d.surface = Some(surface.downgrade());
                d.preedit = false;
                // Newest activation first among the app's text inputs (`field` looks from the end).
                if d.entered {
                    ti.enter(&surface);
                }
                drop(d);
                let tis = hub.text_inputs();
                if let Some(i) = tis.v1.iter().position(|t| t == ti) {
                    let t = tis.v1.remove(i);
                    tis.v1.push(t);
                }
                hub.text_input_changed();
            }
            Request::Deactivate { .. } => {
                if d.surface.take().is_some() {
                    if d.entered {
                        ti.leave();
                    }
                    d.entered = false;
                    d.preedit = false;
                    drop(d);
                    hub.text_input_changed();
                }
            }
            Request::SetCursorRectangle {
                x,
                y,
                width,
                height,
            } => {
                let rect = Some((x, y, width, height));
                if d.rect != rect {
                    d.rect = rect;
                    drop(d);
                    hub.text_input_changed();
                }
            }
            Request::CommitState { serial } => d.serial = serial,
            Request::Reset => d.preedit = false,
            _ => {}
        }
    }

    fn destroyed(hub: &mut Hub, _: ClientId, ti: &ZwpTextInputV1, _: &Mutex<V1>) {
        hub.text_inputs().forget(&ti.id());
        hub.text_input_changed();
    }
}
