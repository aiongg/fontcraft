//! A font in more than one file of the library: the library shows and activates one copy, the
//! user picks which (Use This Copy), and hides a copy from the library or shows it again.
//!
//! Activation knows a face by its content, so it registers one file for it: the first copy the
//! library lists. Picking another copy for an active face, here or by activating it in a folder's
//! view, deactivates it, waits until the library lists the picked copy first, and activates it
//! again. A deactivation in between calls that off.
//!
//! [`shown_file`] is the file a view shows for a font, which everything that names or acts on one
//! file of it uses.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_font_activation::{ActivationState, FaceState, Request};
use craft_font_library::{FaceId, FaceRecord, FileEntry, ScannedFace, Snapshot, View};

use super::{Library, Place, Problem};

/// The faces on their way to another copy.
#[derive(Debug, Default)]
pub struct State {
    /// Waiting to be activated once the library lists their copy first.
    moves: Vec<Move>,
    /// Activated from their copy, until the worker is done with them.
    activated: Vec<Move>,
    unused: Unused,
}

/// A face and the copy picked for it.
#[derive(Debug)]
struct Move {
    face: FaceId,
    path: PathBuf,
}

/// How many fonts were not activated from the copy picked for them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unused {
    /// The copy left the library first, and they stay inactive.
    pub gone: usize,
    /// They are active from another file: the copy could not be read, or another font holds a file
    /// they are in too.
    pub elsewhere: usize,
}

impl State {
    /// Whether `face` waits to be activated from another copy.
    pub(super) fn moving(&self, face: FaceId) -> bool {
        self.moves.iter().any(|waiting| waiting.face == face)
    }

    /// The faces deactivated and not yet active from the copy picked for them, each with it.
    pub(super) fn under_way<'s>(&'s self, state: &'s ActivationState) -> impl Iterator<Item = (FaceId, &'s Path)> {
        let activated = self.activated.iter().filter(|asked| *state.face(asked.face) == FaceState::Pending);
        self.moves.iter().chain(activated).map(|to| (to.face, to.path.as_path()))
    }

    /// Calls off the moves `off` names by their face and copy.
    pub(super) fn call_off(&mut self, off: impl Fn(FaceId, &Path) -> bool) {
        self.moves.retain(|waiting| !off(waiting.face, &waiting.path));
        self.activated.retain(|asked| !off(asked.face, &asked.path));
    }

    /// Says later, in [`follow`], if one of `faces`, just activated, is active from another file
    /// than the one beside it.
    pub(super) fn expect(&mut self, faces: impl IntoIterator<Item = (FaceId, PathBuf)>) {
        self.activated.extend(faces.into_iter().map(|(face, path)| Move { face, path }));
    }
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

/// Whether the file at `path` is registered in the system with `face` in it, for that face or for
/// another one of the file.
pub(crate) fn active_from(state: &ActivationState, face: FaceId, path: &Path) -> bool {
    state.registered().get(path).is_some_and(|faces| faces.contains(&face))
}

/// The file a view shows for `faces`, one style or the styles of a family in the order they
/// count: of their files in `folder`, the library folder the view shows (or one inside it), the
/// one that is active, else the first the library lists. With no folder shown, or none of their
/// files in it, the same of all their files.
pub(crate) fn shown_file<'s>(
    snapshot: &'s Snapshot,
    state: &ActivationState,
    faces: &[&FaceRecord],
    folder: Option<&Path>,
) -> Option<(&'s FileEntry, &'s ScannedFace)> {
    let pick = |folder: Option<&Path>| {
        let mut first = None;
        for face in faces {
            for (file, scanned) in snapshot.copies(face).iter().filter_map(|&copy| snapshot.scanned(copy)) {
                let path = &file.key.path;
                if folder.is_some_and(|folder| !path.starts_with(folder)) {
                    continue;
                }
                if active_from(state, face.id, path) {
                    return Some((file, scanned));
                }
                first = first.or(Some((file, scanned)));
            }
        }
        first
    };
    folder.and_then(|folder| pick(Some(folder))).or_else(|| pick(None))
}

impl Library {
    /// The library folder whose families are shown, while one is.
    pub(crate) fn shown_folder(&self) -> Option<&Path> {
        match &self.place {
            Place::Library(View::Folder(path)) => Some(path),
            _ => None,
        }
    }

