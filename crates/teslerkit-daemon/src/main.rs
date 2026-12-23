//! Always-running part of TeslerKit. Deliberately has no GTK in it.
mod store;

use anyhow::{Context, Result};
use std::{path::{Path, PathBuf}, sync::Mutex};
use store::{Row, Store};
use zbus::{fdo, interface, object_server::SignalEmitter};

struct Daemon {
    store: Mutex<Store>,
}

fn failed(e: anyhow::Error) -> fdo::Error {
    eprintln!("teslerkit-daemon: {e:#}");
    fdo::Error::Failed(e.to_string())
}

impl Daemon {
    fn with<T>(&self, f: impl FnOnce(&Store) -> Result<T>) -> fdo::Result<T> {
        let store = self.store.lock().unwrap_or_else(|p| p.into_inner());
        f(&store).map_err(failed)
    }
}

#[interface(name = "dev.teslerkit.Daemon1")]
impl Daemon {
    /// Called by the desktop adapter. Returns 0 if the item was ignored.
    async fn add_item(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        mime: &str,
        app: &str,
        data: Vec<u8>,
    ) -> fdo::Result<i64> {
        let id = self.with(|s| Ok(s.add(mime, app, &data)?.unwrap_or(0)))?;
        if id != 0 {
            Self::changed(&emitter).await?;
        }
        Ok(id)
    }

    /// Lists a recording or converted file. Only its location is stored.
    async fn add_file(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        path: &str,
        label: &str,
    ) -> fdo::Result<i64> {
        let id = self.with(|s| s.add_file(path.as_ref(), label))?;
        Self::changed(&emitter).await?;
        Ok(id)
    }

    fn list(&self, query: &str, limit: u32) -> fdo::Result<Vec<Row>> {
        self.with(|s| s.list(query, limit.min(2000)))
    }

    fn get_item(&self, id: i64) -> fdo::Result<(String, Vec<u8>)> {
        self.with(|s| s.get(id)?.context("no such item"))
    }

    async fn set_pinned(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: i64,
        pinned: bool,
    ) -> fdo::Result<()> {
        self.with(|s| s.set_pinned(id, pinned))?;
        Ok(Self::changed(&emitter).await?)
    }

    async fn delete_item(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: i64,
    ) -> fdo::Result<()> {
        self.with(|s| s.delete(id))?;
        Ok(Self::changed(&emitter).await?)
    }

    /// Deletes everything except pinned items.
    async fn clear(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<()> {
        self.with(|s| s.clear())?;
        Ok(Self::changed(&emitter).await?)
    }

    /// Returns (paused, items to keep, excluded apps).
    fn get_settings(&self) -> fdo::Result<(bool, u32, Vec<String>)> {
        self.with(|s| Ok((s.paused()?, s.keep()?, s.excluded()?)))
    }

    fn set_paused(&self, paused: bool) -> fdo::Result<()> {
        self.with(|s| s.set_paused(paused))
    }

    async fn set_keep(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        keep: u32,
    ) -> fdo::Result<()> {
        self.with(|s| s.set_keep(keep))?;
        Ok(Self::changed(&emitter).await?)
    }

    fn set_excluded(&self, app: &str, excluded: bool) -> fdo::Result<()> {
        self.with(|s| s.set_excluded(app, excluded))
    }

    /// Asks the desktop adapter to put an item on the clipboard, and maybe paste it.
    /// Only the id is broadcast; the adapter fetches the content itself.
    async fn activate(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: i64,
        paste: bool,
    ) -> fdo::Result<()> {
        Ok(Self::activated(&emitter, id, paste).await?)
    }

    /// The list of items is different now. Carries no content.
    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn activated(emitter: &SignalEmitter<'_>, id: i64, paste: bool) -> zbus::Result<()>;
}

fn data_dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?)
            .join(".local/share"),
    };
    Ok(base.join("teslerkit"))
}

/// The app was called Satchel up to 0.3. Moves that history here, unless there already is one.
fn adopt_old_history(data: &Path) {
    let old = data.with_file_name("satchel");
    if old.join("history.db").is_file() && !data.exists() {
        if let Err(e) = std::fs::rename(&old, data) {
            eprintln!("could not move the history from {}: {e}", old.display());
        }
    }
}

fn main() -> Result<()> {
    let data = data_dir()?;
    adopt_old_history(&data);
    let store = Store::open(&data.join("history.db"))?;
    let _conn = zbus::blocking::connection::Builder::session()?
        .serve_at("/dev/teslerkit/Daemon", Daemon { store: Mutex::new(store) })?
        .name("dev.teslerkit.Daemon")?
        .build()
        .context("could not own dev.teslerkit.Daemon (already running?)")?;
    loop {
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn old_history_moves_once_and_never_replaces_a_new_one() {
        let base = std::env::temp_dir().join(format!("teslerkit-adopt-{}", std::process::id()));
        let (old, new) = (base.join("satchel"), base.join("teslerkit"));
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("history.db"), "first").unwrap();
        adopt_old_history(&new);
        assert_eq!(fs::read_to_string(new.join("history.db")).unwrap(), "first");
        assert!(!old.exists());
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("history.db"), "second").unwrap();
        adopt_old_history(&new);
        assert_eq!(fs::read_to_string(new.join("history.db")).unwrap(), "first");
        assert!(old.exists());
        fs::remove_dir_all(&base).unwrap();
    }
}
