//! Chathub's Wayland compositor: a Smithay server on its own thread. The native apps and the
//! shared Chromium are its clients. Each window belongs to one service; the windows of the
//! services on screen (one, or two in a split) sit in their pane, the others are kept off screen
//! without frame callbacks. Client buffers go to Rune `NativeSurface`s (one per `wl_surface`):
//! a linear ARGB8888 dmabuf (Telegram, Slack, Zalo, Chromium) as it is, which Rune copies on its
//! GPU, anything else copied here on the CPU. The visible surfaces go to the UI thread as a
//! `Scene`. Input comes back from
//! the UI over a calloop channel, in points from the content area's top-left.
//!
//! This thread also owns the processes: the native apps (`Supervisor`) and the browser
//! (`web::Browser`), since both need the compositor's socket and tell which client is whose.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::native_surface::linux as rune_dmabuf;
use rune::native_surface::{ByteFrame, ColorInfo, Format};
use rune::{Cursor, NativeSurface, Waker};
use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufMappingMode, DmabufSyncFlags};
use smithay::backend::allocator::{Buffer, Fourcc, Modifier};
use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState};
use smithay::backend::renderer::utils::{RendererSurfaceStateUserData, on_commit_buffer_handler, with_renderer_surface_state};
use smithay::desktop::utils::send_frames_surface_tree;
use smithay::desktop::{
    PopupKeyboardGrab, PopupKind, PopupManager, PopupPointerGrab, PopupUngrabStrategy, Space, Window, WindowSurfaceType,
    find_popup_root_surface, get_popup_toplevel_coords,
};
use smithay::input::keyboard::{FilterResult, XkbConfig};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, Focus, GrabStartData, MotionEvent,
};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::channel::{Channel, Event as ChannelEvent};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode as CMode, PostAction};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecoMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::protocol::{
    wl_buffer, wl_data_device_manager::DndAction, wl_seat, wl_surface::WlSurface,
};
use smithay::reexports::wayland_server::{Client, Display, DisplayHandle, Resource};
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    BufferAssignment, CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes, TraversalAction,
    add_blocker, add_destruction_hook, add_pre_commit_hook, get_parent, is_sync_subsurface, with_states,
    with_surface_tree_upward,
};
use smithay::wayland::dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier, get_dmabuf};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler, SourceMetadata,
    clear_data_device_selection, current_data_device_selection_userdata, request_data_device_client_selection,
    set_data_device_focus, set_data_device_selection, start_dnd,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData};
use smithay::wayland::shm::{ShmHandler, ShmState, with_buffer_contents};
use smithay::wayland::socket::ListeningSocketSource;
use smithay::{
    delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_output, delegate_seat, delegate_shm,
    delegate_xdg_decoration, delegate_xdg_shell,
};

use crate::filedrag;
use crate::supervisor::{State, Supervisor};
use crate::web::{self, Browser, WebService};

/// A pane of the content area showing one service, in points from the content's top-left.
#[derive(Clone, Debug, PartialEq)]
pub struct Pane {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// What the UI sends.
#[derive(Debug)]
pub enum Input {
    /// The content area's size and scale, the panes in it, and the current service (it gets
    /// the keyboard).
    Layout {
        w: i32,
        h: i32,
        scale: f64,
        panes: Vec<Pane>,
        current: String,
    },
    Motion {
        x: f64,
        y: f64,
    },
    Leave,
    Button {
        code: u32,
        pressed: bool,
    },
    Axis {
        dx: f64,
        dy: f64,
        v120: Option<(i32, i32)>,
        finger: bool,
        stop: bool,
    },
    Key {
        code: u32,
        pressed: bool,
    },
    /// Files dragged from the desktop over the content area.
    Files(filedrag::Event),
    /// Chathub's window gained or lost the keyboard.
    Focus(bool),
    /// The services that should run now (enabled and awake).
    Want {
        native: Vec<String>,
        web: Vec<WebService>,
    },
    Start(String),
    /// `chathub --start|--stop|--state <app>` (the UI already checked the app is on).
    Command {
        verb: String,
        id: String,
        reply: std::sync::mpsc::Sender<String>,
    },
    TakeOver(String),
    Restart(String),
    Web(web::Request),
    Zoom(String, f64),
    /// Chathub is dark (or light): the web pages follow.
    Dark(bool),
    Ime(ImeText),
    Quit,
}

#[derive(Clone)]
pub struct Layer {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub surface: NativeSurface,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppState {
    pub id: String,
    pub state: State,
    pub message: String,
}

#[derive(Clone, Default)]
pub struct Scene {
    /// The surfaces of the services on screen, in painter's order.
    pub layers: Vec<Layer>,
    pub cursor: Cursor,
    /// The title of each service's main window.
    pub titles: Vec<(String, String)>,
    /// Services with at least one window.
    pub windows: Vec<String>,
    pub apps: Vec<AppState>,
    pub socket: String,
    /// The caret of the app's text field that takes the input method, when one is on.
    pub ime: Option<(f32, f32, f32, f32)>,
}

impl Scene {
    fn key(&self) -> String {
        let layers: Vec<_> = self
            .layers
            .iter()
            .map(|l| (l.id, l.x as i32, l.y as i32, l.w as i32, l.h as i32))
            .collect();
        format!(
            "{layers:?}{:?}{:?}{:?}{:?}{}{:?}",
            self.cursor, self.titles, self.windows, self.apps, self.socket, self.ime
        )
    }
}

/// What the desktop's input method composed, for the app's text field.
#[derive(Debug)]
pub enum ImeText {
    Preedit(String, Option<(usize, usize)>),
    Commit(String),
}

/// How the compositor reaches the rest of the app.
pub struct Wiring {
    pub input: Channel<Input>,
    pub waker: Waker,
    pub publish: Box<dyn Fn(Scene) + Send>,
    pub web_event: web::Emit,
    pub quit_done: Box<dyn FnOnce() + Send>,
    pub apps: Vec<crate::apps::App>,
    pub socket: String,
    pub web: web::Config,
}

struct Surf {
    id: u64,
    wl: WlSurface,
    native: NativeSurface,
    commit: Option<smithay::backend::renderer::utils::CommitCounter>,
    frames: u64,
    /// How its last frame went to Rune, for CHATHUB_DEBUG's log of changes.
    via: String,
}

/// Whether Rune reads the apps' dmabufs itself (on its GPU), shared with Rune's thread, which
/// says when it could not.
struct GpuReads {
    on: AtomicBool,
    /// Rune failed to read a frame, or frames went to Rune before the fallback: copy every
    /// surface again on the CPU (next tick).
    failed: AtomicBool,
}

impl GpuReads {
    /// From now on every buffer is copied on the CPU, the surfaces' current ones too.
    fn fall_back(&self) {
        self.on.store(false, Ordering::Release);
        self.failed.store(true, Ordering::Release);
    }
}

struct Win {
    window: Window,
    service: Option<String>,
    mapped_at: Option<Point<i32, Logical>>,
}

pub struct Hub {
    start: Instant,
    dh: DisplayHandle,
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    shm_state: ShmState,
    _output_manager_state: OutputManagerState,
    seat_state: SeatState<Hub>,
    data_device_state: DataDeviceState,
    _decoration_state: XdgDecorationState,
    dmabuf_state: DmabufState,
    _dmabuf_global: Option<DmabufGlobal>,
    popups: PopupManager,
    seat: Seat<Hub>,
    space: Space<Window>,
    output: Output,
    size: (i32, i32),
    /// The scale the apps draw for: the largest the window has had. Telegram does not follow
    /// a smaller scale (it draws for 1x but keeps buffer scale 2, at half size), so it never
    /// goes down; on a monitor with a smaller scale the scene draws the apps scaled down.
    app_scale: f64,
    panes: Vec<Pane>,
    current: String,
    active: bool,
    wins: Vec<Win>,
    surfaces: HashMap<ObjectId, Surf>,
    /// Each wl_buffer's dmabuf as Rune takes it, made once: Rune knows an import again by this
    /// `Arc` (it keeps the last 16 imports, up to 512 MiB, and imports an older one again).
    rune_buffers: HashMap<ObjectId, Arc<rune_dmabuf::DmabufBuffer>>,
    gpu: Arc<GpuReads>,
    /// The render node the apps allocate their dmabufs on (the dmabuf feedback's): its path
    /// and device number.
    render_node: Option<(String, u64)>,
    /// The render node Rune last said it draws on, and whether it is the apps' one.
    rune_node: Option<(String, bool)>,
    /// To wait for a dmabuf's fence before its commit applies.
    lh: LoopHandle<'static, Hub>,
    next_id: u64,
    waker: Waker,
    publish: Box<dyn Fn(Scene) + Send>,
    last_key: String,
    cursor: Cursor,
    dirty: bool,
    socket: String,
    sup: Supervisor,
    browser: Browser,
    /// AI agents: a service one drives keeps drawing while out of sight.
    agents: crate::agents::Bridge,
    /// The service of the browser's last popup, for a window whose app_id names none.
    last_popup: Arc<Mutex<Option<String>>>,
    want_native: Vec<String>,
    want_web: Vec<WebService>,
    sized: bool,
    last_slow_tick: Instant,
    recopy: Vec<(WlSurface, Instant)>,
    recopying: bool,
    signal: LoopSignal,
    quit_done: Option<Box<dyn FnOnce() + Send>>,
    quitting: Option<Instant>,
    clipboard: Option<crate::clipboard::Bridge>,
    /// The type an app's new copy goes to the desktop as, read on the next tick.
    app_copy: Option<String>,
    /// The client that had the keyboard when it copied: while it is connected, it serves its
    /// copy itself (a closed menu or dialog of a running app changes nothing).
    copied_in: Option<ClientId>,
    /// The desktop's types for that copy, once it came back from the desktop.
    copy_on_desktop: Vec<String>,
    /// The desktop's drag of files, carried on to the app under it.
    file_drag: Option<filedrag::Drag>,
    /// The last such drag's files: an app may read them after the drop.
    dragged: Vec<u8>,
    text_inputs: crate::textinput::TextInputs,
}

#[derive(Default)]
struct ClientState {
    compositor_state: CompositorClientState,
}
impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

pub fn run(w: Wiring) {
    let mut event_loop: EventLoop<Hub> = EventLoop::try_new().expect("calloop");
    let display: Display<Hub> = Display::new().expect("display");
    let dh = display.handle();

    let compositor_state = CompositorState::new::<Hub>(&dh);
    let xdg_shell_state = XdgShellState::new::<Hub>(&dh);
    let shm_state = ShmState::new::<Hub>(&dh, vec![]);
    let output_manager_state = OutputManagerState::new_with_xdg_output::<Hub>(&dh);
    let mut seat_state = SeatState::new();
    let data_device_state = DataDeviceState::new::<Hub>(&dh);
    let decoration_state = XdgDecorationState::new::<Hub>(&dh);
    crate::textinput::TextInputs::globals(&dh);
    let mut dmabuf_state = DmabufState::new();
    let (dmabuf_global, render_node) = dmabuf_global(&mut dmabuf_state, &dh);
    let mut seat: Seat<Hub> = seat_state.new_wl_seat(&dh, "chathub");
    // Rune repeats held keys itself (each repeat arrives as another press), so clients must not.
    seat.add_keyboard(XkbConfig::default(), 600, 0)
        .expect("keyboard");
    seat.add_pointer();

    let output = Output::new(
        "chathub".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Chathub".into(),
            model: "Rune".into(),
        },
    );
    let _global = output.create_global::<Hub>(&dh);

