//! Manual color tags on individual files and folders ("颜色标注"): a color the user attached to
//! one path with the context menu, as opposed to the automatic [rule tints](crate::settings::Settings::color_rules).
//!
//! Stored in its own file, `%APPDATA%\Arke\path_colors.json`, next to `settings.json`, for the same
//! reasons as `folder_views.rs`: paths from all over this computer would bury hand-edited settings,
//! small edits would rewrite the whole settings file, local paths don't belong in a settings
//! backup, and a damaged file loses only the tags.
//!
//! Reads and writes stay off the UI thread: read at startup, written after a short pause that
//! merges a burst of changes; the "forget missing" scan runs on its own thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{App, AppContext, Context, Entity, Global, Task};
use serde::{Deserialize, Serialize};

/// A burst of menu clicks becomes one write.
const SAVE_DELAY: Duration = Duration::from_millis(500);
/// How long startup waits for the file (read in the background, usually 1–2 ms). A slow
/// `%APPDATA%` doesn't hold up the window: the tags are applied once they arrive.
const STARTUP_WAIT: Duration = Duration::from_millis(60);
/// Written into the file so a later format can tell old files apart.
const FILE_VERSION: u32 = 1;

#[cfg(windows)]
const SEP: char = '\\';
#[cfg(not(windows))]
const SEP: char = '/';

/// The key a path is tagged under. The same normalization as `folder_views::folder_key`, so a tag
/// set from the context menu (whose targets are full paths) is found by the row renderer (which
/// joins the folder to `Entry::name`). String work only; the file system is never asked.
pub(crate) fn path_key(path: &Path) -> String {
    let key = arke_core::path::key(path);
    arke_core::path::key(&arke_core::path::normalize(Path::new(&key)))
}

/// One tag as stored: the normalized path key and an RGB tint (the rule palette's values).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StoredTag {
    path: String,
    color: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
struct StoredFile {
    version: u32,
    tags: Vec<StoredTag>,
}

/// Errors reading or writing the tags file. Logged, never shown: losing a few colors is an
/// inconvenience, not something to stop the user for.
#[derive(Debug, thiserror::Error)]
enum PathColorsError {
    #[error("could not read {}: {source}", .path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{} is not a tag file: {source}", .path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("could not encode the tags: {0}")]
    Encode(#[source] serde_json::Error),
    #[error("could not write {}: {source}", .path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// The tags themselves, without GPUI or files: lookup, edits, and the rename rebase.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PathColors {
    tags: HashMap<String, u32>,
}

impl PathColors {
    pub(crate) fn get(&self, path: &Path) -> Option<u32> {
        self.get_key(&path_key(path))
    }

    pub(crate) fn get_key(&self, key: &str) -> Option<u32> {
        self.tags.get(key).copied()
    }

    /// What the rows read: one snapshot per render, so the map isn't looked up per row.
    pub(crate) fn snapshot(&self) -> &HashMap<String, u32> {
        &self.tags
    }

