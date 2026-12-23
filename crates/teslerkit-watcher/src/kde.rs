//! What only KDE Plasma needs: its shortcut service, a script inside KWin, and care with its
//! clipboard manager.
use crate::{proxy, toggle_panel, Address};
use anyhow::{Context, Result};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use zbus::{
    blocking::{fdo::DBusProxy, Connection, Proxy},
    zvariant::OwnedObjectPath,
};

const KWIN: Address = ("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting");
const SHORTCUTS: Address =
    ("org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel");
const SCRIPT: &str = "teslerkit";
/// Component, action, and both again as the user sees them in System Settings
const ACTION: [&str; 4] = ["dev.teslerkit.Panel", "toggle-panel", "TeslerKit", "Open or close TeslerKit"];
/// Qt's number for Meta+Shift+C
const DEFAULT_KEYS: i32 = 0x1000_0000 | 0x0200_0000 | 'C' as i32;

/// Registers the hotkey, which then appears in System Settings, and opens the panel with it.
pub fn serve_shortcut(conn: &Connection) -> Result<()> {
    let keys = proxy(conn, SHORTCUTS)?;
    let action = ACTION.to_vec();
    keys.call::<_, _, ()>("doRegister", &(&action,))?;
    let (present, is_default) = (2u32, 8u32);
    let _: Vec<i32> = keys.call("setShortcut", &(&action, vec![DEFAULT_KEYS], is_default))?;
    // If the user has chosen another shortcut, that one is kept.
    let _: Vec<i32> = keys.call("setShortcut", &(&action, vec![DEFAULT_KEYS], present))?;
    let path: OwnedObjectPath = keys.call("getComponent", &(ACTION[0],))?;
    let component = Proxy::new(conn, SHORTCUTS.0, path, "org.kde.kglobalaccel.Component")?;
    for _press in component.receive_signal("globalShortcutPressed")? {
        if let Err(e) = toggle_panel(conn, None) {
            eprintln!("Could not open the panel: {e}");
        }
    }
    Ok(())
}

pub fn load_script(conn: &Connection) -> Result<()> {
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

/// Tells whether a copy made now may be one that Klipper put back.
pub struct Klipper {
    started: Started,
    launched: Instant,
}

impl Klipper {
    pub fn follow(conn: &Connection) -> Self {
        let started = Started::default();
        let (c, s) = (conn.clone(), started.clone());
        crate::helper("clipboard manager", move || follow_klipper(&c, &s));
        Self { started, launched: Instant::now() }
    }

    pub fn may_have_restored(&self) -> bool {
        // It might put the copy back just before it announces itself.
        if self.launched.elapsed() < LOGIN_TIME && self.started.lock().unwrap().is_none() {
            thread::sleep(Duration::from_secs(1));
        }
        may_be_restored(&self.started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_copies_only_while_klipper_starts() {
        let started = Started::default();
        assert!(!may_be_restored(&started));
        *started.lock().unwrap() = Some(Instant::now());
        assert!(may_be_restored(&started));
        *started.lock().unwrap() = Instant::now().checked_sub(RESTORE_TIME);
        assert!(!may_be_restored(&started));
    }
}
