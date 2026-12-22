//! A font in more than one file of the library: the library shows and activates one copy, the
//! user picks which (Use This Copy), and hides a copy from the library or shows it again.
//!
//! Activation knows a face by its content, so it registers one file for it: the first copy the
//! library lists. Picking another copy for an active face deactivates it, waits until the library
//! lists the picked copy first, and activates it again.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_font_activation::{FaceState, Request};
use craft_font_library::{FaceId, FaceRecord, FileEntry, ScannedFace, Snapshot, View};

use super::{Library, Place};

/// The faces waiting to be activated again from another copy.
#[derive(Debug, Default)]
pub struct State {
    moves: Vec<Move>,
}

/// Activate `face` again once the library lists `path` first among its copies.
#[derive(Debug)]
struct Move {
    face: FaceId,
    path: PathBuf,
}

/// Where a copy stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Its file is the one registered for the face.
    Active,
    /// The face isn't active, and the library shows and activates it from this copy.
    InUse,
    /// Another copy is the one in use.
    NotInUse,
    /// The file is installed in the system, not in the library's folders.
    Installed,
}

/// One copy of a face, as the Info tab lists it.
#[derive(Clone, Debug)]
pub struct CopyInfo {
    pub path: PathBuf,
    /// The file's size in bytes.
    pub len: u64,
    /// The file's modification time in seconds since 1970.
    pub modified: Option<i64>,
    pub version: Option<String>,
    pub standing: Standing,
}

/// The copies of `face` the library lists, the one in use first, then the hidden ones.
pub fn copies_of(library: &Library, snapshot: &Snapshot, face: &FaceRecord) -> (Vec<CopyInfo>, Vec<PathBuf>) {
    let state = library.activation.state();
    let active = matches!(state.face(face.id), FaceState::Active | FaceState::Implied);
    let shown = snapshot.copies(face);
    let listed = shown
        .iter()
        .enumerate()
        .filter_map(|(at, &copy)| {
            let (file, scanned) = snapshot.scanned(copy)?;
            let path = file.key.path.clone();
            let standing = if snapshot.file_origin(copy.file).is_some() {
                Standing::Installed
            } else if active && state.wanted_in(&path).contains(&face.id) {
                Standing::Active
            } else if at == 0 && !active {
                Standing::InUse
            } else {
                Standing::NotInUse
            };
            let modified = file.key.stamp.modified.and_then(|nanos| i64::try_from(nanos.div_euclid(1_000_000_000)).ok());
            Some(CopyInfo { path, len: file.key.stamp.len, modified, version: scanned.version.clone(), standing })
        })
        .collect();
    let hidden = snapshot.hidden_copies(face).iter().filter_map(|&copy| snapshot.scanned(copy)).map(|(file, _)| file.key.path.clone()).collect();
    (listed, hidden)
}

/// The first copy of `face` the library lists in `folder` or a folder inside it.
pub(crate) fn copy_under<'s>(snapshot: &'s Snapshot, face: &FaceRecord, folder: &Path) -> Option<(&'s FileEntry, &'s ScannedFace)> {
    snapshot.copies(face).iter().filter_map(|&copy| snapshot.scanned(copy)).find(|(file, _)| file.key.path.starts_with(folder))
}

impl Library {
    /// The library folder whose families are shown, while one is.
    pub(crate) fn shown_folder(&self) -> Option<&Path> {
        match &self.place {
            Place::Library(View::Folder(path)) => Some(path),
            _ => None,
        }
    }

    /// Makes the copy of `face` at `path` the one the library shows and activates, and activates
    /// it; another copy that is active is deactivated first.
    pub(crate) fn use_copy(&mut self, face: FaceId, path: &Path) {
        let snapshot = Arc::clone(&self.snapshot);
        let Some(record) = snapshot.face(face) else { return };
        let others: Vec<PathBuf> = snapshot
            .copies(record)
            .iter()
            .chain(snapshot.hidden_copies(record))
            .filter_map(|&copy| snapshot.scanned(copy))
            .map(|(file, _)| file.key.path.clone())
            .filter(|other| other != path)
            .collect();
        self.settings.lock().update(|prefs| {
            let copies = &mut prefs.copies;
            copies.chosen.retain(|chosen| !others.contains(chosen));
            if !copies.chosen.iter().any(|chosen| chosen == path) {
                copies.chosen.push(path.to_path_buf());
            }
            copies.hidden.retain(|hidden| hidden != path);
        });
        self.send_copy_choices();
        self.move_face(face, path.to_path_buf());
    }

