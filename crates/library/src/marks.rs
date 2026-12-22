//! The user's data store: folders, collections, tags, favourites and smart filters, kept in a
//! craft-settings store of their own and guarded against overwriting a file that did not load
//! cleanly.

mod data;
mod ids;
mod index;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use craft::settings::store::CONFIG_FILE;
use craft::settings::{LoadReport, Location, OpenOptions, SaveStatus, SettingsError, SettingsStore, TickResult, recovery};

pub use data::{Collection, Field, FolderEntry, LIBRARY_ID, LibraryData, Op, PALETTE, Rule, SmartFilter, Tag, Time};
pub use ids::{BadMarkId, MarkId};
pub use index::{BITS, FAVOURITE_BIT, MarksIndex};

use crate::FaceId;

/// Why a mutation or recovery did not happen.
#[derive(Debug)]
pub enum MarksError {
    /// The file did not load cleanly, so nothing is written until the user picks a recovery.
    ReadOnly,
    /// No entry has this id.
    NotFound,
    /// A name is empty after trimming.
    EmptyName,
    /// There is no backup file to restore.
    NoBackup,
    /// The backup loaded with the same kind of problem, so it was not used.
    BackupUnusable,
    /// A file operation failed.
    Io(io::Error),
}

impl fmt::Display for MarksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => f.write_str("the library data is read-only"),
            Self::NotFound => f.write_str("no such entry"),
            Self::EmptyName => f.write_str("the name is empty"),
            Self::NoBackup => f.write_str("there is no backup to restore"),
            Self::BackupUnusable => f.write_str("the backup is damaged too"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for MarksError {}

/// Why the store is read-only, for a Notice. The app words it; the details are for a log or a
/// "show details" line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadOnlyWhy {
    /// Settings values that did not fit and would be replaced by defaults on the next save,
    /// as `(path, message)`.
    pub section_errors: Vec<(String, String)>,
    /// Where an unreadable `config.toml` was moved to when it was not valid TOML.
    pub broken_moved_to: Option<PathBuf>,
    /// craft-settings' own reason (a newer file, a failed migration, an unwritable folder, a file
    /// over the size limit), or that `config.toml` is missing beside its backup.
    pub store: Option<String>,
}

impl ReadOnlyWhy {
    fn from_report(report: &LoadReport) -> Option<Self> {
        let why = Self {
            section_errors: report.section_errors.iter().map(|e| (e.section.clone(), e.message.clone())).collect(),
            broken_moved_to: report.broken_moved_to.clone(),
            store: report.read_only.as_ref().map(ToString::to_string),
        };
        (why != Self::default()).then_some(why)
    }
}

/// An earlier damaged load the user has not resolved yet: `config.toml` is missing while its
/// backup or a moved-aside broken file is there, or a broken file is newer than it. Opening such a
/// folder normally would save the empty data and, on the save after, rotate it into the backup.
fn unresolved_damage(dir: &Path) -> Option<ReadOnlyWhy> {
    let path = dir.join(CONFIG_FILE);
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let stem = Path::new(CONFIG_FILE).file_stem().and_then(|s| s.to_str()).unwrap_or("config");
    let prefix = format!("{stem}.broken-");
    let broken = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".toml")))
        .max_by_key(|p| modified(p));
    let config = std::fs::metadata(&path).ok();
    let unresolved = match &config {
        None => broken.is_some() || recovery::backup_path(&path).exists(),
        Some(meta) => broken.as_deref().and_then(modified).is_some_and(|b| meta.modified().is_ok_and(|c| b > c)),
    };
    if !unresolved {
        return None;
    }
    let store = broken.is_none().then(|| format!("{CONFIG_FILE} is missing beside its backup"));
    Some(ReadOnlyWhy { section_errors: Vec::new(), broken_moved_to: broken, store })
}

/// The user data with a revision and its marks index.
pub struct MarksStore {
    store: SettingsStore<LibraryData>,
    dir: Option<PathBuf>,
    guard: Option<ReadOnlyWhy>,
    /// Random per store, so caches keyed by revision tell two stores' revisions apart.
    instance: u64,
    revision: u64,
    index: MarksIndex,
}

