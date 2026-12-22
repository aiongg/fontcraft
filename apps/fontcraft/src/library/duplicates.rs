//! Settings › Duplicates: the fonts that are in the library's folders in more than one file, and
//! deleting the copies the user ticks. Fonts installed on the computer are not listed and never
//! deleted. Active fonts in the ticked files are deactivated first, so the system lets go of the
//! files, and activated again from a copy that stays once the library has read the change.
//!
//! A file is deleted only if the user ticked that very file and it is as the library read it, a
//! copy of every font in it stays that is as the library read it too, it is not installed on the
//! computer (a system font folder can be a library folder too), and activation doesn't have it
//! registered, itself or through a link, which it has to be able to tell ([`Library::file_in_use`],
//! [`trash::Used`]). A file on its way to the trash is no copy that stays. All of it is checked
//! right before each deletion ([`why_it_stays`]), and a file that stays is named with the reason.
//!
//! The files are deleted for good, not moved to the trash: the page and its confirmation say so.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::i18n::Format;
use craft::ui::contract::{Politeness, announce};
use craft_font_activation::{FaceState, Request};
use craft_font_library::{FaceCopy, FaceId, FaceRecord, FileEntry, FileKey, Grouping, Snapshot, Stamp};

use super::activation::{Change, Target};
use super::{Library, trash};
use crate::words::LibraryWords;

/// The id of the Duplicates page in the Settings window.
pub(crate) const PAGE: &str = "duplicates";

/// The most links followed from a file to the one it leads to.
const MAX_LINKS: usize = 40;

/// One copy of a font: its file and the file's stamp as the library read it, and its modification
/// time in seconds since 1970.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub modified: Option<i64>,
}

/// A font in more than one file of the library's folders, its copies oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Duplicate {
    pub id: FaceId,
    pub name: String,
    pub copies: Vec<Copy>,
}

/// What the last deletion did, until the page is left or another one starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// How many files were deleted.
    pub deleted: usize,
    /// Each file that stayed, with the reason.
    pub failed: Vec<(PathBuf, String)>,
    /// Why nothing was deleted, when the deletion was refused.
    pub refused: Option<String>,
}

/// The ticked copies, the deletion under way and the last one's outcome.
#[derive(Default)]
pub struct State {
    /// The files ticked for deletion, each as the library listed it when it was ticked
    /// ([`State::follow`]).
    pub(crate) ticked: BTreeSet<PathBuf>,
    /// The confirmation is open.
    pub(crate) confirming: bool,
    /// The list, the generation of the snapshot it was worked out from, and the files left out of it,
    /// which are on their way to the trash.
    listed: Option<(u64, BTreeSet<PathBuf>, Arc<Vec<Duplicate>>)>,
    /// Files whose fonts are being deactivated before they are deleted, as the library had read
    /// them when that was confirmed, and those fonts.
    waiting: Option<(Vec<FileKey>, Vec<FaceId>)>,
    /// Fonts to activate again once the library no longer lists the deleted files.
    reactivate: Option<(Vec<PathBuf>, Vec<FaceId>)>,
    pub(crate) outcome: Option<Outcome>,
}

impl State {
    /// A deletion is under way: its fonts are being deactivated, or activated again.
    pub(crate) fn busy(&self) -> bool {
        self.waiting.is_some() || self.reactivate.is_some()
    }

    /// Unticks the files the library read again or no longer has: `before` is the library the
    /// ticks were set in, `now` the one shown from here on.
    pub(super) fn follow(&mut self, before: &Snapshot, now: &Snapshot) {
        if before.generation != now.generation {
            self.ticked.retain(|path| library_file(before, path).map(|file| &file.key) == library_file(now, path).map(|file| &file.key));
        }
    }
}

/// The file at `path` in the library's folders, as `snapshot` has it.
fn library_file<'s>(snapshot: &'s Snapshot, path: &Path) -> Option<&'s FileEntry> {
    let at = snapshot.files.binary_search_by(|file| file.key.path.as_path().cmp(path)).ok()?;
    let in_folders = snapshot.file_origin(u32::try_from(at).ok()?).is_none();
    snapshot.files.get(at).filter(|_| in_folders).map(|file| &**file)
}