    // The name the apps' copies are recognised by (a copy on Chathub's display is Chathub's).
    let socket = match ListeningSocketSource::with_name(&w.socket) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[comp] socket {}: {e}; using a free name", w.socket);
            ListeningSocketSource::new_auto().expect("socket")
        }
    };
    let socket_name = socket.socket_name().to_string_lossy().into_owned();
    let lh = event_loop.handle();
    let accept = |stream, _: &mut (), hub: &mut Hub| {
        if let Err(e) = hub
            .dh
            .insert_client(stream, Arc::new(ClientState::default()))
        {
            eprintln!("[comp] insert_client: {e}");
        }
    };
    lh.insert_source(socket, accept).expect("socket source");
    // A snap (Ubuntu's Chromium, the Telegram and Slack snaps) may connect only to
    // `$XDG_RUNTIME_DIR/wayland-<digit>…`, so snaps get a second name of the same display.
    // Chromium gets it as a full path (the snap has an XDG_RUNTIME_DIR of its own); the apps'
    // launchers want the name.
    let web_snap = web::snap_name(&w.web.program).is_some();
    let mut snap_socket = String::new();
    let mut web_socket = socket_name.clone();
    if web_snap || w.apps.iter().any(|a| a.snap) {
        let name = format!("wayland-0-{socket_name}");
        match ListeningSocketSource::with_name(&name) {
            Ok(s) => {
                lh.insert_source(s, accept).expect("socket source");
                eprintln!("[comp] snaps connect to {name}");
                if web_snap {
                    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
                    web_socket = format!("{dir}/{name}");
                }
                snap_socket = name;
            }
            Err(e) => eprintln!("[comp] socket {name}: {e}"),
        }
    }
    lh.insert_source(
        Generic::new(display, Interest::READ, CMode::Level),
        |_, display, hub: &mut Hub| {
            // SAFETY: the display is never dropped while the loop runs.
            unsafe { display.get_mut().dispatch_clients(hub).ok() };
            Ok(PostAction::Continue)
        },
    )
    .expect("display source");
    lh.insert_source(w.input, |ev, _, hub: &mut Hub| {
        if let ChannelEvent::Msg(ev) = ev {
            hub.input(ev);
        }
    })
    .expect("input source");
    // One "vsync" for every client: frame callbacks, popup cleanup, scene publishing.
    lh.insert_source(
        Timer::from_duration(Duration::from_millis(16)),
        |_, _, hub: &mut Hub| {
            hub.tick();
            TimeoutAction::ToDuration(Duration::from_millis(16))
        },
    )
    .expect("timer");
    let (clip_tx, clip_rx) = smithay::reexports::calloop::channel::channel();
    lh.insert_source(clip_rx, |ev, _, hub: &mut Hub| {
        if let ChannelEvent::Msg(ev) = ev {
            hub.clipboard_event(ev);
        }
    })
    .expect("clipboard source");

    eprintln!("[comp] listening on {socket_name}");
    let last_popup: Arc<Mutex<Option<String>>> = Arc::default();
    let web_event = {
        let (forward, last) = (w.web_event.clone(), last_popup.clone());
        Arc::new(move |ev: web::Event| {
            if let web::Event::Popup {
                service,
                external: false,
                ..
            } = &ev
            {
                *last.lock().unwrap() = Some(service.clone());
            }
            forward(ev);
        })
    };
    let mut web_cfg = w.web;
    web_cfg.socket = web_socket;
    let mut hub = Hub {
        sup: {
            let mut sup = Supervisor::new(w.apps, socket_name.clone());
            sup.set_snap_socket(snap_socket);
            sup
        },
        agents: web_cfg.agents.clone(),
        browser: Browser::new(web_cfg, web_event),
        last_popup,
        socket: socket_name,
        start: Instant::now(),
        dh,
        compositor_state,
        xdg_shell_state,
        shm_state,
        _output_manager_state: output_manager_state,
        seat_state,
        data_device_state,
        _decoration_state: decoration_state,
        dmabuf_state,
        _dmabuf_global: dmabuf_global,
        popups: PopupManager::default(),
        seat,
        space: Space::default(),
        output,
        size: (0, 0),
        app_scale: 0.0,
        panes: Vec::new(),
        current: String::new(),
        active: false,
        wins: Vec::new(),
        surfaces: HashMap::new(),
        rune_buffers: HashMap::new(),
        gpu: Arc::new(GpuReads {
            // CHATHUB_DMABUF_COPY=1: copy every buffer on the CPU, as before Rune read them.
            on: AtomicBool::new(std::env::var_os("CHATHUB_DMABUF_COPY").is_none_or(|v| v != "1")),
            failed: AtomicBool::new(false),
        }),
        render_node,
        rune_node: None,
        lh: lh.clone(),
        next_id: 1,
        waker: w.waker,
        publish: w.publish,
        last_key: String::new(),
        cursor: Cursor::Default,
        dirty: true,
        want_native: Vec::new(),
        want_web: Vec::new(),
        sized: false,
        last_slow_tick: Instant::now(),
        recopy: Vec::new(),
        recopying: false,
        signal: event_loop.get_signal(),
        quit_done: Some(w.quit_done),
        quitting: None,
        clipboard: crate::clipboard::Bridge::new(clip_tx),
        app_copy: None,
        copied_in: None,
        copy_on_desktop: Vec::new(),
        file_drag: None,
        dragged: Vec::new(),
        text_inputs: Default::default(),
    };
    event_loop
        .run(None, &mut hub, |hub| {
            let _ = hub.dh.flush_clients();
        })
        .expect("event loop");
    if let Some(done) = hub.quit_done.take() {
        done();
    }
}