    pub(crate) fn len(&self) -> usize {
        self.tags.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    pub(crate) fn set(&mut self, path: &Path, color: u32) {
        self.tags.insert(path_key(path), color);
    }

    pub(crate) fn remove(&mut self, path: &Path) {
        self.tags.remove(&path_key(path));
    }

    pub(crate) fn clear(&mut self) {
        self.tags.clear();
    }

    /// `from` was renamed or moved to `to`: its own tag and the tags of everything below it move
    /// too. A folder rename only reports the folder, so descendants need the prefix rebased or
    /// their colors would be stranded at the old path. Returns whether anything changed.
    pub(crate) fn rebase(&mut self, from: &Path, to: &Path) -> bool {
        let from_key = path_key(from);
        let to_key = path_key(to);
        // Remote and archive keys are URLs/paths with `/` whatever the disk's separator is.
        // The source and destination may be of different kinds, so each keeps its own separator.
        let from_sep = if arke_core::site::off_disk(Path::new(&from_key)) {
            '/'
        } else {
            SEP
        };
        let to_sep = if arke_core::site::off_disk(Path::new(&to_key)) {
            '/'
        } else {
            SEP
        };
        let prefix = if from_key.ends_with(from_sep) {
            from_key.clone()
        } else {
            format!("{from_key}{from_sep}")
        };
        let join = |base: &str, rest: &str| {
            if base.ends_with(to_sep) {
                format!("{base}{rest}")
            } else {
                format!("{base}{to_sep}{rest}")
            }
        };
        let mut out = HashMap::with_capacity(self.tags.len());
        let mut changed = false;
        for (key, color) in self.tags.drain() {
            let moved = if key == from_key {
                Some(to_key.clone())
            } else {
                key.strip_prefix(&prefix)
                    .map(|rest| join(&to_key, rest))
            };
            match moved {
                Some(new_key) => {
                    changed |= new_key != key;
                    out.insert(new_key, color);
                }
                None => {
                    out.insert(key, color);
                }
            }
        }
        self.tags = out;
        changed
    }

    /// Drop the keys the scanner found missing. Returns how many went.
    pub(crate) fn forget(&mut self, keys: &[String]) -> usize {
        let before = self.tags.len();
        for key in keys {
            self.tags.remove(key);
        }
        before - self.tags.len()
    }

    fn to_file(&self) -> StoredFile {
        StoredFile {
            version: FILE_VERSION,
            tags: self
                .tags
                .iter()
                .map(|(path, color)| StoredTag {
                    path: path.clone(),
                    color: *color,
                })
                .collect(),
        }
    }

    fn from_tags(tags: Vec<StoredTag>) -> Self {
        Self {
            tags: tags
                .into_iter()
                .map(|tag| (tag.path, tag.color))
                .collect(),
        }
    }

    /// Tags set before the file finished loading win over the ones loaded from it.
    fn merge_newer(&mut self, newer: &Self) {
        for (key, color) in &newer.tags {
            self.tags.insert(key.clone(), *color);
        }
    }
}

/// Parse the file. Bad tags (a hand edit, a newer format) are skipped one by one.
fn parse(bytes: &[u8], path: &Path) -> Result<Vec<StoredTag>, PathColorsError> {
    // Notepad and PowerShell add a byte order mark when saving UTF-8; serde_json rejects it
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|source| PathColorsError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(value
        .get("tags")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|list| {
            list.iter()
                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                .collect()
        }))
}

/// Read the file; a missing file means no tags (first run).
pub(crate) fn load(path: &Path) -> Result<PathColors, PathColorsError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(PathColors::default()),
        Err(source) => {
            return Err(PathColorsError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    Ok(PathColors::from_tags(parse(&bytes, path)?))
}

/// Write through a temporary file and a rename, so a crash halfway never leaves a broken file.
fn save(path: &Path, file: &StoredFile) -> Result<(), PathColorsError> {
    let write_err = |source| PathColorsError::Write {
        path: path.to_path_buf(),
        source,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(write_err)?;
    }
    let json = serde_json::to_vec_pretty(file).map_err(PathColorsError::Encode)?;
    let tmp = path.with_extension("json.tmp");
    arke_core::fs::replace_file(path, &tmp, json).map_err(write_err)
}

/// `%APPDATA%\Arke\path_colors.json`, next to the settings (string work only).
pub(crate) fn default_path() -> Option<PathBuf> {
    crate::paths::roaming_file("path_colors.json")
}

/// The app-wide tags. Panes read them every render and follow this entity for repaints.
pub(crate) struct PathColorStore {
    tags: PathColors,
    /// Bumped by [`Self::clear`], so tags arriving from a slow load don't come back
    resets: u64,
    path: Option<PathBuf>,
    /// The save thread; started on the first save
    writer: Option<flume::Sender<StoredFile>>,
    save_task: Option<Task<()>>,
}

pub(crate) struct GlobalPathColors(Entity<PathColorStore>);

impl Global for GlobalPathColors {}

impl PathColorStore {
    /// Create the app-wide tags and read the file in the background. `path` is `None` to keep it
    /// in memory only (tests, benchmarks).
    pub(crate) fn init(path: Option<PathBuf>, cx: &mut App) -> Entity<Self> {
        let store = cx.new(|_| Self {
            tags: PathColors::default(),
            resets: 0,
            path: path.clone(),
            writer: None,
            save_task: None,
        });
        cx.set_global(GlobalPathColors(store.clone()));
        let Some(path) = path else {
            return store;
        };
        let (tx, rx) = flume::bounded::<PathColors>(1);
        let spawned = std::thread::Builder::new()
            .name("path-colors-load".into())
            .spawn(move || {
                let tags = load(&path).unwrap_or_else(|err| {
                    log::warn!("{err}");
                    PathColors::default()
                });
                let _ = tx.send(tags);
            });
        if spawned.is_err() {
            store.update(cx, |store, cx| store.finish_loading(PathColors::default(), cx));
            return store;
        }
        if let Ok(tags) = rx.recv_timeout(STARTUP_WAIT) {
            store.update(cx, |store, cx| store.finish_loading(tags, cx));
            return store;
        }
        let weak = store.downgrade();
        cx.spawn(async move |cx| {
            let tags = rx.recv_async().await.unwrap_or_default();
            let _ = weak.update(cx, |store, cx| store.finish_loading(tags, cx));
        })
        .detach();
        store
    }

    /// The app-wide tags; created in memory only if nothing set it up (unit and GPUI tests).
    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        match cx.try_global::<GlobalPathColors>() {
            Some(g) => g.0.clone(),
            None => Self::init(None, cx),
        }
    }

    fn finish_loading(&mut self, mut loaded: PathColors, cx: &mut Context<Self>) {
        if self.resets == 0 {
            loaded.merge_newer(&self.tags);
            self.tags = loaded;
        }
        cx.notify();
    }

    pub(crate) fn len(&self) -> usize {
        self.tags.len()
    }

    /// One snapshot for a render: the caller clones it once, not once per row.
    pub(crate) fn snapshot(&self) -> &PathColors {
        &self.tags
    }

    /// Tag `path`, or clear it with `None`. Notifies so every window repaints its rows.
    pub(crate) fn set(&mut self, path: &Path, color: Option<u32>, cx: &mut Context<Self>) {
        match color {
            Some(color) => self.tags.set(path, color),
            None => self.tags.remove(path),
        }
        self.schedule_save(cx);
        cx.notify();
    }

    /// Forget every tag ("Clear all color tags").
    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        self.tags.clear();
        self.resets += 1;
        self.schedule_save(cx);
        cx.notify();
    }

