use crate::{process_start, unavailable, wayland_session};
use std::{
    collections::HashMap,
    io,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use windowdock_platform::{Backend, Capabilities, Hotkey, Rect, Window, WindowId, unsupported};
use x11rb::{
    COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME, NONE,
    connection::{Connection, RequestConnection},
    cookie::{Cookie, VoidCookie},
    errors::{ConnectionError, ReplyError},
    protocol::{
        ErrorKind, Event,
        res::{self, ConnectionExt as _},
        shape::{self, ConnectionExt as _},
        xproto::{
            Atom, AtomEnum, ClientMessageEvent, ClipOrdering, ConfigureWindowAux,
            ConnectionExt as _, CreateWindowAux, EventMask, GetGeometryReply, GetPropertyReply,
            GetWindowAttributesReply, InputFocus, MapState, PropMode, Rectangle, SetMode,
            TranslateCoordinatesReply, UnmapNotifyEvent, Window as Xid, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    x11_utils::TryParse,
};

mod shortcuts;
#[cfg(test)]
mod tests;
use shortcuts::Shortcuts;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        UTF8_STRING,
        WM_DELETE_WINDOW,
        WM_NAME,
        WM_PROTOCOLS,
        WM_STATE,
        WM_TRANSIENT_FOR,
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_CLIENT_LIST_STACKING,
        _NET_MOVERESIZE_WINDOW,
        _NET_SUPPORTED,
        _NET_SUPPORTING_WM_CHECK,
        _NET_WM_DESKTOP,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_MODAL,
        _NET_WM_STATE_SHADED,
        _NET_WM_WINDOW_OPACITY,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DIALOG,
        _NET_WM_WINDOW_TYPE_NORMAL,
        _XWAYLAND_GLOBAL_OUTPUT_SCALE,
    }
}

const IPC_SETTLE: Duration = Duration::from_millis(650);
const POLL_DELAY: Duration = Duration::from_millis(10);
const DISCOVERY_BATCH: usize = 32;

pub(crate) struct X11 {
    conn: Arc<RustConnection>,
    root: Xid,
    black_pixel: u32,
    atoms: Atoms,
    res_available: bool,
    shape_available: bool,
    wayland: bool,
    managed: bool,
    supports_move: bool,
    supports_focus: bool,
    compositor_selection: Atom,
    composited: bool,
    known: HashMap<Xid, LiveWindow>,
    saved: HashMap<WindowId, Snapshot>,
    next_id: u64,
    host: Option<Xid>,
    close_host: bool,
    shortcuts: Shortcuts,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Owner {
    pid: u32,
    started: Option<u64>,
}

#[derive(Clone, Copy)]
struct LiveWindow {
    id: WindowId,
    owner: Option<Owner>,
}

type WindowReply<'a, T> = Cookie<'a, RustConnection, T>;

struct CandidateQueries<'a> {
    xid: Xid,
    attributes: WindowReply<'a, GetWindowAttributesReply>,
    window_types: WindowReply<'a, GetPropertyReply>,
    owner: Option<WindowReply<'a, res::QueryClientIdsReply>>,
    geometry: WindowReply<'a, GetGeometryReply>,
    translated: WindowReply<'a, TranslateCoordinatesReply>,
    title: WindowReply<'a, GetPropertyReply>,
}

#[derive(Clone)]
struct Snapshot {
    xid: Xid,
    owner: Owner,
    original_bounds: Rect,
    border: u16,
    desktop: Option<u32>,
    repositioned: bool,
    in_save_set: bool,
    opacity: Option<Option<u32>>,
    clip: Option<Clip>,
}

#[derive(Clone)]
enum Clip {
    Default,
    Region(ClipOrdering, Vec<Rectangle>),
}

impl X11 {
    pub(crate) fn connect() -> io::Result<Self> {
        Self::connect_display(None)
    }

    fn connect_display(display: Option<&str>) -> io::Result<Self> {
        let (conn, screen_number) = RustConnection::connect(display).map_err(io::Error::other)?;
        let screen = &conn.setup().roots[screen_number];
        let root = screen.root;
        let black_pixel = screen.black_pixel;
        let atoms = Atoms::new(&conn)
            .map_err(io::Error::other)?
            .reply()
            .map_err(reply_error)?;
        let wm_selection = intern(&conn, &format!("WM_S{screen_number}"))?;
        let compositor_selection = intern(&conn, &format!("_NET_WM_CM_S{screen_number}"))?;
        let composited = response(conn.get_selection_owner(compositor_selection))?.owner != NONE;
        let supported = integers(property(&conn, root, atoms._NET_SUPPORTED, 4096)?);
        let wm_check = integers(property(&conn, root, atoms._NET_SUPPORTING_WM_CHECK, 1)?);
        let managed =
            !wm_check.is_empty() || response(conn.get_selection_owner(wm_selection))?.owner != NONE;
        let res_available = conn
            .extension_information(res::X11_EXTENSION_NAME)
            .map_err(io::Error::other)?
            .is_some()
            && response(conn.res_query_version(1, 2))
                .is_ok_and(|version| (version.server_major, version.server_minor) >= (1, 2));
        let shape_available = conn
            .extension_information(shape::X11_EXTENSION_NAME)
            .map_err(io::Error::other)?
            .is_some();
        let wayland = wayland_session()
            || response(conn.query_extension(b"XWAYLAND"))?.present
            || !integers(property(
                &conn,
                root,
                atoms._XWAYLAND_GLOBAL_OUTPUT_SCALE,
                1,
            )?)
            .is_empty();
        Ok(Self {
            conn: Arc::new(conn),
            root,
            black_pixel,
            atoms,
            res_available,
            shape_available,
            wayland,
            managed,
            supports_move: supported.contains(&atoms._NET_MOVERESIZE_WINDOW),
            supports_focus: supported.contains(&atoms._NET_ACTIVE_WINDOW),
            compositor_selection,
            composited,
            known: HashMap::new(),
            saved: HashMap::new(),
            next_id: 1,
            host: None,
            close_host: false,
            shortcuts: Shortcuts::default(),
        })
    }

    fn top_level_windows(&self) -> io::Result<Vec<Xid>> {
        let list = property(
            &self.conn,
            self.root,
            self.atoms._NET_CLIENT_LIST_STACKING,
            8192,
        )?;
        if list.type_ != NONE {
            return Ok(integers(list));
        }
        let list = property(&self.conn, self.root, self.atoms._NET_CLIENT_LIST, 8192)?;
        if list.type_ != NONE {
            return Ok(integers(list));
        }
        Ok(response(self.conn.query_tree(self.root))?.children)
    }

    fn owner(&self, xid: Xid) -> io::Result<Option<Owner>> {
        if !self.res_available {
            return Ok(None);
        }
        Ok(owner_identity(response(request_owner(&self.conn, xid))?))
    }

    fn bounds(&self, xid: Xid) -> io::Result<(Rect, u16)> {
        let geometry = self.conn.get_geometry(xid).map_err(io::Error::other)?;
        let translated = self
            .conn
            .translate_coordinates(xid, self.root, 0, 0)
            .map_err(io::Error::other)?;
        window_bounds(
            self.root,
            geometry.reply().map_err(reply_error)?,
            translated.reply().map_err(reply_error)?,
        )
    }

    fn title(&self, xid: Xid, title: GetPropertyReply) -> io::Result<String> {
        let title = if title.type_ == self.atoms.UTF8_STRING && title.format == 8 {
            title.value
        } else {
            property(&self.conn, xid, self.atoms.WM_NAME, 2048)?.value
        };
        Ok(String::from_utf8_lossy(&title)
            .trim_end_matches('\0')
            .to_owned())
    }

    fn track(&mut self, xid: Xid, owner: Option<Owner>) -> io::Result<WindowId> {
        if let Some(window) = self.known.get(&xid)
            && window.owner == owner
        {
            return Ok(window.id);
        }
        self.known.remove(&xid).inspect(|old| {
            self.saved.remove(&old.id);
        });
        checked(
            self.conn.change_window_attributes(
                xid,
                &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                    .event_mask(EventMask::STRUCTURE_NOTIFY),
            ),
        )?;
        let id = WindowId(self.next_id);
        self.next_id += 1;
        self.known.insert(xid, LiveWindow { id, owner });
        Ok(id)
    }

    fn query_candidate<'a>(
        &self,
        conn: &'a RustConnection,
        xid: Xid,
    ) -> Result<CandidateQueries<'a>, ConnectionError> {
        Ok(CandidateQueries {
            xid,
            attributes: conn.get_window_attributes(xid)?,
            window_types: request_property(conn, xid, self.atoms._NET_WM_WINDOW_TYPE, 16)?,
            owner: self
                .res_available
                .then(|| request_owner(conn, xid))
                .transpose()?,
            geometry: conn.get_geometry(xid)?,
            translated: conn.translate_coordinates(xid, self.root, 0, 0)?,
            title: request_property(conn, xid, self.atoms._NET_WM_NAME, 2048)?,
        })
    }

    fn candidate(&mut self, queries: CandidateQueries<'_>) -> io::Result<Option<Window>> {
        let xid = queries.xid;
        let attributes = queries.attributes.reply().map_err(reply_error)?;
        let attached = self
            .saved
            .values()
            .any(|saved| saved.xid == xid && saved.in_save_set);
        if attributes.class != WindowClass::INPUT_OUTPUT
            || attributes.override_redirect
            || (attributes.map_state != MapState::VIEWABLE && !attached && !self.managed)
        {
            return Ok(None);
        }
        let types = integers(queries.window_types.reply().map_err(reply_error)?);
        if !types.is_empty()
            && !types.contains(&self.atoms._NET_WM_WINDOW_TYPE_NORMAL)
            && !types.contains(&self.atoms._NET_WM_WINDOW_TYPE_DIALOG)
        {
            return Ok(None);
        }
        let owner = queries
            .owner
            .map(|request| request.reply().map_err(reply_error))
            .transpose()?
            .and_then(owner_identity);
        let process_id = match owner {
            Some(owner) => Some(owner.pid),
            None => integers(property(&self.conn, xid, self.atoms._NET_WM_PID, 1)?)
                .first()
                .copied(),
        };
        let id = self.track(xid, owner)?;
        let (bounds, _) = window_bounds(
            self.root,
            queries.geometry.reply().map_err(reply_error)?,
            queries.translated.reply().map_err(reply_error)?,
        )?;
        let title = self.title(xid, queries.title.reply().map_err(reply_error)?)?;
        if title.is_empty() || bounds.width == 0 || bounds.height == 0 {
            return Ok(None);
        }
        Ok(Some(Window {
            id,
            title,
            process_id,
            bounds,
            visible: attributes.map_state == MapState::VIEWABLE,
        }))
    }

    fn mutation_target(&self, id: WindowId) -> io::Result<(Xid, Owner)> {
        let (&xid, live) = self
            .known
            .iter()
            .find(|(_, window)| window.id == id)
            .ok_or_else(unavailable)?;
        let owner = live
            .owner
            .ok_or_else(|| unsupported("mutating windows without an XRes local client identity"))?;
        if self.owner(xid)? != Some(owner) || response(self.conn.query_tree(xid))?.root != self.root
        {
            return Err(unavailable());
        }
        Ok((xid, owner))
    }

    fn snapshot(&mut self, id: WindowId, xid: Xid, owner: Owner) -> io::Result<&mut Snapshot> {
        if !self.saved.contains_key(&id) {
            let (original_bounds, border) = self.bounds(xid)?;
            let desktop = integers(property(&self.conn, xid, self.atoms._NET_WM_DESKTOP, 1)?)
                .first()
                .copied();
            self.saved.insert(
                id,
                Snapshot {
                    xid,
                    owner,
                    original_bounds,
                    border,
                    desktop,
                    repositioned: false,
                    in_save_set: false,
                    opacity: None,
                    clip: None,
                },
            );
        }
        Ok(self.saved.get_mut(&id).unwrap())
    }

    fn inspect_events(&mut self) -> io::Result<()> {
        while let Some(event) = self.conn.poll_for_event().map_err(io::Error::other)? {
            match event {
                Event::DestroyNotify(event) => {
                    if Some(event.window) == self.host {
                        self.host = None;
                        self.close_host = false;
                    }
                    if let Some(window) = self.known.remove(&event.window) {
                        self.saved.remove(&window.id);
                    }
                }
                Event::ClientMessage(event)
                    if Some(event.window) == self.host
                        && event.type_ == self.atoms.WM_PROTOCOLS
                        && event.format == 32
                        && event.data.as_data32()[0] == self.atoms.WM_DELETE_WINDOW =>
                {
                    self.close_host = true;
                }
                Event::KeyPress(event) => self.shortcuts.handle(event),
                _ => {}
            }
        }
        Ok(())
    }

    fn with_server_grab<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> io::Result<T>,
    ) -> io::Result<T> {
        let conn = Arc::clone(&self.conn);
        checked(conn.grab_server())?;
        let guard = ServerGrab(conn);
        self.inspect_events()?;
        let result = run(self);
        drop(guard);
        result
    }

    fn request_root(&self, xid: Xid, message: Atom, data: [u32; 5]) -> io::Result<()> {
        let event = ClientMessageEvent::new(32, xid, message, data);
        checked(
            self.conn
                .send_event(false, self.root, root_messages(), event),
        )
    }

    fn active_window(&self) -> io::Result<Option<Xid>> {
        Ok(integers(property(
            &self.conn,
            self.root,
            self.atoms._NET_ACTIVE_WINDOW,
            1,
        )?)
        .first()
        .copied()
        .filter(|window| *window != NONE))
    }

    fn place_top_level(&self, xid: Xid, bounds: Rect) -> io::Result<()> {
        x_rectangle(bounds)?;
        if self.managed {
            if !self.supports_move {
                return Err(unsupported(
                    "external positioning in this X11 window manager",
                ));
            }
            // Static gravity places the client area in root coordinates.
            let flags = 10 | (0b1111 << 8) | (2 << 12);
            self.request_root(
                xid,
                self.atoms._NET_MOVERESIZE_WINDOW,
                [
                    flags,
                    u32::from_ne_bytes(bounds.x.to_ne_bytes()),
                    u32::from_ne_bytes(bounds.y.to_ne_bytes()),
                    bounds.width,
                    bounds.height,
                ],
            )
        } else {
            checked(self.conn.configure_window(xid, &configure(bounds)))
        }
    }

    fn withdraw(&self, xid: Xid) -> io::Result<()> {
        checked(self.conn.unmap_window(xid))?;
        if self.managed {
            let event = UnmapNotifyEvent {
                response_type: x11rb::protocol::xproto::UNMAP_NOTIFY_EVENT,
                sequence: 0,
                event: self.root,
                window: xid,
                from_configure: false,
            };
            checked(
                self.conn
                    .send_event(false, self.root, root_messages(), event),
            )?;
        }
        Ok(())
    }

    fn reset_clip(&self, xid: Xid, clip: &Clip) -> io::Result<()> {
        match clip {
            Clip::Default => {
                checked(
                    self.conn
                        .shape_mask(shape::SO::SET, shape::SK::CLIP, xid, 0, 0, NONE),
                )
            }
            Clip::Region(order, rectangles) => checked(self.conn.shape_rectangles(
                shape::SO::SET,
                shape::SK::CLIP,
                *order,
                xid,
                0,
                0,
                rectangles,
            )),
        }
    }

    fn close_board(&mut self) -> io::Result<()> {
        if let Some(host) = self.host {
            let attached: Vec<_> = self
                .saved
                .iter()
                .filter(|(_, saved)| saved.in_save_set)
                .map(|(id, _)| *id)
                .collect();
            for id in attached {
                self.restore(id)?;
            }
            if response(self.conn.query_tree(host))?.children.is_empty() {
                checked(self.conn.destroy_window(host))?;
                self.host = None;
            }
        }
        self.close_host = false;
        Ok(())
    }
}

