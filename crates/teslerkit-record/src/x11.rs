//! Choosing what to capture on X11, where the desktop has no dialog for it.
use crate::desktop::StopFlag;
use anyhow::{Context, Result};
use std::{
    ffi::{c_int, c_void},
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{
        randr::ConnectionExt as _,
        xproto::{ConnectionExt as _, *},
        Event,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    CURRENT_TIME, NONE,
};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST_STACKING, _NET_FRAME_EXTENTS, _GTK_FRAME_EXTENTS, _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DESKTOP, _NET_WM_WINDOW_TYPE_DOCK,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    fn between((ax, ay): (i32, i32), (bx, by): (i32, i32)) -> Self {
        Self { x: ax.min(bx), y: ay.min(by), width: (ax - bx).abs() + 1, height: (ay - by).abs() + 1 }
    }

    fn contains(self, (x, y): (i32, i32)) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }

    /// The part that is on the screen, if any.
    fn within(self, other: Self) -> Option<Self> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let width = (self.x + self.width).min(other.x + other.width) - x;
        let height = (self.y + self.height).min(other.y + other.height) - y;
        (width > 1 && height > 1).then_some(Self { x, y, width, height })
    }

    fn grown(self, [left, right, top, bottom]: [i32; 4]) -> Self {
        Self {
            x: self.x - left,
            y: self.y - top,
            width: self.width + left + right,
            height: self.height + top + bottom,
        }
    }
}

pub struct Picked {
    /// Where it is on the screen
    pub area: Area,
    /// Set if the user clicked a window
    pub window: Option<PickedWindow>,
}

#[derive(Clone, Copy)]
pub struct PickedWindow {
    pub id: u32,
    /// The part of the window without the shadow that some apps draw around themselves
    pub inside: Area,
}

/// A movement shorter than this is a click.
const DRAG: i32 = 6;
const LINE: i32 = 3;
const LINE_COLOUR: u32 = 0x35_84e4;
/// The number of the crosshair in X11's cursor font
const CROSSHAIR: u16 = 34;
const KEY_ESCAPE: u32 = 0xff1b;
const KEYS_ENTER: [u32; 2] = [0xff0d, 0xff8d];

struct Picker {
    conn: RustConnection,
    root: Window,
    whole: Area,
    atoms: Atoms,
}

fn connect() -> Result<Picker> {
    let (conn, screen) = RustConnection::connect(None).context("no X11 desktop")?;
    let screen = &conn.setup().roots[screen];
    let whole = Area {
        x: 0,
        y: 0,
        width: screen.width_in_pixels.into(),
        height: screen.height_in_pixels.into(),
    };
    let root = screen.root;
    let atoms = Atoms::new(&conn)?.reply()?;
    Ok(Picker { conn, root, whole, atoms })
}

/// Ends the recording when the recorded window is closed, as the desktops do on Wayland.
pub fn stop_when_closed(window: u32, stop: StopFlag) {
    thread::spawn(move || {
        let Ok(p) = connect() else { return };
        while p.conn.get_geometry(window).is_ok_and(|c| c.reply().is_ok()) {
            thread::sleep(Duration::from_millis(200));
        }
        stop.set();
    });
}

/// GStreamer reads the screen through Xlib, which by default ends the whole program on any
/// error, even when a window it reads is only minimised. Errors are ignored instead: the last
/// picture then stays until there is a new one.
pub fn survive_errors() {
    type Handler = extern "C" fn(*mut c_void, *mut c_void) -> c_int;
    #[link(name = "X11")]
    extern "C" {
        fn XSetErrorHandler(handler: Handler) -> *mut c_void;
    }
    extern "C" fn ignore(_display: *mut c_void, _error: *mut c_void) -> c_int {
        0
    }
    // Safe: the handler has the type that Xlib asks for, and touches nothing.
    unsafe { XSetErrorHandler(ignore) };
}

