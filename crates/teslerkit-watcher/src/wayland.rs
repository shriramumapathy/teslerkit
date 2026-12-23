//! The clipboard and the keyboard, both through Wayland protocols.
use crate::filter::{Filter, Wanted, OURS};
use anyhow::{Context, Result};
use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    pipe::{pipe_with, PipeFlags},
};
use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{fs::FileExt, net::UnixStream},
    },
    sync::{mpsc::Receiver, Arc, Mutex},
    time::{Duration, Instant},
};
use wayland_client::{
    event_created_child,
    globals::{registry_queue_init, GlobalListContents},
    protocol::{wl_keyboard, wl_registry, wl_seat},
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1 as VirtualKeyboards,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1 as VirtualKeyboard,
};
use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self as window, ZwlrForeignToplevelHandleV1 as Window},
    zwlr_foreign_toplevel_manager_v1::{self as windows, ZwlrForeignToplevelManagerV1 as Windows},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self as device, ZwlrDataControlDeviceV1 as Device},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 as Manager,
    zwlr_data_control_offer_v1::{self as offer, ZwlrDataControlOfferV1 as Offer},
    zwlr_data_control_source_v1::{self as source, ZwlrDataControlSourceV1 as Source},
};
use xkbcommon::xkb;

const MAX_BYTES: usize = 32 * 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
// Key numbers from linux/input-event-codes.h
const KEY_LEFTCTRL: u32 = 29;
const KEY_V: u32 = 47;
const KEY_LEFTSHIFT: u32 = 42;

pub enum Order {
    Offer { mime: String, data: Vec<u8> },
    Paste { terminal: bool },
}

/// Takes the type, the app it came from, and the content.
pub type Store = Arc<dyn Fn(String, String, Vec<u8>) + Send + Sync>;
/// The app in front, as the desktop last reported it.
pub type Front = Arc<Mutex<String>>;

type Types = Mutex<Vec<String>>;
struct Content {
    mime: String,
    data: Arc<Vec<u8>>,
}

/// How keys are pressed. KDE has its own protocol; Sway and Hyprland share another one.
enum Input {
    Kde(OrgKdeKwinFakeInput),
    Virtual(VirtualKeyboard),
}

/// What is known of a window. Changes are collected until the desktop says they are complete.
#[derive(Default)]
struct WindowState {
    app: String,
    active: bool,
}

struct State {
    filter: Filter,
    store: Store,
    front: Front,
    device: Option<Device>,
    offer: Option<Offer>,
    finished: bool,
    key_v: u32,
}

/// Runs until the desktop goes away. `wake` gets a byte whenever there is a new order.
pub fn run(store: Store, front: Front, orders: Receiver<Order>, mut wake: UnixStream) -> Result<()> {
    let conn = Connection::connect_to_env().context("no Wayland desktop")?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=5, ()).context("no input seat")?;
    let manager: Manager =
        globals.bind(&qh, 1..=2, ()).context("this desktop does not let apps watch the clipboard")?;
    let input = match globals.bind::<OrgKdeKwinFakeInput, _, _>(&qh, 4..=4, ()) {
        Ok(fake) => {
            fake.authenticate("TeslerKit".into(), "Paste the item you picked".into());
            Some(Input::Kde(fake))
        }
        Err(_) => match globals.bind::<VirtualKeyboards, _, _>(&qh, 1..=1, ()) {
            // Made once and kept: apps miss the first keys of a keyboard that has just appeared.
            Ok(all) => {
                let keyboard = all.create_virtual_keyboard(&seat, &qh, ());
                set_layout(&keyboard)?;
                Some(Input::Virtual(keyboard))
            }
            Err(_) => None,
        },
    };
    if input.is_none() {
        eprintln!("Pasting is not available, so items are only copied");
    }
    // KWin does not offer this; its script reports the app in front instead.
    let _windows: Option<Windows> = globals.bind(&qh, 1..=3, ()).ok();
    let mut state = State {
        filter: Filter::default(),
        store,
        front,
        device: None,
        offer: None,
        finished: false,
        key_v: KEY_V,
    };
    // What is on the clipboard already was copied before the user turned this on.
    state.device = Some(manager.get_data_device(&seat, &qh, ()));
    let quiet = state.store.clone();
    state.store = Arc::new(|_, _, _| {});
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    state.store = quiet;

    while !state.finished {
        queue.dispatch_pending(&mut state)?;
        for order in orders.try_iter() {
            match order {
                Order::Offer { mime, data } => {
                    let source = manager.create_data_source(
                        &qh,
                        Content { mime: mime.clone(), data: Arc::new(data) },
                    );
                    offer_types(&mime).iter().for_each(|t| source.offer((*t).into()));
                    if let Some(device) = &state.device {
                        device.set_selection(Some(&source));
                    }
                }
                Order::Paste { terminal } => {
                    match &input {
                        Some(Input::Kde(fake)) => press(fake, state.key_v, terminal),
                        Some(Input::Virtual(keyboard)) => press_virtual(keyboard, terminal),
                        None => {}
                    }
                }
            }
        }
        conn.flush()?;
        let Some(guard) = queue.prepare_read() else { continue };
        let fd = guard.connection_fd();
        let mut fds =
            [PollFd::new(&fd, PollFlags::IN), PollFd::new(&wake, PollFlags::IN)];
        match poll(&mut fds, None) {
            Err(rustix::io::Errno::INTR) => continue,
            other => other?,
        };
        let (from_desktop, from_us) = (!fds[0].revents().is_empty(), !fds[1].revents().is_empty());
        if from_desktop {
            guard.read()?;
        } else {
            drop(guard);
        }
        if from_us {
            // One order is one byte, but any number may be waiting.
            let _ = wake.read(&mut [0; 64])?;
        }
    }
    anyhow::bail!("the desktop stopped sharing the clipboard")
}

