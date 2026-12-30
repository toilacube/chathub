//! What the window shows: the sidebar of services, the panes with the clients' surfaces (and an
//! overlay while a service has no window), the service menu, the settings and the shortcut list.

use rune::color::hex;
use rune::tok::type_;
use rune::{
    Color, Cx, Drag, El, Icon, PointerButton, PointerEvent, ScrollSpec, SurfaceFit, WheelEvent,
    col, el, icon, row, text,
};

use crate::appearance::Choice;
use crate::clitools::Kind;
use crate::i18n::{tr, trf};
use crate::layout::{self, DIVIDER};
use crate::status::{self, pane_status};
use crate::{Hub, Menu, Overlay};

const SIDEBAR_W: f32 = 64.0;
const BADGE: &str = "#f7768e";

/// The app's own surfaces in light and dark (the Qt app's Colors.qml).
pub struct Palette {
    pub window: Color,
    pub sidebar: Color,
    pub surface: Color,
    pub surface_active: Color,
    pub border: Color,
    pub icon: Color,
    pub text: Color,
    pub text_dim: Color,
    pub overlay: Color,
    pub badge: Color,
    pub accent: Color,
    pub on_accent: Color,
    /// Grouped settings sit on cards a step away from the dialog.
    pub card: Color,
    /// A switch that is off: its track and knob.
    pub track: Color,
    pub knob: Color,
}

fn c(s: &str) -> Color {
    hex(s).unwrap_or(Color::BLACK)
}

pub fn palette(light: bool, accent: &str) -> Palette {
    let on_accent = if crate::theme::foreground_is_dark(accent) {
        "#000000"
    } else {
        "#ffffff"
    };
    Palette {
        window: c(if light { "#ffffff" } else { "#0e0e10" }),
        sidebar: c(if light { "#ececf0" } else { "#141418" }),
        surface: c(if light { "#ffffff" } else { "#1c1c22" }),
        surface_active: c(if light { "#d9d9e0" } else { "#26262e" }),
        border: c(if light { "#d6d6de" } else { "#2a2a32" }),
        icon: c(if light { "#3b3b46" } else { "#c0caf5" }),
        text: c(if light { "#1b1b22" } else { "#e6e6ef" }),
        text_dim: c(if light { "#5c5c6a" } else { "#9a9ab0" }),
        overlay: c("#000000").alpha(if light { 0.35 } else { 0.69 }),
        badge: c(BADGE),
        accent: c(accent),
        on_accent: c(on_accent),
        card: c(if light { "#f6f6f9" } else { "#16161b" }),
        track: c(if light { "#cfcfd8" } else { "#3a3a46" }),
        knob: c(if light { "#ffffff" } else { "#d4d4e0" }),
    }
}

macro_rules! lucide {
    ($name:ident, $id:literal, $body:literal) => {
        static $name: Icon = Icon {
            name: $id,
            view: 24.0,
            body: $body,
        };
    };
}

// Lucide icons, as the Qt app's legacy/src/icons.
lucide!(
    SPLIT,
    "chathub-split",
    r#"<rect width="18" height="18" x="3" y="3" rx="2" fill="none" stroke="currentColor" stroke-width="2"/><path d="M12 3v18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#
);
lucide!(
    SUN,
    "chathub-sun",
    r#"<circle cx="12" cy="12" r="4" fill="none" stroke="currentColor" stroke-width="2"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#
);
lucide!(
    MOON,
    "chathub-moon",
    r#"<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round"/>"#
);
lucide!(
    BELL,
    "chathub-bell",
    r#"<path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9M10.3 21a1.94 1.94 0 0 0 3.4 0" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#
);
lucide!(
    BELL_OFF,
    "chathub-bell-off",
    r#"<path d="M8.7 3A6 6 0 0 1 18 8a21.3 21.3 0 0 0 .6 5M17 17H3s3-2 3-9a4.67 4.67 0 0 1 .3-1.7M10.3 21a1.94 1.94 0 0 0 3.4 0M2 2l20 20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#
);
lucide!(
    GEAR,
    "chathub-gear",
    r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" stroke-width="2"/>"#
);

lucide!(
    INBOX,
    "chathub-inbox",
    r#"<polyline points="22 12 16 12 14 15 10 15 8 12 2 12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#
);

pub fn view(s: &Hub, _cx: &mut Cx<Hub>) -> El {
    let p = palette(!s.dark(), &s.accent);
    let mut root = el().w_full().h_full().fill(p.window).child(
        row()
            .w_full()
            .h_full()
            .child(sidebar(s, &p))
            .child(content(s, &p)),
    );
    if let Some(m) = s.menu {
        root = root.child(menu(s, &p, m));
    }
    match s.overlay {
        Overlay::Settings => root = root.child(settings(s, &p)),
        Overlay::Help => root = root.child(help(&p)),
        Overlay::Inbox => root = root.child(inbox(s, &p)),
        Overlay::None => {}
    }
    root
}

// ---- sidebar ----------------------------------------------------------------------------------

fn sidebar(s: &Hub, p: &Palette) -> El {
    let split = s.model.split();
    let buttons = s
        .model
        .services()
        .iter()
        .enumerate()
        .filter(|(_, svc)| svc.enabled)
        .map(|(row, svc)| {
            let current = row == s.model.current();
            let beside = !current && split.is_some_and(|(l, r)| row == l || row == r);
            service_button(s, p, row, current, beside, svc)
        });
    let dnd = s.model.do_not_disturb();
    let light = !s.dark();
    let split_tip = if split.is_some() {
        tr("Close split view (Ctrl+\\)")
    } else {
        tr("Split view (Ctrl+\\)")
    };
    let light_tip = if light {
        tr("Dark mode (Ctrl+Shift+L)")
    } else {
        tr("Light mode (Ctrl+Shift+L)")
    };
    let dnd_tip = if dnd {
        tr("Do not disturb is on (Ctrl+Shift+D)")
    } else {
        tr("Do not disturb (Ctrl+Shift+D)")
    };
    let unseen = s.inbox.as_ref().map_or(0, |i| i.unseen);
    let mut inbox_tool = tool(
        p,
        "tool-inbox",
        &INBOX,
        s.overlay == Overlay::Inbox,
        tr("Inbox: new messages from every service"),
        |s: &mut Hub| s.toggle_inbox(),
    );
    if unseen > 0 {
        let n = if unseen > 99 {
            "99+".to_string()
        } else {
            unseen.to_string()
        };
        inbox_tool = inbox_tool.child(
            el().key("inbox-badge")
                .absolute(24.0, -2.0)
                .h(16.0)
                .min_w(16.0)
                .px(4.0)
                .radius(8.0)
                .center()
                .fill(p.accent)
                .outline(2.0, 0.0, p.sidebar)
                .child(text(n).font(type_::LABEL).color(p.on_accent)),
        );
    }
    let tools = col()
        .key("tools")
        .gap(4.0)
        .center()
        .child(inbox_tool)
        .child(tool(
            p,
            "tool-split",
            &SPLIT,
            split.is_some(),
            split_tip,
            |s: &mut Hub| {
                s.model.toggle_split();
                s.sync();
            },
        ))
        .child(tool(
            p,
            "tool-light",
            if light { &MOON } else { &SUN },
            false,
            light_tip,
            |s: &mut Hub| s.toggle_light(),
        ))
        .child(tool(
            p,
            "tool-dnd",
            if dnd { &BELL_OFF } else { &BELL },
            dnd,
            dnd_tip,
            |s: &mut Hub| s.toggle_dnd(),
        ))
        .child(tool(
            p,
            "tool-settings",
            &GEAR,
            s.overlay == Overlay::Settings,
            tr("Settings (Ctrl+,)"),
            |s: &mut Hub| s.toggle_settings(),
        ));
    col()
        .key("sidebar")
        .w(SIDEBAR_W)
        .h_full()
        .py(12.0)
        .fill(p.sidebar)
        .justify_between()
        .child(
            col()
                .key("services")
                .w_full()
                .gap(10.0)
                .center()
                .children(buttons),
        )
        .child(tools)
}

