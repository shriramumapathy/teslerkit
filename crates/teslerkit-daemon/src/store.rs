//! Clipboard history on disk. Knows nothing about D-Bus or GNOME.
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::Path,
};

pub const MAX_ITEM_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_KEEP: u32 = 200;
const KEEP_RANGE: std::ops::RangeInclusive<u32> = 10..=1000;
const PREVIEW_CHARS: usize = 200;

/// (id, mime, preview, source app, created unix seconds, pinned)
pub type Row = (i64, String, String, String, i64, bool);

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let dir = path.parent().context("database path has no parent")?;
        fs::create_dir_all(dir)?;
        // Clipboard contents are private: keep other users out.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        Self::init(Connection::open(path)?)
    }

    fn init(db: Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA secure_delete=ON;
             PRAGMA cache_size=-512;
             CREATE TABLE IF NOT EXISTS items(
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               hash BLOB NOT NULL UNIQUE,
               mime TEXT NOT NULL,
               preview TEXT NOT NULL,
               app TEXT NOT NULL,
               created INTEGER NOT NULL DEFAULT (unixepoch()),
               used INTEGER NOT NULL,
               pinned INTEGER NOT NULL DEFAULT 0,
               data BLOB NOT NULL);
             CREATE INDEX IF NOT EXISTS items_used ON items(pinned, used);
             CREATE TABLE IF NOT EXISTS settings(
               key TEXT PRIMARY KEY,
               value INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS excluded(
               app TEXT PRIMARY KEY COLLATE NOCASE);",
        )?;
        Ok(Self { db })
    }

    /// Adds an item, or moves an identical one to the top. Returns None if ignored.
    pub fn add(&self, mime: &str, app: &str, data: &[u8]) -> Result<Option<i64>> {
        if data.is_empty()
            || data.len() > MAX_ITEM_BYTES
            || self.paused()?
            || self.is_excluded(app)?
        {
            return Ok(None);
        }
        let preview = if mime.starts_with("text/") {
            let text = String::from_utf8_lossy(data);
            if text.trim().is_empty() {
                return Ok(None);
            }
            text.trim().chars().take(PREVIEW_CHARS).collect()
        } else {
            format!("Image, {} KB", data.len().div_ceil(1024))
        };
        self.insert(mime, &preview, app, data).map(Some)
    }

    /// Lists a file TeslerKit made: a recording or a converted file. Not subject to pausing: the
    /// user made it on purpose, and it exists either way.
    pub fn add_file(&self, path: &Path, label: &str) -> Result<i64> {
        ensure!(path.is_absolute() && path.is_file(), "not a file: {}", path.display());
        let name = path.file_name().context("no file name")?.to_string_lossy();
        self.insert("text/uri-list", &name, label, file_uri(path).as_bytes())
    }

    fn insert(&self, mime: &str, preview: &str, app: &str, data: &[u8]) -> Result<i64> {
        let mut h = Sha256::new();
        h.update(mime);
        h.update([0]);
        h.update(data);
        let hash = h.finalize();
        let id = self.db.query_row(
            "INSERT INTO items(hash,mime,preview,app,data,used)
             VALUES(?1,?2,?3,?4,?5,(SELECT ifnull(max(used),0)+1 FROM items))
             ON CONFLICT(hash) DO UPDATE SET used=excluded.used,
               -- GNOME copies a screenshot itself, credited to whichever app was in focus.
               app=CASE excluded.app WHEN 'Screenshot' THEN excluded.app ELSE app END
             RETURNING id",
            params![hash.as_slice(), mime, preview, app, data],
            |r| r.get(0),
        )?;
        self.trim()?;
        Ok(id)
    }

    fn trim(&self) -> Result<()> {
        self.db.execute(
            "DELETE FROM items WHERE pinned=0 AND id NOT IN
               (SELECT id FROM items WHERE pinned=0 ORDER BY used DESC LIMIT ?1)",
            [self.keep()?],
        )?;
        Ok(())
    }

    fn setting(&self, key: &str) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0))
            .optional()?)
    }

    fn set_setting(&self, key: &str, value: i64) -> Result<()> {
        self.db.execute(
            "INSERT INTO settings VALUES(?1,?2) ON CONFLICT DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn paused(&self) -> Result<bool> {
        Ok(self.setting("paused")?.unwrap_or(0) != 0)
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.set_setting("paused", paused.into())
    }

    /// How many unpinned items to keep.
    pub fn keep(&self) -> Result<u32> {
        Ok(self.setting("keep")?.map_or(DEFAULT_KEEP, |v| v as u32))
    }

    pub fn set_keep(&self, keep: u32) -> Result<()> {
        self.set_setting("keep", (keep.clamp(*KEEP_RANGE.start(), *KEEP_RANGE.end())).into())?;
        self.trim()
    }

    fn is_excluded(&self, app: &str) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM excluded WHERE app=?1)", [app], |r| r.get(0))?)
    }

    pub fn excluded(&self) -> Result<Vec<String>> {
        let mut st = self.db.prepare("SELECT app FROM excluded ORDER BY app")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_excluded(&self, app: &str, excluded: bool) -> Result<()> {
        let app = app.trim();
        if app.is_empty() {
            return Ok(());
        }
        let sql = if excluded {
            "INSERT OR IGNORE INTO excluded VALUES(?1)"
        } else {
            "DELETE FROM excluded WHERE app=?1"
        };
        self.db.execute(sql, [app])?;
        Ok(())
    }

    /// Deletes everything except pinned items.
    pub fn clear(&self) -> Result<()> {
        self.db.execute("DELETE FROM items WHERE pinned=0", [])?;
        // The write-ahead log still holds the deleted content until it is folded in.
        self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    /// Pinned first, then most recent. Searches full text, not only the preview.
    pub fn list(&self, query: &str, limit: u32) -> Result<Vec<Row>> {
        let mut st = self.db.prepare_cached(
            "SELECT id,mime,preview,app,created,pinned FROM items
             WHERE ?1='' OR instr(lower(preview), lower(?1))>0
                OR (mime LIKE 'text/%' AND instr(lower(CAST(data AS TEXT)), lower(?1))>0)
             ORDER BY pinned DESC, used DESC LIMIT ?2",
        )?;
        let rows = st.query_map(params![query, limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, id: i64) -> Result<Option<(String, Vec<u8>)>> {
        Ok(self
            .db
            .query_row("SELECT mime,data FROM items WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?)
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<()> {
        self.db
            .execute("UPDATE items SET pinned=?2 WHERE id=?1", params![id, pinned])?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM items WHERE id=?1", [id])?;
        self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::init(Connection::open_in_memory().unwrap()).unwrap()
    }
    fn text(s: &Store, t: &str) -> i64 {
        s.add("text/plain", "app", t.as_bytes()).unwrap().unwrap()
    }
    fn ids(s: &Store, q: &str) -> Vec<i64> {
        s.list(q, 2000).unwrap().iter().map(|r| r.0).collect()
    }

    #[test]
    fn duplicate_moves_to_top_without_new_row() {
        let s = store();
        let a = text(&s, "a");
        let b = text(&s, "b");
        assert_eq!(ids(&s, ""), [b, a]);
        assert_eq!(text(&s, "a"), a);
        assert_eq!(ids(&s, ""), [a, b]);
    }

    #[test]
    fn ignores_blank_and_oversized() {
        let s = store();
        assert!(s.add("text/plain", "", b" \n ").unwrap().is_none());
        assert!(s.add("image/png", "", &[]).unwrap().is_none());
        assert!(s.add("image/png", "", &vec![1; MAX_ITEM_BYTES + 1]).unwrap().is_none());
    }

    #[test]
    fn search_reaches_past_preview_and_skips_images() {
        let s = store();
        let long = text(&s, &format!("{} Needle", "x".repeat(5000)));
        s.add("image/png", "", b"needle").unwrap();
        assert_eq!(ids(&s, "needle"), [long]);
        assert!(ids(&s, "%").is_empty());
    }

    #[test]
    fn expiry_keeps_pinned() {
        let s = store();
        let keep = text(&s, "keep");
        s.set_pinned(keep, true).unwrap();
        for i in 0..DEFAULT_KEEP + 20 {
            text(&s, &format!("item {i}"));
        }
        let all = ids(&s, "");
        assert_eq!(all.len() as u32, DEFAULT_KEEP + 1);
        assert_eq!(all[0], keep);
        s.delete(keep).unwrap();
        assert!(s.get(keep).unwrap().is_none());
    }

    #[test]
    fn paused_and_excluded_are_not_stored() {
        let s = store();
        s.set_paused(true).unwrap();
        assert!(s.add("text/plain", "app", b"x").unwrap().is_none());
        s.set_paused(false).unwrap();
        s.set_excluded("Org.Example.Vault", true).unwrap();
        assert!(s.add("text/plain", "org.example.vault", b"x").unwrap().is_none());
        assert_eq!(s.excluded().unwrap(), ["Org.Example.Vault"]);
        s.set_excluded("org.example.vault", false).unwrap();
        assert!(s.add("text/plain", "org.example.vault", b"x").unwrap().is_some());
        s.set_excluded("  ", true).unwrap();
        assert!(s.excluded().unwrap().is_empty());
    }

    #[test]
    fn lowering_the_limit_trims_at_once_and_is_clamped() {
        let s = store();
        for i in 0..30 {
            text(&s, &format!("item {i}"));
        }
        s.set_keep(0).unwrap();
        assert_eq!(s.keep().unwrap(), 10);
        assert_eq!(ids(&s, "").len(), 10);
    }

    #[test]
    fn clear_keeps_pinned() {
        let s = store();
        let keep = text(&s, "keep");
        text(&s, "drop");
        s.set_pinned(keep, true).unwrap();
        s.clear().unwrap();
        assert_eq!(ids(&s, ""), [keep]);
    }

    #[test]
    fn deleted_text_is_gone_from_disk() {
        let dir = std::env::temp_dir().join(format!("teslerkit-test-{}", std::process::id()));
        let s = Store::open(&dir.join("history.db")).unwrap();
        let id = text(&s, "VERY-SECRET-TEXT");
        s.delete(id).unwrap();
        for f in fs::read_dir(&dir).unwrap() {
            let bytes = fs::read(f.unwrap().path()).unwrap();
            assert!(!bytes.windows(11).any(|w| w == b"VERY-SECRET"));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recordings_are_listed_by_name_even_when_paused() {
        let dir = std::env::temp_dir().join(format!("teslerkit-rec-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Recording é 1.mp4");
        fs::write(&file, b"x").unwrap();
        let s = store();
        s.set_paused(true).unwrap();
        let id = s.add_file(&file, "Recording").unwrap();
        assert_eq!(ids(&s, "recording é 1"), [id]);
        let uri = String::from_utf8(s.get(id).unwrap().unwrap().1).unwrap();
        assert!(uri.ends_with("/Recording%20%C3%A9%201.mp4"), "{uri}");
        assert!(s.add_file(Path::new("relative.mp4"), "").is_err());
        assert!(s.add_file(&dir.join("missing.mp4"), "").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn screenshot_label_wins_over_the_focused_app() {
        let s = store();
        let id = s.add("image/png", "firefox", b"png").unwrap().unwrap();
        assert_eq!(s.add("image/png", "Screenshot", b"png").unwrap(), Some(id));
        s.add("image/png", "other", b"png").unwrap();
        assert_eq!(s.list("", 5).unwrap()[0].3, "Screenshot");
    }
}