struct ServerGrab(Arc<RustConnection>);

impl Drop for ServerGrab {
    fn drop(&mut self) {
        let _ = self.0.ungrab_server();
        let _ = self.0.flush();
    }
}

fn reply_error(error: ReplyError) -> io::Error {
    if matches!(&error, ReplyError::X11Error(error) if error.error_kind == ErrorKind::Window) {
        io::Error::new(io::ErrorKind::NotFound, error)
    } else {
        io::Error::other(error)
    }
}

fn checked<C: RequestConnection + ?Sized>(
    request: Result<VoidCookie<'_, C>, ConnectionError>,
) -> io::Result<()> {
    request
        .map_err(io::Error::other)?
        .check()
        .map_err(reply_error)
}

fn response<C: RequestConnection + ?Sized, T: TryParse>(
    request: Result<Cookie<'_, C, T>, ConnectionError>,
) -> io::Result<T> {
    request
        .map_err(io::Error::other)?
        .reply()
        .map_err(reply_error)
}

fn property(
    conn: &RustConnection,
    window: Xid,
    atom: Atom,
    max_words: u32,
) -> io::Result<GetPropertyReply> {
    response(request_property(conn, window, atom, max_words))
}

fn request_property(
    conn: &RustConnection,
    window: Xid,
    atom: Atom,
    max_words: u32,
) -> Result<WindowReply<'_, GetPropertyReply>, ConnectionError> {
    conn.get_property(false, window, atom, AtomEnum::ANY, 0, max_words)
}

