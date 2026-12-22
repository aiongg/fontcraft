//! Settings › Duplicates: the fonts that are in the library's folders in more than one file, and
//! deleting the copies the user ticks. Fonts installed on the computer are not listed and never
//! deleted. A deletion is refused while it would take the last copy of any font in the ticked
//! files. Active fonts in the ticked files are deactivated first, so the system lets go of the
//! files, and activated again from a copy that stays once the library has read the change.
//!
//! The files are deleted for good, not moved to the trash: the page and its confirmation say so.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::i18n::Format;
use craft::ui::contract::{Politeness, announce};
use craft_font_activation::{FaceState, Request};
use craft_font_library::{FaceCopy, FaceId, FaceRecord, Snapshot};

use super::Library;
use super::activation::{Change, Target};
use crate::words::LibraryWords;

/// The id of the Duplicates page in the Settings window.
pub(crate) const PAGE: &str = "duplicates";

/// One copy of a font: its file, the file's size in bytes, and its modification time in seconds
/// since 1970.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub path: PathBuf,
    pub len: u64,
    pub modified: Option<i64>,
}

/// A font in more than one file of the library's folders, its copies oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Duplicate {
    pub name: String,
    pub copies: Vec<Copy>,
}

/// What the last deletion did, until the page is left or another one starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// How many files were deleted.
    pub deleted: usize,
    /// Each file that stayed, with the system's message.
    pub failed: Vec<(PathBuf, String)>,
    /// Why nothing was deleted, when the deletion was refused.
    pub refused: Option<String>,
}

/// The ticked copies, the deletion under way and the last one's outcome.
#[derive(Default)]
pub struct State {
    /// The files ticked for deletion.
    pub(crate) ticked: BTreeSet<PathBuf>,
    /// The confirmation is open.
    pub(crate) confirming: bool,
    /// The list, and the generation of the snapshot it was worked out from.
    listed: Option<(u64, Arc<Vec<Duplicate>>)>,
    /// Files whose fonts are being deactivated before they are deleted, and those fonts.
    waiting: Option<(Vec<PathBuf>, Vec<FaceId>)>,
    /// Fonts to activate again once the library no longer lists the deleted files.
    reactivate: Option<(Vec<PathBuf>, Vec<FaceId>)>,
    pub(crate) outcome: Option<Outcome>,
}