/// The names under which apps look for this content.
fn offer_types(mime: &str) -> Vec<&str> {
    let mut types = match mime {
        "text/plain" => vec!["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"],
        other => vec![other],
    };
    types.push(OURS);
    types
}

fn press(input: &OrgKdeKwinFakeInput, v: u32, terminal: bool) {
    let mut keys = vec![KEY_LEFTCTRL];
    if terminal {
        keys.push(KEY_LEFTSHIFT);
    }
    keys.push(v);
    keys.iter().for_each(|k| input.keyboard_key(*k, 1));
    keys.iter().rev().for_each(|k| input.keyboard_key(*k, 0));
}

/// This keyboard brings its own layout, so V is always in the same place.
fn set_layout(keyboard: &VirtualKeyboard) -> Result<()> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap = xkb::Keymap::new_from_names(&context, "", "", "us", "", None, 0)
        .context("no US keyboard layout")?
        .get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
    let file = rustix::fs::memfd_create("keymap", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = File::from(file);
    file.write_all(keymap.as_bytes())?;
    file.write_all(&[0])?;
    keyboard.keymap(1, file.as_fd(), keymap.len() as u32 + 1);
    Ok(())
}

fn press_virtual(keyboard: &VirtualKeyboard, terminal: bool) {
    let (shift, control) = (1, 4);
    let held = if terminal { control | shift } else { control };
    let mut keys = vec![KEY_LEFTCTRL];
    if terminal {
        keys.push(KEY_LEFTSHIFT);
    }
    keys.iter().for_each(|k| keyboard.key(0, *k, 1));
    // Unlike with a real keyboard, the desktop does not work these out itself.
    keyboard.modifiers(held, 0, 0, 0);
    keyboard.key(1, KEY_V, 1);
    keyboard.key(2, KEY_V, 0);
    keys.iter().rev().for_each(|k| keyboard.key(3, *k, 0));
    keyboard.modifiers(0, 0, 0, 0);
}

/// Where V is on the user's keyboard layout; not all of them have it in the same place.
fn find_v(keymap: &str) -> Option<u32> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let format = xkb::KEYMAP_FORMAT_TEXT_V1;
    let keymap =
        xkb::Keymap::new_from_string(&context, keymap.into(), format, xkb::KEYMAP_COMPILE_NO_FLAGS)?;
    let (first, last) = (keymap.min_keycode().raw(), keymap.max_keycode().raw());
    (0..keymap.num_layouts()).find_map(|layout| {
        (first..=last).find(|code| {
            let symbols = keymap.key_get_syms_by_level(xkb::Keycode::new(*code), layout, 0);
            symbols == [xkb::Keysym::v]
        })
    })
    // Keymaps count from 8 for historical reasons.
    .and_then(|code| code.checked_sub(8))
}

/// Reads until the end, unless the app is too slow or the content too big.
fn read_all(from: OwnedFd) -> Option<Vec<u8>> {
    let end = Instant::now() + READ_TIMEOUT;
    let mut file = File::from(from);
    let (mut data, mut chunk) = (Vec::new(), vec![0; 64 * 1024]);
    loop {
        let left = end.checked_duration_since(Instant::now())?;
        let wait = Timespec { tv_sec: left.as_secs() as _, tv_nsec: left.subsec_nanos() as _ };
        if poll(&mut [PollFd::new(&file, PollFlags::IN)], Some(&wait)).ok()? == 0 {
            return None;
        }
        match file.read(&mut chunk).ok()? {
            0 => return Some(data).filter(|d| !d.is_empty()),
            n if data.len() + n > MAX_BYTES => return None,
            n => data.extend_from_slice(&chunk[..n]),
        }
    }
}

impl State {
    /// The app is no longer in front. Another may have taken its place already.
    fn leave(&self, app: &str) {
        let mut front = self.front.lock().unwrap();
        if *front == app {
            front.clear();
        }
    }