impl Hub {
    fn now_ms(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn surface_under(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.space
            .element_under(pos)
            .and_then(|(window, location)| {
                window
                    .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                    .map(|(s, p)| (s, (p + location).to_f64()))
            })
    }

    fn pane_of(&self, service: &Option<String>) -> Option<&Pane> {
        service
            .as_ref()
            .and_then(|s| self.panes.iter().find(|p| &p.id == s))
    }

    /// Puts each window in its service's pane, or off screen; sizes the main windows to the
    /// pane (maximized and tiled, so clients drop their shadows and resize handles) and centres
    /// dialogs in it.
    fn arrange(&mut self) {
        for i in 0..self.wins.len() {
            let Some(toplevel) = self.wins[i].window.toplevel().cloned() else {
                continue;
            };
            let pane = self.pane_of(&self.wins[i].service).cloned();
            let is_dialog = toplevel.parent().is_some();
            let current = self.wins[i].service.as_deref() == Some(self.current.as_str());
            // A service off screen keeps the size it had, or gets the whole content area: Qt
            // rejects a maximized configure without a size, and then never draws.
            let size = pane.as_ref().map(|p| (p.w, p.h)).unwrap_or(self.size);
            let keep = pane.is_none() && toplevel.current_state().size.is_some();
            toplevel.with_pending_state(|s| {
                if !is_dialog && !keep && size.0 > 0 && size.1 > 0 {
                    s.size = Some(size.into());
                }
                for st in [
                    xdg_toplevel::State::Maximized,
                    xdg_toplevel::State::TiledLeft,
                    xdg_toplevel::State::TiledRight,
                    xdg_toplevel::State::TiledTop,
                    xdg_toplevel::State::TiledBottom,
                ] {
                    if !is_dialog {
                        s.states.set(st);
                    }
                }
                if current && self.active {
                    s.states.set(xdg_toplevel::State::Activated);
                } else {
                    s.states.unset(xdg_toplevel::State::Activated);
                }
            });
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
            let window = self.wins[i].window.clone();
            match pane {
                Some(p) => {
                    let loc: Point<i32, Logical> = if is_dialog {
                        let g = window.geometry();
                        (
                            p.x + ((p.w - g.size.w) / 2).max(0),
                            p.y + ((p.h - g.size.h) / 2).max(0),
                        )
                            .into()
                    } else {
                        (p.x, p.y).into()
                    };
                    if self.wins[i].mapped_at != Some(loc) {
                        self.space.map_element(window, loc, false);
                        self.wins[i].mapped_at = Some(loc);
                    }
                }
                None => {
                    if self.wins[i].mapped_at.take().is_some() {
                        self.space.unmap_elem(&window);
                    }
                }
            }
        }
        self.focus_current();
        self.dirty = true;
    }

    /// Keyboard to the current service's top window while Chathub's window is active.
    fn focus_current(&mut self) {
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.is_grabbed() {
            return;
        }
        let target = if self.active {
            self.space
                .elements()
                .rfind(|w| {
                    self.wins.iter().any(|x| {
                        &x.window == *w && x.service.as_deref() == Some(self.current.as_str())
                    })
                })
                .and_then(|w| w.toplevel().map(|t| t.wl_surface().clone()))
        } else {
            None
        };
        if keyboard.current_focus() != target {
            keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
        }
    }

    /// The service a new window belongs to: the app that started its client (through the
    /// process's parents), the browser profile named in its app_id, or the current service.
    fn classify(&self, surface: &WlSurface) -> Option<String> {
        let pid = self
            .dh
            .get_client(surface.id())
            .ok()
            .and_then(|c| c.get_credentials(&self.dh).ok())
            .map(|c| c.pid as u32);
        let app_id = with_states(surface, |s| {
            s.data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().unwrap().app_id.clone())
        })
        .unwrap_or_default();
        if let Some(pid) = pid {
            if let Some(id) = self.sup.service_for_pid(pid) {
                return Some(id);
            }
            if let Some(browser) = self.browser.pid() {
                if descends(pid, browser) {
                    return self
                        .browser
                        .service_for_app_id(&app_id)
                        .or_else(|| self.last_popup.lock().unwrap().clone())
                        .or_else(|| Some(self.current.clone()));
                }
            }
        }
        eprintln!(
            "[comp] window of an unknown client (pid {pid:?}, app_id {app_id:?}) goes to {}",
            self.current
        );
        Some(self.current.clone())
    }