/// The library-folder files of `face`'s copies, the hidden ones included.
fn files_of(snapshot: &Snapshot, face: &FaceRecord) -> Vec<(FaceCopy, PathBuf)> {
    let mut files: Vec<(FaceCopy, PathBuf)> = Vec::new();
    for &copy in snapshot.copies(face).iter().chain(snapshot.hidden_copies(face)) {
        if snapshot.file_origin(copy.file).is_some() {
            continue;
        }
        if let Some((file, _)) = snapshot.scanned(copy)
            && !files.iter().any(|(_, path)| *path == file.key.path)
        {
            files.push((copy, file.key.path.clone()));
        }
    }
    files
}

/// The name a face goes by: its family's name and its style, which an entry of one style has in its name.
fn face_name(snapshot: &Snapshot, face: &FaceRecord) -> String {
    match snapshot.family_of(face) {
        Some(family) if snapshot.grouping == Grouping::Styles => family.name.to_string(),
        Some(family) => format!("{} {}", family.name, face.style),
        None => face.style.to_string(),
    }
}

/// The fonts in more than one file of the library's folders that is not `leaving` them, by name, each
/// with its copies oldest first.
pub fn duplicates(snapshot: &Snapshot, leaving: &BTreeSet<PathBuf>) -> Vec<Duplicate> {
    let mut list: Vec<Duplicate> = snapshot
        .faces
        .iter()
        .filter_map(|face| {
            let mut files = files_of(snapshot, face);
            files.retain(|(_, path)| !leaving.contains(path));
            if files.len() < 2 {
                return None;
            }
            let mut copies: Vec<Copy> = files
                .into_iter()
                .filter_map(|(copy, path)| {
                    let (file, _) = snapshot.scanned(copy)?;
                    let modified = file.key.stamp.modified.and_then(|nanos| i64::try_from(nanos.div_euclid(1_000_000_000)).ok());
                    Some(Copy { path, stamp: file.key.stamp, modified })
                })
                .collect();
            copies.sort_by(|a, b| a.modified.unwrap_or(i64::MAX).cmp(&b.modified.unwrap_or(i64::MAX)).then_with(|| a.path.cmp(&b.path)));
            Some(Duplicate { id: face.id, name: face_name(snapshot, face), copies })
        })
        .collect();
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
    list
}

/// Whether the file at `path` is on disk with the stamp `read`, the one the library read it with.
fn unchanged(path: &Path, read: Stamp) -> bool {
    Stamp::at(path) == Some(read)
}

/// Every copy of `list` that is on disk as the library read it, but each font's oldest one that
/// is: a file that is some font's oldest copy stays unticked. A copy whose file is gone, in a
/// folder that was deleted, renamed or unplugged, or has changed is neither ticked nor kept.
pub fn all_but_oldest(list: &[Duplicate]) -> BTreeSet<PathBuf> {
    let present: Vec<Vec<&Copy>> =
        list.iter().map(|duplicate| duplicate.copies.iter().filter(|copy| unchanged(&copy.path, copy.stamp)).collect()).collect();
    let kept: BTreeSet<&Path> = present.iter().filter_map(|copies| copies.first()).map(|copy| copy.path.as_path()).collect();
    present.iter().flat_map(|copies| copies.iter().skip(1)).map(|copy| copy.path.clone()).filter(|path| !kept.contains(path.as_path())).collect()
}

/// The names of the fonts in `file` no copy of which is in a file that stays, as `stays` says.
fn last_in(snapshot: &Snapshot, file: &FileEntry, stays: &dyn Fn(&FileKey) -> bool) -> Vec<String> {
    let mut names = Vec::new();
    for scanned in &file.faces {
        let Some(face) = snapshot.face(scanned.id) else {
            names.push(format!("{} {}", scanned.family, scanned.style));
            continue;
        };
        let mut copies = snapshot.copies(face).iter().chain(snapshot.hidden_copies(face));
        if !copies.any(|&copy| snapshot.scanned(copy).is_some_and(|(file, _)| stays(&file.key))) {
            names.push(face_name(snapshot, face));
        }
    }
    names
}

/// The names of the fonts in the files `going` no copy of which is in a file that stays, as
/// `stays` says, by name.
fn lost(snapshot: &Snapshot, going: &BTreeSet<PathBuf>, stays: &dyn Fn(&FileKey) -> bool) -> Vec<String> {
    let files = going.iter().filter_map(|path| library_file(snapshot, path));
    let names: BTreeSet<String> = files.flat_map(|file| last_in(snapshot, file, stays)).collect();
    names.into_iter().collect()
}

