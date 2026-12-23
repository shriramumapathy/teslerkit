//! The adapter for KDE Plasma. Does what the extension does on GNOME: watches the clipboard,
//! opens the panel on the hotkey, keeps it on top, and pastes.
mod filter;
mod wayland;

use anyhow::{Context, Result};
use std::{
    fs,
    io::Write,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use wayland::{Front, Order};
use zbus::{
    blocking::{connection::Builder, Connection, Proxy},
    blocking::fdo::DBusProxy,
    fdo::RequestNameFlags,
    interface,
    zvariant::OwnedObjectPath,
};

type Address = (&'static str, &'static str, &'static str);
const DAEMON: Address = ("dev.teslerkit.Daemon", "/dev/teslerkit/Daemon", "dev.teslerkit.Daemon1");
const PANEL: Address =
    ("dev.teslerkit.Panel", "/dev/teslerkit/Panel", "org.freedesktop.Application");
const KWIN: Address = ("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting");
const SHORTCUTS: Address =
    ("org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel");
const SCRIPT: &str = "teslerkit";
/// Component, action, and both again as the user sees them in System Settings
const ACTION: [&str; 4] = ["dev.teslerkit.Panel", "toggle-panel", "TeslerKit", "Open or close TeslerKit"];
/// Qt's number for Meta+Shift+C
const DEFAULT_KEYS: i32 = 0x1000_0000 | 0x0200_0000 | 'C' as i32;
const TERMINALS: [&str; 10] = [
    "terminal", "console", "konsole", "yakuake", "ptyxis", "kitty", "alacritty", "foot", "wezterm",
    "ghostty",
];

struct Watcher {
    front: Front,
}

#[interface(name = "dev.teslerkit.Watcher1")]
impl Watcher {
    /// Called by the script inside KWin.
    fn window_activated(&self, app: String) {
        *self.front.lock().unwrap() = app;
    }
}

fn proxy(conn: &Connection, (name, path, interface): Address) -> zbus::Result<Proxy<'static>> {
    Proxy::new(conn, name, path, interface)
}

fn is_panel(app: &str) -> bool {
    app.eq_ignore_ascii_case(PANEL.0)
}

fn is_terminal(app: &str) -> bool {
    let app = app.to_lowercase();
    TERMINALS.iter().any(|t| app.contains(t))
}

/// When KDE's own clipboard manager last started.
type Started = Arc<Mutex<Option<Instant>>>;
const KLIPPER: &str = "org.kde.klipper";
/// On starting, it puts back the last copy of the previous session, and nothing marks that as
/// old. It may be from a blocked app or a password manager, so copies made then are not stored.
const RESTORE_TIME: Duration = Duration::from_secs(5);
/// How long after logging in it may still be starting.
const LOGIN_TIME: Duration = Duration::from_secs(60);

fn may_be_restored(started: &Started) -> bool {
    started.lock().unwrap().is_some_and(|t| t.elapsed() < RESTORE_TIME)
}

fn follow_klipper(conn: &Connection, started: &Started) -> Result<()> {
    let bus = DBusProxy::new(conn)?;
    let changes = bus.receive_name_owner_changed_with_args(&[(0, KLIPPER)])?;
    if bus.name_has_owner(KLIPPER.try_into()?)? {
        *started.lock().unwrap() = Some(Instant::now());
    }
    for change in changes {
        if change.args()?.new_owner().is_some() {
            *started.lock().unwrap() = Some(Instant::now());
        }
    }
    Ok(())
}

/// Waits until the panel has gone and another window is in front.
fn wait_for_target(front: &Front) -> Option<String> {
    let mut last = None;
    for _ in 0..25 {
        thread::sleep(Duration::from_millis(40));
        let app = front.lock().unwrap().clone();
        if app.is_empty() || is_panel(&app) {
            last = None;
        } else if last.as_ref() == Some(&app) {
            // It held for one more moment, so the app is ready to receive keys.
            return last;
        } else {
            last = Some(app);
        }
    }
    None
}

/// Puts items on the clipboard when the panel asks for it.
fn serve_items(conn: &Connection, front: &Front, send: impl Fn(Order)) -> Result<()> {
    let daemon = proxy(conn, DAEMON)?;
    for signal in daemon.receive_signal("Activated")? {
        let (id, paste): (i64, bool) = signal.body().deserialize()?;
        let (mime, data) = match daemon.call::<_, _, (String, Vec<u8>)>("GetItem", &(id,)) {
            Ok(item) => item,
            Err(e) => {
                eprintln!("Could not read item {id}: {e}");
                continue;
            }
        };
        send(Order::Offer { mime, data });
        if let Some(app) = paste.then(|| wait_for_target(front)).flatten() {
            send(Order::Paste { terminal: is_terminal(&app) });
        }
    }
    Ok(())
}

/// Registers the hotkey, which then appears in System Settings, and opens the panel with it.
fn serve_shortcut(conn: &Connection) -> Result<()> {
    let keys = proxy(conn, SHORTCUTS)?;
    let action = ACTION.to_vec();
    keys.call::<_, _, ()>("doRegister", &(&action,))?;
    let (present, is_default) = (2u32, 8u32);
    let _: Vec<i32> = keys.call("setShortcut", &(&action, vec![DEFAULT_KEYS], is_default))?;
    // If the user has chosen another shortcut, that one is kept.
    let _: Vec<i32> = keys.call("setShortcut", &(&action, vec![DEFAULT_KEYS], present))?;
    let path: OwnedObjectPath = keys.call("getComponent", &(ACTION[0],))?;
    let component = Proxy::new(conn, SHORTCUTS.0, path, "org.kde.kglobalaccel.Component")?;
    let panel = proxy(conn, PANEL)?;
    let nothing = std::collections::HashMap::<String, zbus::zvariant::Value>::new();
    for _press in component.receive_signal("globalShortcutPressed")? {
        if let Err(e) = panel.call::<_, _, ()>("Activate", &(&nothing,)) {
            eprintln!("Could not open the panel: {e}");
        }
    }
    Ok(())
}

fn load_script(conn: &Connection) -> Result<()> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("no runtime folder")?);
    let dir = runtime.join("teslerkit");
    fs::create_dir_all(&dir)?;
    let file = dir.join("kwin.js");
    fs::write(&file, include_str!("kwin.js"))?;
    let kwin = proxy(conn, KWIN)?;
    // One from an earlier run may still be there.
    let _: bool = kwin.call("unloadScript", &(SCRIPT,))?;
    let number: i32 = kwin.call("loadScript", &(file.to_string_lossy().as_ref(), SCRIPT))?;
    anyhow::ensure!(number >= 0, "KWin did not accept the script");
    Ok(kwin.call("start", &())?)
}