    /// `from` was renamed/moved to `to`: rebase its tag and the tags below it.
    pub(crate) fn rebase(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        if self.tags.rebase(from, to) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Find tags whose paths no longer exist, off the UI thread, then drop them. Network paths
    /// and paths that aren't on the disk at all (archives, servers) are skipped: an offline share
    /// or an archive entry must never look like a deleted file.
    pub(crate) fn forget_missing(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<String> = self.tags.snapshot().keys().cloned().collect();
        let (tx, rx) = flume::bounded::<Vec<String>>(1);
        let spawned = std::thread::Builder::new()
            .name("path-colors-scan".into())
            .spawn(move || {
                let missing: Vec<String> = keys
                    .into_iter()
                    .filter(|key| {
                        let path = PathBuf::from(key);
                        // An offline share or a path that isn't on the disk at all (inside an
                        // archive, on a server) isn't missing just because the disk can't see it.
                        if arke_core::fs::is_network_path(&path)
                            || arke_core::site::off_disk(&path)
                        {
                            return false;
                        }
                        !path.exists()
                    })
                    .collect();
                let _ = tx.send(missing);
            });
        if spawned.is_err() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let missing = rx.recv_async().await.unwrap_or_default();
            let _ = this.update(cx, |store, cx| {
                if store.tags.forget(&missing) > 0 {
                    store.schedule_save(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        // A newer change replaces the save that hasn't happened yet
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |store, _| store.send_to_writer());
        }));
    }

    fn send_to_writer(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let file = self.tags.to_file();
        let writer = self.writer.get_or_insert_with(|| {
            let (tx, rx) = flume::unbounded::<StoredFile>();
            // One thread writes everything in order, so an older snapshot can never land after a
            // newer one. It ends when the store (the sender) goes away.
            crate::explorer::spawn_thread("path-colors-save", move || {
                while let Ok(mut file) = rx.recv() {
                    // Only the newest snapshot matters
                    while let Ok(newer) = rx.try_recv() {
                        file = newer;
                    }
                    if let Err(err) = save(&path, &file) {
                        log::warn!("{err}");
                    }
                }
            });
            tx
        });
        if writer.send(file).is_err() {
            // The thread couldn't start; try again on the next save
            self.writer = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_ignore_case_and_trailing_separators() {
        let key = |p: &str| path_key(Path::new(p));
        let want = key(r"C:\Users\Me\Photos\a.txt");
        for same in [
            r"c:\users\me\photos\a.txt",
            r"C:\Users\Me\Photos\a.txt\\",
            "C:/Users/Me/Photos/a.txt",
            r"C:\Users\Me\.\Photos\a.txt",
            r"C:\Users\Me\Other\..\Photos\a.txt",
            r"\\?\C:\Users\Me\Photos\a.txt",
        ] {
            assert_eq!(key(same), want, "{same}");
        }
        assert_ne!(key(r"C:\Users\Me\Photos\b.txt"), want);
    }

    #[test]
    fn set_get_and_clear() {
        let mut tags = PathColors::default();
        let file = Path::new(r"C:\Docs\a.txt");
        tags.set(file, 0x22c55e);
        assert_eq!(tags.get(Path::new(r"c:\docs\A.TXT")), Some(0x22c55e));
        assert_eq!(tags.len(), 1);
        tags.set(file, 0xef4444);
        assert_eq!(tags.len(), 1, "setting again replaces");
        tags.remove(file);
        assert!(tags.is_empty());
        tags.set(file, 0x22c55e);
        tags.clear();
        assert!(tags.is_empty());
    }

    #[test]
    fn rebase_moves_the_tag_and_every_descendant() {
        let mut tags = PathColors::default();
        let from = Path::new(r"C:\Work");
        let to = Path::new(r"D:\Archive");
        tags.set(from, 0xef4444);
        tags.set(Path::new(r"C:\Work\sub\a.txt"), 0x22c55e);
        tags.set(Path::new(r"C:\Work\b.txt"), 0x3b82f6);
        tags.set(Path::new(r"C:\Other\c.txt"), 0xeab308);
        tags.set(Path::new(r"C:\Workshop\d.txt"), 0xa855f7);
        assert!(tags.rebase(from, to));
        assert_eq!(tags.get(from), None);
        assert_eq!(tags.get(Path::new(r"C:\Work\sub\a.txt")), None);
        assert_eq!(tags.get(to), Some(0xef4444));
        assert_eq!(tags.get(Path::new(r"D:\Archive\sub\a.txt")), Some(0x22c55e));
        assert_eq!(tags.get(Path::new(r"D:\Archive\b.txt")), Some(0x3b82f6));
        assert_eq!(tags.get(Path::new(r"C:\Other\c.txt")), Some(0xeab308));
        // A prefix that only looks similar must not move
        assert_eq!(tags.get(Path::new(r"C:\Workshop\d.txt")), Some(0xa855f7));
        assert_eq!(tags.get(Path::new(r"D:\Archiveop\d.txt")), None);
    }

    #[test]
    fn forget_drops_only_the_listed_keys() {
        let mut tags = PathColors::default();
        tags.set(Path::new(r"C:\gone.txt"), 0xef4444);
        tags.set(Path::new(r"C:\kept.txt"), 0x22c55e);
        let gone = path_key(Path::new(r"C:\gone.txt"));
        assert_eq!(tags.forget(&[gone]), 1);
        assert_eq!(tags.get(Path::new(r"C:\gone.txt")), None);
        assert_eq!(tags.get(Path::new(r"C:\kept.txt")), Some(0x22c55e));
    }

    #[test]
    fn file_round_trip_and_newer_changes_win() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("path_colors.json");
        let mut tags = PathColors::default();
        tags.set(Path::new(r"C:\a.txt"), 0xef4444);
        save(&path, &tags.to_file()).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.get(Path::new(r"C:\a.txt")), Some(0xef4444));

        let mut newer = PathColors::default();
        newer.set(Path::new(r"C:\a.txt"), 0x22c55e);
        let mut loaded = loaded;
        loaded.merge_newer(&newer);
        assert_eq!(loaded.get(Path::new(r"C:\a.txt")), Some(0x22c55e));
    }

    #[test]
    fn a_damaged_file_loses_only_the_tags() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("path_colors.json");
        std::fs::write(&path, b"not json").unwrap();
        assert!(load(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(load(&path).unwrap().is_empty());
    }
}
