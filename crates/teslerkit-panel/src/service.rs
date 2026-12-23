//! Everything the panel asks of other processes.
use gtk::{gio, glib, glib::translate::FromGlib, prelude::*};
use std::{os::unix::process::CommandExt, process::Command};

pub const EXTENSION: &str = "teslerkit@teslerkit.dev";

/// (id, mime, preview, app, created, pinned)
pub type Row = (i64, String, String, String, i64, bool);

fn invoke(
    (name, path, interface): (&str, &str, &str),
    method: &str,
    args: Option<glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?.call_sync(
        Some(name),
        path,
        interface,
        method,
        args.as_ref(),
        None,
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
    )
}

const DAEMON: (&str, &str, &str) =
    ("dev.teslerkit.Daemon", "/dev/teslerkit/Daemon", "dev.teslerkit.Daemon1");
const EXTENSIONS: (&str, &str, &str) = (
    "org.gnome.Shell.Extensions",
    "/org/gnome/Shell/Extensions",
    "org.gnome.Shell.Extensions",
);

/// For calls whose only result is that they worked.
pub fn send(method: &str, args: Option<glib::Variant>) -> Result<(), glib::Error> {
    invoke(DAEMON, method, args).map(|_| ())
}

/// Lists a file in the history and returns its id.
pub fn add_file(path: &str, label: &str) -> Option<i64> {
    invoke(DAEMON, "AddFile", Some((path, label).to_variant())).ok()?.child_value(0).get()
}

pub fn list(query: &str, limit: u32) -> Result<Vec<Row>, glib::Error> {
    let reply = invoke(DAEMON, "List", Some((query, limit).to_variant()))?;
    Ok(reply.child_value(0).get().unwrap_or_default())
}

pub fn content(id: i64) -> Option<glib::Bytes> {
    let reply = invoke(DAEMON, "GetItem", Some((id,).to_variant())).ok()?;
    (reply.type_().as_str() == "(say)").then(|| reply.child_value(1).data_as_bytes())
}

const RECORDER: (&str, &str, &str) =
    ("dev.teslerkit.Recorder", "/dev/teslerkit/Recorder", "dev.teslerkit.Recorder1");

fn is_running(name: &str) -> bool {
    let bus = ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
    invoke(bus, "NameHasOwner", Some((name,).to_variant()))
        .is_ok_and(|v| v.child_value(0).get().unwrap_or(false))
}

pub fn is_recording() -> bool {
    is_running(RECORDER.0)
}

pub fn stop_recording() -> Result<(), glib::Error> {
    invoke(RECORDER, "Stop", None).map(|_| ())
}

/// What the history stores for a recording: its location.
pub const FILE: &str = "text/uri-list";

#[derive(Default)]
pub struct Settings {
    pub paused: bool,
    pub keep: u32,
    pub excluded: Vec<String>,
}

pub fn settings() -> Result<Settings, glib::Error> {
    let (paused, keep, excluded) =
        invoke(DAEMON, "GetSettings", None)?.get().unwrap_or_default();
    Ok(Settings { paused, keep, excluded })
}

/// Calls back whenever the history changes, until the result is dropped.
pub fn on_changed(f: impl Fn() + 'static) -> Option<gio::SignalSubscription> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    Some(bus.subscribe_to_signal(
        Some(DAEMON.0),
        Some(DAEMON.2),
        Some("Changed"),
        Some(DAEMON.1),
        None,
        gio::DBusSignalFlags::NONE,
        move |_| f(),
    ))
}