fn main() -> Result<()> {
    let front = Front::default();
    let conn = Builder::session()?
        .serve_at("/dev/teslerkit/Watcher", Watcher { front: front.clone() })?
        .build()?;
    // Two of these would store and paste everything twice.
    conn.request_name_with_flags("dev.teslerkit.Watcher", RequestNameFlags::DoNotQueue.into())
        .context("TeslerKit is already connected to this desktop")?;

    let (orders, inbox) = mpsc::channel();
    let (wake, woken) = UnixStream::pair()?;
    let send = move |order| {
        let _ = orders.send(order);
        let _ = (&wake).write_all(&[0]);
    };
    let c = conn.clone();
    let f = front.clone();
    helper("items", move || serve_items(&c, &f, send));
    let c = conn.clone();
    helper("shortcut", move || serve_shortcut(&c));
    if let Err(e) = load_script(&conn) {
        eprintln!("The panel will not stay on top: {e:#}");
    }

    let launched = Instant::now();
    let started = Started::default();
    let (c, s) = (conn.clone(), started.clone());
    helper("clipboard manager", move || follow_klipper(&c, &s));

    let daemon = proxy(&conn, DAEMON)?;
    let store = move |mime: String, app: String, data: Vec<u8>| {
        // It might put the copy back just before it announces itself.
        if launched.elapsed() < LOGIN_TIME && started.lock().unwrap().is_none() {
            thread::sleep(Duration::from_secs(1));
        }
        if may_be_restored(&started) {
            return;
        }
        if let Err(e) = daemon.call::<_, _, i64>("AddItem", &(mime, app, data)) {
            eprintln!("Could not store a copy: {e}");
        }
    };
    wayland::run(Arc::new(store), front, inbox, woken)
}

/// One part failing must be visible, but must not take the others down.
fn helper(name: &'static str, run: impl FnOnce() -> Result<()> + Send + 'static) {
    thread::spawn(move || {
        if let Err(e) = run() {
            eprintln!("The {name} part stopped: {e:#}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_apps() {
        assert!(is_panel("dev.teslerkit.panel") && !is_panel("org.kde.kate"));
        assert!(is_terminal("org.kde.konsole") && !is_terminal("org.kde.kate"));
    }

    #[test]
    fn ignores_copies_only_while_klipper_starts() {
        let started = Started::default();
        assert!(!may_be_restored(&started));
        *started.lock().unwrap() = Some(Instant::now());
        assert!(may_be_restored(&started));
        *started.lock().unwrap() = Instant::now().checked_sub(RESTORE_TIME);
        assert!(!may_be_restored(&started));
    }

    #[test]
    fn waits_until_the_panel_is_gone() {
        let front = Front::new(Mutex::new("dev.teslerkit.Panel".into()));
        let f = front.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            *f.lock().unwrap() = "kate".into();
        });
        assert_eq!(wait_for_target(&front).as_deref(), Some("kate"));
        *front.lock().unwrap() = String::new();
        assert_eq!(wait_for_target(&front), None);
    }
}