fn request_owner(
    conn: &RustConnection,
    xid: Xid,
) -> Result<WindowReply<'_, res::QueryClientIdsReply>, ConnectionError> {
    conn.res_query_client_ids(&[res::ClientIdSpec {
        client: xid,
        mask: res::ClientIdMask::LOCAL_CLIENT_PID,
    }])
}

fn owner_identity(reply: res::QueryClientIdsReply) -> Option<Owner> {
    let pid = reply
        .ids
        .iter()
        .filter(|value| value.spec.mask == res::ClientIdMask::LOCAL_CLIENT_PID)
        .find_map(|value| value.value.first().copied())
        .filter(|pid| *pid != 0 && *pid < i32::MAX as u32)?;
    Some(Owner {
        pid,
        started: process_start(pid),
    })
}

fn window_bounds(
    root: Xid,
    geometry: GetGeometryReply,
    translated: TranslateCoordinatesReply,
) -> io::Result<(Rect, u16)> {
    if geometry.root != root || !translated.same_screen {
        return Err(unavailable());
    }
    Ok((
        Rect {
            x: i32::from(translated.dst_x),
            y: i32::from(translated.dst_y),
            width: u32::from(geometry.width),
            height: u32::from(geometry.height),
        },
        geometry.border_width,
    ))
}