fn service_button(
    s: &Hub,
    p: &Palette,
    row: usize,
    current: bool,
    beside: bool,
    svc: &crate::model::Service,
) -> El {
    // The app's or page's icon on a plain tile, as in the Qt app; its letter on its colour until
    // the icon is there.
    let icon = s.icons.get(svc.spec.id).filter(|i| i.size().is_some());
    let tile_color = match icon {
        Some(_) if current || beside => p.surface_active,
        Some(_) => p.surface,
        None => c(svc.spec.color),
    };
    let tile_color = if svc.sleeping {
        tile_color.alpha(0.45)
    } else {
        tile_color
    };
    let inner = match icon {
        Some(img) => el()
            .size(crate::ICON_PT, crate::ICON_PT)
            .pixels_fit(img.pixels(), SurfaceFit::Fit),
        None => text(svc.initial()).font(type_::TITLE).color(Color::WHITE),
    };
    let mut tile = el()
        .key(format!("tile-{}", svc.spec.id))
        .size(40.0, 40.0)
        .radius(10.0)
        .center()
        .fill(tile_color)
        .child(inner);
    if svc.sleeping {
        tile = tile.opacity(0.6);
    }
    let position = s
        .model
        .services()
        .iter()
        .take(row)
        .filter(|x| x.enabled)
        .count()
        + 1;
    let tip = if position <= 9 {
        trf("%1 (Ctrl+%2)", &[svc.spec.name, &position.to_string()])
    } else {
        svc.spec.name.to_string()
    };
    let mut b = el()
        .key(format!("svc-{}", svc.spec.id))
        .w(SIDEBAR_W)
        .h(44.0)
        .center()
        .help(tip)
        .on_press_tx(move |s: &mut Hub, tx| {
            let m = tx.mods();
            if m.ctrl || m.cmd {
                s.open_beside(row)
            } else {
                s.open(row)
            }
        })
        .on_secondary_press(move |s: &mut Hub, at: rune::PointerPress, _| {
            s.menu = Some(Menu {
                row,
                x: at.x,
                y: at.y,
            });
        })
        .child(tile);
    // The bar at the left edge: full for the current service, fainter for the split partner.
    if current || beside {
        b = b.child(
            el().key("bar")
                .absolute(0.0, 6.0)
                .w(3.0)
                .h(32.0)
                .radius(1.5)
                .fill(if current {
                    p.accent
                } else {
                    p.accent.alpha(0.45)
                }),
        );
    }
    let badge = svc.badge_text();
    if !badge.is_empty() {
        b = b.child(
            el().key("badge")
                .absolute(36.0, 0.0)
                .h(18.0)
                .min_w(18.0)
                .px(5.0)
                .radius(9.0)
                .center()
                .fill(p.badge)
                .outline(2.0, 0.0, p.sidebar)
                .child(text(badge).font(type_::LABEL).color(Color::WHITE)),
        );
    } else if svc.unread.attention {
        b = b.child(
            el().key("dot")
                .absolute(44.0, 4.0)
                .size(10.0, 10.0)
                .radius(5.0)
                .fill(p.badge)
                .outline(2.0, 0.0, p.sidebar),
        );
    }
    b
}

fn tool(
    p: &Palette,
    key: &str,
    i: &'static Icon,
    on: bool,
    tip: String,
    f: impl Fn(&mut Hub) + 'static,
) -> El {
    el().key(key.to_string())
        .size(40.0, 40.0)
        .radius(10.0)
        .center()
        .fill(if on { p.surface_active } else { p.sidebar })
        .hover_fill(p.surface_active)
        .help(tip)
        .on_press(f)
        .child(icon(i, 20.0).color(if key == "tool-dnd" && on {
            p.badge
        } else {
            p.icon
        }))
}

// ---- content ----------------------------------------------------------------------------------