impl State {
    /// A deletion is under way: its fonts are being deactivated, or activated again.
    pub(crate) fn busy(&self) -> bool {
        self.waiting.is_some() || self.reactivate.is_some()
    }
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

/// The name a face goes by: its family's name and its style.
fn face_name(snapshot: &Snapshot, face: &FaceRecord) -> String {
    match snapshot.family_of(face) {
        Some(family) => format!("{} {}", family.name, face.style),
        None => face.style.to_string(),
    }
}

/// The fonts in more than one file of the library's folders, by name, each with its copies oldest
/// first.
pub fn duplicates(snapshot: &Snapshot) -> Vec<Duplicate> {
    let mut list: Vec<Duplicate> = snapshot
        .faces
        .iter()
        .filter_map(|face| {
            let files = files_of(snapshot, face);
            if files.len() < 2 {
                return None;
            }
            let mut copies: Vec<Copy> = files
                .into_iter()
                .filter_map(|(copy, path)| {
                    let (file, _) = snapshot.scanned(copy)?;
                    let modified = file.key.stamp.modified.and_then(|nanos| i64::try_from(nanos.div_euclid(1_000_000_000)).ok());
                    Some(Copy { path, len: file.key.stamp.len, modified })
                })
                .collect();
            copies.sort_by(|a, b| a.modified.unwrap_or(i64::MAX).cmp(&b.modified.unwrap_or(i64::MAX)).then_with(|| a.path.cmp(&b.path)));
            Some(Duplicate { name: face_name(snapshot, face), copies })
        })
        .collect();
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
    list
}

/// Every copy of `list` that is on disk but each font's oldest one that is: a file that is some
/// font's oldest copy stays unticked. A copy whose file is gone, in a folder that was deleted,
/// renamed or unplugged, is neither ticked nor kept.
pub fn all_but_oldest(list: &[Duplicate]) -> BTreeSet<PathBuf> {
    let present: Vec<Vec<&Copy>> = list.iter().map(|duplicate| duplicate.copies.iter().filter(|copy| copy.path.is_file()).collect()).collect();
    let kept: BTreeSet<&Path> = present.iter().filter_map(|copies| copies.first()).map(|copy| copy.path.as_path()).collect();
    present.iter().flat_map(|copies| copies.iter().skip(1)).map(|copy| copy.path.clone()).filter(|path| !kept.contains(path.as_path())).collect()
}

/// The names of the fonts in the files `ticked` that would have no copy left once they are
/// deleted. A copy stays if it is not ticked and its file is on disk now, installed copies
/// included; the library keeps listing the files of a folder that is gone.
pub fn lost(snapshot: &Snapshot, ticked: &BTreeSet<PathBuf>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for file in snapshot.files.iter().filter(|file| ticked.contains(&file.key.path)) {
        for scanned in &file.faces {
            let Some(face) = snapshot.face(scanned.id) else { continue };
            let stays = snapshot
                .copies(face)
                .iter()
                .chain(snapshot.hidden_copies(face))
                .any(|&copy| snapshot.scanned(copy).is_some_and(|(file, _)| !ticked.contains(&file.key.path) && file.key.path.is_file()));
            let name = face_name(snapshot, face);
            if !stays && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

/// The paths of `paths` that are not files of the library's folders in `snapshot`: unscanned
/// files, files outside the folders and installed fonts.
fn outside(snapshot: &Snapshot, paths: &BTreeSet<PathBuf>) -> Vec<PathBuf> {
    let library: BTreeSet<&Path> =
        (0u32..).zip(&snapshot.files).filter(|&(at, _)| snapshot.file_origin(at).is_none()).map(|(_, file)| file.key.path.as_path()).collect();
    paths.iter().filter(|path| !library.contains(path.as_path())).cloned().collect()
}

/// Why deleting `paths` is refused in `snapshot`: a path that is not a library file, or a font
/// whose last copy is among them.
fn refusal(snapshot: &Snapshot, paths: &BTreeSet<PathBuf>, words: &LibraryWords) -> Option<String> {
    let outside = outside(snapshot, paths);
    if !outside.is_empty() {
        let files = outside.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join(", ");
        return Some(words.duplicates_not_library.fill(&[("files", files.as_str())]).to_string());
    }
    let lost = lost(snapshot, paths);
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
    /// The fonts in more than one file of the library's folders, worked out once per snapshot.
    pub(crate) fn duplicates(&mut self) -> Arc<Vec<Duplicate>> {
        let at = self.snapshot.generation;
        match &self.duplicates.listed {
            Some((of, list)) if *of == at => Arc::clone(list),
            _ => {
                let list = Arc::new(duplicates(&self.snapshot));
                self.duplicates.listed = Some((at, Arc::clone(&list)));
                list
            }
        }
    }

    /// Deletes the files `paths` for good, once their active fonts are deactivated. Refused, with
    /// the reason in the outcome, while another deletion is under way, while a path is not a file
    /// of the library's folders, while it would take the last copy of a font, or while activation
    /// can't be changed.
    pub(crate) fn delete_copies(&mut self, paths: Vec<PathBuf>, words: &LibraryWords) {
        self.duplicates.confirming = false;
        let ticked: BTreeSet<PathBuf> = paths.into_iter().collect();
        if ticked.is_empty() {
            return;
        }
        let refused = if self.duplicates.busy() { Some(words.duplicates_busy.as_str().to_owned()) } else { refusal(&self.snapshot, &ticked, words) };
        if let Some(refused) = refused {
            self.refuse_deletion(refused);
            return;
        }
        let state = self.activation.state_arc();
        let mut faces: Vec<FaceId> = self
            .snapshot
            .files
            .iter()
            .filter(|file| ticked.contains(&file.key.path))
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
        self.duplicates.waiting = Some((ticked.into_iter().collect(), faces));
    }

    /// Says on the page, and to a screen reader at once, why nothing was deleted.
    fn refuse_deletion(&mut self, refused: String) {
        announce(&self.repaint, refused.clone(), Politeness::Assertive);
        self.duplicates.outcome = Some(Outcome { refused: Some(refused), ..Outcome::default() });
        self.repaint.request_repaint();
    }
}

/// Deletes the waiting files once none of their fonts waits for the activation worker, says how
/// it went, and activates the fonts again once the library no longer lists the deleted files.
pub(super) fn pump(library: &mut Library, words: &LibraryWords, format: &Format) {
    if let Some((paths, faces)) = library.duplicates.waiting.take() {
        let state = library.activation.state_arc();
        if faces.iter().any(|&face| *state.face(face) == FaceState::Pending) {
            library.duplicates.waiting = Some((paths, faces));
        } else if let Some(refused) = refusal(&library.snapshot, &paths.iter().cloned().collect(), words) {
            // The library changed while the fonts were deactivated: they come back as they were.
            library.refuse_deletion(refused);
            let faces: Vec<FaceId> = faces.into_iter().filter(|&face| library.snapshot.face(face).is_some()).collect();
            if !faces.is_empty() {
                library.activation.request(Request::Activate(faces));
            }
        } else {
            let mut outcome = Outcome::default();
            let mut gone = Vec::new();
            for path in paths {
                match std::fs::remove_file(&path) {
                    Ok(()) => {
                        outcome.deleted += 1;
                        gone.push(path);
                    }
                    Err(e) => outcome.failed.push((path, e.to_string())),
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
    /// The names of the fonts whose last copy is among the files `ticked`.
    pub(crate) fn lost_copies(&self, ticked: &BTreeSet<PathBuf>) -> Vec<String> {
        lost(&self.snapshot, ticked)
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