fn integers(property: GetPropertyReply) -> Vec<u32> {
    property.value32().into_iter().flatten().collect()
}

fn intern(conn: &RustConnection, name: &str) -> io::Result<Atom> {
    Ok(response(conn.intern_atom(false, name.as_bytes()))?.atom)
}

fn configure(bounds: Rect) -> ConfigureWindowAux {
    ConfigureWindowAux::new()
        .x(bounds.x)
        .y(bounds.y)
        .width(bounds.width)
        .height(bounds.height)
}

fn x_rectangle(bounds: Rect) -> io::Result<Rectangle> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "Invalid X11 window bounds.");
    if bounds.width == 0 || bounds.height == 0 {
        return Err(invalid());
    }
    Ok(Rectangle {
        x: i16::try_from(bounds.x).map_err(|_| invalid())?,
        y: i16::try_from(bounds.y).map_err(|_| invalid())?,
        width: u16::try_from(bounds.width).map_err(|_| invalid())?,
        height: u16::try_from(bounds.height).map_err(|_| invalid())?,
    })
}

impl X11 {
    fn prepare_dock(&mut self, id: WindowId, host: Xid, bounds: Rect) -> io::Result<Option<Xid>> {
        self.with_server_grab(|this| {
            let (xid, owner) = this.mutation_target(id)?;
            let parent = response(this.conn.query_tree(xid))?.parent;
            if parent == host && this.saved.get(&id).is_some_and(|saved| saved.in_save_set) {
                checked(this.conn.configure_window(xid, &configure(bounds)))?;
                return Ok(None);
            }
            let attributes = response(this.conn.get_window_attributes(xid))?;
            let transient = property(&this.conn, xid, this.atoms.WM_TRANSIENT_FOR, 1)?;
            let types = integers(property(
                &this.conn,
                xid,
                this.atoms._NET_WM_WINDOW_TYPE,
                16,
            )?);
            if attributes.map_state != MapState::VIEWABLE
                || transient.type_ != NONE
                || types.contains(&this.atoms._NET_WM_WINDOW_TYPE_DIALOG)
                || this.is_special_state(xid)?
            {
                return Err(unsupported(
                    "embedding hidden, dialog or special-state X11 windows",
                ));
            }
            this.snapshot(id, xid, owner)?;
            checked(this.conn.change_save_set(SetMode::INSERT, xid))?;
            let saved = this.saved.get_mut(&id).unwrap();
            saved.in_save_set = true;
            saved.repositioned = true;
            this.withdraw(xid)?;
            Ok(Some(xid))
        })
    }