fn content(s: &Hub, p: &Palette) -> El {
    let layers = s.scene.layers.iter().map(|l| {
        el().key(format!("surf-{}", l.id))
            .absolute(l.x, l.y)
            .w(l.w)
            .h(l.h)
            .native_surface(&l.surface, SurfaceFit::Fill)
    });
    let mut content = el()
        .key("content")
        .grow(1.0)
        .h_full()
        .clip_soft(0.0)
        .fill(p.surface)
        .cursor(s.scene.cursor)
        .on_layout_tx(|s: &mut Hub, [_, _, w, h], tx| crate::content_layout(s, w, h, tx.scale()))
        .on_pointer_move_local(|s: &mut Hub, e: PointerEvent, _| crate::content_motion(s, e.x, e.y))
        .on_hover_change(|s: &mut Hub, hovered, _| {
            if !hovered {
                crate::content_leave(s);
            }
        })
        .pointer_buttons([
            PointerButton::Secondary,
            PointerButton::Middle,
            PointerButton::Back,
            PointerButton::Forward,
        ])
        .on_drag(|s: &mut Hub, d: &mut Drag, tx| crate::content_drag(s, d, tx.button()))
        // Files from the desktop, for the app under them.
        .on_drop_hover(|s: &mut Hub, over, tx| {
            let paths = tx.drag_paths().filter(|_| over);
            crate::content_files_hover(s, paths, tx.drop_point().map(|p| (p.x, p.y)));
        })
        .on_drop_move(|s: &mut Hub, e: PointerEvent, _| crate::content_files_move(s, e.x, e.y))
        .on_drop_files(|s: &mut Hub, paths, tx| {
            if let Some(p) = tx.drop_point() {
                crate::content_files_drop(s, paths, p.x, p.y);
            }
        })
        .on_wheel(|s: &mut Hub, w: WheelEvent, _| {
            crate::content_wheel(s, &w);
            true
        })
        .on_key_up(crate::key_up)
        .children(layers);
    // The app's text field has the keyboard: the desktop's input method turns on, its candidate
    // window at the field's caret, and what it composes goes to the app (`crate::on_ime`).
    if let (Some((x, y, w, h)), true) = (s.scene.ime, crate::ime_wanted(s)) {
        content = content.child(el().key("ime-caret").absolute(x, y).w(w).h(h).ime_cursor());
    }
    for pane in &s.panes {
        let Some(row) = s.model.index_of(&pane.id) else {
            continue;
        };
        let svc = s.model.service(row);
        let app = s.scene.apps.iter().find(|a| a.id == pane.id);
        let has_window = s.scene.windows.contains(&pane.id);
        let paused = s
            .signing_in
            .as_deref()
            .filter(|id| *id != pane.id && !svc.spec.native && svc.enabled && !svc.sleeping)
            .and_then(|id| s.model.index_of(id))
            .map(|r| status::paused_for_sign_in(svc.spec.name, s.model.service(r).spec.name));
        if let Some(st) = paused.or_else(|| pane_status(svc, app, has_window)) {
            content = content.child(status_overlay(p, row, pane, st));
        }
    }
    if s.panes.len() == 2 {
        content = content.child(divider(s, p));
    }
    content
}

fn status_overlay(p: &Palette, row: usize, pane: &crate::comp::Pane, st: status::Status) -> El {
    let mut card = col()
        .key("status-card")
        // Narrower than its pane, so a split pane never cuts the text or covers the divider.
        .max_w((pane.w as f32 - 32.0).clamp(160.0, 440.0))
        .padding(24.0)
        .gap(12.0)
        .center()
        .radius(14.0)
        .fill(p.sidebar);
    card = card.child(
        text(st.text)
            .font(type_::TITLE)
            .color(if st.busy { p.text_dim } else { p.text })
            .wrap(),
    );
    if !st.detail.is_empty() {
        card = card.child(
            text(st.detail)
                .font(type_::BODY)
                .color(p.text_dim)
                .wrap()
                .max_lines(8),
        );
    }
    if let Some((label, act)) = st.button {
        card = card.child(
            el().key("status-button")
                .h(36.0)
                .px(16.0)
                .radius(10.0)
                .center()
                .fill(p.accent)
                .on_press(move |s: &mut Hub| s.pane_action(row, act.clone()))
                .child(text(label).font(type_::LABEL).color(p.on_accent)),
        );
    }
    el().key(format!("status-{}", pane.id))
        .absolute(pane.x as f32, pane.y as f32)
        .w(pane.w as f32)
        .h(pane.h as f32)
        .center()
        .fill(p.surface)
        .child(card)
}

fn divider(s: &Hub, p: &Palette) -> El {
    let left = s.panes[0].w as f32;
    el().key("divider")
        .absolute(left, 0.0)
        .w(DIVIDER as f32)
        .h(s.size.1 as f32)
        .fill(p.border)
        .hover_fill(p.accent.alpha(0.6))
        .cursor(rune::Cursor::ResizeColumn)
        .on_drag(|s: &mut Hub, d: &mut Drag, _| {
            if d.phase == rune::Phase::Down {
                d.data = s.panes.first().map_or(0.0, |p| p.w as f32);
            }
            let ratio = layout::ratio_for(s.size.0, d.data + d.dx);
            s.model.set_split_ratio(ratio, d.phase == rune::Phase::Up);
            s.sync();
        })
}

// ---- menu and overlays ------------------------------------------------------------------------

fn menu(s: &Hub, p: &Palette, m: Menu) -> El {
    let svc = s.model.service(m.row);
    let row = m.row;
    let name = svc.spec.name;
    let mut items = vec![
        menu_item(p, "menu-reload", tr("Reload"), move |s: &mut Hub| {
            s.reload(row)
        }),
        menu_item(
            p,
            "menu-beside",
            tr("Open beside (Ctrl+click)"),
            move |s: &mut Hub| s.open_beside(row),
        ),
    ];
    if s.signing_in.as_deref() == Some(svc.spec.id) {
        items.push(menu_item(
            p,
            "menu-finish-sign-in",
            tr("Finish signing in"),
            |s: &mut Hub| s.finish_sign_in(),
        ));
    } else if !svc.spec.native && svc.enabled && !svc.sleeping && s.signing_in.is_none() {
        items.push(menu_item(
            p,
            "menu-sign-in",
            tr("Sign in without automation"),
            move |s: &mut Hub| s.sign_in(row),
        ));
    }
    if !s.model.is_shown(row) && !svc.sleeping {
        items.push(menu_item(
            p,
            "menu-sleep",
            tr("Sleep now"),
            move |s: &mut Hub| s.sleep_now(row),
        ));
    }
    items.push(menu_item(
        p,
        "menu-off",
        trf("Turn off %1", &[name]),
        move |s: &mut Hub| s.set_enabled(row, false),
    ));
    el().key("menu-layer")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .modal(true, |s: &mut Hub| s.menu = None)
        .child(
            col()
                .key("menu")
                .absolute(m.x.max(4.0), m.y.max(4.0))
                .w(240.0)
                .padding(6.0)
                .gap(2.0)
                .radius(10.0)
                .fill(p.surface)
                .outline(1.0, 0.0, p.border)
                .children(items),
        )
}

fn menu_item(p: &Palette, key: &str, label: String, f: impl Fn(&mut Hub) + 'static) -> El {
    el().key(key.to_string())
        .w_full()
        .h(32.0)
        .px(10.0)
        .radius(6.0)
        .center_y()
        .hover_fill(p.surface_active)
        .on_press(f)
        .child(text(label).font(type_::BODY).color(p.text))
}

const HEADING: rune::TextStyle = rune::TextStyle::new(17.0, 600.0);
const ROW_TITLE: rune::TextStyle = rune::TextStyle::new(13.0, 500.0);
const CAPTION: rune::TextStyle = rune::TextStyle::new(12.0, 400.0);

lucide!(
    CLOSE,
    "chathub-close",
    r#"<path d="M18 6 6 18M6 6l12 12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#
);