    fn input(&mut self, ev: Input) {
        if debug() && !matches!(ev, Input::Motion { .. }) {
            eprintln!("[comp] input {ev:?}");
        }
        // Files were dropped and the app has yet to say it takes them: the pointer is free again,
        // but must not carry them along. A press ends the wait.
        if self.file_drag.as_ref().is_some_and(|d| d.dropped()) {
            match ev {
                Input::Motion { .. } | Input::Leave => return,
                Input::Button { .. } => self.release_files(),
                _ => {}
            }
        }
        let serial = SERIAL_COUNTER.next_serial();
        let time = self.now_ms();
        match ev {
            Input::Files(ev) => self.files(ev),
            Input::Layout {
                w,
                h,
                scale,
                panes,
                current,
            } => {
                let scale = scale.max(self.app_scale);
                if (w, h) != self.size || scale != self.app_scale {
                    if debug() && scale != self.app_scale {
                        eprintln!("[comp] apps draw for scale {scale}");
                    }
                    self.size = (w, h);
                    self.app_scale = scale;
                    let mode = Mode {
                        size: (
                            (w as f64 * scale).round() as i32,
                            (h as f64 * scale).round() as i32,
                        )
                            .into(),
                        refresh: 60_000,
                    };
                    self.output.change_current_state(
                        Some(mode),
                        Some(Transform::Normal),
                        Some(Scale::Fractional(scale)),
                        Some((0, 0).into()),
                    );
                    self.output.set_preferred(mode);
                    self.space.map_output(&self.output, (0, 0));
                }
                self.panes = panes;
                self.current = current;
                if !self.sized && w > 0 && h > 0 {
                    // Clients start once the size is known: a maximized first configure of 0x0
                    // is one Qt rejects, and then it never draws.
                    self.sized = true;
                    self.apply_wants();
                }
                self.arrange();
            }
            Input::Want { native, web } => {
                self.want_native = native;
                self.want_web = web;
                if self.sized {
                    self.apply_wants();
                }
            }
            Input::Start(id) => self.sup.start(&id),
            Input::Command { verb, id, reply } => {
                let _ = reply.send(self.command(&verb, &id));
            }
            Input::TakeOver(id) => self.sup.take_over(&id),
            Input::Restart(id) => {
                if self.sup.is_native(&id) {
                    self.sup.restart(&id);
                } else {
                    self.browser.request(web::Request::Reload(id));
                }
            }
            Input::Web(r) => self.browser.request(r),
            Input::Zoom(id, z) => self.browser.set_zoom(&id, z),
            Input::Dark(dark) => self.browser.set_dark(dark),
            Input::Ime(ImeText::Preedit(text, cursor)) => self.text_inputs.preedit(&text, cursor),
            Input::Ime(ImeText::Commit(text)) => self.text_inputs.commit(&text),
            Input::Quit => {
                self.sup.stop_all();
                self.browser.stop();
                self.quitting = Some(Instant::now());
            }
            Input::Motion { x, y } => {
                let pos = Point::from((x, y));
                let under = self.surface_under(pos);
                let pointer = self.seat.get_pointer().unwrap();
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time,
                    },
                );
                pointer.frame(self);
            }
            Input::Leave => {
                let pointer = self.seat.get_pointer().unwrap();
                let pos = pointer.current_location();
                pointer.motion(
                    self,
                    None,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time,
                    },
                );
                pointer.frame(self);
            }
            Input::Button { code, pressed } => {
                let pointer = self.seat.get_pointer().unwrap();
                let keyboard = self.seat.get_keyboard().unwrap();
                if pressed && !pointer.is_grabbed() {
                    if let Some(window) = self
                        .space
                        .element_under(pointer.current_location())
                        .map(|(w, _)| w.clone())
                    {
                        self.space.raise_element(&window, true);
                        if let Some(t) = window.toplevel() {
                            keyboard.set_focus(self, Some(t.wl_surface().clone()), serial);
                        }
                    }
                }
                let state = if pressed {
                    ButtonState::Pressed
                } else {
                    ButtonState::Released
                };
                pointer.button(
                    self,
                    &ButtonEvent {
                        button: code,
                        state,
                        serial,
                        time,
                    },
                );
                pointer.frame(self);
            }
            Input::Axis {
                dx,
                dy,
                v120,
                finger,
                stop,
            } => {
                let mut frame = AxisFrame::new(time).source(if finger {
                    AxisSource::Finger
                } else {
                    AxisSource::Wheel
                });
                if dx != 0.0 {
                    frame = frame.value(Axis::Horizontal, dx);
                }
                if dy != 0.0 {
                    frame = frame.value(Axis::Vertical, dy);
                }
                if let Some((h, v)) = v120 {
                    if h != 0 {
                        frame = frame.v120(Axis::Horizontal, h);
                    }
                    if v != 0 {
                        frame = frame.v120(Axis::Vertical, v);
                    }
                }
                if stop && finger {
                    frame = frame.stop(Axis::Horizontal).stop(Axis::Vertical);
                }
                let pointer = self.seat.get_pointer().unwrap();
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            Input::Key { code, pressed } => {
                let state = if pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                };
                let keyboard = self.seat.get_keyboard().unwrap();
                keyboard.input::<(), _>(self, (code + 8).into(), state, serial, time, |_, _, _| {
                    FilterResult::Forward
                });
            }
            Input::Focus(on) => {
                self.active = on;
                self.arrange();
            }
        }
    }

    fn apply_wants(&mut self) {
        for id in ["zalo", "slack", "telegram"] {
            if !self.sup.is_native(id) {
                continue;
            }
            let wanted = self.want_native.iter().any(|w| w == id);
            let state = self.sup.state(id);
            if wanted && state == State::Stopped && !self.sup.held(id) {
                self.sup.start(id);
            } else if !wanted && matches!(state, State::Running | State::Starting | State::Crashed)
            {
                self.sup.stop(id);
            }
        }
        self.browser.ensure(self.want_web.clone());
        self.dirty = true;
    }

    /// A `--start|--stop|--state` command, answered as the Qt app does.
    fn command(&mut self, verb: &str, id: &str) -> String {
        if !self.sup.is_native(id) {
            return format!("error unknown app {id}");
        }
        let state = self.sup.state(id);
        if verb == "state" {
            return format!("ok {}", state.as_str());
        }
        if self.quitting.is_some() {
            return "error Chathub is quitting".into();
        }
        // A copy outside Chathub is the user's: neither closed nor reported as ours.
        if state == State::Elsewhere {
            return "ok elsewhere".into();
        }
        if verb == "stop" {
            // For now, not for good: the pane offers to start it again, and the next `start` does.
            self.sup.hold(id);
            return format!("ok {}", self.sup.state(id).as_str());
        }
        if state == State::Missing {
            return format!("error {}", self.sup.message(id));
        }
        self.sup.start(id);
        format!("ok {}", self.sup.state(id).as_str())
    }

    /// Hands a committed buffer to the surface's `NativeSurface`, once per commit: a linear
    /// ARGB8888 dmabuf as it is (Rune copies it on its GPU when it draws it), anything else
    /// copied here.
    fn upload(&mut self, surface: &WlSurface) {
        let Some((commit, Some(buffer))) =
            with_renderer_surface_state(surface, |st| (st.current_commit(), st.buffer().cloned()))
        else {
            return;
        };
        let id = surface.id();
        if !self.surfaces.contains_key(&id) {
            let native = NativeSurface::new();
            native.set_waker(self.waker.clone());
            self.surfaces.insert(
                id.clone(),
                Surf {
                    id: self.next_id,
                    wl: surface.clone(),
                    native,
                    commit: None,
                    frames: 0,
                    via: String::new(),
                },
            );
            self.next_id += 1;
        }
        if self.surfaces[&id].commit == Some(commit) {
            return;
        }
        self.surfaces.get_mut(&id).unwrap().commit = Some(commit);
        let wl: &wl_buffer::WlBuffer = &buffer;
        let mut via = String::new();
        let frame = if let Ok(dmabuf) = get_dmabuf(wl) {
            // Chromium attaches no implicit fence to its buffers, so a read at commit time can
            // catch a half-drawn one: read the same buffer once more shortly after.
            if !self.recopying {
                self.recopy.push((surface.clone(), Instant::now()));
            }
            let size = dmabuf.size();
            via = format!("dmabuf {:?} {}x{}", dmabuf.format().code, size.w, size.h);
            if dmabuf.format().code == Fourcc::Argb8888 && self.gpu_reads() {
                match self.rune_frame(wl, dmabuf, &buffer) {
                    Ok(frame) => {
                        let surf = self.surfaces.get_mut(&id).unwrap();
                        surf.frames += 1;
                        match surf.native.push_dmabuf(frame, surf.frames) {
                            Ok(()) => {
                                note_via(surf, format!("{via}, read by Rune"));
                                return;
                            }
                            Err(e) => eprintln!("[comp] push_dmabuf: {e}; copying it"),
                        }
                    }
                    Err(e) => eprintln!("[comp] {e}; copying it"),
                }
            }
            dmabuf_frame(dmabuf)
        } else {
            match with_buffer_contents(wl, |ptr, len, data| {
                via = format!("shm {:?} {}x{}", data.format, data.width, data.height);
                shm_frame(ptr, len, data)
            }) {
                Ok(r) => r,
                Err(_) => Err("buffer is neither shm nor dmabuf".into()),
            }
        };
        let surf = self.surfaces.get_mut(&id).unwrap();
        match frame {
            Ok(frame) => {
                surf.frames += 1;
                if let Err(e) = surf.native.push_bytes(frame, surf.frames) {
                    eprintln!("[comp] push_bytes: {e}");
                }
                note_via(surf, format!("{via}, copied"));
            }
            Err(e) => eprintln!("[comp] {e}"),
        }
    }

    /// Whether Rune reads dmabufs itself: not after it failed to, nor with CHATHUB_DMABUF_COPY=1,
    /// nor when its GPU is not the one the apps allocate on.
    fn gpu_reads(&mut self) -> bool {
        use std::os::unix::fs::MetadataExt;
        if !self.gpu.on.load(Ordering::Acquire) {
            return false;
        }
        // None until a window is shown (and always when headless): try, and fall back if Rune
        // cannot.
        let Some(theirs) = rune_dmabuf::import_target().and_then(|t| t.render_node) else {
            return true;
        };
        let same = match &self.rune_node {
            Some((node, same)) if *node == theirs => *same,
            _ => {
                // By device number: CHATHUB_RENDER_NODE may name the node by another path.
                let same = self.render_node.as_ref().is_none_or(|(_, ours)| {
                    std::fs::metadata(&theirs).is_ok_and(|m| m.rdev() == *ours)
                });
                self.rune_node = Some((theirs.clone(), same));
                same
            }
        };
        if !same {
            eprintln!(
                "[comp] Rune draws on {theirs}, another GPU than {}: copying the apps' buffers",
                self.render_node.as_ref().map_or("?", |(n, _)| n.as_str())
            );
            self.gpu.fall_back();
        }
        same
    }

    /// A frame of `dmabuf` for Rune. The wl_buffer stays the surface's (the app does not write it
    /// again) until Rune has copied the frame, or dropped it unread for a later one.
    fn rune_frame(
        &mut self,
        wl: &wl_buffer::WlBuffer,
        dmabuf: &Dmabuf,
        buffer: &smithay::backend::renderer::utils::Buffer,
    ) -> Result<rune_dmabuf::Dmabuf, String> {
        let imported = match self.rune_buffers.get(&wl.id()) {
            Some(b) => b.clone(),
            None => {
                let b = Arc::new(rune_buffer(dmabuf)?);
                self.rune_buffers.insert(wl.id(), b.clone());
                b
            }
        };
        // The wl_buffer goes back to the app when the last clone of `buffer` is dropped.
        let held = buffer.clone();
        let gpu = self.gpu.clone();
        Ok(rune_dmabuf::Dmabuf::new(imported).on_read(move |read| {
            if let Err(e) = read {
                if gpu.on.load(Ordering::Acquire) {
                    eprintln!(
                        "[comp] Rune could not read an app's buffer ({e}): copying them from now on"
                    );
                }
                // Also after a fallback for another reason: this frame is still to be copied.
                gpu.fall_back();
            }
            drop(held);
        }))
    }

    fn title_of(window: &Window) -> String {
        window
            .toplevel()
            .and_then(|t| {
                with_states(t.wl_surface(), |s| {
                    s.data_map
                        .get::<XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().unwrap().title.clone())
                })
            })
            .unwrap_or_default()
    }

    fn scene(&mut self) -> Scene {
        let mut layers = Vec::new();
        let windows: Vec<Window> = self.space.elements().cloned().collect();
        for window in &windows {
            let Some(loc) = self.space.element_location(window) else {
                continue;
            };
            let Some(toplevel) = window.toplevel() else {
                continue;
            };
            let root = toplevel.wl_surface().clone();
            let origin = loc - window.geometry().loc;
            self.collect(&root, origin, &mut layers);
            for (popup, offset) in PopupManager::popups_for_surface(&root) {
                let o = loc + offset - popup.geometry().loc;
                self.collect(popup.wl_surface(), o, &mut layers);
            }
        }
        let mut titles: Vec<(String, String)> = Vec::new();
        let mut with_windows: Vec<String> = Vec::new();
        for w in &self.wins {
            let Some(s) = &w.service else { continue };
            if !with_windows.contains(s) {
                with_windows.push(s.clone());
            }
            let is_main = w.window.toplevel().is_some_and(|t| t.parent().is_none());
            if is_main && !titles.iter().any(|(id, _)| id == s) {
                titles.push((s.clone(), Self::title_of(&w.window)));
            }
        }
        let apps = ["zalo", "slack", "telegram"]
            .iter()
            .filter(|id| self.sup.is_native(id))
            .map(|id| AppState {
                id: id.to_string(),
                state: self.sup.state(id),
                message: self.sup.message(id),
            })
            .collect();
        Scene {
            layers,
            cursor: self.cursor,
            titles,
            windows: with_windows,
            apps,
            socket: self.socket.clone(),
            ime: self.ime_caret(),
        }
    }

    /// Where the input method's candidate window goes: the caret of the text field that takes
    /// its text, in content points (the window's top-left when the app gives no caret).
    fn ime_caret(&self) -> Option<(f32, f32, f32, f32)> {
        let field = self.text_inputs.field()?;
        let mut root = field.surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        // A field in a popup (not a window in the space) still takes the text; the candidate
        // window then sits at the content area's corner.
        let origin = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| *t.wl_surface() == root))
            .and_then(|w| Some(self.space.element_location(w)? - w.geometry().loc))
            .unwrap_or_default();
        let (x, y, w, h) = field.rect.unwrap_or((0, 0, 1, 20));
        // Scrolled out of sight, the caret is kept on screen: the field is still on.
        let x = (origin.x + x).clamp(0, (self.size.0 - 1).max(0));
        let y = (origin.y + y).clamp(0, (self.size.1 - 1).max(0));
        Some((x as f32, y as f32, w.max(1) as f32, h.max(1) as f32))
    }

    pub(crate) fn text_inputs(&mut self) -> &mut crate::textinput::TextInputs {
        &mut self.text_inputs
    }

    pub(crate) fn text_input_changed(&mut self) {
        self.dirty = true;
    }

    fn collect(&self, root: &WlSurface, origin: Point<i32, Logical>, out: &mut Vec<Layer>) {
        let mut found: Vec<(ObjectId, Point<i32, Logical>, (i32, i32))> = Vec::new();
        with_surface_tree_upward(
            root,
            origin,
            |_, states, loc| {
                let data = states.data_map.get::<RendererSurfaceStateUserData>();
                match data.and_then(|d| d.lock().unwrap().view()) {
                    Some(view) => TraversalAction::DoChildren(*loc + view.offset),
                    None => TraversalAction::SkipChildren,
                }
            },
            |surface, states, loc| {
                let data = states.data_map.get::<RendererSurfaceStateUserData>();
                if let Some(view) = data.and_then(|d| d.lock().unwrap().view()) {
                    found.push((surface.id(), *loc + view.offset, (view.dst.w, view.dst.h)));
                }
            },
            |_, _, _| true,
        );
        for (id, p, (w, h)) in found {
            if let Some(s) = self.surfaces.get(&id) {
                out.push(Layer {
                    id: s.id,
                    x: p.x as f32,
                    y: p.y as f32,
                    w: w as f32,
                    h: h as f32,
                    surface: s.native.clone(),
                });
            }
        }
    }

    fn tick(&mut self) {
        let elapsed = self.start.elapsed();
        let output = self.output.clone();
        // Frame callbacks only for what is on screen: hidden services stop drawing.
        for window in self.space.elements() {
            window.send_frame(&output, elapsed, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
            if let Some(t) = window.toplevel() {
                for (popup, _) in PopupManager::popups_for_surface(t.wl_surface()) {
                    send_frames_surface_tree(
                        popup.wl_surface(),
                        &output,
                        elapsed,
                        Some(Duration::ZERO),
                        |_, _| Some(output.clone()),
                    );
                }
            }
        }
        // Except one an AI agent drives: Chromium moves the mouse and takes screenshots only
        // when it draws, so without frames the agent's commands would wait for ever.
        let driven = self.agents.driven();
        if !driven.is_empty() {
            for w in self.wins.iter().filter(|w| w.mapped_at.is_none()) {
                if w.service.as_ref().is_some_and(|s| driven.contains(s)) {
                    w.window
                        .send_frame(&output, elapsed, Some(Duration::ZERO), |_, _| {
                            Some(output.clone())
                        });
                }
            }
        }
        self.space.refresh();
        self.popups.cleanup();
        if self.app_copy.is_some() {
            self.take_app_copy();
        }
        match self.file_drag.as_ref().map(|d| d.step(Instant::now())) {
            Some(filedrag::Step::Release) => self.release_files(),
            Some(filedrag::Step::Cancel) => self.cancel_files(),
            Some(filedrag::Step::Wait) => self.ask_again(),
            None => {}
        }

        let (due, later): (Vec<_>, Vec<_>) = self
            .recopy
            .drain(..)
            .partition(|(_, at)| at.elapsed() >= Duration::from_millis(50));
        self.recopy = later;
        self.recopying = true;
        let mut due: Vec<WlSurface> = due.into_iter().map(|(s, _)| s).collect();
        // Rune could not read a buffer: every surface's current one again, copied.
        if self.gpu.failed.swap(false, Ordering::AcqRel) {
            due.extend(self.surfaces.values().map(|s| s.wl.clone()));
        }
        for surface in due {
            if surface.is_alive() {
                if let Some(s) = self.surfaces.get_mut(&surface.id()) {
                    s.commit = None;
                }
                self.upload(&surface);
            }
        }
        self.recopying = false;

        if self.last_slow_tick.elapsed() >= Duration::from_millis(250) {
            self.last_slow_tick = Instant::now();
            // A copy outside Chathub went away: its app moves here if it is on.
            if self.sup.tick() && self.sized {
                self.apply_wants();
            }
            self.browser.tick();
            if let Some(c) = self.clipboard.as_mut() {
                c.tick();
            }
            self.orphaned_copy();
            self.dirty = true;
        }
        if let Some(since) = self.quitting {
            let children_left = !self.sup.child_pids().is_empty();
            if !children_left || since.elapsed() > Duration::from_secs(4) {
                drop(std::mem::replace(
                    &mut self.sup,
                    Supervisor::new(Vec::new(), ""),
                ));
                self.signal.stop();
                return;
            }
            self.sup.tick();
        }
        if self.dirty {
            self.dirty = false;
            let scene = self.scene();
            let key = scene.key();
            if key != self.last_key {
                self.last_key = key;
                (self.publish)(scene);
            }
        }
        let _ = self.dh.flush_clients();
    }

    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some(window) = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &root))
        else {
            return;
        };
        let Some(window_geo) = self.space.element_geometry(window) else {
            return;
        };
        // Inside the window's own pane.
        let pane = self
            .wins
            .iter()
            .find(|w| &w.window == window)
            .and_then(|w| self.pane_of(&w.service));
        let mut target = match pane {
            Some(p) => Rectangle::new((p.x, p.y).into(), (p.w, p.h).into()),
            None => Rectangle::from_size(self.size.into()),
        };
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= window_geo.loc;
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