    fn finish_dock(
        &mut self,
        id: WindowId,
        host: Xid,
        bounds: Rect,
        xid: Xid,
        native: Rectangle,
    ) -> io::Result<()> {
        self.wait_for_withdrawal(xid)?;
        self.with_server_grab(|this| {
            let (current, _) = this.mutation_target(id)?;
            if current != xid
                || Some(host) != this.host
                || response(this.conn.query_tree(xid))?.parent != this.root
            {
                return Err(unavailable());
            }
            checked(this.conn.reparent_window(xid, host, native.x, native.y))?;
            checked(
                this.conn
                    .configure_window(xid, &configure(bounds).border_width(0)),
            )?;
            checked(this.conn.map_window(xid))
        })
    }

    fn dock_placements(&mut self, host: Xid, placements: &[(WindowId, Rect)]) -> io::Result<()> {
        // Let the window manager process all withdrawals concurrently with preparation. Wait
        // only after releasing the per-window server grabs and recheck identity before embedding.
        let prepared = placements
            .iter()
            .map(|&(id, bounds)| {
                let prepared =
                    x_rectangle(bounds).map(|native| (native, self.prepare_dock(id, host, bounds)));
                (id, bounds, prepared)
            })
            .collect::<Vec<_>>();
        let mut result = Ok(());
        for (id, bounds, prepared) in prepared {
            let outcome = prepared.and_then(|(native, withdrawn)| {
                let outcome = withdrawn.and_then(|xid| match xid {
                    Some(xid) => self.finish_dock(id, host, bounds, xid, native),
                    None => Ok(()),
                });
                if outcome.is_err() && self.saved.get(&id).is_some_and(|saved| saved.in_save_set) {
                    let _ = self.restore(id);
                }
                outcome
            });
            result = result.and(outcome);
        }
        result
    }

    fn wait_for_withdrawal(&self, xid: Xid) -> io::Result<()> {
        let deadline = Instant::now() + IPC_SETTLE;
        loop {
            let at_root = response(self.conn.query_tree(xid))?.parent == self.root;
            let state = integers(property(&self.conn, xid, self.atoms.WM_STATE, 2)?);
            if at_root && (!self.managed || state.first().is_none_or(|value| *value == 0)) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "The X11 window manager did not release this window.",
                ));
            }
            thread::sleep(POLL_DELAY);
        }
    }

    fn wait_for_management(&self, xid: Xid) -> io::Result<()> {
        if self.managed {
            let deadline = Instant::now() + IPC_SETTLE;
            loop {
                let state = integers(property(&self.conn, xid, self.atoms.WM_STATE, 2)?);
                if state.first().is_some_and(|value| *value != 0) {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "The X11 window manager did not manage the restored window.",
                    ));
                }
                thread::sleep(POLL_DELAY);
            }
        }
        Ok(())
    }

    fn is_special_state(&self, xid: Xid) -> io::Result<bool> {
        let states = integers(property(&self.conn, xid, self.atoms._NET_WM_STATE, 64)?);
        Ok(states.iter().any(|state| {
            [
                self.atoms._NET_WM_STATE_FULLSCREEN,
                self.atoms._NET_WM_STATE_MAXIMIZED_HORZ,
                self.atoms._NET_WM_STATE_MAXIMIZED_VERT,
                self.atoms._NET_WM_STATE_MODAL,
                self.atoms._NET_WM_STATE_SHADED,
            ]
            .contains(state)
        }))
    }

    fn restore_native(&mut self, id: WindowId, saved: &Snapshot) -> io::Result<()> {
        let (xid, owner) = self.mutation_target(id)?;
        if xid != saved.xid || owner != saved.owner {
            return Err(unavailable());
        }
        if saved.in_save_set {
            let parent = response(self.conn.query_tree(xid))?.parent;
            if Some(parent) == self.host {
                let outer = outer_bounds(saved.original_bounds, saved.border);
                let native = x_rectangle(outer)?;
                checked(self.conn.unmap_window(xid))?;
                checked(
                    self.conn
                        .reparent_window(xid, self.root, native.x, native.y),
                )?;
                checked(self.conn.configure_window(
                    xid,
                    &configure(outer).border_width(u32::from(saved.border)),
                ))?;
            }
            checked(self.conn.map_window(xid))?;
            checked(self.conn.change_save_set(SetMode::DELETE, xid))?;
            if let Some(snapshot) = self.saved.get_mut(&id) {
                snapshot.in_save_set = false;
            }
        }
        if let Some(clip) = &saved.clip {
            self.reset_clip(xid, clip)?;
            if let Some(snapshot) = self.saved.get_mut(&id) {
                snapshot.clip = None;
            }
        }
        if let Some(opacity) = saved.opacity {
            match opacity {
                Some(opacity) => checked(self.conn.change_property32(
                    PropMode::REPLACE,
                    xid,
                    self.atoms._NET_WM_WINDOW_OPACITY,
                    AtomEnum::CARDINAL,
                    &[opacity],
                ))?,
                None => checked(
                    self.conn
                        .delete_property(xid, self.atoms._NET_WM_WINDOW_OPACITY),
                )?,
            }
            if let Some(snapshot) = self.saved.get_mut(&id) {
                snapshot.opacity = None;
            }
        }
        Ok(())
    }

    fn detach_all(&mut self) {
        let ids: Vec<_> = self.saved.keys().copied().collect();
        for id in ids {
            let _ = self.restore(id);
        }
    }
}