fn overlay_frame(p: &Palette, key: &str, title: String, w: f32, body: El) -> El {
    let header = row()
        .w_full()
        .justify_between()
        .center_y()
        .child(text(title).font(HEADING).color(p.text))
        .child(
            el().key(format!("{key}-close"))
                .size(30.0, 30.0)
                .radius(15.0)
                .center()
                .hover_fill(p.surface_active)
                .help(tr("Close"))
                .on_press(|s: &mut Hub| s.overlay = Overlay::None)
                .child(icon(&CLOSE, 18.0).color(p.text_dim)),
        );
    el().key(format!("{key}-layer"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .fill(p.overlay)
        .modal(true, |s: &mut Hub| s.overlay = Overlay::None)
        .child(
            col()
                .key(key.to_string())
                .w(w)
                .padding(24.0)
                .gap(16.0)
                .radius(18.0)
                .fill(p.surface)
                .outline(1.0, 0.0, p.border)
                .shadow(12.0, 40.0, c("#000000").alpha(0.35))
                .child(header)
                .child(body),
        )
}

/// How a switch looks: the track takes the accent colour when on.
fn switch_look(p: &Palette, on: bool) -> El {
    let knob = el()
        .absolute(if on { 20.0 } else { 2.0 }, 2.0)
        .size(18.0, 18.0)
        .radius(9.0)
        .fill(if on { p.on_accent } else { p.knob })
        .shadow(1.0, 3.0, c("#000000").alpha(0.25));
    el().w(40.0)
        .h(22.0)
        .radius(11.0)
        .fill(if on { p.accent } else { p.track })
        .child(knob)
}

/// A switch on its own; `label` is its name for assistive technology.
fn switch(
    p: &Palette,
    key: String,
    label: String,
    on: bool,
    f: impl Fn(&mut Hub, bool) + 'static,
) -> El {
    switch_look(p, on)
        .key(key)
        .role("switch")
        .label(label)
        .checked(on)
        .on_press(move |s: &mut Hub| f(s, !on))
}

fn rule(p: &Palette) -> El {
    el().w_full().h(1.0).fill(p.border)
}

fn section_title(p: &Palette, title: String) -> El {
    el().px(4.0).pt(6.0).child(
        text(title.to_uppercase())
            .font(type_::SECTION)
            .color(p.text_dim),
    )
}

fn card(p: &Palette, key: &str, rows: Vec<El>) -> El {
    let mut children = Vec::new();
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            children.push(rule(p));
        }
        children.push(r);
    }
    col()
        .key(key.to_string())
        .w_full()
        .radius(12.0)
        .fill(p.card)
        .outline(1.0, 0.0, p.border)
        .children(children)
}

/// A line of the general card: what it is and what it does, its switch at the right. The
/// whole line is the switch.
fn setting_row(
    p: &Palette,
    key: &str,
    title: String,
    detail: String,
    on: bool,
    f: impl Fn(&mut Hub, bool) + 'static,
) -> El {
    row()
        .key(key.to_string())
        .role("switch")
        .label(title.clone())
        .checked(on)
        .on_press(move |s: &mut Hub| f(s, !on))
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(text(title).font(ROW_TITLE).color(p.text))
                .child(text(detail).font(CAPTION).color(p.text_dim).wrap()),
        )
        .child(switch_look(p, on))
}

/// Light or dark for Chathub and every chat in it: the desktop's, or one of its own.
fn appearance_row(p: &Palette, chosen: Choice) -> El {
    let option = |c: Choice| {
        let label = match c {
            Choice::System => tr("System"),
            Choice::Light => tr("Light"),
            Choice::Dark => tr("Dark"),
        };
        let on = c == chosen;
        let b = el()
            .key(format!("set-appearance-{}", c.key()))
            .role("radio")
            .label(label.clone())
            .checked(on)
            .h(26.0)
            .px(12.0)
            .radius(7.0)
            .center()
            .on_press(move |s: &mut Hub| s.set_appearance(c))
            .child(
                text(label)
                    .font(type_::LABEL)
                    .color(if on { p.on_accent } else { p.text }),
            );
        if on {
            b.fill(p.accent)
        } else {
            b.hover_fill(p.border)
        }
    };
    row()
        .key("set-appearance")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(text(tr("Appearance")).font(ROW_TITLE).color(p.text))
                .child(
                    text(tr("For Chathub and every chat in it. Telegram, Slack and Zalo follow it when their own theme is set to follow the system."))
                        .font(CAPTION)
                        .color(p.text_dim)
                        .wrap(),
                ),
        )
        .child(
            row()
                .role("radiogroup")
                .label(tr("Appearance"))
                .gap(2.0)
                .px(2.0)
                .py(2.0)
                .radius(9.0)
                .fill(p.surface_active)
                .children(Choice::ALL.map(option)),
        )
}

/// The services table's columns after the name: On, Notifications, Inbox, Sound, Sleep, Zoom.
const COLUMNS: [f32; 6] = [56.0, 92.0, 64.0, 64.0, 64.0, 116.0];

fn cell(w: f32, child: Option<El>) -> El {
    let c = el().w(w).center();
    match child {
        Some(x) => c.child(x),
        None => c,
    }
}

/// The service's icon on a small tile, its letter on its colour until the icon is there.
fn service_tile(s: &Hub, p: &Palette, svc: &crate::model::Service) -> El {
    let tile = el().size(30.0, 30.0).radius(8.0).center();
    match s.icons.get(svc.spec.id).filter(|i| i.size().is_some()) {
        Some(img) => tile.fill(p.surface).outline(1.0, 0.0, p.border).child(
            el().size(20.0, 20.0)
                .pixels_fit(img.pixels(), SurfaceFit::Fit),
        ),
        None => tile
            .fill(c(svc.spec.color))
            .child(text(svc.initial()).font(type_::TITLE).color(Color::WHITE)),
    }
}