/// Lets the user drag over an area, click a window, or press Enter for the whole screen.
/// Returns None if they cancel.
pub fn pick() -> Result<Option<Picked>> {
    let p = connect()?;
    let font = p.conn.generate_id()?;
    p.conn.open_font(font, b"cursor")?;
    let cursor = p.conn.generate_id()?;
    p.conn.create_glyph_cursor(cursor, font, font, CROSSHAIR, CROSSHAIR + 1, 0, 0, 0, u16::MAX, u16::MAX, u16::MAX)?;
    p.grab(cursor)?;
    let lines = p.lines()?;
    let picked = p.wait(&lines);
    for line in lines {
        p.conn.destroy_window(line)?;
    }
    p.conn.ungrab_pointer(CURRENT_TIME)?;
    p.conn.ungrab_keyboard(CURRENT_TIME)?;
    p.conn.sync()?;
    picked
}

impl Picker {
    /// Whatever was clicked to get here may hold the mouse for another moment.
    fn grab(&self, cursor: Cursor) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(2);
        let mode = GrabMode::ASYNC;
        let events = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        loop {
            let mouse = self
                .conn
                .grab_pointer(false, self.root, events, mode, mode, NONE, cursor, CURRENT_TIME)?
                .reply()?;
            let keys = self.conn.grab_keyboard(false, self.root, CURRENT_TIME, mode, mode)?.reply()?;
            if (mouse.status, keys.status) == (GrabStatus::SUCCESS, GrabStatus::SUCCESS) {
                return Ok(());
            }
            anyhow::ensure!(Instant::now() < end, "another program is using the mouse");
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// The four sides of the frame around the chosen area. Not shown yet.
    fn lines(&self) -> Result<Vec<Window>> {
        let look = CreateWindowAux::new().override_redirect(1).background_pixel(LINE_COLOUR);
        (0..4)
            .map(|_| {
                let id = self.conn.generate_id()?;
                self.conn.create_window(0, id, self.root, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, 0, &look)?;
                Ok(id)
            })
            .collect()
    }

    fn draw(&self, lines: &[Window], a: Area) -> Result<()> {
        let (wide, high) = (a.width + 2 * LINE, a.height);
        let sides = [
            (a.x - LINE, a.y - LINE, wide, LINE),
            (a.x - LINE, a.y + a.height, wide, LINE),
            (a.x - LINE, a.y, LINE, high),
            (a.x + a.width, a.y, LINE, high),
        ];
        for (line, (x, y, width, height)) in lines.iter().zip(sides) {
            let place = ConfigureWindowAux::new()
                .x(x)
                .y(y)
                .width(width as u32)
                .height(height as u32)
                .stack_mode(StackMode::ABOVE);
            self.conn.configure_window(*line, &place)?;
            self.conn.map_window(*line)?;
        }
        Ok(self.conn.flush()?)
    }

    fn wait(&self, lines: &[Window]) -> Result<Option<Picked>> {
        let mut start: Option<(i32, i32)> = None;
        let mut dragging = false;
        loop {
            match self.conn.wait_for_event()? {
                Event::KeyPress(e) => {
                    let map = self.conn.get_keyboard_mapping(e.detail, 1)?.reply()?;
                    let key = map.keysyms.first().copied().unwrap_or_default();
                    if key == KEY_ESCAPE {
                        return Ok(None);
                    }
                    if KEYS_ENTER.contains(&key) {
                        let area = self.monitor_at((e.root_x.into(), e.root_y.into()))?;
                        return Ok(Some(Picked { area, window: None }));
                    }
                }
                Event::ButtonPress(e) if e.detail == 1 => start = Some((e.root_x.into(), e.root_y.into())),
                // The other mouse buttons cancel, but the wheel does nothing.
                Event::ButtonPress(e) if e.detail < 4 => return Ok(None),
                Event::MotionNotify(e) => {
                    let Some(from) = start else { continue };
                    let to: (i32, i32) = (e.root_x.into(), e.root_y.into());
                    dragging |= (to.0 - from.0).abs().max((to.1 - from.1).abs()) >= DRAG;
                    if dragging {
                        self.draw(lines, Area::between(from, to))?;
                    }
                }
                Event::ButtonRelease(e) if e.detail == 1 => {
                    let Some(from) = start.take() else { continue };
                    if !dragging {
                        return self.window_at(from).map(Some);
                    }
                    let area = Area::between(from, (e.root_x.into(), e.root_y.into()));
                    return Ok(area.within(self.whole).map(|area| Picked { area, window: None }));
                }
                _ => {}
            }
        }
    }

    fn numbers(&self, window: Window, name: Atom) -> Vec<u32> {
        let Ok(cookie) = self.conn.get_property(false, window, name, AtomEnum::ANY, 0, 65536) else {
            return Vec::new();
        };
        cookie.reply().ok().and_then(|r| Some(r.value32()?.collect())).unwrap_or_default()
    }

    /// How far something reaches on the left, right, top and bottom.
    fn extents(&self, window: Window, name: Atom) -> [i32; 4] {
        let found: Option<[u32; 4]> = self.numbers(window, name).try_into().ok();
        found.unwrap_or_default().map(|n| n.min(1000) as i32)
    }

    fn place(&self, window: Window) -> Result<Area> {
        let size = self.conn.get_geometry(window)?.reply()?;
        let at = self.conn.translate_coordinates(window, self.root, 0, 0)?.reply()?;
        Ok(Area {
            x: at.dst_x.into(),
            y: at.dst_y.into(),
            width: size.width.into(),
            height: size.height.into(),
        })
    }

    /// The top window there. The desktop itself and its panels stand for the whole screen.
    fn window_at(&self, point: (i32, i32)) -> Result<Picked> {
        let not_apps = [self.atoms._NET_WM_WINDOW_TYPE_DESKTOP, self.atoms._NET_WM_WINDOW_TYPE_DOCK];
        for id in self.numbers(self.root, self.atoms._NET_CLIENT_LIST_STACKING).into_iter().rev() {
            // Windows may close, or be on another workspace.
            let shown = self.conn.get_window_attributes(id)?.reply().is_ok_and(|a| a.map_state == MapState::VIEWABLE);
            let Some(place) = shown.then(|| self.place(id).ok()).flatten() else { continue };
            let shadow = self.extents(id, self.atoms._GTK_FRAME_EXTENTS);
            let visible = place.grown(shadow.map(|n| -n));
            let framed = visible.grown(self.extents(id, self.atoms._NET_FRAME_EXTENTS));
            if !framed.contains(point) {
                continue;
            }
            if self.numbers(id, self.atoms._NET_WM_WINDOW_TYPE).iter().any(|t| not_apps.contains(t)) {
                break;
            }
            if let Some(area) = framed.within(self.whole) {
                let inside = Area { x: shadow[0], y: shadow[2], ..visible };
                return Ok(Picked { area, window: Some(PickedWindow { id, inside }) });
            }
        }
        Ok(Picked { area: self.monitor_at(point)?, window: None })
    }

    fn monitor_at(&self, point: (i32, i32)) -> Result<Area> {
        let monitors = self.conn.randr_get_monitors(self.root, true).ok().and_then(|c| c.reply().ok());
        let areas = monitors.into_iter().flat_map(|m| m.monitors).map(|m| Area {
            x: m.x.into(),
            y: m.y.into(),
            width: m.width.into(),
            height: m.height.into(),
        });
        Ok(areas.into_iter().find(|a| a.contains(point)).and_then(|a| a.within(self.whole)).unwrap_or(self.whole))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_fit_the_screen() {
        let screen = Area { x: 0, y: 0, width: 100, height: 80 };
        let a = Area::between((90, 70), (120, 10));
        assert_eq!(a, Area { x: 90, y: 10, width: 31, height: 61 });
        assert_eq!(a.within(screen), Some(Area { x: 90, y: 10, width: 10, height: 61 }));
        assert_eq!(Area::between((5, 5), (5, 50)).within(screen), None);
        assert_eq!(screen.grown([-10, -10, -5, -15]), Area { x: 10, y: 5, width: 80, height: 60 });
        assert!(screen.contains((0, 79)) && !screen.contains((0, 80)));
    }
}