/// Whether `pid` is `ancestor` or one of its descendants.
fn descends(pid: u32, ancestor: u32) -> bool {
    let mut p = pid;
    for _ in 0..32 {
        if p == ancestor {
            return true;
        }
        match crate::supervisor::parent_of(p) {
            Some(pp) if pp > 1 => p = pp,
            _ => return false,
        }
    }
    false
}

fn shm_frame(
    ptr: *const u8,
    len: usize,
    data: smithay::wayland::shm::BufferData,
) -> Result<ByteFrame, String> {
    let (w, h, stride, off) = (
        data.width as usize,
        data.height as usize,
        data.stride as usize,
        data.offset as usize,
    );
    let opaque = match data.format {
        wl_shm::Format::Argb8888 => false,
        wl_shm::Format::Xrgb8888 => true,
        other => return Err(format!("shm format {other:?}")),
    };
    if w == 0 || h == 0 || off + stride * (h - 1) + w * 4 > len {
        return Err("shm buffer out of range".into());
    }
    // SAFETY: the pool is mapped for `len` bytes and the range was checked above.
    let src = unsafe { std::slice::from_raw_parts(ptr, len) };
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        out[y * w * 4..(y + 1) * w * 4]
            .copy_from_slice(&src[off + y * stride..off + y * stride + w * 4]);
    }
    if opaque {
        out.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    }
    Ok(ByteFrame {
        width: w as u32,
        height: h as u32,
        format: Format::Bgra,
        color: ColorInfo::default(),
        planes: [out, Vec::new()],
    })
}