fn now() -> Time {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn clean_name(name: &str) -> Result<String, MarksError> {
    let name = name.trim();
    if name.is_empty() { Err(MarksError::EmptyName) } else { Ok(name.to_owned()) }
}

fn add_faces(members: &mut Vec<FaceId>, faces: &[FaceId]) -> bool {
    let before = members.len();
    for face in faces {
        if !members.contains(face) {
            members.push(*face);
        }
    }
    members.len() != before
}

fn remove_faces(members: &mut Vec<FaceId>, faces: &[FaceId]) -> bool {
    let before = members.len();
    members.retain(|m| !faces.contains(m));
    members.len() != before
}

/// Replaces `old` by `new` in place; true when `old` was there.
fn replace_face(members: &mut Vec<FaceId>, old: FaceId, new: FaceId) -> bool {
    let Some(at) = members.iter().position(|m| *m == old) else {
        return false;
    };
    if members.contains(&new) {
        members.remove(at);
    } else if let Some(slot) = members.get_mut(at) {
        *slot = new;
    }
    true
}

impl MarksStore {
    /// Opens the data in `dir` (`config.toml` inside it). Never fails: a file that did not load
    /// cleanly gives a read-only store, see [`MarksStore::read_only`].
    ///
    /// The guard outlasts the session that found the problem: while `config.toml` is missing
    /// beside a backup or a moved-aside broken file, or a broken file is newer than it, the store
    /// stays read-only until [`MarksStore::restore_backup`] or [`MarksStore::start_over`].
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self::open_in(Some(dir), true)
    }

    /// A store that reads and writes nothing, for tests and for an isolated profile.
    pub fn in_memory() -> Self {
        Self::open_in(None, false)
    }

    /// `check_leftovers`: keep the guard while an earlier damaged load is unresolved.
    fn open_in(dir: Option<PathBuf>, check_leftovers: bool) -> Self {
        let (store, report) = match &dir {
            Some(dir) => SettingsStore::<LibraryData>::open_at(dir),
            None => SettingsStore::open_with(OpenOptions::new(Location::Memory)),
        };
        let guard = ReadOnlyWhy::from_report(&report)
            .or_else(|| dir.as_deref().filter(|_| check_leftovers).and_then(unresolved_damage))
            .or_else(|| store.is_read_only().then(ReadOnlyWhy::default));
        if let Some(why) = &guard {
            log::warn!("library data is read-only: {why:?}");
        }
        let revision = 0;
        let index = MarksIndex::build(store.get(), revision);
        Self { store, dir, guard, instance: MarkId::random().0 as u64, revision, index }
    }

    /// The current data.
    pub fn data(&self) -> &LibraryData {
        self.store.get()
    }

    /// Bumped by every change, including one merged in from another running instance.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// This store among others: with [`MarksStore::revision`], what a cache of derived data is
    /// keyed by.
    pub(crate) fn instance(&self) -> u64 {
        self.instance
    }

    /// True while changes are waiting to be saved: a change made since is not on disk yet.
    pub fn has_unsaved_changes(&self) -> bool {
        self.store.is_dirty()
    }

    /// Why the store is read-only, or `None` when it saves normally.
    pub fn read_only(&self) -> Option<&ReadOnlyWhy> {
        self.guard.as_ref()
    }

    /// The marks index for the current revision, rebuilt only when the revision changed.
    pub fn index(&mut self) -> &MarksIndex {
        if self.index.revision() != self.revision {
            self.index = MarksIndex::build(self.store.get(), self.revision);
        }
        &self.index
    }

    /// Call every frame; saves after the debounce. A read-only store never saves. Pass
    /// `next_deadline` to a repaint request.
    pub fn tick(&mut self, now: Instant) -> TickResult {
        if self.guard.is_some() {
            return TickResult { status: SaveStatus::Idle, next_deadline: None };
        }
        let result = self.store.tick(now);
        if self.store.take_merged_change() {
            self.revision += 1;
            self.check_merged_file();
        }
        if self.store.is_read_only() {
            let why = match &result.status {
                SaveStatus::Failed(SettingsError::ReadOnly(why)) => Some(why.as_str()),
                _ => None,
            };
            self.went_read_only(why);
        }
        result
    }

    /// Saves now (on exit). Writes nothing when read-only.
    pub fn flush(&mut self) -> Result<(), SettingsError> {
        if self.guard.is_some() {
            return Err(SettingsError::ReadOnly("the library data did not load cleanly".to_owned()));
        }
        let result = self.store.flush();
        if self.store.is_read_only() {
            let why = match &result {
                Err(SettingsError::ReadOnly(why)) => Some(why.as_str()),
                _ => None,
            };
            self.went_read_only(why);
        }
        result
    }

    /// craft-settings stopped saving while running (a newer or oversized file appeared, or its
    /// migration failed): guard every later edit too, so none is accepted and then lost.
    fn went_read_only(&mut self, why: Option<&str>) {
        if self.guard.is_some() {
            return;
        }
        let why = ReadOnlyWhy { store: Some(why.unwrap_or("the library data can no longer be saved").to_owned()), ..ReadOnlyWhy::default() };
        log::warn!("library data went read-only: {why:?}");
        self.guard = Some(why);
        self.revision += 1;
    }

    /// Another instance's edit was just merged in. A value in it that this build can't read
    /// merged in as its default, and the next edit would write that default over it; guard
    /// instead, as at startup.
    fn check_merged_file(&mut self) {
        let Some(dir) = &self.dir else { return };
        let (_, report) = SettingsStore::<LibraryData>::read(&OpenOptions::new(Location::Dir(dir.clone())));
        if report.section_errors.is_empty() && report.read_only.is_none() {
            return;
        }
        if let Some(why) = ReadOnlyWhy::from_report(&report) {
            log::warn!("library data merged from another instance did not load cleanly: {why:?}");
            self.guard = Some(why);
        }
    }

    /// Whether the collection or tag `id` holds faces, by [`MarksStore::faces_held`]; a file that can't
    /// be read whole may hold some, so it counts as holding them.
    pub fn holds_faces(&self, id: MarkId) -> bool {
        self.faces_held(id) != Some(0)
    }

    /// How many faces the collection or tag `id` holds, here or in the file, which another running
    /// instance may have saved since this one read it. `None` when the file can't be read whole or was
    /// moved aside as damaged: nothing tells how many it holds.
    pub fn faces_held(&self, id: MarkId) -> Option<usize> {
        let members = |data: &LibraryData| -> HashSet<FaceId> {
            let collections = data.collections.iter().filter(|c| c.id == id).flat_map(|c| &c.members);
            collections.chain(data.tags.iter().filter(|t| t.id == id).flat_map(|t| &t.members)).copied().collect()
        };
        let mut faces = members(self.data());
        if let Some(dir) = &self.dir {
            let (saved, report) = SettingsStore::<LibraryData>::read(&OpenOptions::new(Location::Dir(dir.clone())));
            if report.damaged.is_some() || ReadOnlyWhy::from_report(&report).is_some() || unresolved_damage(dir).is_some() {
                return None;
            }
            faces.extend(members(&saved));
        }
        Some(faces.len())
    }

    /// Recovery 1: puts `config.toml.bak` back. The current file is moved aside, not deleted.
    /// When the backup has the same problems, the store stays read-only and the backup is left
    /// as it was.
    pub fn restore_backup(&mut self) -> Result<(), MarksError> {
        let dir = self.dir.clone().ok_or(MarksError::NoBackup)?;
        let path = dir.join(CONFIG_FILE);
        let backup = recovery::backup_path(&path);
        let text = std::fs::read_to_string(&backup).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => MarksError::NoBackup,
            _ => MarksError::Io(e),
        })?;
        let moved = Self::move_current_aside(&path)?;
        std::fs::write(&path, text).map_err(MarksError::Io)?;
        self.reopen(true);
        if self.guard.is_some() {
            // Put the original back so a failed recovery changes nothing.
            let _ = std::fs::remove_file(&path);
            if let Some(moved) = moved {
                std::fs::rename(moved, &path).map_err(MarksError::Io)?;
            }
            self.reopen(true);
            return Err(MarksError::BackupUnusable);
        }
        Ok(())
    }

    /// Recovery 2: moves `config.toml` aside and starts with empty data, written at once so the
    /// next start sees the choice was made.
    pub fn start_over(&mut self) -> Result<(), MarksError> {
        if let Some(dir) = &self.dir {
            Self::move_current_aside(&dir.join(CONFIG_FILE))?;
        }
        self.reopen(false);
        if self.guard.is_none() {
            self.store.flush().map_err(|e| match e {
                SettingsError::Io(e) => MarksError::Io(e),
                SettingsError::ReadOnly(_) => MarksError::ReadOnly,
                SettingsError::Serialize(e) => MarksError::Io(io::Error::other(e)),
            })?;
        }
        Ok(())
    }

    fn move_current_aside(path: &Path) -> Result<Option<PathBuf>, MarksError> {
        if path.exists() { recovery::move_aside(path).map(Some).map_err(MarksError::Io) } else { Ok(None) }
    }

    fn reopen(&mut self, check_leftovers: bool) {
        let fresh = Self::open_in(self.dir.clone(), check_leftovers);
        self.store = fresh.store;
        self.guard = fresh.guard;
        self.revision += 1;
    }

    /// Runs `edit` on a copy of the data; a changed result is stored and bumps the revision.
    fn mutate<R>(&mut self, edit: impl FnOnce(&mut LibraryData) -> Result<R, MarksError>) -> Result<R, MarksError> {
        if self.guard.is_some() {
            return Err(MarksError::ReadOnly);
        }
        let mut next = self.store.get().clone();
        let out = edit(&mut next)?;
        if self.store.set(next) {
            self.revision += 1;
        }
        Ok(out)
    }

    // Folders

    /// Adds a root folder at the end of the order; an existing path returns its id.
    pub fn add_folder(&mut self, path: impl Into<PathBuf>) -> Result<MarkId, MarksError> {
        let path = path.into();
        self.mutate(|d| {
            if let Some(f) = d.folders.iter().find(|f| f.path == path) {
                return Ok(f.id);
            }
            let id = MarkId::random();
            d.folders.push(FolderEntry { id, path, added: now() });
            Ok(id)
        })
    }

    pub fn remove_folder(&mut self, id: MarkId) -> Result<(), MarksError> {
        self.mutate(|d| {
            let at = d.folders.iter().position(|f| f.id == id).ok_or(MarksError::NotFound)?;
            d.folders.remove(at);
            Ok(())
        })
    }

    /// Moves a folder to `index` in the order (clamped to the end).
    pub fn move_folder(&mut self, id: MarkId, index: usize) -> Result<(), MarksError> {
        self.mutate(|d| {
            let at = d.folders.iter().position(|f| f.id == id).ok_or(MarksError::NotFound)?;
            let folder = d.folders.remove(at);
            d.folders.insert(index.min(d.folders.len()), folder);
            Ok(())
        })
    }

    // Collections

    pub fn create_collection(&mut self, name: &str, colour: u8) -> Result<MarkId, MarksError> {
        let name = clean_name(name)?;
        self.mutate(|d| {
            let id = MarkId::random();
            let t = now();
            d.collections.push(Collection { id, name, colour, members: Vec::new(), created: t, modified: t });
            Ok(id)
        })
    }

    pub fn rename_collection(&mut self, id: MarkId, name: &str) -> Result<(), MarksError> {
        let name = clean_name(name)?;
        self.edit_collection(id, |c| {
            let changed = c.name != name;
            c.name = name;
            changed
        })
    }

    pub fn recolour_collection(&mut self, id: MarkId, colour: u8) -> Result<(), MarksError> {
        self.edit_collection(id, |c| {
            let changed = c.colour != colour;
            c.colour = colour;
            changed
        })
    }

    pub fn delete_collection(&mut self, id: MarkId) -> Result<(), MarksError> {
        self.mutate(|d| {
            let at = d.collections.iter().position(|c| c.id == id).ok_or(MarksError::NotFound)?;
            d.collections.remove(at);
            Ok(())
        })
    }

    /// Faces already in the collection are skipped.
    pub fn add_to_collection(&mut self, id: MarkId, faces: &[FaceId]) -> Result<(), MarksError> {
        self.edit_collection(id, |c| add_faces(&mut c.members, faces))
    }

    pub fn remove_from_collection(&mut self, id: MarkId, faces: &[FaceId]) -> Result<(), MarksError> {
        self.edit_collection(id, |c| remove_faces(&mut c.members, faces))
    }

    /// Applies `edit`, which says whether it changed anything; only a change stamps `modified`.
    fn edit_collection(&mut self, id: MarkId, edit: impl FnOnce(&mut Collection) -> bool) -> Result<(), MarksError> {
        self.mutate(|d| {
            let c = d.collections.iter_mut().find(|c| c.id == id).ok_or(MarksError::NotFound)?;
            if edit(c) {
                c.modified = now();
            }
            Ok(())
        })
    }

    // Tags

    pub fn create_tag(&mut self, name: &str, colour: u8) -> Result<MarkId, MarksError> {
        let name = clean_name(name)?;
        self.mutate(|d| {
            let id = MarkId::random();
            let t = now();
            d.tags.push(Tag { id, name, colour, members: Vec::new(), created: t, modified: t });
            Ok(id)
        })
    }

    pub fn rename_tag(&mut self, id: MarkId, name: &str) -> Result<(), MarksError> {
        let name = clean_name(name)?;
        self.edit_tag(id, |t| {
            let changed = t.name != name;
            t.name = name;
            changed
        })
    }

    /// Gives the tag `id` the palette colour `colour`.
    pub fn recolour_tag(&mut self, id: MarkId, colour: u8) -> Result<(), MarksError> {
        self.edit_tag(id, |t| {
            let changed = t.colour != colour;
            t.colour = colour;
            changed
        })
    }

    pub fn delete_tag(&mut self, id: MarkId) -> Result<(), MarksError> {
        self.mutate(|d| {
            let at = d.tags.iter().position(|t| t.id == id).ok_or(MarksError::NotFound)?;
            d.tags.remove(at);
            Ok(())
        })
    }

    pub fn add_to_tag(&mut self, id: MarkId, faces: &[FaceId]) -> Result<(), MarksError> {
        self.edit_tag(id, |t| add_faces(&mut t.members, faces))
    }

    pub fn remove_from_tag(&mut self, id: MarkId, faces: &[FaceId]) -> Result<(), MarksError> {
        self.edit_tag(id, |t| remove_faces(&mut t.members, faces))
    }

    fn edit_tag(&mut self, id: MarkId, edit: impl FnOnce(&mut Tag) -> bool) -> Result<(), MarksError> {
        self.mutate(|d| {
            let t = d.tags.iter_mut().find(|t| t.id == id).ok_or(MarksError::NotFound)?;
            if edit(t) {
                t.modified = now();
            }
            Ok(())
        })
    }

    // Favourites

    /// Flips the favourite mark; returns the new state.
    pub fn toggle_favourite(&mut self, face: FaceId) -> Result<bool, MarksError> {
        self.mutate(|d| {
            if let Some(at) = d.favourites.iter().position(|f| *f == face) {
                d.favourites.remove(at);
                Ok(false)
            } else {
                d.favourites.push(face);
                Ok(true)
            }
        })
    }

    // Smart filters

    pub fn create_filter(&mut self, name: &str, all: bool, rules: Vec<Rule>) -> Result<MarkId, MarksError> {
        let name = clean_name(name)?;
        self.mutate(|d| {
            let id = MarkId::random();
            d.smart_filters.push(SmartFilter { id, name, all, rules });
            Ok(id)
        })
    }

    pub fn edit_filter(&mut self, id: MarkId, name: &str, all: bool, rules: Vec<Rule>) -> Result<(), MarksError> {
        let name = clean_name(name)?;
        self.mutate(|d| {
            let f = d.smart_filters.iter_mut().find(|f| f.id == id).ok_or(MarksError::NotFound)?;
            *f = SmartFilter { id, name, all, rules };
            Ok(())
        })
    }

    /// Copies a filter under `name`, placed after the original.
    pub fn duplicate_filter(&mut self, id: MarkId, name: &str) -> Result<MarkId, MarksError> {
        let name = clean_name(name)?;
        self.mutate(|d| {
            let at = d.smart_filters.iter().position(|f| f.id == id).ok_or(MarksError::NotFound)?;
            let mut copy = d.smart_filters.get(at).cloned().ok_or(MarksError::NotFound)?;
            copy.id = MarkId::random();
            copy.name = name;
            let new_id = copy.id;
            d.smart_filters.insert(at + 1, copy);
            Ok(new_id)
        })
    }

    pub fn delete_filter(&mut self, id: MarkId) -> Result<(), MarksError> {
        self.mutate(|d| {
            let at = d.smart_filters.iter().position(|f| f.id == id).ok_or(MarksError::NotFound)?;
            d.smart_filters.remove(at);
            Ok(())
        })
    }

    // Replaced faces

    /// A face's tables changed and it has a new id: every mark on `old` moves to `new`, keeping
    /// its place. Returns how many marks moved.
    pub fn apply_replaced(&mut self, old: FaceId, new: FaceId) -> Result<usize, MarksError> {
        if old == new {
            return Ok(0);
        }
        self.mutate(|d| {
            let mut moved = usize::from(replace_face(&mut d.favourites, old, new));
            let t = now();
            for c in &mut d.collections {
                if replace_face(&mut c.members, old, new) {
                    c.modified = t;
                    moved += 1;
                }
            }
            for tag in &mut d.tags {
                if replace_face(&mut tag.members, old, new) {
                    tag.modified = t;
                    moved += 1;
                }
            }
            Ok(moved)
        })
    }
}
