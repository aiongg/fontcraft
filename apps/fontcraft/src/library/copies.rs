//! A font in more than one file of the library: the library shows and activates one copy, the
//! user picks which (Use This Copy), and hides a copy from the library or shows it again.
//!
//! Activation knows a face by its content, so it registers one file for it: the first copy the
//! library lists, or the one it is asked for. Picking another copy for an active face, here or by
//! activating it in a folder's view, is one request to the worker, which changes the font over to
//! that file and leaves it active from the other one when the file can't be used.
//!
//! [`shown_file`] is the file a view shows for a font. Info, Copy CSS, Show in Folder, activation,
//! printing and export all use it.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_font_activation::{ActivationState, FaceState, Request};
use craft_font_library::{FaceId, FaceRecord, FileEntry, ScannedFace, Snapshot, View};

use super::activation::changeable;
use super::{Library, Place, Problem};

/// The fonts activated from a file asked for by name, until all of them have ended.
#[derive(Debug, Default)]
pub struct State {
    asked: Vec<Asked>,
}

/// A face and the file it was asked to be active from.
#[derive(Debug)]
struct Asked {
    face: FaceId,
    path: PathBuf,
    /// How it ended, when that wasn't active from the file; `None` while it waits for the worker.
    missed: Option<Missed>,
}

/// Why a font isn't active from the file asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Missed {
    /// See [`Unused::gone`].
    Gone,
    /// See [`Unused::elsewhere`].
    Elsewhere,
}

/// How many fonts were not activated from the copy picked for them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unused {
    /// The copy is gone or no longer holds them, and they stay inactive. One in a folder that is
    /// away is not gone.
    pub gone: usize,
    /// They are active from another file: the copy could not be used, or another font holds a file
    /// they are in too.
    pub elsewhere: usize,
}

impl State {
    /// Whether `face` waits to be activated from a file asked for by name.
    pub(super) fn moving(&self, face: FaceId) -> bool {
        self.asked.iter().any(|asked| asked.face == face && asked.missed.is_none())
    }

    /// Forgets the fonts `off` names by their face and file, which are turned off: nothing is said
    /// about them.
    pub(super) fn call_off(&mut self, off: impl Fn(FaceId, &Path) -> bool) {
        self.asked.retain(|asked| !off(asked.face, &asked.path));
    }