/// zwp_linux_dmabuf_v1 for GPU clients (Qt's RHI, Chromium, Mesa's EGL): only linear
/// ARGB/XRGB8888, which Rune imports (ARGB) or the server can mmap and copy without a renderer of
/// its own (both). The feedback names the render node, so Mesa picks the GPU and allocates linear
/// buffers on it. Returns the global and that node (its path and device number).
fn dmabuf_global(
    state: &mut DmabufState,
    dh: &DisplayHandle,
) -> (Option<DmabufGlobal>, Option<(String, u64)>) {
    use std::os::unix::fs::MetadataExt;
    let node =
        std::env::var("CHATHUB_RENDER_NODE").unwrap_or_else(|_| "/dev/dri/renderD128".into());
    let dev = match std::fs::metadata(&node) {
        Ok(m) => m.rdev(),
        Err(e) => {
            eprintln!("[comp] no render node {node}: {e}; dmabuf is not offered");
            return (None, None);
        }
    };
    let formats =
        [Fourcc::Argb8888, Fourcc::Xrgb8888].map(|code| smithay::backend::allocator::Format {
            code,
            modifier: Modifier::Linear,
        });
    match DmabufFeedbackBuilder::new(dev, formats).build() {
        Ok(feedback) => (
            Some(state.create_global_with_default_feedback::<Hub>(dh, &feedback)),
            Some((node, dev)),
        ),
        Err(e) => {
            eprintln!("[comp] dmabuf feedback: {e}");
            (None, None)
        }
    }
}

/// `buf` as Rune imports it: one plane, linear, ARGB8888 (the caller checked the format). The
/// descriptor is duplicated; the wl_buffer keeps its own.
fn rune_buffer(buf: &Dmabuf) -> Result<rune_dmabuf::DmabufBuffer, String> {
    if buf.num_planes() != 1 || buf.format().modifier != Modifier::Linear {
        return Err(format!(
            "dmabuf modifier {:?}, {} planes",
            buf.format().modifier,
            buf.num_planes()
        ));
    }
    let fd = buf
        .handles()
        .next()
        .ok_or("dmabuf without a plane")?
        .try_clone_to_owned()
        .map_err(|e| format!("dup dmabuf: {e}"))?;
    let plane = rune_dmabuf::DmabufPlane {
        fd,
        offset: buf.offsets().next().unwrap_or(0),
        stride: buf.strides().next().unwrap_or(0),
        modifier: rune_dmabuf::DRM_FORMAT_MOD_LINEAR,
    };
    let size = buf.size();
    rune_dmabuf::DmabufBuffer::new(
        plane,
        [size.w as u32, size.h as u32],
        rune_dmabuf::DRM_FORMAT_ARGB8888,
    )
}