/// Whether the part that connects to the desktop is at work: an extension on GNOME, a small
/// background program elsewhere.
#[derive(Debug, PartialEq)]
pub enum Adapter {
    Active,
    /// Installed, but switched off or not loaded properly.
    Off,
    /// GNOME only notices a newly installed extension at login.
    NeedsLogin,
    /// KDE running on X11.
    NeedsWayland,
    /// Another desktop.
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Desktop {
    /// Also stands for desktops that are not supported
    Gnome,
    Kde,
    Sway,
    Hyprland,
    /// XFCE, MATE, Cinnamon and others on X11
    X11,
}

pub fn desktop() -> Desktop {
    if teslerkit_session::is_plain_x11() {
        return Desktop::X11;
    }
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let names = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    for name in names.split(':') {
        match name {
            "gnome" => return Desktop::Gnome,
            "kde" => return Desktop::Kde,
            "sway" => return Desktop::Sway,
            "hyprland" => return Desktop::Hyprland,
            _ => {}
        }
    }
    // Started from a text console, these two may not have a name.
    match () {
        _ if set("HYPRLAND_INSTANCE_SIGNATURE") => Desktop::Hyprland,
        _ if set("SWAYSOCK") => Desktop::Sway,
        _ => Desktop::Gnome,
    }
}

pub fn adapter() -> Adapter {
    if is_running(WATCHER.0) {
        return Adapter::Active;
    }
    match desktop() {
        Desktop::Gnome => {}
        Desktop::Kde if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty()) => {
            return Adapter::NeedsWayland;
        }
        _ => return Adapter::Off,
    }
    match invoke(EXTENSIONS, "GetExtensionInfo", Some((EXTENSION,).to_variant())) {
        Err(_) => Adapter::Unsupported,
        Ok(reply) => {
            let info = glib::VariantDict::new(Some(&reply.child_value(0)));
            match info.lookup::<f64>("state") {
                Ok(Some(1.0)) => Adapter::Active,
                Ok(Some(_)) => Adapter::Off,
                _ => Adapter::NeedsLogin,
            }
        }
    }
}

/// Switches it on now and for every later login.
pub fn enable_adapter() -> bool {
    match desktop() {
        Desktop::Gnome => {
            invoke(EXTENSIONS, "EnableExtension", Some((EXTENSION,).to_variant())).is_ok()
        }
        Desktop::Kde => {
            let args = ["--user", "enable", "--now", "teslerkit-watcher.service"];
            Command::new("systemctl").args(args).status().is_ok_and(|s| s.success())
        }
        Desktop::Sway | Desktop::Hyprland => start_watcher(),
        Desktop::X11 => start_at_login().is_ok() && start_watcher(),
    }
}

/// In a group of its own, so that it outlives the panel.
fn start_watcher() -> bool {
    Command::new("teslerkit-watcher").process_group(0).spawn().is_ok()
}

fn start_at_login() -> std::io::Result<()> {
    let folder = glib::user_config_dir().join("autostart");
    std::fs::create_dir_all(&folder)?;
    // GNOME and KDE start their own parts of TeslerKit.
    let entry = "[Desktop Entry]\nType=Application\nName=TeslerKit\nComment=Clipboard history and shortcut\n\
                 Exec=/usr/bin/teslerkit-watcher\nTryExec=/usr/bin/teslerkit-watcher\nIcon=dev.teslerkit.Panel\nNotShowIn=GNOME;KDE;\n";
    std::fs::write(folder.join("dev.teslerkit.Watcher.desktop"), entry)
}

/// These desktops only start what their config names, and that file belongs to the user.
/// Returns the file and the line to add.
pub fn login_line() -> Option<(&'static str, &'static str)> {
    match desktop() {
        Desktop::Gnome | Desktop::Kde | Desktop::X11 => None,
        Desktop::Sway => Some(("~/.config/sway/config", "exec teslerkit-watcher")),
        Desktop::Hyprland => {
            let old = glib::user_config_dir().join("hypr/hyprland.conf").exists()
                && !glib::user_config_dir().join("hypr/hyprland.lua").exists();
            Some(if old {
                ("~/.config/hypr/hyprland.conf", "exec-once = teslerkit-watcher")
            } else {
                (
                    "~/.config/hypr/hyprland.lua",
                    "hl.on(\"hyprland.start\", function() hl.exec_cmd(\"teslerkit-watcher\") end)",
                )
            })
        }
    }
}

const WATCHER: (&str, &str, &str) =
    ("dev.teslerkit.Watcher", "/dev/teslerkit/Watcher", "dev.teslerkit.Watcher1");
const SCHEMA: &str = "org.gnome.shell.extensions.teslerkit";
const SHORTCUT: &str = "toggle-panel";