impl Backend for X11 {
    fn name(&self) -> &'static str {
        if self.wayland { "xwayland" } else { "x11" }
    }

    fn capabilities(&self) -> Capabilities {
        let reliable = self.res_available && !self.wayland;
        Capabilities {
            discover: true,
            dock: reliable && (!self.managed || self.supports_move),
            arrange: reliable && (!self.managed || self.supports_move),
            focus: reliable && (!self.managed || self.supports_focus),
            scroll: false,
            clip: reliable && self.shape_available,
            transparency: reliable && self.composited,
            hotkeys: !self.wayland,
            restore: reliable,
        }
    }

    fn windows(&mut self) -> io::Result<Vec<Window>> {
        self.poll_events()?;
        self.composited =
            response(self.conn.get_selection_owner(self.compositor_selection))?.owner != NONE;
        let mut xids = self.top_level_windows()?;
        xids.extend(
            self.saved
                .values()
                .filter(|saved| saved.in_save_set)
                .map(|saved| saved.xid),
        );
        xids.sort_unstable();
        xids.dedup();
        xids.retain(|&xid| xid != self.root && Some(xid) != self.host);
        let mut windows = Vec::with_capacity(xids.len());
        let conn = Arc::clone(&self.conn);
        for batch in xids.chunks(DISCOVERY_BATCH) {
            // Submit independent reads before waiting on any reply. Every scan still queries
            // current X11 metadata, and window mutations revalidate their target separately.
            let queries = batch
                .iter()
                .map(|&xid| self.query_candidate(&conn, xid))
                .collect::<Result<Vec<_>, _>>()
                .map_err(io::Error::other)?;
            for candidate in queries {
                match self.candidate(candidate) {
                    Ok(Some(window)) => windows.push(window),
                    Ok(None) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(windows)
    }

    fn focused(&mut self) -> io::Result<Option<WindowId>> {
        self.poll_events()?;
        let mut xid = match self.active_window()? {
            Some(xid) if Some(xid) != self.host => xid,
            _ => response(self.conn.get_input_focus())?.focus,
        };
        // Input focus can point at a child of the top-level client.
        for _ in 0..64 {
            if xid == self.root || xid <= 1 || Some(xid) == self.host {
                break;
            }
            if let Some(selected) = self.known.get(&xid) {
                return Ok(Some(selected.id));
            }
            let parent = match response(self.conn.query_tree(xid)) {
                Ok(tree) => tree.parent,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            if parent == self.root || self.top_level_windows()?.contains(&xid) {
                let conn = Arc::clone(&self.conn);
                let queries = self.query_candidate(&conn, xid).map_err(io::Error::other)?;
                return self
                    .candidate(queries)
                    .map(|window| window.map(|window| window.id));
            }
            xid = parent;
        }
        Ok(None)
    }

    fn arrange(&mut self, id: WindowId, bounds: Rect) -> io::Result<()> {
        if !self.capabilities().arrange {
            return Err(unsupported("external positioning in this X11 session"));
        }
        x_rectangle(bounds)?;
        self.with_server_grab(|this| {
            let (xid, owner) = this.mutation_target(id)?;
            if this.saved.get(&id).is_some_and(|saved| saved.in_save_set) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Detach this window before placing it on the desktop.",
                ));
            }
            if this.is_special_state(xid)? {
                return Err(unsupported("arranging fullscreen or maximized X11 windows"));
            }
            let (previous, border) = this.bounds(xid)?;
            if previous == bounds {
                return Ok(());
            }
            this.snapshot(id, xid, owner)?;
            let target = if this.managed {
                bounds
            } else {
                outer_bounds(bounds, border)
            };
            this.place_top_level(xid, target)?;
            this.saved.get_mut(&id).unwrap().repositioned = true;
            Ok(())
        })
    }

    fn dock_host(&mut self, bounds: Rect) -> io::Result<u64> {
        if !self.capabilities().dock {
            return Err(unsupported("embedding X11 windows in this session"));
        }
        self.poll_events()?;
        let native = x_rectangle(bounds)?;
        if let Some(host) = self.host {
            self.place_top_level(host, bounds)?;
            return Ok(u64::from(host));
        }
        let host = self.conn.generate_id().map_err(io::Error::other)?;
        checked(
            self.conn.create_window(
                COPY_DEPTH_FROM_PARENT,
                host,
                self.root,
                native.x,
                native.y,
                native.width,
                native.height,
                0,
                WindowClass::INPUT_OUTPUT,
                COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .background_pixel(self.black_pixel)
                    .event_mask(EventMask::STRUCTURE_NOTIFY),
            ),
        )?;
        let initialize = (|| {
            checked(self.conn.change_property8(
                PropMode::REPLACE,
                host,
                self.atoms.WM_NAME,
                AtomEnum::STRING,
                b"WindowDock",
            ))?;
            checked(self.conn.change_property8(
                PropMode::REPLACE,
                host,
                self.atoms._NET_WM_NAME,
                self.atoms.UTF8_STRING,
                b"WindowDock",
            ))?;
            checked(self.conn.change_property32(
                PropMode::REPLACE,
                host,
                self.atoms.WM_PROTOCOLS,
                AtomEnum::ATOM,
                &[self.atoms.WM_DELETE_WINDOW],
            ))?;
            checked(self.conn.change_property32(
                PropMode::REPLACE,
                host,
                self.atoms._NET_WM_PID,
                AtomEnum::CARDINAL,
                &[std::process::id()],
            ))?;
            checked(self.conn.map_window(host))
        })();
        if let Err(error) = initialize {
            let _ = checked(self.conn.destroy_window(host));
            return Err(error);
        }
        self.host = Some(host);
        Ok(u64::from(host))
    }

    fn dock(&mut self, id: WindowId, host: u64, bounds: Rect) -> io::Result<()> {
        self.dock_windows(host, &[(id, bounds)])
    }

    fn dock_windows(&mut self, host: u64, placements: &[(WindowId, Rect)]) -> io::Result<()> {
        if !self.capabilities().dock {
            return Err(unsupported("embedding X11 windows in this session"));
        }
        let host = u32::try_from(host)
            .ok()
            .filter(|host| Some(*host) == self.host)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Use a WindowDock-owned X11 board.",
                )
            })?;
        let Some((first, remaining)) = placements.split_first() else {
            return Ok(());
        };
        // The first guest can paint while the remaining windows are being withdrawn.
        let first = self.dock_placements(host, std::slice::from_ref(first));
        first.and(self.dock_placements(host, remaining))
    }

    fn dock_host_open(&self) -> bool {
        self.host.is_some()
    }

    fn close_dock_host(&mut self) -> io::Result<()> {
        self.close_board()
    }

    fn poll_events(&mut self) -> io::Result<()> {
        self.inspect_events()?;
        if self.close_host {
            self.close_board()?;
        }
        Ok(())
    }

    fn focus(&mut self, id: WindowId) -> io::Result<()> {
        if !self.capabilities().focus {
            return Err(unsupported("focusing X11 windows in this session"));
        }
        let board = self.with_server_grab(|this| {
            let (xid, _) = this.mutation_target(id)?;
            let embedded = this.saved.get(&id).is_some_and(|saved| saved.in_save_set);
            if this.managed && !embedded {
                this.request_root(
                    xid,
                    this.atoms._NET_ACTIVE_WINDOW,
                    [2, CURRENT_TIME, 0, 0, 0],
                )?;
                return Ok(None);
            }
            if let Some(host) = this.host.filter(|_| embedded && this.managed)
                && this.active_window()? != Some(host)
            {
                this.request_root(
                    host,
                    this.atoms._NET_ACTIVE_WINDOW,
                    [2, CURRENT_TIME, 0, 0, 0],
                )?;
                return Ok(Some(host));
            }
            checked(
                this.conn
                    .set_input_focus(InputFocus::PARENT, xid, CURRENT_TIME),
            )?;
            Ok(None)
        })?;
        if let Some(board) = board {
            // Wait for the window manager before directing input to the child.
            // Otherwise a delayed activation can focus the board instead.
            let deadline = Instant::now() + IPC_SETTLE;
            while self.active_window()? != Some(board) {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "The X11 window manager did not activate the docking board.",
                    ));
                }
                thread::sleep(POLL_DELAY);
            }
            self.with_server_grab(|this| {
                let (xid, _) = this.mutation_target(id)?;
                if Some(board) != this.host || response(this.conn.query_tree(xid))?.parent != board
                {
                    return Err(unavailable());
                }
                checked(
                    this.conn
                        .set_input_focus(InputFocus::PARENT, xid, CURRENT_TIME),
                )
            })?;
        }
        Ok(())
    }

    fn clip(&mut self, id: WindowId, rect: Option<Rect>) -> io::Result<()> {
        if !self.capabilities().clip {
            return Err(unsupported("X11 shape clipping in this session"));
        }
        let shape = rect.map(x_rectangle).transpose()?;
        self.with_server_grab(|this| {
            let (xid, owner) = this.mutation_target(id)?;
            if this.saved.get(&id).is_none_or(|saved| saved.clip.is_none()) {
                let previous = if response(this.conn.shape_query_extents(xid))?.clip_shaped {
                    let reply = response(this.conn.shape_get_rectangles(xid, shape::SK::CLIP))?;
                    Clip::Region(reply.ordering, reply.rectangles)
                } else {
                    Clip::Default
                };
                this.snapshot(id, xid, owner)?.clip = Some(previous);
            }
            let clip = shape.map_or(Clip::Default, |shape| {
                Clip::Region(ClipOrdering::UNSORTED, vec![shape])
            });
            this.reset_clip(xid, &clip)
        })
    }

    fn set_opacity(&mut self, id: WindowId, opacity: u8) -> io::Result<()> {
        self.composited =
            response(self.conn.get_selection_owner(self.compositor_selection))?.owner != NONE;
        if !self.capabilities().transparency {
            return Err(unsupported("opacity without an active X11 compositor"));
        }
        self.with_server_grab(|this| {
            let (xid, owner) = this.mutation_target(id)?;
            if this.saved.get(&id).is_some_and(|saved| saved.in_save_set) {
                return Err(unsupported(
                    "per-window opacity inside an X11 docking board",
                ));
            }
            if this
                .saved
                .get(&id)
                .is_none_or(|saved| saved.opacity.is_none())
            {
                let previous = property(&this.conn, xid, this.atoms._NET_WM_WINDOW_OPACITY, 1)?;
                let saved = if previous.type_ == NONE {
                    None
                } else if previous.type_ == u32::from(AtomEnum::CARDINAL)
                    && previous.format == 32
                    && previous.value_len == 1
                    && previous.bytes_after == 0
                {
                    integers(previous).first().copied()
                } else {
                    return Err(unsupported(
                        "overwriting a nonstandard X11 opacity property",
                    ));
                };
                this.snapshot(id, xid, owner)?.opacity = Some(saved);
            }
            checked(this.conn.change_property32(
                PropMode::REPLACE,
                xid,
                this.atoms._NET_WM_WINDOW_OPACITY,
                AtomEnum::CARDINAL,
                &[u32::from(opacity) * 0x0101_0101],
            ))
        })
    }

    fn register_hotkey(&mut self, hotkey: Hotkey) -> io::Result<()> {
        if self.wayland {
            return Err(unsupported("global hotkeys through XWayland"));
        }
        self.shortcuts.register(&self.conn, self.root, hotkey)
    }

    fn unregister_hotkey(&mut self, id: u32) -> io::Result<()> {
        self.shortcuts.unregister(&self.conn, self.root, id)
    }

    fn poll_hotkeys(&mut self) -> io::Result<Vec<u32>> {
        self.poll_events()?;
        Ok(self.shortcuts.drain())
    }

    fn restore(&mut self, id: WindowId) -> io::Result<()> {
        self.inspect_events()?;
        let Some(saved) = self.saved.get(&id).cloned() else {
            return Ok(());
        };
        match self.with_server_grab(|this| this.restore_native(id, &saved)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.saved.remove(&id);
                return Err(error);
            }
            Err(error) => return Err(error),
        }
        if saved.repositioned {
            if saved.in_save_set {
                self.wait_for_management(saved.xid)?;
            }
            self.with_server_grab(|this| {
                let (xid, _) = this.mutation_target(id)?;
                if saved.in_save_set
                    && this.managed
                    && let Some(desktop) = saved.desktop
                {
                    this.request_root(xid, this.atoms._NET_WM_DESKTOP, [desktop, 2, 0, 0, 0])?;
                }
                let bounds = if this.managed {
                    saved.original_bounds
                } else {
                    outer_bounds(saved.original_bounds, saved.border)
                };
                this.place_top_level(xid, bounds)
            })?;
        }
        self.saved.remove(&id);
        Ok(())
    }
}

impl Drop for X11 {
    fn drop(&mut self) {
        self.detach_all();
        // A remaining guest is in this connection's save set. Closing the
        // connection returns it to the root even when normal restoration fails.
    }
}

fn root_messages() -> EventMask {
    EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT
}

fn outer_bounds(inner: Rect, border: u16) -> Rect {
    Rect {
        x: inner.x - i32::from(border),
        y: inner.y - i32::from(border),
        ..inner
    }
}