/// Where the file or link at `path` itself is, the links among its folders followed.
pub(super) fn place(path: &Path) -> Option<PathBuf> {
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

/// The [`place`] of the file or link at `path` and, for a link, of each one it leads through and of
/// the file at its end; `None` when that can't be told.
pub(super) fn trail(path: &Path) -> Option<Vec<PathBuf>> {
    let mut at = path.to_path_buf();
    let mut places = Vec::new();
    for _ in 0..MAX_LINKS {
        let here = place(&at)?;
        let to = std::fs::read_link(&here);
        let next = to.map(|to| here.parent().map_or_else(|| to.clone(), |folder| folder.join(&to)));
        places.push(here);
        match next {
            Ok(next) => at = next,
            Err(_) => return Some(places),
        }
    }
    None
}

/// Whether `path` is, or leads through links to, a file or link at one of `places` ([`place`]):
/// without those it can't be read.
fn needs(path: &Path, places: &BTreeSet<PathBuf>) -> bool {
    trail(path).is_none_or(|trail| trail.iter().any(|here| places.contains(here)))
}

/// Tells whether a file, an installed one too, still holds the fonts the library read in it once
/// the files `going` are deleted: it is not one of them, nor a link to one, and is unchanged.
fn stays_without(going: &BTreeSet<PathBuf>) -> impl Fn(&FileKey) -> bool {
    let places: BTreeSet<PathBuf> = going.iter().filter_map(|path| place(path)).collect();
    move |key| !going.contains(&key.path) && unchanged(&key.path, key.stamp) && !needs(&key.path, &places)
}

/// Why the file `key`, whose deletion was confirmed, can't be deleted now; `None` when it can.
/// `stays` tells which files stay, and `used` which ones activation uses. The installed fonts are
/// listed ([`Library::knows_installed`]).
fn why_it_stays(library: &Library, key: &FileKey, stays: &dyn Fn(&FileKey) -> bool, used: &trash::Used, words: &LibraryWords) -> Option<String> {
    let Some(now) = Stamp::at(&key.path) else {
        return Some(words.duplicates_gone.as_str().to_owned());
    };
    let Some(file) = library_file(&library.snapshot, &key.path).filter(|file| file.key == *key && now == key.stamp) else {
        return Some(words.duplicates_rewritten.as_str().to_owned());
    };
    if library.is_installed(&key.path) {
        return Some(words.duplicates_installed.as_str().to_owned());
    }
    let last = last_in(&library.snapshot, file, stays);
    if !last.is_empty() {
        return Some(words.duplicates_no_copy.fill(&[("fonts", last.join(", ").as_str())]).to_string());
    }
    if library.file_in_use(&key.path) || used.holds(&key.path) {
        return Some(trash::unknown(library, words).unwrap_or_else(|| words.trash_still_active.as_str().to_owned()));
    }
    (!library.duplicates.ticked.contains(&key.path)).then(|| words.duplicates_unticked.as_str().to_owned())
}

/// The paths of `paths` that are not files of the library's folders in `snapshot`: unscanned
/// files, files outside the folders and installed fonts.
fn outside(snapshot: &Snapshot, paths: &BTreeSet<PathBuf>) -> Vec<PathBuf> {
    paths.iter().filter(|path| library_file(snapshot, path).is_none()).cloned().collect()
}

/// Why deleting `paths` is refused in `snapshot`: a path that is not a library file, or a font
/// whose last copy that is not `leaving` too is among them.
fn refusal(snapshot: &Snapshot, paths: &BTreeSet<PathBuf>, leaving: &BTreeSet<PathBuf>, words: &LibraryWords) -> Option<String> {
    let outside = outside(snapshot, paths);
    if !outside.is_empty() {
        let files = outside.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join(", ");
        return Some(words.duplicates_not_library.fill(&[("files", files.as_str())]).to_string());
    }
    let lost = lost(snapshot, paths, &stays_without(&(paths | leaving)));
    if !lost.is_empty() {
        return Some(words.duplicates_last_copy.fill(&[("fonts", lost.join(", ").as_str())]).to_string());
    }
    None
}

/// Whether a face in `state` is wanted, so it is deactivated before its file is deleted.
fn wanted(state: &FaceState) -> bool {
    matches!(state, FaceState::Active | FaceState::Pending | FaceState::Waiting(_) | FaceState::Blocked(_) | FaceState::Failed(_))
}

impl Library {
    /// The fonts in more than one file of the library's folders, without the files on their way to
    /// the trash, worked out once for a snapshot and these files.
    pub(crate) fn duplicates(&mut self) -> Arc<Vec<Duplicate>> {
        let at = self.snapshot.generation;
        let leaving = self.trash.leaving_files();
        match &self.duplicates.listed {
            Some((of, without, list)) if *of == at && *without == leaving => Arc::clone(list),
            _ => {
                let list = Arc::new(duplicates(&self.snapshot, &leaving));
                self.duplicates.listed = Some((at, leaving, Arc::clone(&list)));
                list
            }
        }
    }

    /// Deletes the files `paths` for good, once their active fonts are deactivated, each if it is
    /// ticked and nothing else keeps it ([`why_it_stays`]). Refused as a whole, with the reason in
    /// the outcome, while another deletion is under way, while a path is not a file of the
    /// library's folders, while it would take the last copy of a font, or while activation can't
    /// be changed.
    pub(crate) fn delete_copies(&mut self, paths: Vec<PathBuf>, words: &LibraryWords) {
        self.duplicates.confirming = false;
        let ticked: BTreeSet<PathBuf> = paths.into_iter().collect();
        if ticked.is_empty() {
            return;
        }
        if self.duplicates.busy() {
            self.refuse_deletion(words.duplicates_busy.as_str().to_owned());
            return;
        }
        if let Some(refused) = refusal(&self.snapshot, &ticked, &self.trash.leaving_files(), words) {
            self.refuse_deletion(refused);
            // The page offers no such deletion: the files on disk are not as the library read them.
            self.service.rescan();
            return;
        }
        let state = self.activation.state_arc();
        let files: Vec<FileKey> = ticked.iter().filter_map(|path| library_file(&self.snapshot, path)).map(|file| file.key.clone()).collect();
        let mut faces: Vec<FaceId> = ticked
            .iter()
            .filter_map(|path| library_file(&self.snapshot, path))
            .flat_map(|file| file.faces.iter().map(|face| face.id))
            .filter(|&face| wanted(state.face(face)) || self.copies.moving(face))
            .collect();
        faces.sort();
        faces.dedup();
        if !faces.is_empty() {
            if let Some(why) = self.activation.refused(words) {
                self.refuse_deletion(words.duplicates_refused.fill(&[("reason", why.as_str())]).to_string());
                return;
            }
            self.change_activation(&Target::Faces(faces.clone()), Change::Deactivate);
        }
        self.duplicates.outcome = None;
        self.duplicates.waiting = Some((files, faces));
    }

    /// Says on the page, and to a screen reader at once, why nothing was deleted.
    fn refuse_deletion(&mut self, refused: String) {
        announce(&self.repaint, refused.clone(), Politeness::Assertive);
        self.duplicates.outcome = Some(Outcome { refused: Some(refused), ..Outcome::default() });
        self.repaint.request_repaint();
    }
}

/// Deletes the waiting files that nothing keeps ([`why_it_stays`]) once the installed fonts are
/// listed and none of the fonts in the files waits for the activation worker, says how it went,
/// and activates the fonts again once the library no longer lists the deleted files.
pub(super) fn pump(library: &mut Library, words: &LibraryWords, format: &Format) {
    if let Some((files, faces)) = library.duplicates.waiting.take() {
        let state = library.activation.state_arc();
        let held = files.iter().filter_map(|key| library_file(&library.snapshot, &key.path)).flat_map(|file| file.faces.iter().map(|face| face.id));
        let pending = faces.iter().copied().chain(held).any(|face| *state.face(face) == FaceState::Pending);
        if library.knows_installed() && !pending {
            let ticked = &library.duplicates.ticked;
            let going: BTreeSet<PathBuf> = files.iter().map(|key| key.path.clone()).filter(|path| ticked.contains(path)).collect();
            let without = &going | &library.trash.leaving_files();
            let stays = stays_without(&without);
            let used = trash::Used::of(library.activation.latest_state());
            let mut outcome = Outcome::default();
            let mut gone = Vec::new();
            for key in files {
                let kept = why_it_stays(library, &key, &stays, &used, words);
                match kept.map_or_else(|| std::fs::remove_file(&key.path).map_err(|e| e.to_string()), Err) {
                    Ok(()) => {
                        outcome.deleted += 1;
                        gone.push(key.path);
                    }
                    Err(why) => outcome.failed.push((key.path, why)),
                }
            }
            library.duplicates.ticked.retain(|path| !gone.contains(path));
            library.service.rescan();
            let n = outcome.deleted as u64;
            let deleted = words.duplicates_deleted.text(n, &format.integer(n)).to_string();
            if outcome.failed.is_empty() {
                announce(&library.repaint, deleted, Politeness::Polite);
            } else {
                let failed = outcome.failed.iter().map(|(file, error)| {
                    words.duplicates_failed.fill(&[("file", file.display().to_string().as_str()), ("error", error.as_str())]).to_string()
                });
                let text = std::iter::once(deleted).chain(failed).collect::<Vec<_>>().join(" ");
                announce(&library.repaint, text, Politeness::Assertive);
            }
            library.duplicates.outcome = Some(outcome);
            if !faces.is_empty() {
                library.duplicates.reactivate = Some((gone, faces));
            }
            library.repaint.request_repaint();
        } else {
            library.duplicates.waiting = Some((files, faces));
        }
    }
    if let Some((gone, faces)) = library.duplicates.reactivate.take() {
        let snapshot = Arc::clone(&library.snapshot);
        if snapshot.files.iter().any(|file| gone.contains(&file.key.path)) {
            library.duplicates.reactivate = Some((gone, faces));
        } else {
            let faces: Vec<FaceId> = faces.into_iter().filter(|&face| snapshot.face(face).is_some()).collect();
            if !faces.is_empty() {
                library.activation.request(Request::Activate(faces));
            }
        }
    }
}

impl Library {
    /// The names of the fonts whose last copy is among the files `ticked`: the others are ticked,
    /// gone, changed or on their way to the trash. Read each frame, so links between copies are left
    /// to the deletion.
    pub(crate) fn lost_copies(&self, ticked: &BTreeSet<PathBuf>) -> Vec<String> {
        let goes = |path: &Path| ticked.contains(path) || self.trash.leaving(path);
        lost(&self.snapshot, ticked, &|key: &FileKey| !goes(&key.path) && unchanged(&key.path, key.stamp))
    }

    /// Why the ticked copies can't be deleted: they hold the last copy of a font.
    pub(crate) fn keep_one(&self, words: &LibraryWords) -> Option<String> {
        if self.duplicates.ticked.is_empty() {
            return None;
        }
        let lost = self.lost_copies(&self.duplicates.ticked);
        (!lost.is_empty()).then(|| words.duplicates_keep_one.fill(&[("fonts", lost.join(", ").as_str())]).to_string())
    }

    /// Opens Settings on the Duplicates page.
    pub(crate) fn show_duplicates(&mut self) {
        self.activation_ui.settings.open_on(PAGE);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::library::flow_tests::temp_folder;

    #[test]
    fn a_file_stays_only_if_it_is_unchanged_and_leads_through_no_deleted_one() {
        let folder = temp_folder("duplicates-links");
        let at = |name: &str| folder.0.join(name);
        for name in ["kept", "going", "changed"] {
            std::fs::write(at(name), name).expect("a file is written");
        }
        std::fs::create_dir(at("folder")).expect("the folder is made");
        std::fs::write(at("folder/going"), "going").expect("a file is written");
        for (to, link) in [("kept", "to-kept"), ("going", "to-going"), ("to-going", "to-link"), ("folder", "other"), ("to-kept", "going-link")] {
            symlink(at(to), at(link)).expect("a link is made");
        }
        symlink("going", at("relative")).expect("a link is made");
        symlink(at("going-link"), at("through")).expect("a link is made");
        let names = ["kept", "to-kept", "going", "to-going", "to-link", "relative", "other/going", "going-link", "through", "changed"];
        let keys: Vec<FileKey> = names.iter().map(|name| FileKey::at(&at(name)).expect("the file is there")).collect();
        std::fs::write(at("changed"), "another font").expect("a file is written");
        let going: BTreeSet<PathBuf> = ["going", "folder/going", "going-link"].iter().map(|name| at(name)).collect();
        let stays = stays_without(&going);
        let kept: Vec<&str> = names.iter().zip(&keys).filter(|&(_, key)| stays(key)).map(|(name, _)| *name).collect();
        assert_eq!(kept, ["kept", "to-kept"]);
    }
}