/// Copies a linear ARGB/XRGB8888 dmabuf into a BGRA frame (DMA_BUF_IOCTL_SYNC around the read).
fn dmabuf_frame(buf: &Dmabuf) -> Result<ByteFrame, String> {
    let format = buf.format();
    let opaque = match format.code {
        Fourcc::Argb8888 => false,
        Fourcc::Xrgb8888 => true,
        other => return Err(format!("dmabuf format {other:?}")),
    };
    if format.modifier != Modifier::Linear || buf.num_planes() != 1 {
        return Err(format!(
            "dmabuf modifier {:?}, {} planes",
            format.modifier,
            buf.num_planes()
        ));
    }
    let size = buf.size();
    let (w, h) = (size.w as usize, size.h as usize);
    let stride = buf.strides().next().unwrap_or(0) as usize;
    buf.sync_plane(0, DmabufSyncFlags::START | DmabufSyncFlags::READ)
        .map_err(|e| format!("dmabuf sync: {e:?}"))?;
    let result = (|| {
        let map = buf
            .map_plane(0, DmabufMappingMode::READ)
            .map_err(|e| format!("dmabuf map: {e:?}"))?;
        if w == 0 || h == 0 || stride * (h - 1) + w * 4 > map.length() {
            return Err("dmabuf out of range".to_string());
        }
        // SAFETY: the plane is mapped for `length()` bytes from its offset; the range was checked.
        let src = unsafe { std::slice::from_raw_parts(map.ptr() as *const u8, map.length()) };
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            out[y * w * 4..(y + 1) * w * 4].copy_from_slice(&src[y * stride..y * stride + w * 4]);
        }
        if opaque {
            out.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        }
        Ok(out)
    })();
    let _ = buf.sync_plane(0, DmabufSyncFlags::END | DmabufSyncFlags::READ);
    Ok(ByteFrame {
        width: w as u32,
        height: h as u32,
        format: Format::Bgra,
        color: ColorInfo::default(),
        planes: [result?, Vec::new()],
    })
}

fn debug() -> bool {
    std::env::var_os("CHATHUB_DEBUG").is_some()
}

/// Notes how a surface's frames go to Rune: logged once when Rune first reads a buffer itself,
/// and (CHATHUB_DEBUG) whenever a surface's way changes.
fn note_via(surf: &mut Surf, via: String) {
    if surf.via == via {
        return;
    }
    static READ: std::sync::Once = std::sync::Once::new();
    if via.ends_with("read by Rune") {
        READ.call_once(|| eprintln!("[comp] Rune reads the apps' buffers on its GPU"));
    }
    if debug() {
        eprintln!("[comp] surface {}: {via}", surf.id);
    }
    surf.via = via;
}

fn cursor_for(icon: CursorIcon) -> Cursor {
    match icon {
        CursorIcon::Text | CursorIcon::VerticalText => Cursor::Text,
        CursorIcon::Pointer => Cursor::Pointer,
        CursorIcon::Grab => Cursor::Grab,
        CursorIcon::Grabbing => Cursor::Grabbing,
        CursorIcon::NotAllowed | CursorIcon::NoDrop => Cursor::NotAllowed,
        CursorIcon::Move => Cursor::Move,
        CursorIcon::ColResize
        | CursorIcon::EwResize
        | CursorIcon::EResize
        | CursorIcon::WResize => Cursor::ResizeColumn,
        CursorIcon::RowResize
        | CursorIcon::NsResize
        | CursorIcon::NResize
        | CursorIcon::SResize => Cursor::ResizeRow,
        _ => Cursor::Default,
    }
}

impl CompositorHandler for Hub {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }
    fn new_surface(&mut self, surface: &WlSurface) {
        // A dmabuf's commit applies once the app's GPU has finished drawing it (its implicit
        // fence): Rune's Vulkan import does not wait for it, as the CPU copy's
        // DMA_BUF_IOCTL_SYNC does. Chromium attaches no fence, so its buffers pass at once
        // (hence the second hand-over 50 ms later).
        add_pre_commit_hook::<Hub, _>(surface, |hub, _, surface| {
            let pending = with_states(surface, |states| {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                match &attrs.pending().buffer {
                    Some(BufferAssignment::NewBuffer(b)) => get_dmabuf(b).ok().cloned(),
                    _ => None,
                }
            });
            let (Some(dmabuf), Some(client)) = (pending, surface.client()) else {
                return;
            };
            // Err: already readable.
            if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) {
                let ready = hub.lh.insert_source(source, move |_, _, hub: &mut Hub| {
                    let dh = hub.dh.clone();
                    hub.client_compositor_state(&client)
                        .blocker_cleared(hub, &dh);
                    Ok(())
                });
                match ready {
                    Ok(_) => {
                        add_blocker(surface, blocker);
                        static WAITS: std::sync::Once = std::sync::Once::new();
                        if debug() {
                            WAITS.call_once(|| {
                                eprintln!("[comp] a commit waits for its dmabuf's fence")
                            });
                        }
                    }
                    Err(e) => eprintln!("[comp] cannot wait for a dmabuf's fence: {}", e.error),
                }
            }
        });
        add_destruction_hook(surface, |hub: &mut Hub, surface: &WlSurface| {
            // Its last frame lets go of the app's buffer now, not when the scene does.
            if let Some(s) = hub.surfaces.remove(&surface.id()) {
                s.native.clear();
            }
            hub.dirty = true;
        });
    }
    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(w) = self
                .wins
                .iter()
                .find(|w| w.window.toplevel().is_some_and(|t| t.wl_surface() == &root))
            {
                w.window.on_commit();
            }
        }
        if let Some(i) = self.wins.iter().position(|w| {
            w.window
                .toplevel()
                .is_some_and(|t| t.wl_surface() == surface)
        }) {
            let toplevel = self.wins[i].window.toplevel().unwrap().clone();
            if !toplevel.is_initial_configure_sent() {
                // The app_id is known by now: the window can go to its service.
                if self.wins[i].service.is_none() {
                    let service = self.classify(surface);
                    if debug() {
                        eprintln!("[comp] new window → {service:?}");
                    }
                    if let Some(s) = &service {
                        self.sup.mapped(s);
                    }
                    self.wins[i].service = service;
                }
                self.arrange();
                toplevel.send_configure();
            } else if self.wins[i].mapped_at.is_some() && toplevel.parent().is_some() {
                // A dialog that changed size stays centred.
                self.arrange();
            }
        }
        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(xdg)) = self.popups.find_popup(surface) {
            if !xdg.is_initial_configure_sent() {
                xdg.send_configure().ok();
            }
        }
        self.upload(surface);
        self.dirty = true;
    }
}
impl BufferHandler for Hub {
    fn buffer_destroyed(&mut self, buffer: &wl_buffer::WlBuffer) {
        self.rune_buffers.remove(&buffer.id());
    }
}
impl ShmHandler for Hub {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl XdgShellHandler for Hub {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface);
        self.wins.push(Win {
            window,
            service: None,
            mapped_at: None,
        });
        self.dirty = true;
    }
    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(i) = self
            .wins
            .iter()
            .position(|w| w.window.toplevel() == Some(&surface))
        {
            let w = self.wins.remove(i);
            self.space.unmap_elem(&w.window);
        }
        self.focus_current();
        self.dirty = true;
    }
    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }
    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }
    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Hub>::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else {
            return;
        };
        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial)
                    || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }
    fn title_changed(&mut self, _surface: ToplevelSurface) {
        self.dirty = true;
    }
    fn app_id_changed(&mut self, _surface: ToplevelSurface) {
        self.dirty = true;
    }
}

impl XdgDecorationHandler for Hub {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecoMode::ServerSide));
    }
    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecoMode) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecoMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.request_mode(toplevel, DecoMode::ServerSide);
    }
}

