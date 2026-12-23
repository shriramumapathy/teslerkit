//! The clipboard, the keyboard and the windows on X11, for XFCE, MATE, Cinnamon and others.
use crate::{
    filter::{Filter, OURS},
    is_panel, offer_types, toggle_panel, Front, Order, Store, MAX_BYTES,
};
use anyhow::{Context, Result};
use rustix::event::{poll, PollFd, PollFlags};
use std::{
    collections::HashSet,
    io::Read,
    os::{fd::AsFd, unix::net::UnixStream},
    sync::{mpsc::Receiver, Arc},
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection as _,
    errors::ReplyError,
    protocol::{
        randr::ConnectionExt as _,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::*,
        xtest::ConnectionExt as _,
        ErrorKind, Event,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    CURRENT_TIME, NONE,
};
use xkbcommon::xkb;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD, CLIPBOARD_MANAGER, TARGETS, INCR, UTF8_STRING, TESLERKIT,
        _NET_ACTIVE_WINDOW, _NET_CLIENT_LIST, _NET_WM_STATE, _NET_WM_STATE_ABOVE, _NET_MOVERESIZE_WINDOW, _GTK_APPLICATION_ID,
    }
}

/// Bigger content is handed over in pieces of this size.
const PIECE: usize = 256 * 1024;
/// An app that has not fetched its next piece by then has gone.
const GIVE_UP: Duration = Duration::from_secs(60);
/// Used if the keyboard layout has no such key
const KEYCODE_V: u8 = 55;

fn connect() -> Result<(RustConnection, Window)> {
    let (conn, screen) = RustConnection::connect(None).context("no X11 desktop")?;
    let root = conn.setup().roots[screen].root;
    Ok((conn, root))
}

/// The first key that has this symbol in any of the user's layouts.
fn find_key(conn: &RustConnection, symbol: u32) -> Result<Option<u8>> {
    let first = conn.setup().min_keycode;
    let map = conn.get_keyboard_mapping(first, conn.setup().max_keycode - first + 1)?.reply()?;
    let per_key = usize::from(map.keysyms_per_keycode).max(1);
    Ok(map.keysyms.iter().position(|s| *s == symbol).map(|i| first + (i / per_key) as u8))
}

/// The hotkey. The keys are reserved with the X server, which lets only one program have them.
#[derive(Debug)]
pub struct Hotkey {
    conn: RustConnection,
    root: Window,
    bus: zbus::blocking::Connection,
}

/// The same keys must also work while Caps Lock or Num Lock is on.
const LOCKS: [u16; 4] = [0, 2, 16, 2 | 16];

impl Hotkey {
    pub fn new(bus: zbus::blocking::Connection) -> Result<Self> {
        let (conn, root) = connect()?;
        Ok(Self { conn, root, bus })
    }

    fn code(&self, key: &str) -> Result<u8> {
        let symbol = xkb::keysym_from_name(key, xkb::KEYSYM_NO_FLAGS).raw();
        find_key(&self.conn, symbol)?.context("this keyboard has no such key")
    }