fn settings(s: &Hub, p: &Palette) -> El {
    let general = card(
        p,
        "set-general",
        vec![
            setting_row(
                p,
                "set-dnd",
                tr("Do not disturb"),
                tr("No desktop notifications from any service"),
                s.model.do_not_disturb(),
                |s: &mut Hub, _| s.toggle_dnd(),
            ),
            appearance_row(p, s.model.appearance()),
        ],
    );

    let heads = [
        tr("On"),
        tr("Notifications"),
        tr("Inbox"),
        tr("Sound"),
        tr("Sleep"),
        tr("Zoom"),
    ];
    let header = row()
        .w_full()
        .px(16.0)
        .py(8.0)
        .center_y()
        .child(
            el().grow(1.0)
                .child(text(tr("Service")).font(type_::LABEL).color(p.text_dim)),
        )
        .children(
            heads
                .into_iter()
                .zip(COLUMNS)
                .map(|(h, w)| cell(w, Some(text(h).font(type_::LABEL).color(p.text_dim)))),
        );
    let mut rows = vec![header];
    for (r, svc) in s.model.services().iter().enumerate() {
        let id = svc.spec.id;
        let on = svc.enabled;
        let kind = if !on {
            tr("Off")
        } else if svc.spec.native {
            tr("Desktop app")
        } else {
            tr("Web")
        };
        let name = row()
            .grow(1.0)
            .gap(12.0)
            .center_y()
            .child(service_tile(s, p, svc).opacity(if on { 1.0 } else { 0.5 }))
            .child(
                col()
                    .gap(1.0)
                    .child(text(svc.spec.name).font(ROW_TITLE).color(if on {
                        p.text
                    } else {
                        p.text_dim
                    }))
                    .child(text(kind).font(CAPTION).color(p.text_dim)),
            );
        let only_on = |el: El| on.then_some(el);
        let named = |column: &str| format!("{} {}", svc.spec.name, tr(column));
        rows.push(
            row()
                .key(format!("set-{id}"))
                .w_full()
                .px(16.0)
                .py(8.0)
                .center_y()
                .child(name)
                .child(cell(
                    COLUMNS[0],
                    Some(switch(
                        p,
                        format!("set-{id}-on"),
                        named("On"),
                        on,
                        move |s: &mut Hub, v| s.set_enabled(r, v),
                    )),
                ))
                .child(cell(
                    COLUMNS[1],
                    only_on(switch(
                        p,
                        format!("set-{id}-notify"),
                        named("Notifications"),
                        svc.notifications,
                        move |s: &mut Hub, v| s.model.set_notifications(r, v),
                    )),
                ))
                .child(cell(
                    COLUMNS[2],
                    only_on(switch(
                        p,
                        format!("set-{id}-inbox"),
                        named("Inbox"),
                        svc.inbox,
                        move |s: &mut Hub, v| s.set_inbox(r, v),
                    )),
                ))
                .child(cell(
                    COLUMNS[3],
                    only_on(switch(
                        p,
                        format!("set-{id}-sound"),
                        named("Sound"),
                        svc.sound,
                        move |s: &mut Hub, v| s.model.set_sound(r, v),
                    )),
                ))
                .child(cell(
                    COLUMNS[4],
                    only_on(switch(
                        p,
                        format!("set-{id}-sleep"),
                        named("Sleep"),
                        svc.hibernate,
                        move |s: &mut Hub, v| {
                            s.model.set_hibernate(r, v);
                            s.sync();
                        },
                    )),
                ))
                .child(cell(
                    COLUMNS[5],
                    if on && !svc.spec.native {
                        Some(zoom_control(p, r, svc.zoom))
                    } else {
                        None
                    },
                )),
        );
    }
    let services = card(p, "set-services", rows);
    // Straight in the column: text wraps to its parent column's width.
    let note = text(trf(
        "A sleeping service frees its memory after %1 minutes out of sight and gets no messages until you open it again, so leave it off for chats you need notifications from. Turning a service off unloads it entirely; you stay signed in.",
        &[&s.model.hibernate_minutes().to_string()],
    ))
    .font(CAPTION)
    .color(p.text_dim)
    .wrap();
    let (zalo, zalo_error) = cli_card(s, p, Kind::Zalo);
    let (slack, slack_error) = cli_card(s, p, Kind::Slack);
    let body = col()
        .key("settings-body")
        .w_full()
        // As tall as it needs, at most the window less the dialog's frame and a margin.
        .max_h((s.size.1 as f32 - 130.0).max(240.0))
        .scroll(ScrollSpec::default())
        .gap(10.0)
        .child(section_title(p, tr("General")))
        .child(general)
        .child(section_title(p, tr("Services")))
        .child(services)
        .child(note)
        .child(section_title(p, tr("Zalo CLI")))
        .child(zalo)
        .children(zalo_error)
        .child(section_title(p, tr("Slack CLI")))
        .child(slack)
        .children(slack_error)
        .child(section_title(p, tr("AI agents")))
        .child(agents_card(s, p));
    // Narrower than the window, so a half-screen window still shows its sides.
    let w = 760f32.min(s.size.0 as f32 - 32.0);
    overlay_frame(p, "settings", tr("Settings"), w, body)
}

/// The AI agents card: whether agents may use the web chats, where they connect, and example
/// commands for agent-browser.
fn agents_card(s: &Hub, p: &Palette) -> El {
    let on = s.model.agent_access();
    let address = match s.agents.port() {
        Some(port) => text(format!("127.0.0.1:{port}")).color(p.text),
        None if !s.agents_error.is_empty() => text(s.agents_error.clone()).color(p.badge),
        None => text(tr("Off")).color(p.text_dim),
    };
    let copy_label = if s.agents_copied > 0 {
        tr("Copied")
    } else {
        tr("Copy example commands")
    };
    card(
        p,
        "set-agents",
        vec![
            col().w_full().px(16.0).py(12.0).child(
                text(tr("Let AI agents such as Claude Code with agent-browser read and use Messenger, WhatsApp and X here, signed in as you. They connect to a private address that only your own programs get, from chathub --cdp-url. They cannot close or resize a service, open new tabs, sign you out or take a service to another site."))
                    .font(CAPTION)
                    .color(p.text_dim)
                    .wrap(),
            ),
            setting_row(
                p,
                "set-agents-on",
                tr("Allow AI agents"),
                tr("Off: no program can drive the web chats"),
                on,
                |s: &mut Hub, v| s.set_agent_access(v),
            ),
            row()
                .key("agents-address")
                .w_full()
                .px(16.0)
                .py(8.0)
                .gap(16.0)
                .center_y()
                .justify_between()
                .child(text(tr("Address")).font(ROW_TITLE).color(p.text))
                .child(address.font(CAPTION).key("agents-address-value")),
            row().w_full().px(16.0).py(12.0).child(button(
                p,
                "agents-examples",
                copy_label,
                false,
                true,
                |s: &mut Hub| s.copy_agent_examples(),
            )),
        ],
    )
}

lucide!(
    CHECK,
    "chathub-check",
    r#"<path d="M20 6 9 17l-5-5" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"/>"#
);

/// A button in a card; a disabled one is dimmed and takes no clicks.
fn button(
    p: &Palette,
    key: &str,
    label: String,
    primary: bool,
    enabled: bool,
    f: impl Fn(&mut Hub) + 'static,
) -> El {
    let (fill, hover, ink) = if primary {
        (p.accent, p.accent.alpha(0.85), p.on_accent)
    } else {
        (p.surface_active, p.border, p.text)
    };
    let b = el()
        .key(key.to_string())
        .role("button")
        .label(label.clone())
        .h(30.0)
        .px(12.0)
        .radius(8.0)
        .center()
        .fill(fill)
        .child(text(label).font(type_::LABEL).color(ink));
    if enabled {
        b.hover_fill(hover).on_press(f)
    } else {
        b.opacity(0.45)
    }
}