impl SeatHandler for Hub {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Hub> {
        &mut self.seat_state
    }
    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        let cursor = match image {
            CursorImageStatus::Named(icon) => cursor_for(icon),
            _ => Cursor::Default,
        };
        if cursor != self.cursor {
            self.cursor = cursor;
            self.dirty = true;
        }
    }
    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|s| self.dh.get_client(s.id()).ok());
        set_data_device_focus(&self.dh, seat, client);
        self.text_inputs.set_focus(focused);
        self.dirty = true;
    }
}
impl Hub {
    /// Sends the app's new copy (its best type) to the desktop.
    fn take_app_copy(&mut self) {
        let (Some(mime), Some(bridge)) = (self.app_copy.take(), self.clipboard.as_mut()) else {
            return;
        };
        let (read, write) = match std::io::pipe() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("[clipboard] pipe: {e}");
                return;
            }
        };
        match request_data_device_client_selection(&self.seat, mime.clone(), write.into()) {
            Ok(()) => {
                eprintln!("[clipboard] app copy: {mime}");
                bridge.copy_from(mime, read);
            }
            // Replaced in the meantime (by the desktop's copy, or cleared).
            Err(e) => eprintln!("[clipboard] app copy {mime}: {e}"),
        }
    }

    fn clipboard_event(&mut self, ev: crate::clipboard::Event) {
        let Some(bridge) = self.clipboard.as_mut() else {
            return;
        };
        match ev {
            crate::clipboard::Event::WatchEnded => bridge.watch_ended(),
            crate::clipboard::Event::Desktop(types) => {
                if bridge.is_echo() {
                    // The app's own copy: it serves it while it runs (`orphaned_copy` after).
                    self.copy_on_desktop = types;
                    // The app may be gone already (the echo comes after the read and wl-copy).
                    self.orphaned_copy();
                    return;
                }
                self.copied_in = None;
                self.copy_on_desktop.clear();
                if !types.is_empty() {
                    eprintln!("[clipboard] desktop copy: {}", types.join(", "));
                    set_data_device_selection(&self.dh, &self.seat, types, ());
                } else if current_data_device_selection_userdata(&self.seat).is_some() {
                    // The desktop's clipboard was emptied; an app's own copy stays.
                    clear_data_device_selection(&self.dh, &self.seat);
                }
            }
        }
    }

    /// The app that copied has quit, restarted or fallen asleep: its copy went with it, but the
    /// desktop still holds it, so the desktop's copy takes its place for the other apps.
    /// (Smithay drops a dead source without telling, and the desktop has nothing new to say.)
    fn orphaned_copy(&mut self) {
        let Some(client) = self.copied_in.clone() else {
            return;
        };
        // Gone before its copy came back from the desktop: wait for that echo.
        if self.dh.backend_handle().get_client_data(client).is_ok()
            || self.copy_on_desktop.is_empty()
        {
            return;
        }
        self.copied_in = None;
        let types = std::mem::take(&mut self.copy_on_desktop);
        eprintln!("[clipboard] the app that copied is gone: the desktop's copy stands in");
        set_data_device_selection(&self.dh, &self.seat, types, ());
    }
}

impl SelectionHandler for Hub {
    type SelectionUserData = ();

    /// An app copied: its copy goes to the desktop too, once Smithay has made it the selection
    /// (it calls this just before; the next tick reads it).
    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        if ty != SelectionTarget::Clipboard || self.clipboard.is_none() {
            return;
        }
        self.app_copy = source.and_then(|s| crate::clipboard::pick(&s.mime_types()));
        // Only the client with the keyboard can set the selection.
        self.copied_in = self.app_copy.as_ref().and_then(|_| {
            let focus = self.seat.get_keyboard()?.current_focus()?;
            Some(self.dh.get_client(focus.id()).ok()?.id())
        });
        self.copy_on_desktop.clear();
    }

    /// An app pastes the desktop's copy.
    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: std::os::fd::OwnedFd,
        _seat: Seat<Self>,
        _: &(),
    ) {
        if let (SelectionTarget::Clipboard, Some(bridge)) = (ty, self.clipboard.as_ref()) {
            eprintln!("[clipboard] paste in an app: {mime_type}");
            bridge.paste_into(&mime_type, fd);
        }
    }
}
impl DataDeviceHandler for Hub {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}
impl ClientDndGrabHandler for Hub {}
impl ServerDndGrabHandler for Hub {
    /// The app under the drag takes the files, or no longer does. (A drop that waited for this
    /// goes on the next tick: Smithay holds the offer's lock here.)
    fn action(&mut self, action: DndAction, _seat: Seat<Self>) {
        if let Some(d) = self.file_drag.as_mut() {
            d.taken = !action.is_empty();
        }
    }

    fn send(&mut self, _mime_type: String, fd: std::os::fd::OwnedFd, _seat: Seat<Self>) {
        filedrag::send(self.dragged.clone(), fd);
    }
}

/// Files dragged from the desktop: the same files in a drag of this compositor's, which the app
/// under the pointer hears.
impl Hub {
    fn files(&mut self, ev: filedrag::Event) {
        use filedrag::Event;
        match ev {
            Event::Enter { paths, x, y } => self.drag_files(&paths, x, y),
            Event::Move { x, y } => {
                if self.file_drag.is_some() {
                    self.input(Input::Motion { x, y });
                }
            }
            Event::Leave => {
                if let Some(d) = self.file_drag.as_mut() {
                    d.leave(Instant::now());
                }
            }
            Event::Drop { paths, x, y } => {
                if self.file_drag.as_ref().is_none_or(|d| d.dropped()) {
                    self.drag_files(&paths, x, y);
                } else {
                    self.input(Input::Motion { x, y });
                }
                if let Some(d) = self.file_drag.as_mut() {
                    d.drop(Instant::now());
                }
            }
        }
    }

    fn drag_files(&mut self, paths: &[std::path::PathBuf], x: f64, y: f64) {
        self.cancel_files();
        self.dragged = filedrag::uri_list(paths);
        let (dh, seat) = (self.dh.clone(), self.seat.clone());
        let start = GrabStartData {
            focus: None,
            button: DRAG_BUTTON,
            location: seat.get_pointer().unwrap().current_location(),
        };
        let offer = SourceMetadata {
            mime_types: vec![filedrag::MIME.into()],
            dnd_action: DndAction::Copy,
        };
        let serial = SERIAL_COUNTER.next_serial();
        start_dnd(&dh, &seat, self, serial, Some(start), None, offer);
        self.file_drag = Some(filedrag::Drag::new(Instant::now()));
        self.input(Input::Motion { x, y });
    }

    /// A drop that waits: Chromium asks its page whether it takes the files only as the drag
    /// moves, so it moves on the spot.
    fn ask_again(&mut self) {
        if !self.file_drag.as_ref().is_some_and(|d| d.dropped()) {
            return;
        }
        let pointer = self.seat.get_pointer().unwrap();
        let location = pointer.current_location();
        let under = self.surface_under(location);
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.now_ms());
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location,
                serial,
                time,
            },
        );
        pointer.frame(self);
    }

    /// Lets go of the files: the app gets them if it takes them, else hears the drag leave.
    fn release_files(&mut self) {
        let Some(d) = self.file_drag.take() else {
            return;
        };
        if d.dropped() {
            eprintln!(
                "[comp] files dropped: {}",
                if d.taken { "taken" } else { "no app took them" }
            );
        }
        // Smithay's drag ends on a release with no button left down; the client never sees it.
        let pointer = self.seat.get_pointer().unwrap();
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.now_ms());
        pointer.button(
            self,
            &ButtonEvent {
                button: DRAG_BUTTON,
                state: ButtonState::Released,
                serial,
                time,
            },
        );
        pointer.frame(self);
    }

    fn cancel_files(&mut self) {
        if self.file_drag.as_ref().is_some_and(|d| !d.dropped()) {
            // Off the app first, so that the release drops nothing.
            self.input(Input::Leave);
        }
        self.release_files();
    }
}

/// BTN_LEFT: the button a drag is held with.
const DRAG_BUTTON: u32 = 0x110;
impl OutputHandler for Hub {}
impl DmabufHandler for Hub {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }
    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        let f = dmabuf.format();
        if matches!(f.code, Fourcc::Argb8888 | Fourcc::Xrgb8888)
            && f.modifier == Modifier::Linear
            && dmabuf.num_planes() == 1
        {
            let _ = notifier.successful::<Hub>();
        } else {
            eprintln!("[comp] reject dmabuf {:?}/{:?}", f.code, f.modifier);
            notifier.invalid_format();
        }
    }
}
delegate_dmabuf!(Hub);
delegate_compositor!(Hub);
delegate_shm!(Hub);
delegate_xdg_shell!(Hub);
delegate_xdg_decoration!(Hub);
delegate_seat!(Hub);
delegate_data_device!(Hub);
delegate_output!(Hub);