    /// Returns false if another program has the keys.
    pub fn reserve(&self, modifiers: u32, key: &str) -> Result<bool> {
        let code = self.code(key)?;
        for lock in LOCKS {
            let held = ModMask::from(modifiers as u16 | lock);
            let mode = GrabMode::ASYNC;
            match self.conn.grab_key(false, self.root, held, code, mode, mode)?.check() {
                Ok(()) => {}
                Err(ReplyError::X11Error(e)) if e.error_kind == ErrorKind::Access => {
                    self.release(modifiers, key)?;
                    return Ok(false);
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(true)
    }

    pub fn release(&self, modifiers: u32, key: &str) -> Result<()> {
        let code = self.code(key)?;
        for lock in LOCKS {
            self.conn.ungrab_key(code, self.root, ModMask::from(modifiers as u16 | lock))?;
        }
        Ok(self.conn.sync()?)
    }

    /// Opens the panel on each press. Calls `changed` when the user switches keyboard layout,
    /// because the letters may then be on other keys.
    pub fn serve(&self, changed: impl Fn()) -> Result<()> {
        let mut last = 0;
        loop {
            match self.conn.wait_for_event()? {
                Event::KeyRelease(e) => last = e.time,
                Event::KeyPress(e) => {
                    // A key held down sends a release and a press at the same moment, repeatedly.
                    if e.time.wrapping_sub(last) > 30 {
                        if let Err(e) = toggle_panel(&self.bus, Some(e.time)) {
                            eprintln!("Could not open the panel: {e}");
                        }
                    }
                    last = e.time;
                }
                Event::MappingNotify(e) if e.request == Mapping::KEYBOARD => {
                    self.conn.ungrab_key(0u8, self.root, ModMask::ANY)?;
                    changed();
                }
                _ => {}
            }
        }
    }
}

/// A copy that is being fetched from the app that made it.
struct Incoming {
    /// Answers carry the time of the question, which tells late ones apart.
    time: Timestamp,
    app: String,
    /// What the content is stored as. Not known until the app has said what it offers.
    store: Option<String>,
    /// Filled piece by piece if the content is big
    pieces: Option<Vec<u8>>,
}

/// What the user picked in the panel.
struct Content {
    types: Vec<Atom>,
    data: Arc<Vec<u8>>,
}

/// Big content on its way to an app.
struct Outgoing {
    to: Window,
    property: Atom,
    kind: Atom,
    data: Arc<Vec<u8>>,
    sent: usize,
    since: Instant,
}

struct State {
    conn: RustConnection,
    root: Window,
    window: Window,
    atoms: Atoms,
    filter: Filter,
    store: Store,
    front: Front,
    incoming: Option<Incoming>,
    content: Option<Content>,
    outgoing: Vec<Outgoing>,
    raised: HashSet<Window>,
}

/// Runs until the desktop goes away. `wake` gets a byte whenever there is a new order.
pub fn run(store: Store, front: Front, orders: Receiver<Order>, mut wake: UnixStream) -> Result<()> {
    let (conn, root) = connect()?;
    let atoms = Atoms::new(&conn)?.reply()?;
    let window = conn.generate_id()?;
    let events = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    conn.create_window(0, window, root, -1, -1, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &events)?.check()?;
    let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    conn.change_window_attributes(root, &watch)?;
    conn.xfixes_query_version(5, 0)?.reply().context("this X server is too old")?;
    let all = SelectionEventMask::SET_SELECTION_OWNER
        | SelectionEventMask::SELECTION_WINDOW_DESTROY
        | SelectionEventMask::SELECTION_CLIENT_CLOSE;
    conn.xfixes_select_selection_input(window, atoms.CLIPBOARD, all)?.check()?;
    let mut state = State {
        conn,
        root,
        window,
        atoms,
        filter: Filter::default(),
        store,
        front,
        incoming: None,
        content: None,
        outgoing: Vec::new(),
        raised: HashSet::new(),
    };
    state.front_changed();
    state.windows_changed();
    loop {
        for order in orders.try_iter() {
            match order {
                Order::Offer { mime, data } => state.offer(&mime, data)?,
                Order::Paste { terminal } => state.paste(terminal)?,
            }
        }
        while let Some(event) = state.conn.poll_for_event()? {
            state.handle(event)?;
        }
        state.conn.flush()?;
        let mut fds = [
            PollFd::from_borrowed_fd(state.conn.stream().as_fd(), PollFlags::IN),
            PollFd::new(&wake, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Err(rustix::io::Errno::INTR) => continue,
            other => other?,
        };
        if !fds[1].revents().is_empty() {
            // One order is one byte, but any number may be waiting.
            let _ = wake.read(&mut [0; 64])?;
        }
    }
}

impl State {
    fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::XfixesSelectionNotify(e) => self.owner_changed(e.owner, e.selection_timestamp)?,
            Event::SelectionNotify(e) => {
                // An app that has closed or refuses to answer is not a problem.
                if self.answered(&e).is_err() {
                    self.incoming = None;
                }
            }
            Event::SelectionRequest(e) => self.requested(&e)?,
            Event::SelectionClear(_) => self.content = None,
            Event::PropertyNotify(e) if e.window == self.root => {
                if e.atom == self.atoms._NET_ACTIVE_WINDOW {
                    self.front_changed();
                } else if e.atom == self.atoms._NET_CLIENT_LIST {
                    self.windows_changed();
                }
            }
            Event::PropertyNotify(e) if e.window == self.window => {
                if e.state == Property::NEW_VALUE && e.atom == self.atoms.TESLERKIT && self.next_piece().is_err() {
                    self.incoming = None;
                }
            }
            Event::PropertyNotify(e) if e.state == Property::DELETE => self.send_piece(e.window, e.atom)?,
            _ => {}
        }
        Ok(())
    }

    fn property(&self, window: Window, name: Atom) -> Option<Vec<u8>> {
        let reply = self.conn.get_property(false, window, name, AtomEnum::ANY, 0, 65536).ok()?.reply().ok()?;
        (reply.type_ != NONE).then_some(reply.value)
    }

    fn window_list(&self, name: Atom) -> Vec<Window> {
        let bytes = self.property(self.root, name).unwrap_or_default();
        bytes.chunks_exact(4).map(|b| u32::from_ne_bytes(b.try_into().unwrap())).collect()
    }

    fn app_of(&self, window: Window) -> Option<String> {
        let name = self.property(window, self.atoms._GTK_APPLICATION_ID).or_else(|| {
            // Two names, each ending in a zero byte. The second is the app's.
            let both = self.property(window, AtomEnum::WM_CLASS.into())?;
            Some(both.split(|b| *b == 0).nth(1)?.to_vec())
        })?;
        Some(String::from_utf8_lossy(&name).into_owned()).filter(|n| !n.is_empty())
    }

    /// Everything that one program creates has a number in the same range.
    fn program(&self, id: u32) -> u32 {
        id & !self.conn.setup().resource_id_mask
    }

    fn front_changed(&self) {
        let window = self.window_list(self.atoms._NET_ACTIVE_WINDOW).first().copied().filter(|w| *w != NONE);
        *self.front.lock().unwrap() = window.and_then(|w| self.app_of(w)).unwrap_or_default();
    }

    /// Asks the window manager to keep the panel on top, in the middle, as soon as it appears.
    fn windows_changed(&mut self) {
        let all = self.window_list(self.atoms._NET_CLIENT_LIST);
        self.raised.retain(|w| all.contains(w));
        for window in all {
            if self.raised.insert(window) && self.app_of(window).is_some_and(|a| is_panel(&a)) {
                let (add, from_app) = (1, 1);
                let data = [add, self.atoms._NET_WM_STATE_ABOVE, 0, from_app, 0];
                self.tell_manager(window, self.atoms._NET_WM_STATE, data);
                // Without this, some would put it in a corner.
                if let Ok((x, y)) = self.middle(window) {
                    let (has_x_and_y, from_app) = (3 << 8, 1 << 12);
                    let data = [has_x_and_y | from_app, x as u32, y as u32, 0, 0];
                    self.tell_manager(window, self.atoms._NET_MOVERESIZE_WINDOW, data);
                }
            }
        }
    }

    fn tell_manager(&self, window: Window, what: Atom, data: [u32; 5]) {
        let message = ClientMessageEvent::new(32, window, what, data);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = self.conn.send_event(false, self.root, mask, message);
    }

    /// Where a window has to be to sit in the middle of the monitor with the mouse pointer.
    fn middle(&self, window: Window) -> Result<(i32, i32)> {
        let size = self.conn.get_geometry(window)?.reply()?;
        let mouse = self.conn.query_pointer(self.root)?.reply()?;
        let all = self.conn.randr_get_monitors(self.root, true)?.reply()?.monitors;
        let holds = |start: i16, length: u16, at: i16| (0..i32::from(length)).contains(&(i32::from(at) - i32::from(start)));
        let m = all
            .iter()
            .find(|m| holds(m.x, m.width, mouse.root_x) && holds(m.y, m.height, mouse.root_y))
            .or(all.first())
            .context("no monitor")?;
        let start = |at: i16, room: u16, size: u16| i32::from(at) + (i32::from(room) - i32::from(size)).max(0) / 2;
        Ok((start(m.x, m.width, size.width), start(m.y, m.height, size.height)))
    }

    fn owner_changed(&mut self, owner: Window, time: Timestamp) -> Result<()> {
        self.incoming = None;
        if owner == NONE {
            self.filter.cleared(Instant::now());
            return Ok(());
        }
        // The desktop's clipboard manager takes over what an app has copied when that app closes.
        // That was stored already, or skipped on purpose.
        let manager = self.conn.get_selection_owner(self.atoms.CLIPBOARD_MANAGER)?.reply()?.owner;
        if owner == self.window || (manager != NONE && self.program(manager) == self.program(owner)) {
            return Ok(());
        }
        // The window that owns a copy is often hidden and nameless, but the same program
        // usually has another one that is not.
        let app = self
            .window_list(self.atoms._NET_CLIENT_LIST)
            .into_iter()
            .filter(|w| self.program(*w) == self.program(owner))
            .find_map(|w| self.app_of(w))
            .unwrap_or_else(|| self.front.lock().unwrap().clone());
        self.incoming = Some(Incoming { time, app, store: None, pieces: None });
        self.ask(self.atoms.TARGETS, time)
    }

    fn ask(&self, target: Atom, time: Timestamp) -> Result<()> {
        self.conn.convert_selection(self.window, self.atoms.CLIPBOARD, target, self.atoms.TESLERKIT, time)?;
        Ok(())
    }

    /// Takes what an app has written for us. This also tells it that we are ready for more.
    fn take(&self) -> Result<GetPropertyReply> {
        let longest = (MAX_BYTES / 4 + 1) as u32;
        Ok(self.conn.get_property(true, self.window, self.atoms.TESLERKIT, AtomEnum::ANY, 0, longest)?.reply()?)
    }

    fn answered(&mut self, event: &SelectionNotifyEvent) -> Result<()> {
        let Some(incoming) = self.incoming.as_ref().filter(|i| i.time == event.time) else { return Ok(()) };
        anyhow::ensure!(event.property != NONE, "refused");
        if incoming.store.is_none() {
            let mut types = Vec::new();
            for atom in self.take()?.value32().context("not a list")? {
                types.push(String::from_utf8(self.conn.get_atom_name(atom)?.reply()?.name)?);
            }
            let wanted = self.filter.offered(&types, Instant::now()).context("not wanted")?;
            let target = self.conn.intern_atom(false, wanted.ask.as_bytes())?.reply()?.atom;
            self.ask(target, event.time)?;
            self.incoming.as_mut().context("gone")?.store = Some(wanted.store);
            return Ok(());
        }
        let reply = self.take()?;
        if reply.type_ == self.atoms.INCR {
            self.incoming.as_mut().context("gone")?.pieces = Some(Vec::new());
            return Ok(());
        }
        self.keep(reply.value);
        Ok(())
    }

    fn next_piece(&mut self) -> Result<()> {
        if self.incoming.as_ref().is_none_or(|i| i.pieces.is_none()) {
            return Ok(());
        }
        let piece = self.take()?.value;
        let pieces = self.incoming.as_mut().and_then(|i| i.pieces.as_mut()).context("gone")?;
        anyhow::ensure!(pieces.len() + piece.len() <= MAX_BYTES, "too big");
        if piece.is_empty() {
            let whole = std::mem::take(pieces);
            self.keep(whole);
        } else {
            pieces.extend(piece);
        }
        Ok(())
    }

    fn keep(&mut self, data: Vec<u8>) {
        let Some(Incoming { app, store: Some(kind), .. }) = self.incoming.take() else { return };
        if !data.is_empty() && data.len() <= MAX_BYTES {
            let store = self.store.clone();
            std::thread::spawn(move || store(kind, app, data));
        }
    }

    fn offer(&mut self, mime: &str, data: Vec<u8>) -> Result<()> {
        let mut types = vec![self.atoms.TARGETS];
        for name in offer_types(mime) {
            // On X11, these two stand for text in an old Western encoding.
            if data.is_ascii() || !["STRING", "TEXT"].contains(&name) {
                types.push(self.conn.intern_atom(false, name.as_bytes())?.reply()?.atom);
            }
        }
        self.content = Some(Content { types, data: Arc::new(data) });
        self.conn.set_selection_owner(self.window, self.atoms.CLIPBOARD, CURRENT_TIME)?.check()?;
        Ok(())
    }

    /// Another app wants what the user picked.
    fn requested(&mut self, e: &SelectionRequestEvent) -> Result<()> {
        // Very old apps leave it to us where to put the answer.
        let property = if e.property == NONE { e.target } else { e.property };
        let done = self.answer(e, property)?;
        let reply = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property: if done { property } else { NONE },
        };
        self.conn.send_event(false, e.requestor, EventMask::NO_EVENT, reply)?;
        Ok(())
    }

    fn answer(&mut self, e: &SelectionRequestEvent, property: Atom) -> Result<bool> {
        let Some(content) = self.content.as_ref().filter(|c| c.types.contains(&e.target)) else {
            return Ok(false);
        };
        let replace = PropMode::REPLACE;
        if e.target == self.atoms.TARGETS {
            self.conn.change_property32(replace, e.requestor, property, AtomEnum::ATOM, &content.types)?;
        } else if self.conn.intern_atom(false, OURS.as_bytes())?.reply()?.atom == e.target {
            return Ok(false);
        } else if content.data.len() <= PIECE {
            self.conn.change_property8(replace, e.requestor, property, e.target, &content.data)?;
        } else {
            self.outgoing.retain(|o| {
                o.since.elapsed() < GIVE_UP && (o.to, o.property) != (e.requestor, property)
            });
            let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
            self.conn.change_window_attributes(e.requestor, &watch)?;
            let size = [content.data.len() as u32];
            self.conn.change_property32(replace, e.requestor, property, self.atoms.INCR, &size)?;
            self.outgoing.push(Outgoing {
                to: e.requestor,
                property,
                kind: e.target,
                data: content.data.clone(),
                sent: 0,
                since: Instant::now(),
            });
        }
        Ok(true)
    }

    /// The app has taken the last piece. The end is marked by an empty one.
    fn send_piece(&mut self, to: Window, property: Atom) -> Result<()> {
        let Some(i) = self.outgoing.iter().position(|o| (o.to, o.property) == (to, property)) else {
            return Ok(());
        };
        let o = &mut self.outgoing[i];
        let end = o.data.len().min(o.sent + PIECE);
        let piece = &o.data[o.sent..end];
        self.conn.change_property8(PropMode::REPLACE, to, property, o.kind, piece)?;
        let finished = piece.is_empty();
        (o.sent, o.since) = (end, Instant::now());
        if finished {
            self.outgoing.remove(i);
        }
        Ok(())
    }

    fn paste(&self, terminal: bool) -> Result<()> {
        let key = |symbol: xkb::Keysym| find_key(&self.conn, symbol.raw());
        let mut keys = vec![key(xkb::Keysym::Control_L)?.context("no Ctrl key")?];
        if terminal {
            keys.push(key(xkb::Keysym::Shift_L)?.context("no Shift key")?);
        }
        keys.push(key(xkb::Keysym::v)?.unwrap_or(KEYCODE_V));
        let press = keys.iter().map(|k| (KEY_PRESS_EVENT, *k));
        let release = keys.iter().rev().map(|k| (KEY_RELEASE_EVENT, *k));
        for (kind, code) in press.chain(release) {
            self.conn.xtest_fake_input(kind, code, CURRENT_TIME, self.root, 0, 0, 0)?;
        }
        Ok(())
    }
}