/// A CLI tool's card (Zalo CLI, Slack CLI): what the tool is, whether it, its skills and its
/// MCP server are there (and for slack-cli, who it is signed in as), and the buttons that put
/// them there. Then the last install's problems, if any.
fn cli_card(s: &Hub, p: &Palette, kind: Kind) -> (El, Option<El>) {
    let z = match kind {
        Kind::Zalo => &s.zalo,
        Kind::Slack => &s.slack,
    };
    let id = kind.id();
    let cli = kind.cli();
    let status = |key: &str, what: String, done: Option<String>, missing: String| {
        let value = match done {
            Some(v) => row()
                .gap(6.0)
                .center_y()
                .child(icon(&CHECK, 14.0).color(p.accent))
                .child(text(v).font(CAPTION).color(p.text)),
            None => row().child(text(missing).font(CAPTION).color(p.text_dim)),
        };
        row()
            .key(key.to_string())
            .w_full()
            .px(16.0)
            .py(8.0)
            .gap(16.0)
            .center_y()
            .justify_between()
            .child(text(what).font(ROW_TITLE).color(p.text))
            .child(value.key(format!("{key}-value")))
    };
    let cli_missing = match (kind, &z.source) {
        (Kind::Zalo, None) => tr("Zalo for Linux is not installed"),
        (Kind::Slack, None) => tr("Did not come with this Chathub"),
        _ => tr("Not installed"),
    };
    let mcp_label = if z.busy {
        tr("Adding...")
    } else {
        tr("Add MCP server to Claude Code")
    };
    let copy_label = if z.copied > 0 {
        tr("Copied")
    } else {
        tr("Copy example commands")
    };
    // A button whose work is done goes; one that waits for another step is dimmed.
    let installed = z.cli_path.is_some() && z.skills_installed;
    let buttons = row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .children((!installed).then(|| {
            button(
                p,
                &format!("{id}-install"),
                trf("Install %1 and skills", &[cli]),
                true,
                z.source.is_some() && !z.busy,
                move |s: &mut Hub| s.install_tools(kind),
            )
        }))
        .children((!z.mcp_registered || z.busy).then(|| {
            button(
                p,
                &format!("{id}-mcp"),
                mcp_label,
                installed,
                z.cli_path.is_some() && !z.busy,
                move |s: &mut Hub| s.add_mcp(kind),
            )
        }))
        .child(button(
            p,
            &format!("{id}-examples"),
            copy_label,
            false,
            true,
            move |s: &mut Hub| s.copy_examples(kind),
        ));
    let about = match kind {
        Kind::Zalo => tr(
            "Read and send Zalo messages from the terminal or from Claude Code, through the Zalo in Chathub. zalo-cli opens Zalo here when it is not running.",
        ),
        Kind::Slack => tr(
            "Read, search and send Slack messages from the terminal or from Claude Code, as you, in every workspace the Slack in Chathub is signed in to. slack-cli uses the Slack app's session: no Slack app to install, no tokens to make.",
        ),
    };
    let mut rows = vec![
        col()
            .w_full()
            .px(16.0)
            .py(12.0)
            .child(text(about).font(CAPTION).color(p.text_dim).wrap()),
        status(
            &format!("{id}-cli"),
            cli.to_string(),
            z.cli_path.as_ref().map(|c| c.display().to_string()),
            cli_missing,
        ),
        status(
            &format!("{id}-skills"),
            tr("Claude Code skills"),
            z.skills_installed.then(|| z.skills.join(", ")),
            tr("Not installed"),
        ),
        status(
            &format!("{id}-mcp-server"),
            tr("Claude Code MCP server"),
            z.mcp_registered.then(|| id.to_string()),
            tr("Not added"),
        ),
    ];
    // Who slack-cli works as: the Slack app's session, read again on each command.
    if kind == Kind::Slack && z.cli_path.is_some() {
        let (done, missing) = match &z.account {
            Some((true, who)) => (Some(who.clone()), String::new()),
            Some((false, why)) => (None, why.clone()),
            None => (None, tr("Checking...")),
        };
        rows.push(status(
            &format!("{id}-account"),
            tr("Signed in"),
            done,
            missing,
        ));
    }
    rows.push(buttons);
    let card = card(p, &format!("set-{id}"), rows);
    let error = (!z.error.is_empty()).then(|| {
        text(z.error.clone())
            .key(format!("{id}-error"))
            .font(CAPTION)
            .color(p.badge)
            .wrap()
    });
    (card, error)
}

fn zoom_control(p: &Palette, r: usize, zoom: f64) -> El {
    let step = |key: String, label: &'static str, f: fn(f64) -> f64| {
        el().key(key)
            .size(24.0, 24.0)
            .radius(6.0)
            .center()
            .fill(p.surface_active)
            .hover_fill(p.border)
            .on_press(move |s: &mut Hub| {
                let z = f(s.model.service(r).zoom);
                s.set_zoom(r, z);
            })
            .child(text(label).font(type_::LABEL).color(p.text))
    };
    let id = format!("zoom-{r}");
    row()
        .gap(4.0)
        .center_y()
        .help(tr("Zoom"))
        .child(step(format!("{id}-out"), "−", |z| {
            crate::shortcuts::zoom_step(z, crate::shortcuts::Action::ZoomOut)
        }))
        .child(
            el().w(44.0).center().child(
                text(format!("{}%", (zoom * 100.0).round()))
                    .key(format!("{id}-value"))
                    .font(type_::LABEL)
                    .color(p.text),
            ),
        )
        .child(step(format!("{id}-in"), "+", |z| {
            crate::shortcuts::zoom_step(z, crate::shortcuts::Action::ZoomIn)
        }))
}

/// The messages the inbox shows at most; `chathub --inbox` reads them all.
const INBOX_ROWS: usize = 60;

/// How each adapter is named in the inbox.
fn adapter_label(name: &str) -> String {
    match name {
        "web-notify" => tr("page notifications"),
        "desktop-notify" => tr("desktop notifications"),
        other => other.to_string(),
    }
}

fn clip(s: &str, max: usize) -> String {
    let one_line = s.replace('\n', " ");
    if one_line.chars().count() <= max {
        one_line
    } else {
        one_line.chars().take(max).collect::<String>() + "…"
    }
}