    /// The file the place shown names for `face` ([`shown_file`]).
    pub(crate) fn file_shown<'s>(&self, snapshot: &'s Snapshot, face: &FaceRecord) -> Option<(&'s FileEntry, &'s ScannedFace)> {
        shown_file(snapshot, self.activation.state(), &[face], self.shown_folder())
    }

    /// Makes the copy of `face` at `path` the one the library shows and activates, and activates
    /// it; another copy that is active is deactivated first.
    pub(crate) fn use_copy(&mut self, face: FaceId, path: &Path) {
        self.use_copies(vec![(face, path.to_path_buf())]);
    }

    /// [`Library::use_copy`] for many faces, each with its copy, as one change.
    pub(super) fn use_copies(&mut self, mut picks: Vec<(FaceId, PathBuf)>) {
        let snapshot = Arc::clone(&self.snapshot);
        picks.retain(|(face, path)| snapshot.face(*face).is_some() && !self.trash.leaving(path));
        if picks.is_empty() {
            return;
        }
        let picked: HashSet<&Path> = picks.iter().map(|(_, path)| path.as_path()).collect();
        let others: HashSet<&Path> = picks
            .iter()
            .filter_map(|(face, _)| snapshot.face(*face))
            .flat_map(|record| snapshot.copies(record).iter().chain(snapshot.hidden_copies(record)))
            .filter_map(|&copy| snapshot.scanned(copy))
            .map(|(file, _)| file.key.path.as_path())
            .filter(|path| !picked.contains(path))
            .collect();
        self.settings.lock().update(|prefs| {
            let copies = &mut prefs.copies;
            copies.chosen.retain(|chosen| !others.contains(chosen.as_path()));
            let mut chosen: HashSet<PathBuf> = copies.chosen.iter().cloned().collect();
            copies.chosen.extend(picks.iter().filter(|(_, path)| chosen.insert(path.clone())).map(|(_, path)| path.clone()));
            copies.hidden.retain(|hidden| !picked.contains(hidden.as_path()));
        });
        self.send_copy_choices();
        self.move_faces(picks);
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
            .find(|other| other != path && !self.trash.leaving(other));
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
            self.move_faces(vec![(face, next)]);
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

    /// Deactivates those of `picks` that are active from another copy than the one picked, and
    /// activates each from its copy once the library lists that first ([`follow`]).
    fn move_faces(&mut self, mut picks: Vec<(FaceId, PathBuf)>) {
        let state = self.activation.state_arc();
        if state.refused.is_some() {
            return;
        }
        picks.retain(|(face, _)| !matches!(state.face(*face), FaceState::Installed | FaceState::Unsupported(_)));
        let elsewhere: Vec<FaceId> = picks
            .iter()
            .filter(|(face, path)| *state.face(*face) != FaceState::Inactive && state.file(*face) != Some(path.as_path()))
            .map(|(face, _)| *face)
            .collect();
        if !elsewhere.is_empty() {
            self.activation.request(Request::Deactivate(elsewhere));
        }
        let faces: HashSet<FaceId> = picks.iter().map(|(face, _)| *face).collect();
        self.copies.call_off(|face, _| faces.contains(&face));
        self.copies.moves.extend(picks.into_iter().map(|(face, path)| Move { face, path }));
    }
}

/// Activates the moved faces, together, once none of them waits for the worker and `sent`, the
/// snapshot the worker last heard of, lists the copy picked for each first. A move that activation
/// can't carry out, or whose copy left the library, is dropped. Once every face has moved, the
/// fonts that are not active from the copy picked for them are the window's problem.
pub(super) fn follow(library: &mut Library, sent: &Snapshot) {
    let copies = &mut library.copies;
    if copies.moves.is_empty() && copies.activated.is_empty() {
        return;
    }
    let state = library.activation.state_arc();
    let unused = &mut copies.unused;
    copies.activated.retain(|asked| match state.face(asked.face) {
        FaceState::Pending => true,
        FaceState::Active | FaceState::Implied => {
            unused.elsewhere += usize::from(!active_from(&state, asked.face, &asked.path));
            false
        }
        _ => false,
    });
    let path_of = |copy: &craft_font_library::FaceCopy| sent.scanned(*copy).map(|(file, _)| file.key.path.as_path());
    copies.moves.retain(|waiting| {
        let listed = sent.face(waiting.face).is_some_and(|record| {
            sent.copies(record).iter().chain(sent.hidden_copies(record)).any(|copy| path_of(copy) == Some(waiting.path.as_path()))
        });
        unused.gone += usize::from(!listed);
        listed && matches!(state.face(waiting.face), FaceState::Pending | FaceState::Inactive | FaceState::Implied)
    });
    if !copies.moves.is_empty() && !copies.moves.iter().any(|waiting| *state.face(waiting.face) == FaceState::Pending) {
        // A snapshot made with the choices in the settings may still list another copy first: one
        // picked for another font of its file. The font is activated from that one.
        let chosen = *sent.choices == library.settings.lock().get().copies.choices();
        let first = |waiting: &Move| sent.face(waiting.face).and_then(|record| sent.copies(record).first()).and_then(path_of);
        let (ready, waiting): (Vec<Move>, Vec<Move>) =
            std::mem::take(&mut copies.moves).into_iter().partition(|waiting| chosen || first(waiting) == Some(waiting.path.as_path()));
        copies.moves = waiting;
        if !ready.is_empty() {
            library.activation.request(Request::Activate(ready.iter().map(|ready| ready.face).collect()));
            copies.activated.extend(ready);
        }
    }
    if copies.moves.is_empty() && copies.activated.is_empty() {
        let unused = std::mem::take(&mut copies.unused);
        if unused != Unused::default() {
            library.problem = Some(Problem::CopyUnused(unused));
        }
    }
}