    /// Leaves the copy of `face` at `path` out of the library; when it is the active one, the face
    /// is activated again from the copy the library uses next.
    pub(crate) fn hide_copy(&mut self, face: FaceId, path: &Path) {
        let snapshot = Arc::clone(&self.snapshot);
        let Some(record) = snapshot.face(face) else { return };
        if snapshot.library_copies(record) < 2 {
            return;
        }
        let next = snapshot
            .copies(record)
            .iter()
            .filter(|copy| snapshot.file_origin(copy.file).is_none())
            .filter_map(|&copy| snapshot.scanned(copy))
            .map(|(file, _)| file.key.path.clone())
            .find(|other| other != path);
        let in_use = self.activation.state().wanted_in(path).contains(&face);
        self.settings.lock().update(|prefs| {
            let copies = &mut prefs.copies;
            copies.chosen.retain(|chosen| chosen != path);
            if !copies.hidden.iter().any(|hidden| hidden == path) {
                copies.hidden.push(path.to_path_buf());
            }
        });
        self.send_copy_choices();
        if let Some(next) = next.filter(|_| in_use) {
            self.move_face(face, next);
        }
    }

    /// Lists the hidden copy at `path` in the library again.
    pub(crate) fn show_copy(&mut self, path: &Path) {
        self.settings.lock().update(|prefs| prefs.copies.hidden.retain(|hidden| hidden != path));
        self.send_copy_choices();
    }

    /// Tells the library service the choices in the settings.
    pub(super) fn send_copy_choices(&self) {
        let choices = self.settings.lock().get().copies.choices();
        self.service.set_copy_choices(Arc::new(choices));
    }

    /// Deactivates `face` when another copy than `path` is active, and activates it from `path`
    /// once the library lists that first ([`follow`]).
    fn move_face(&mut self, face: FaceId, path: PathBuf) {
        let state = self.activation.state_arc();
        if state.refused.is_some() {
            return;
        }
        if matches!(state.face(face), FaceState::Installed | FaceState::Unsupported(_)) {
            return;
        }
        let wanted_elsewhere = !matches!(state.face(face), FaceState::Inactive) && !state.wanted_in(&path).contains(&face);
        if wanted_elsewhere {
            self.activation.request(Request::Deactivate(vec![face]));
        }
        self.copies.moves.retain(|waiting| waiting.face != face);
        self.copies.moves.push(Move { face, path });
    }
}

/// Activates each moved face once its deactivation is done and `sent`, the snapshot the
/// activation worker last heard of, lists the copy picked for it first. A move whose face or copy
/// left the library, or that activation can't carry out, is dropped.
pub(super) fn follow(library: &mut Library, sent: &Snapshot) {
    if library.copies.moves.is_empty() {
        return;
    }
    let state = library.activation.state_arc();
    let mut activate = Vec::new();
    library.copies.moves.retain(|waiting| {
        let Some(record) = sent.face(waiting.face) else { return false };
        let path_of = |copy: &craft_font_library::FaceCopy| sent.scanned(*copy).map(|(file, _)| file.key.path.as_path());
        let first = sent.copies(record).first().and_then(path_of);
        let listed = sent.copies(record).iter().chain(sent.hidden_copies(record)).any(|copy| path_of(copy) == Some(waiting.path.as_path()));
        if !listed {
            return false;
        }
        match state.face(waiting.face) {
            FaceState::Pending => true,
            FaceState::Inactive | FaceState::Implied if first == Some(waiting.path.as_path()) => {
                activate.push(waiting.face);
                false
            }
            FaceState::Inactive | FaceState::Implied => true,
            _ => false,
        }
    });
    if !activate.is_empty() {
        library.activation.request(Request::Activate(activate));
    }
}