fn shell_settings() -> Option<gio::Settings> {
    // Creating settings for a missing schema aborts the program, so look first.
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

const KDE_SHORTCUTS: (&str, &str, &str) =
    ("org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel");
/// As registered by teslerkit-watcher
const KDE_ACTION: [&str; 4] =
    ["dev.teslerkit.Panel", "toggle-panel", "TeslerKit", "Open or close TeslerKit"];

pub fn shortcut() -> Option<String> {
    if matches!(desktop(), Desktop::Sway | Desktop::Hyprland | Desktop::X11) {
        let keys: String = invoke(WATCHER, "Shortcut", None).ok()?.child_value(0).get()?;
        return Some(keys).filter(|k| !k.is_empty());
    }
    if desktop() == Desktop::Kde {
        let reply = invoke(KDE_SHORTCUTS, "shortcut", Some((KDE_ACTION.to_vec(),).to_variant())).ok()?;
        let keys: Vec<i32> = reply.child_value(0).get()?;
        return from_qt(*keys.first()?);
    }
    shell_settings()?.strv(SHORTCUT).first().map(|s| s.to_string())
}

/// Returns false if the keys cannot be used.
pub fn set_shortcut(accelerator: &str) -> bool {
    if matches!(desktop(), Desktop::Sway | Desktop::Hyprland | Desktop::X11) {
        return invoke(WATCHER, "SetShortcut", Some((accelerator,).to_variant()))
            .is_ok_and(|r| r.child_value(0).get() == Some(true));
    }
    if desktop() == Desktop::Kde {
        let Some(key) = to_qt(accelerator) else { return false };
        let args = (KDE_ACTION.to_vec(), vec![key]).to_variant();
        return invoke(KDE_SHORTCUTS, "setForeignShortcut", Some(args)).is_ok();
    }
    let done = shell_settings().is_some_and(|s| s.set_strv(SHORTCUT, [accelerator]).is_ok());
    gio::Settings::sync();
    done
}

/// KDE stores a shortcut as one number: Qt's code for the key, plus one bit for each modifier.
const QT_MODIFIERS: [(&str, i32); 4] = [
    ("<Control>", 0x0400_0000),
    ("<Alt>", 0x0800_0000),
    ("<Super>", 0x1000_0000),
    ("<Shift>", 0x0200_0000),
];
const QT_F1: i32 = 0x0100_0030;

fn from_qt(code: i32) -> Option<String> {
    let mut name: String =
        QT_MODIFIERS.iter().filter(|m| code & m.1 != 0).map(|m| m.0).collect();
    match code & 0x01ff_ffff {
        key @ QT_F1..=0x0100_0052 => name.push_str(&format!("F{}", key - QT_F1 + 1)),
        key @ 0x21..=0xff => {
            // Safe: in this range, the number of a key is the number of its character.
            let key = unsafe { gtk::gdk::Key::from_glib(key as u32) }.to_lower();
            name.push_str(&key.name()?);
        }
        _ => return None,
    }
    Some(name)
}

fn to_qt(accelerator: &str) -> Option<i32> {
    let mut rest = accelerator;
    let mut code = 0;
    while let Some(modifier) = QT_MODIFIERS.iter().find(|m| rest.starts_with(m.0)) {
        code |= modifier.1;
        rest = &rest[modifier.0.len()..];
    }
    if let Some(n) = rest.strip_prefix('F').and_then(|n| n.parse::<i32>().ok()) {
        return (1..=35).contains(&n).then(|| code | (QT_F1 + n - 1));
    }
    let key = gtk::gdk::Key::from_name(rest)?.to_unicode()?.to_ascii_uppercase() as i32;
    (0x21..=0xff).contains(&key).then_some(code | key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_survive_the_way_to_kde_and_back() {
        assert_eq!(to_qt("<Shift><Super>c"), Some(0x1200_0043));
        for name in ["<Super><Shift>c", "<Control><Alt>F5", "<Super>period", "<Alt>7"] {
            assert_eq!(from_qt(to_qt(name).unwrap()).as_deref(), Some(name));
        }
        assert_eq!((to_qt("<Super>Home"), from_qt(0)), (None, None));
    }
}
