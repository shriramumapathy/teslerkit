//! The adapter for KDE Plasma, Sway and Hyprland. Does what the extension does on GNOME: watches
//! the clipboard, opens the panel on the hotkey, keeps it on top, and pastes.
mod filter;
mod kde;
mod wayland;
mod wm;

use anyhow::{Context, Result};
use std::{
    io::Write,
    os::unix::net::UnixStream,
    sync::{mpsc, Arc},
    thread,
    time::Duration,
};
use wayland::{Front, Order};
use zbus::{
    blocking::{connection::Builder, Connection, Proxy},
    fdo::RequestNameFlags,
    interface,
};

type Address = (&'static str, &'static str, &'static str);
const DAEMON: Address = ("dev.teslerkit.Daemon", "/dev/teslerkit/Daemon", "dev.teslerkit.Daemon1");
const PANEL: Address =
    ("dev.teslerkit.Panel", "/dev/teslerkit/Panel", "org.freedesktop.Application");
const TERMINALS: [&str; 10] = [
    "terminal", "console", "konsole", "yakuake", "ptyxis", "kitty", "alacritty", "foot", "wezterm",
    "ghostty",
];

struct Watcher {
    front: Front,
    /// Only on Sway and Hyprland. KDE has a service for this, which the panel asks directly.
    shortcut: Option<Arc<wm::Shortcut>>,
}

#[interface(name = "dev.teslerkit.Watcher1")]
impl Watcher {
    /// Called by the script inside KWin.
    fn window_activated(&self, app: String) {
        *self.front.lock().unwrap() = app;
    }

    /// The hotkey in GTK's notation, or nothing if none is set.
    fn shortcut(&self) -> String {
        self.shortcut.as_ref().and_then(|s| s.current()).unwrap_or_default()
    }

    /// Returns false if the keys already do something else.
    fn set_shortcut(&self, keys: &str) -> bool {
        self.shortcut.as_ref().is_some_and(|s| s.change(keys))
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

/// The hotkey: opens the panel, or closes it.
fn toggle_panel(conn: &Connection) -> zbus::Result<()> {
    let nothing = std::collections::HashMap::<String, zbus::zvariant::Value>::new();
    proxy(conn, PANEL)?.call("Activate", &(nothing,))
}

fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        None => watch(),
        Some("--toggle") => Ok(toggle_panel(&Connection::session()?)?),
        Some(_) => anyhow::bail!("usage: teslerkit-watcher [--toggle]"),
    }
}

fn watch() -> Result<()> {
    let front = Front::default();
    let desktop = wm::Wm::detect();
    let shortcut = desktop.clone().map(|wm| Arc::new(wm::Shortcut::new(wm)));
    let conn = Builder::session()?
        .serve_at("/dev/teslerkit/Watcher", Watcher { front: front.clone(), shortcut: shortcut.clone() })?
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
    let (c, f) = (conn.clone(), front.clone());
    helper("items", move || serve_items(&c, &f, send));

    let mut klipper = None;
    if let Some(shortcut) = shortcut {
        share_environment(&conn)?;
        helper("desktop", move || shortcut.serve());
    } else {
        let c = conn.clone();
        helper("shortcut", move || kde::serve_shortcut(&c));
        if let Err(e) = kde::load_script(&conn) {
            eprintln!("The panel will not stay on top: {e:#}");
        }
        klipper = Some(kde::Klipper::follow(&conn));
    }

    let daemon = proxy(&conn, DAEMON)?;
    let store = move |mime: String, app: String, data: Vec<u8>| {
        if klipper.as_ref().is_some_and(|k| k.may_have_restored()) {
            return;
        }
        if let Err(e) = daemon.call::<_, _, i64>("AddItem", &(mime, app, data)) {
            eprintln!("Could not store a copy: {e}");
        }
    };
    wayland::run(Arc::new(store), front, inbox, woken)
}

/// Sway and Hyprland do not tell D-Bus where the desktop is, and D-Bus starts the panel.
fn share_environment(conn: &Connection) -> Result<()> {
    let names =
        ["WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "SWAYSOCK", "HYPRLAND_INSTANCE_SIGNATURE"];
    let known: std::collections::HashMap<&str, String> =
        names.iter().filter_map(|n| Some((*n, std::env::var(n).ok()?))).collect();
    let bus = ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
    Ok(proxy(conn, bus)?.call("UpdateActivationEnvironment", &(known,))?)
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
    use std::sync::Mutex;

    #[test]
    fn recognises_apps() {
        assert!(is_panel("dev.teslerkit.panel") && !is_panel("org.kde.kate"));
        assert!(is_terminal("org.kde.konsole") && !is_terminal("org.kde.kate"));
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
