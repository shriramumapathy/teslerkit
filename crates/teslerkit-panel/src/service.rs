//! Everything the panel asks of other processes.
use gtk::{gio, glib, prelude::*};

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

pub fn is_recording() -> bool {
    let bus = ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");
    invoke(bus, "NameHasOwner", Some((RECORDER.0,).to_variant()))
        .is_ok_and(|v| v.child_value(0).get().unwrap_or(false))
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

#[derive(Debug, PartialEq)]
pub enum Extension {
    Active,
    /// Installed, but switched off or not loaded properly.
    Off,
    /// GNOME only notices a newly installed extension at login.
    NeedsLogin,
    /// Not running on GNOME.
    NoShell,
}

pub fn extension() -> Extension {
    match invoke(EXTENSIONS, "GetExtensionInfo", Some((EXTENSION,).to_variant())) {
        Err(_) => Extension::NoShell,
        Ok(reply) => {
            let info = glib::VariantDict::new(Some(&reply.child_value(0)));
            match info.lookup::<f64>("state") {
                Ok(Some(1.0)) => Extension::Active,
                Ok(Some(_)) => Extension::Off,
                _ => Extension::NeedsLogin,
            }
        }
    }
}

pub fn enable_extension() -> bool {
    invoke(EXTENSIONS, "EnableExtension", Some((EXTENSION,).to_variant())).is_ok()
}

const SCHEMA: &str = "org.gnome.shell.extensions.teslerkit";
const SHORTCUT: &str = "toggle-panel";

fn shell_settings() -> Option<gio::Settings> {
    // Creating settings for a missing schema aborts the program, so look first.
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}

pub fn shortcut() -> Option<String> {
    shell_settings()?.strv(SHORTCUT).first().map(|s| s.to_string())
}

pub fn set_shortcut(accelerator: &str) -> bool {
    let done = shell_settings().is_some_and(|s| s.set_strv(SHORTCUT, [accelerator]).is_ok());
    gio::Settings::sync();
    done
}