    /// Says later, in [`follow`], if one of `faces`, just activated, doesn't end active from the
    /// file beside it.
    fn expect(&mut self, faces: Vec<(FaceId, PathBuf)>) {
        let again: HashSet<FaceId> = faces.iter().map(|(face, _)| *face).collect();
        self.asked.retain(|asked| !again.contains(&asked.face));
        self.asked.extend(faces.into_iter().map(|(face, path)| Asked { face, path, missed: None }));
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

/// The file [`shown_file`] gives for `face` where no folder is shown, when it `fits`; else the
/// first of its files that does, and the one shown when none does.
pub(crate) fn fitting_file<'s>(
    snapshot: &'s Snapshot,
    state: &ActivationState,
    face: &FaceRecord,
    fits: impl Fn(&FileEntry) -> bool,
) -> Option<(&'s FileEntry, &'s ScannedFace)> {
    let shown = shown_file(snapshot, state, &[face], None)?;
    if fits(shown.0) {
        return Some(shown);
    }
    let mut copies = snapshot.copies(face).iter().filter_map(|&copy| snapshot.scanned(copy));
    Some(copies.find(|(file, _)| fits(file)).unwrap_or(shown))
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
    /// it, in place of another copy that is active. Nothing happens for a copy on its way to the
    /// trash.
    pub(crate) fn use_copy(&mut self, face: FaceId, path: &Path) {
        self.choose_copies(&[(face, path.to_path_buf())]);
        self.move_to(face, path.to_path_buf());
    }

    /// Makes each copy of `picks` the one the library shows and activates for its face, except a copy
    /// on its way to the trash.
    pub(super) fn choose_copies(&mut self, picks: &[(FaceId, PathBuf)]) {
        let snapshot = Arc::clone(&self.snapshot);
        let known = |(face, path): &&(FaceId, PathBuf)| snapshot.face(*face).is_some() && !self.trash.leaving(path);
        let picks: Vec<&(FaceId, PathBuf)> = picks.iter().filter(known).collect();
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
    }

    /// Leaves the copy of `face` at `path` out of the library; when it is the active one, the face
    /// changes over to the copy the library uses next. A font on its way to it stays on from another
    /// file ([`Library::divert`]).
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
        let mut held: BTreeSet<FaceId> = self.activation.state().wanted_in(path).contains(&face).then_some(face).into_iter().collect();
        let diverted = self.divert(|leaving| leaving == path, &mut held);
        self.settings.lock().update(|prefs| {
            let copies = &mut prefs.copies;
            copies.chosen.retain(|chosen| chosen != path);
            if !copies.hidden.iter().any(|hidden| hidden == path) {
                copies.hidden.push(path.to_path_buf());
            }
        });
        self.send_copy_choices();
        self.activate_each(diverted);
        if let Some(next) = next.filter(|_| held.contains(&face)) {
            self.move_to(face, next);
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

    /// Activates `face` from its file at `path`, where activation can change it and the file isn't on
    /// its way to the trash.
    fn move_to(&mut self, face: FaceId, path: PathBuf) {
        let state = self.activation.state();
        if state.refused.is_none() && changeable(state.face(face)) && !self.trash.leaving(&path) {
            self.activate_each(vec![(face, Some(path))]);
        }
    }

    /// Activates the faces of `asks` in one request, each from the file beside it where there is
    /// one, and says later if that file wasn't used ([`follow`]).
    pub(super) fn activate_each(&mut self, asks: Vec<(FaceId, Option<PathBuf>)>) {
        self.copies.expect(asks.iter().filter_map(|(face, path)| Some((*face, path.clone()?))).collect());
        self.activation.expect_from(&asks);
        self.activation.request(Request::ActivateFrom(asks));
    }

    /// What removing the library folder at `folder` does to the fonts: those it turns off, active or
    /// waiting from a file there or on their way to one and with no other file to go to, and what to
    /// ask of [`Library::activate_each`] once those are deactivated ([`Library::divert`]).
    pub(super) fn off_with_folder(&self, folder: &Path) -> (BTreeSet<FaceId>, Vec<(FaceId, Option<PathBuf>)>) {
        let mut off = BTreeSet::from_iter(self.activation.state().wanted_in(folder));
        let diverted = self.divert(|path| path.starts_with(folder), &mut off);
        (off, diverted)
    }

    /// Sorts the fonts on their way to a file as files leave the library, those `leaving` names and
    /// those on their way to the trash: `held` are the faces to deactivate for that. A font stays on
    /// while one of its files stays, and leaves `held`: it goes on to its file when that stays, goes
    /// back to the one it is registered from when that does, and else goes to another copy
    /// ([`Library::staying_copy`]). A font with no such file joins `held`.
    ///
    /// Returns what to ask of [`Library::activate_each`] once `held` is deactivated: a file stays
    /// registered while another active font is in it, and a font that shares it with one of `held`
    /// can't leave it before. The fonts on their way are asked for together again, as those that come
    /// from one file are registered from it in one step.
    pub(super) fn divert(&self, leaving: impl Fn(&Path) -> bool, held: &mut BTreeSet<FaceId>) -> Vec<(FaceId, Option<PathBuf>)> {
        let state = self.activation.state();
        let stays = |path: &Path| !leaving(path) && !self.trash.leaving(path);
        let (mut asks, mut again) = (Vec::new(), false);
        let on_their_way = self.copies.asked.iter().filter(|asked| asked.missed.is_none() && *state.face(asked.face) == FaceState::Pending);
        for Asked { face, path, .. } in on_their_way {
            let registered = || state.registered().iter().filter(|(from, faces)| faces.contains(face) && stays(from)).map(|(from, _)| from).min();
            let to = if stays(path) { Some(path) } else { registered().or_else(|| self.staying_copy(*face, stays)) };
            let Some(to) = to else {
                held.insert(*face);
                continue;
            };
            again |= held.remove(face) || to != path;
            asks.push((*face, Some(to.clone())));
        }
        if again { asks } else { Vec::new() }
    }

    /// The first file of `face` in the library's folders that `stays` and whose folder is there, a
    /// hidden copy when no listed one is.
    fn staying_copy(&self, face: FaceId, stays: impl Fn(&Path) -> bool) -> Option<&PathBuf> {
        let snapshot = &self.snapshot;
        let record = snapshot.face(face)?;
        let there = |path: &Path| !self.status.unavailable.iter().any(|root| path.starts_with(root));
        let copies = snapshot.copies(record).iter().chain(snapshot.hidden_copies(record));
        let files = copies.filter(|copy| snapshot.file_origin(copy.file).is_none()).filter_map(|&copy| snapshot.scanned(copy));
        files.map(|(file, _)| &file.key.path).find(|path| stays(path) && there(path))
    }
}

/// Looks how the fonts asked for from a file ended, once the worker is done with them. When it is
/// done with all of them, those that aren't active from that file are the window's problem.
pub(super) fn follow(library: &mut Library) {
    let asked = &mut library.copies.asked;
    if asked.is_empty() {
        return;
    }
    let state = library.activation.state();
    asked.retain_mut(|asked| {
        if asked.missed.is_some() || *state.face(asked.face) == FaceState::Pending {
            return true;
        }
        asked.missed = match state.face(asked.face) {
            FaceState::Active | FaceState::Implied => (!active_from(state, asked.face, &asked.path)).then_some(Missed::Elsewhere),
            FaceState::Inactive => state.file_gone(asked.face).then_some(Missed::Gone),
            // The activation notices say why.
            _ => None,
        };
        asked.missed.is_some()
    });
    if asked.is_empty() || asked.iter().any(|asked| asked.missed.is_none()) {
        return;
    }
    let count = |missed: Missed| asked.iter().filter(|asked| asked.missed == Some(missed)).count();
    let unused = Unused { gone: count(Missed::Gone), elsewhere: count(Missed::Elsewhere) };
    asked.clear();
    library.problem = Some(Problem::CopyUnused(unused));
}