fn inbox(s: &Hub, p: &Palette) -> El {
    let Some(ib) = &s.inbox else {
        return overlay_frame(p, "inbox", tr("Inbox"), 520.0, el());
    };
    let name_of = |id: &str| {
        s.model
            .services()
            .iter()
            .find(|x| x.spec.id == id)
            .map_or(id.to_string(), |x| x.spec.name.to_string())
    };
    // Which way each service is watched now: "Zalo: zalo-cli · Telegram, Slack: desktop
    // notifications"; an adapter that is down says why.
    let watched: Vec<String> = ib
        .adapters()
        .into_iter()
        .filter_map(|(name, up, detail, owned)| {
            if !owned.is_empty() {
                let names: Vec<String> = owned.iter().map(|id| name_of(id)).collect();
                Some(format!("{}: {}", names.join(", "), adapter_label(name)))
            } else if !up && !detail.is_empty() {
                Some(format!("{} ({})", adapter_label(name), clip(&detail, 60)))
            } else {
                None
            }
        })
        .collect();
    let summary = text(watched.join(" · "))
        .font(CAPTION)
        .color(p.text_dim)
        .wrap();
    let convos = ib.conversations();
    let w = 1000f32.min(s.size.0 as f32 - 32.0);
    let h = (s.size.1 as f32 - 170.0).max(280.0);
    if convos.is_empty() {
        let empty = col().w_full().py(24.0).center().child(
            text(tr(
                "No messages yet. New messages from every service show up here.",
            ))
            .font(type_::BODY)
            .color(p.text_dim),
        );
        let body = col().w_full().gap(12.0).child(summary).child(empty);
        return overlay_frame(p, "inbox", tr("Inbox"), w.min(640.0), body);
    }
    let open = s
        .convo
        .key
        .as_deref()
        .and_then(|k| convos.iter().find(|c| c.key == k));
    // A narrow window shows the list or the open conversation, not both.
    let narrow = w < 760.0;
    let panes = match (open, narrow) {
        (Some(c), true) => row().w_full().h(h).child(conversation(s, p, c, true)),
        (None, true) => row().w_full().h(h).child(convo_list(s, p, &convos, w)),
        (open, false) => {
            let right = match open {
                Some(c) => conversation(s, p, c, false),
                None => col().grow(1.0).h_full().center().child(
                    text(tr("Pick a conversation to read it and reply."))
                        .font(type_::BODY)
                        .color(p.text_dim),
                ),
            };
            row()
                .w_full()
                .h(h)
                .gap(12.0)
                .child(convo_list(s, p, &convos, 300.0))
                .child(el().w(1.0).h_full().fill(p.border))
                .child(right)
        }
    };
    let body = col().w_full().gap(12.0).child(summary).child(panes);
    overlay_frame(p, "inbox", tr("Inbox"), w, body)
}

/// A message's time: the hour today, the day before that.
fn when(ms: i64) -> String {
    let (y, mo, d, h, mi) = crate::inbox::local(ms);
    let (ty, tmo, td, _, _) = crate::inbox::local(crate::model::now_ms());
    if (y, mo, d) == (ty, tmo, td) {
        format!("{h:02}:{mi:02}")
    } else {
        format!("{d:02}/{mo:02} {h:02}:{mi:02}")
    }
}

fn tile_of(s: &Hub, p: &Palette, service: &str) -> El {
    match s.model.services().iter().find(|x| x.spec.id == service) {
        Some(svc) => service_tile(s, p, svc),
        None => el().size(30.0, 30.0),
    }
}

fn service_name(s: &Hub, id: &str) -> String {
    s.model
        .services()
        .iter()
        .find(|x| x.spec.id == id)
        .map_or(id.to_string(), |x| x.spec.name.to_string())
}

/// The conversations, the newest first: the chat, its last message, the messages not read yet.
fn convo_list(s: &Hub, p: &Palette, convos: &[crate::inbox::Conversation], w: f32) -> El {
    let rows: Vec<El> = convos
        .iter()
        .take(INBOX_ROWS)
        .enumerate()
        .map(|(i, c)| {
            let m = &c.last;
            let who = if m.outgoing {
                Some(tr("You"))
            } else {
                m.sender.clone().filter(|w| *w != m.chat.name)
            };
            let preview = match who {
                Some(w) => format!("{w}: {}", m.text),
                None => m.text.clone(),
            };
            let selected = s.convo.key.as_deref() == Some(c.key.as_str());
            let key = c.key.clone();
            let mut side = col()
                .gap(4.0)
                .items_end()
                .child(text(when(m.at_ms)).font(CAPTION).color(p.text_dim));
            if c.unseen > 0 {
                side = side.child(
                    el().key(format!("convo-{i}-unread"))
                        .h(18.0)
                        .min_w(18.0)
                        .px(5.0)
                        .radius(9.0)
                        .center()
                        .fill(p.accent)
                        .child(
                            text(c.unseen.min(99).to_string())
                                .font(type_::LABEL)
                                .color(p.on_accent),
                        ),
                );
            }
            let mut r = row()
                .key(format!("convo-{i}"))
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(10.0)
                .radius(10.0)
                .center_y()
                .hover_fill(p.surface_active)
                .role("button")
                .label(format!("{}: {}", service_name(s, &c.service), c.chat.name))
                .on_press(move |s: &mut Hub| s.select_convo(key.clone()))
                .child(tile_of(s, p, &c.service))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(2.0)
                        .child(
                            text(c.chat.name.clone())
                                .font(ROW_TITLE)
                                .color(p.text)
                                .truncate(),
                        )
                        .child(
                            text(clip(&preview, 120))
                                .font(CAPTION)
                                .color(if c.unseen > 0 { p.text } else { p.text_dim })
                                .truncate(),
                        ),
                )
                .child(side);
            if selected {
                r = r.fill(p.surface_active);
            }
            r
        })
        .collect();
    col()
        .key("inbox-list")
        .w(w)
        .h_full()
        .scroll(ScrollSpec::default())
        .gap(2.0)
        .children(rows)
}