    fn selection(&mut self, offer: Option<Offer>) {
        if let Some(old) = std::mem::replace(&mut self.offer, offer) {
            old.destroy();
        }
        let Some(offer) = &self.offer else {
            self.filter.cleared(Instant::now());
            return;
        };
        let types = offer.data::<Types>().map(|t| t.lock().unwrap().clone()).unwrap_or_default();
        let Some(Wanted { ask, store }) = self.filter.offered(&types, Instant::now()) else { return };
        let Ok((from, to)) = pipe_with(PipeFlags::CLOEXEC) else { return };
        offer.receive(ask, to.as_fd());
        drop(to);
        let keep = self.store.clone();
        // Asked now, because another app may be in front once a slow one has answered.
        let app = self.front.lock().unwrap().clone();
        // The app may take its time, so the desktop must not wait for it here.
        std::thread::spawn(move || {
            if let Some(data) = read_all(from) {
                keep(store, app, data);
            }
        });
    }
}

impl Dispatch<Device, ()> for State {
    fn event(s: &mut Self, _: &Device, event: device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            device::Event::Selection { id } => s.selection(id),
            // Text that is only selected with the mouse is not a copy.
            device::Event::PrimarySelection { id: Some(offer) } => offer.destroy(),
            device::Event::Finished => s.finished = true,
            _ => {}
        }
    }
    event_created_child!(State, Device, [device::EVT_DATA_OFFER_OPCODE => (Offer, Types::default())]);
}

impl Dispatch<Windows, ()> for State {
    fn event(_: &mut Self, _: &Windows, _: windows::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    event_created_child!(State, Windows, [windows::EVT_TOPLEVEL_OPCODE => (Window, Mutex::default())]);
}

impl Dispatch<Window, Mutex<WindowState>> for State {
    fn event(s: &mut Self, w: &Window, event: window::Event, known: &Mutex<WindowState>, _: &Connection, _: &QueueHandle<Self>) {
        let mut known = known.lock().unwrap();
        match event {
            window::Event::AppId { app_id } => known.app = app_id,
            window::Event::State { state } => {
                let activated = window::State::Activated as u32;
                let active = state.chunks_exact(4).any(|c| c == activated.to_ne_bytes());
                if known.active && !active {
                    s.leave(&known.app);
                }
                known.active = active;
            }
            window::Event::Done if known.active => *s.front.lock().unwrap() = known.app.clone(),
            window::Event::Closed => {
                if known.active {
                    s.leave(&known.app);
                }
                w.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<Offer, Types> for State {
    fn event(_: &mut Self, _: &Offer, event: offer::Event, types: &Types, _: &Connection, _: &QueueHandle<Self>) {
        if let offer::Event::Offer { mime_type } = event {
            types.lock().unwrap().push(mime_type);
        }
    }
}

impl Dispatch<Source, Content> for State {
    fn event(_: &mut Self, s: &Source, event: source::Event, content: &Content, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            source::Event::Send { mime_type, fd } if mime_type != OURS => {
                debug_assert!(offer_types(&content.mime).contains(&mime_type.as_str()));
                let data = content.data.clone();
                // A slow reader must not hold up the clipboard.
                std::thread::spawn(move || File::from(fd).write_all(&data));
            }
            source::Event::Cancelled => s.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = event {
            if c.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(s: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_keyboard::Event::Keymap { fd, size, .. } = event {
            let mut text = vec![0; size as usize];
            if File::from(fd).read_exact_at(&mut text, 0).is_ok() {
                let text = String::from_utf8_lossy(&text);
                s.key_v = find_v(text.trim_end_matches('\0')).unwrap_or(KEY_V);
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<Manager, ()> for State {
    fn event(_: &mut Self, _: &Manager, _: <Manager as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<VirtualKeyboards, ()> for State {
    fn event(_: &mut Self, _: &VirtualKeyboards, _: <VirtualKeyboards as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<VirtualKeyboard, ()> for State {
    fn event(_: &mut Self, _: &VirtualKeyboard, _: <VirtualKeyboard as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<OrgKdeKwinFakeInput, ()> for State {
    fn event(_: &mut Self, _: &OrgKdeKwinFakeInput, _: <OrgKdeKwinFakeInput as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_v_on_other_layouts() {
        let layout = |name: &str| {
            let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
            let (name, variant) = name.split_once(' ').unwrap_or((name, ""));
            let map = xkb::Keymap::new_from_names(&context, "", "", name, variant, None, 0).unwrap();
            map.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
        };
        assert_eq!(find_v(&layout("us")), Some(KEY_V));
        // Dvorak has it where English keyboards have the full stop.
        assert_eq!(find_v(&layout("us dvorak")), Some(52));
        // Russian has no V, but the English layout beside it does.
        assert_eq!(find_v(&layout("ru,us")), Some(KEY_V));
        assert_eq!(find_v("nonsense"), None);
    }

    #[test]
    fn reading_stops_at_the_limit() {
        let (from, to) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        std::thread::spawn(move || File::from(to).write_all(&vec![1; MAX_BYTES + 1]));
        assert!(read_all(from).is_none());
        let (from, to) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        std::thread::spawn(move || File::from(to).write_all(b"hello"));
        assert_eq!(read_all(from).unwrap(), b"hello");
    }
}