/// One conversation: its messages (what the adapter read back, and what came in since), a way
/// to the chat in its app, and a reply field where the adapter can send.
fn conversation(s: &Hub, p: &Palette, c: &crate::inbox::Conversation, back: bool) -> El {
    let Some(ib) = &s.inbox else { return el() };
    // Replies and history need the adapter's actions; the hint about opening the chat does not.
    let caps = ib.caps(c.adapter);
    let works = ib.actions(c.adapter).map(|(k, _)| k);
    let can_reply = works.is_some_and(|k| k.reply) && c.chat.id.is_some();
    let service = service_name(s, &c.service);
    let last = c.last.clone();
    let mut header = row().w_full().gap(10.0).center_y();
    if back {
        header = header.child(button(p, "inbox-back", tr("Back"), false, true, |s| {
            s.close_convo()
        }));
    }
    header = header
        .child(tile_of(s, p, &c.service))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(2.0)
                .child(
                    text(c.chat.name.clone())
                        .font(ROW_TITLE)
                        .color(p.text)
                        .truncate(),
                )
                .child(
                    text(format!("{service} · {}", adapter_label(c.adapter)))
                        .font(CAPTION)
                        .color(p.text_dim),
                ),
        )
        .child(button(
            p,
            "inbox-open",
            trf("Open in %1", &[&service]),
            false,
            true,
            move |s| s.open_message(&last),
        ));

    // Only this conversation's history (its messages are checked when it comes, in main.rs).
    let loaded: &[crate::inbox::Message] = match &s.convo.history {
        crate::History::Loaded(k, v) if *k == c.key => v,
        _ => &[],
    };
    let messages = crate::inbox::merge(loaded, ib.thread(&c.key));
    let status = match &s.convo.history {
        crate::History::Loading(k) if *k == c.key => Some(tr("Reading the history…")),
        crate::History::Failed(k, e) if *k == c.key => {
            Some(trf("Could not read the history: %1", &[&clip(e, 120)]))
        }
        _ if !works.is_some_and(|k| k.history) => Some(tr(
            "Only what the notifications showed. Open the chat in its app for the rest.",
        )),
        _ => None,
    };
    let mut list = col()
        .key("inbox-messages")
        .w_full()
        .grow(1.0)
        .shrink()
        .gap(6.0)
        .scroll(ScrollSpec { stick_bottom: true });
    if let Some(st) = status {
        list = list.child(
            el().w_full()
                .py(4.0)
                .center()
                .child(text(st).font(CAPTION).color(p.text_dim).wrap()),
        );
    }
    let shown = messages.len().saturating_sub(200);
    for (i, m) in messages.iter().enumerate().skip(shown) {
        let (fill, ink, dim) = if m.outgoing {
            (p.accent, p.on_accent, p.on_accent.alpha(0.75))
        } else {
            (p.card, p.text, p.text_dim)
        };
        let mut bubble = col()
            .max_w(520.0)
            .shrink()
            .px(12.0)
            .py(8.0)
            .gap(2.0)
            .radius(12.0)
            .fill(fill);
        if !m.outgoing
            && let Some(who) = m.sender.as_ref().filter(|w| **w != m.chat.name)
        {
            bubble = bubble.child(text(who.clone()).font(CAPTION).color(dim));
        }
        bubble = bubble
            .child(text(m.text.clone()).font(type_::BODY).color(ink).wrap())
            .child(text(when(m.at_ms)).font(CAPTION).color(dim));
        let line = row().key(format!("msg-{i}")).w_full();
        list = list.child(if m.outgoing {
            line.justify_end().child(bubble)
        } else {
            line.child(bubble)
        });
    }

    let foot = if can_reply {
        let draft = s.convo.drafts.get(&c.key).cloned().unwrap_or_default();
        let key = c.key.clone();
        let field = rune::text_input(&draft, type_::BODY)
            .key("inbox-draft")
            .color(p.text)
            .placeholder(
                tr("Write a reply (Enter sends, Shift+Enter starts a new line)"),
                p.text_dim,
            )
            .on_edit(rune::edit_access(move |s: &mut Hub| {
                s.convo.drafts.entry(key.clone()).or_default()
            }))
            .on_submit(|s: &mut Hub, _| s.send_reply());
        let sending = s.convo.sending.contains(&c.key);
        let empty = draft.text.trim().is_empty();
        let mut foot = col().w_full().gap(6.0).child(
            row()
                .w_full()
                .gap(8.0)
                .items_end()
                .child(
                    el().grow(1.0)
                        .shrink()
                        .px(12.0)
                        .py(8.0)
                        .radius(10.0)
                        .fill(p.card)
                        .outline(1.0, 0.0, p.border)
                        .child(rune::auto_grow(field, 1, 6)),
                )
                .child(button(
                    p,
                    "inbox-send",
                    if sending {
                        tr("Sending…")
                    } else {
                        tr("Send")
                    },
                    true,
                    !sending && !empty,
                    |s| s.send_reply(),
                )),
        );
        if let Some(e) = s.convo.errors.get(&c.key) {
            foot = foot.child(
                text(trf("Not sent: %1", &[&clip(e, 160)]))
                    .font(CAPTION)
                    .color(p.badge)
                    .wrap(),
            );
        }
        foot
    } else {
        // A page's chat opens on its own; a desktop notification only knows the app.
        let why = if caps.is_some_and(|k| k.open_chat) {
            trf(
                "Reply in %1: Open in %1 takes you to this chat.",
                &[&service],
            )
        } else {
            trf(
                "Reply in %1: the way it is watched now cannot send from here.",
                &[&service],
            )
        };
        col()
            .w_full()
            .child(text(why).font(CAPTION).color(p.text_dim).wrap())
    };
    col()
        .key("inbox-convo")
        .grow(1.0)
        .shrink()
        .h_full()
        .gap(10.0)
        .child(header)
        .child(list)
        .child(foot)
}

fn help(p: &Palette) -> El {
    let lines = [
        (tr("Open a service"), "Ctrl+1 … 9"),
        (tr("Next / previous service"), "Ctrl+Tab / Ctrl+Shift+Tab"),
        (tr("Split view"), "Ctrl+\\"),
        (tr("Reload the service"), "Ctrl+R"),
        (tr("Zoom in / out / reset"), "Ctrl+= / Ctrl+- / Ctrl+0"),
        (tr("Do not disturb"), "Ctrl+Shift+D"),
        (tr("Light or dark"), "Ctrl+Shift+L"),
        (tr("Settings"), "Ctrl+,"),
        (tr("Hide the window (chats keep running)"), "Ctrl+W"),
        (tr("Quit"), "Ctrl+Q"),
        (tr("Show this list"), "F1"),
    ];
    let rows = lines.into_iter().enumerate().map(|(i, (what, keys))| {
        row()
            .key(format!("help-{i}"))
            .w_full()
            .justify_between()
            .center_y()
            .py(4.0)
            .child(text(what).font(type_::BODY).color(p.text))
            .child(
                el().px(8.0)
                    .py(3.0)
                    .radius(6.0)
                    .fill(p.surface_active)
                    .child(text(keys).font(type_::LABEL).color(p.text)),
            )
    });
    let body = col().w_full().gap(2.0).children(rows).child(
        text(tr(
            "Only Ctrl+1 … 9, Ctrl+Tab, Ctrl+W, Ctrl+Q and F1: other keys go to the app",
        ))
        .font(type_::BODY)
        .color(p.text_dim)
        .wrap(),
    );
    overlay_frame(p, "help", tr("Keyboard shortcuts"), 520.0, body)
}
