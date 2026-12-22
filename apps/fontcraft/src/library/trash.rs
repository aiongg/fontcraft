//! Moving library fonts to the system's Trash or Recycle Bin, and putting them back. Nothing is
//! deleted for good: a file the system can't recycle stays where it is and is reported. In a
//! folder's view only the files in that folder move, in any other view every copy in the library.
//! Fonts active from a file that moves are deactivated first, so the system lets go of the file
//! and the activation ledger forgets it; a font active from a copy that stays is left active, and
//! a file still registered in the system never moves. Each file is on the [`record`] before it
//! moves and as it has moved, so Undo can move it back to its folder, in this session or a later
//! one, for as long as the trash holds it.

mod record;

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use craft::egui::Ui;
use craft::i18n::Format;
use craft::theme::variant::Tone;
use craft::ui::contract::{Politeness, Show as _, announce};
use craft::ui::dialog::{DialogHost, PromptAnswer, PromptChoice, StandardPrompt};
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::runtime::env::{Env, Label};
use craft_font_activation::{ActivationState, FaceState, Request};
use craft_font_library::{FaceId, FamilyKey, Snapshot, View};
use serde::Deserialize;

use super::activation::{Change, Target, changeable};
use super::{Action, Library, Place};
use crate::words::LibraryWords;
use record::{Log, Move, Record};

/// A file moved to the trash, and where it went.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Trashed {
    /// Where the file was.
    pub from: PathBuf,
    /// Where the file is in the trash.
    pub at: PathBuf,
    /// The system's note about the file in the trash, removed when the file comes back.
    #[serde(default)]
    pub info: Option<PathBuf>,
}

/// Moves files to the system's trash. The library holds one so tests can stand in for the real
/// trash.
pub trait Trasher: Send + Sync {
    /// Moves each of `paths` to the trash, in order: where each went (`None` when the system
    /// doesn't say), or the system's message when it stays where it is.
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<Trashed>, String>>;

    /// How many files to hand over at a time. Where each went is on the record after each time.
    fn at_once(&self) -> usize {
        1
    }

    /// Finds the file that was at `from` in the trash, for a move that ended before it said where
    /// the file went; `is` tells whether a file in the trash is that one.
    fn find(&self, from: &Path, is: &dyn Fn(&Path) -> bool) -> Option<Trashed> {
        let _ = (from, is);
        None
    }
}

/// The system's Trash or Recycle Bin.
pub struct SystemTrash;

/// On macOS the file manager's own call moves the file and says where it went.
#[cfg(target_os = "macos")]
impl Trasher for SystemTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<Trashed>, String>> {
        let one = |from: &PathBuf| craft_font_os_macos_shim::trash_file(from).map(|at| Trashed { from: from.clone(), at, info: None });
        paths.iter().map(|from| one(from).map(Some).map_err(|e| e.to_string())).collect()
    }

    /// Looks through the user's Trash folder, where this app may: a file there keeps its name, with
    /// the time after it when the name was taken.
    fn find(&self, from: &Path, is: &dyn Fn(&Path) -> bool) -> Option<Trashed> {
        let stem = from.file_stem()?.as_encoded_bytes();
        let named = |at: &PathBuf| at.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(stem));
        let entries = std::fs::read_dir(std::env::home_dir()?.join(".Trash")).ok()?;
        let at = entries.flatten().map(|entry| entry.path()).find(|at| named(at) && is(at))?;
        Some(Trashed { from: from.to_path_buf(), at, info: None })
    }
}

/// Elsewhere the trash is listed before and after the move: its new items are the moved files.
/// Listing a full trash takes a while, so many files share it.
#[cfg(not(target_os = "macos"))]
impl Trasher for SystemTrash {
    fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<Trashed>, String>> {
        let listed = || ::trash::os_limited::list().inspect_err(|e| log::warn!("listing the trash: {e}")).ok();
        let before: Option<HashSet<std::ffi::OsString>> = listed().map(|items| items.into_iter().map(|item| item.id).collect());
        // The trash records the path with its folder resolved, as it was before the move.
        let resolved: Vec<PathBuf> = paths.iter().map(|path| resolved(path)).collect();
        let context = ::trash::TrashContext::new();
        let done: Vec<Result<(), String>> = paths.iter().map(|path| context.delete(path).map_err(|e| e.to_string())).collect();
        let mut new = match before {
            Some(before) if done.iter().any(Result::is_ok) => {
                listed().unwrap_or_default().into_iter().filter(|item| !before.contains(&item.id)).collect()
            }
            _ => Vec::new(),
        };
        let mut found = |from: &PathBuf, resolved: &Path| {
            let index = new.iter().position(|item| {
                let original = plain(&item.original_path());
                original == plain(from) || original == plain(resolved)
            })?;
            let item = new.swap_remove(index);
            let (at, info) = in_trash(Path::new(&item.id));
            at.exists().then(|| Trashed { from: from.clone(), at, info })
        };
        paths.iter().zip(&resolved).zip(done).map(|((from, resolved), done)| done.map(|()| found(from, resolved))).collect()
    }

    fn at_once(&self) -> usize {
        64
    }

    fn find(&self, from: &Path, is: &dyn Fn(&Path) -> bool) -> Option<Trashed> {
        let items = ::trash::os_limited::list().inspect_err(|e| log::warn!("listing the trash: {e}")).ok()?;
        let (from_plain, resolved) = (plain(from), plain(&resolved(from)));
        items.into_iter().find_map(|item| {
            let original = plain(&item.original_path());
            let (at, info) = in_trash(Path::new(&item.id));
            ((original == from_plain || original == resolved) && is(&at)).then(|| Trashed { from: from.to_path_buf(), at, info })
        })
    }
}

/// `path` with its folder resolved, as the trash records it.
#[cfg(not(target_os = "macos"))]
fn resolved(path: &Path) -> PathBuf {
    match (path.parent().and_then(|folder| folder.canonicalize().ok()), path.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => path.to_path_buf(),
    }
}

/// `path` as text to compare: without Windows' long-path prefix, and on Windows in lower case.
#[cfg(not(target_os = "macos"))]
fn plain(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if cfg!(windows) { text.to_lowercase() } else { text.to_owned() }
}

/// The file in the Recycle Bin of the item `id` (the file's own path, `$R…`) and its note (the
/// `$I…` file beside it).
#[cfg(windows)]
fn in_trash(id: &Path) -> (PathBuf, Option<PathBuf>) {
    let info =
        id.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix("$R")).map(|rest| id.with_file_name(format!("$I{rest}")));
    (id.to_path_buf(), info)
}

/// The file in the freedesktop trash of the item `id` (its `info/<name>.trashinfo` note): the
/// trash's `files/<name>`, and the note.
#[cfg(all(not(windows), not(target_os = "macos")))]
fn in_trash(id: &Path) -> (PathBuf, Option<PathBuf>) {
    let at = match (id.parent().and_then(Path::parent), id.file_stem()) {
        (Some(trash), Some(name)) => trash.join("files").join(name),
        _ => PathBuf::new(),
    };
    (at, Some(id.to_path_buf()))
}

/// What a Move to Trash moves: each library file, with the faces in it as the prompt opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    files: Vec<(PathBuf, Vec<FaceId>)>,
}

impl Plan {
    fn faces(&self) -> impl Iterator<Item = FaceId> + '_ {
        self.files.iter().flat_map(|(_, faces)| faces.iter().copied())
    }

    /// The faces to deactivate so that the system lets go of these files and none of them is
    /// registered later: those wanted from one of them, not those wanted from a file that stays.
    /// A file that shares a wanted face with a registered file that stays can't be let go without
    /// that one, so its faces are left alone and it stays too.
    fn held_faces(&self, state: &ActivationState, snapshot: &Snapshot) -> BTreeSet<FaceId> {
        let moving: HashSet<&Path> = self.files.iter().map(|(path, _)| path.as_path()).collect();
        let staying = state.registered().iter().filter(|(path, _)| !moving.contains(path.as_path()));
        let kept: HashSet<FaceId> = staying.flat_map(|(_, faces)| faces.iter().copied()).collect();
        // A face with no file yet would be registered from the copy the library lists first.
        let first = |face: FaceId| snapshot.face(face).and_then(|face| snapshot.preferred(face)).map(|(file, _)| file.key.path.as_path());
        let mut held = BTreeSet::new();
        for (path, faces) in &self.files {
            if let Some(registered) = state.registered().get(path) {
                let holding = |face: &FaceId| state.file(*face).is_some() || wanted(state.face(*face));
                let holders: Vec<FaceId> = registered.iter().copied().filter(holding).collect();
                if !holders.iter().any(|face| kept.contains(face)) {
                    held.extend(holders);
                }
            } else {
                let from_here = |face: &FaceId| match state.file(*face) {
                    Some(file) => file == path,
                    None => wanted(state.face(*face)) && first(*face) == Some(path.as_path()),
                };
                held.extend(faces.iter().copied().filter(from_here));
            }
        }
        held
    }
}

/// What a Move to Trash finds of the families it is asked for.
#[derive(Default)]
struct Found {
    plan: Plan,
    /// The names of the families that lose a file.
    families: Vec<Arc<str>>,
    /// They have installed copies, which stay.
    installed: bool,
    /// They have files outside the folder shown, which stay.
    elsewhere: bool,
    /// The files hold fonts of other families too.
    others: bool,
}

/// The tag of the Move to Trash prompt.
struct TrashFiles(Plan);

/// What a move to the trash has to report: each file with the reason it stayed.
type Stayed = Vec<(PathBuf, String)>;

/// A move to the trash, once it is done.
struct Moved {
    /// How many files moved.
    moved: usize,
    /// Each file that stayed, with the reason.
    stayed: Stayed,
    /// The moved files, for Undo; `None` when there was nothing to move.
    back: Option<Move>,
}

/// The move under way.
struct Moving {
    done: Receiver<Moved>,
    /// The files that stayed before it started.
    stayed: Stayed,
    /// The moves on the record as it started.
    known: Vec<String>,
}

/// The last move, for its notice.
struct Done {
    /// How many files moved.
    moved: usize,
    /// How many of them Undo can put back.
    back: usize,
    /// The move on the record.
    name: Option<String>,
    /// Why the record lacks it, when it does.
    unsaved: Option<String>,
}

/// The name of version 0.1.0's record file in the library's data folder, whose moves join the
/// [`record`] beside it.
pub(super) const RECORD_FILE: &str = "trash-record.v1.json";

/// Why a file was not put back.
#[derive(Debug, PartialEq, Eq)]
enum NotBack {
    /// It is no longer in the trash, or this app can't reach it there.
    Gone,
    /// The system's message.
    Failed(String),
}

/// Moves the file of `entry` out of the trash into its old folder, under its old name or, when
/// that is taken, the first free numbered form of it: where it went.
fn put_back(entry: &Trashed) -> Result<PathBuf, NotBack> {
    let failed = |e: io::Error| NotBack::Failed(e.to_string());
    if let Some(folder) = entry.from.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    let to = place(&entry.at, &entry.from).map_err(failed)?;
    if let Some(info) = &entry.info
        && let Err(e) = std::fs::remove_file(info)
        && e.kind() != ErrorKind::NotFound
    {
        log::warn!("removing the trash's note {}: {e}", info.display());
    }
    Ok(to)
}

/// Moves the file `at` to `to` or, when that is taken, the first free form of it with " 2", " 3"…
/// after its stem: where it went. A rename replaces the file in its way, even one that came after
/// a look at the name. A hard link and a new file never do, so one of them takes the name first.
fn place(at: &Path, to: &Path) -> io::Result<PathBuf> {
    let stem = to.file_stem().unwrap_or_default();
    let numbered = |n: u32| {
        let mut name = stem.to_os_string();
        name.push(format!(" {n}"));
        if let Some(extension) = to.extension() {
            name.push(".");
            name.push(extension);
        }
        to.with_file_name(name)
    };
    for candidate in std::iter::once(to.to_path_buf()).chain((2..u32::MAX).map(numbered)) {
        match std::fs::hard_link(at, &candidate) {
            Ok(()) => {
                remove_moved(at);
                return Ok(candidate);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            // Another volume, or one without hard links.
            Err(_) => {}
        }
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
        // The name now holds an empty file of ours, which the file may replace.
        let moved = match std::fs::rename(at, &candidate) {
            Err(e) if e.kind() == ErrorKind::CrossesDevices => std::fs::copy(at, &candidate).map(|_| {
                if let Err(e) = OpenOptions::new().write(true).open(&candidate).and_then(|file| file.sync_all()) {
                    log::debug!("flushing {}: {e}", candidate.display());
                }
                remove_moved(at);
            }),
            moved => moved,
        };
        if let Err(e) = moved {
            if let Err(e) = std::fs::remove_file(&candidate) {
                log::warn!("removing {} after a failed move: {e}", candidate.display());
            }
            return Err(e);
        }
        return Ok(candidate);
    }
    Err(io::Error::from(ErrorKind::AlreadyExists))
}

/// Removes the file `at`, which is in its new place too.
fn remove_moved(at: &Path) {
    if let Err(e) = std::fs::remove_file(at) {
        log::warn!("removing {} after moving it: {e}", at.display());
    }
}

/// The files on their way to the trash, and the moves Undo can take back.
pub(super) struct State {
    trasher: Arc<dyn Trasher>,
    /// The moves confirmed and not started, the first one first: their fonts are being deactivated,
    /// or another move is under way.
    waiting: VecDeque<Plan>,
    moving: Option<Moving>,
    record: Record,
    /// The last move, until its notice is closed.
    done: Option<Done>,
    /// The move whose notice's Undo was pressed.
    asked: Option<String>,
}

impl State {
    pub(super) fn new(trasher: Arc<dyn Trasher>) -> State {
        State { trasher, waiting: VecDeque::new(), moving: None, record: Record::default(), done: None, asked: None }
    }

    /// Keeps the record of the moves in a folder beside `file`, version 0.1.0's record, read from
    /// both now.
    pub(super) fn keep_record(&mut self, file: PathBuf) {
        self.record = Record::open(&file, self.trasher.as_ref());
    }

    /// Whether Undo has a move to take back.
    pub(super) fn undoable(&self) -> bool {
        self.record.undoable()
    }
}

impl Library {
    /// Moves files to the trash with `trasher` in place of the system's.
    #[cfg(test)]
    pub(crate) fn set_trasher(&mut self, trasher: Arc<dyn Trasher>) {
        self.trash.trasher = trasher;
    }
}

/// What the families `keys` lose, from `snapshot`: their files in the library's folders, or only
/// those in `folder` and below it, the files a folder's view shows.
fn find(snapshot: &Snapshot, keys: &[FamilyKey], folder: Option<&Path>) -> Found {
    let mut found = Found::default();
    let mut files: BTreeSet<u32> = BTreeSet::new();
    for family in keys.iter().filter_map(|key| snapshot.family(key)) {
        let mut any = false;
        for copy in snapshot.faces_of(family).iter().flat_map(|face| snapshot.copies(face)) {
            let Some(entry) = snapshot.files.get(copy.file as usize) else { continue };
            if snapshot.file_origin(copy.file).is_some() {
                found.installed = true;
            } else if folder.is_none_or(|folder| entry.key.path.starts_with(folder)) {
                files.insert(copy.file);
                any = true;
            } else {
                found.elsewhere = true;
            }
        }
        if any {
            found.families.push(Arc::clone(&family.name));
        }
    }
    let keys: HashSet<&FamilyKey> = keys.iter().collect();
    for entry in files.into_iter().filter_map(|file| snapshot.files.get(file as usize)) {
        let faces: Vec<FaceId> = entry.faces.iter().map(|face| face.id).collect();
        let outside = |id: &FaceId| snapshot.face(*id).and_then(|face| snapshot.family_of(face)).is_some_and(|family| !keys.contains(&family.key));
        found.others |= faces.iter().any(outside);
        found.plan.files.push((entry.key.path.clone(), faces));
    }
    found
}

/// How many files the Move to Trash prompt lists.
const LISTED: usize = 10;

/// A line for each file of `plan` when they are in more than one folder, the first [`LISTED`] of
/// them and how many more there are; none when one folder holds them all.
fn listed(plan: &Plan, words: &LibraryWords, format: &Format) -> Vec<Label> {
    let folders: HashSet<Option<&Path>> = plan.files.iter().map(|(path, _)| path.parent()).collect();
    if folders.len() < 2 {
        return Vec::new();
    }
    let mut lines: Vec<Label> = plan.files.iter().take(LISTED).map(|(path, _)| Label::from(path.display().to_string())).collect();
    let more = plan.files.len().saturating_sub(LISTED) as u64;
    if more > 0 {
        lines.push(Label::from(words.trash_more.text(more, &format.integer(more)).to_string()));
    }
    lines
}

/// Whether a face in `state` is wanted, or was refused.
fn wanted(state: &FaceState) -> bool {
    matches!(state, FaceState::Active | FaceState::Pending | FaceState::Waiting(_) | FaceState::Blocked(_) | FaceState::Failed(_))
}

/// The wording of `other` on macOS and Linux, of `windows` on Windows, which calls its trash the
/// Recycle Bin.
fn per_os<'a, T>(other: &'a T, windows: &'a T) -> &'a T {
    if cfg!(windows) { windows } else { other }
}

/// Asks whether to move the files of the families `keys` to the trash: in a folder's view the
/// files in that folder, in any other view all their files in the library's folders. The prompt
/// keeps the files it asks about, so a change of the view or the library while it is open moves
/// no others. Says why instead when none of them can move, or when active fonts among them can't
/// be deactivated now.
pub(super) fn ask(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, format: &Format, keys: &[FamilyKey]) {
    let snapshot = Arc::clone(&library.snapshot);
    let folder = match &library.place {
        Place::Library(View::Folder(folder)) => Some(folder.as_path()),
        _ => None,
    };
    let Found { plan, families, installed, elsewhere, others } = find(&snapshot, keys, folder);
    let title = per_os(&words.trash_title, &words.trash_title_windows).clone();
    if plan.files.is_empty() {
        let why = if elsewhere { &words.trash_none_here } else { &words.trash_unmovable };
        dialogs.open(StandardPrompt::custom(why.clone()).title(title));
        return;
    }
    let state = library.activation.state_arc();
    let active = plan.held_faces(&state, &snapshot).len() as u64;
    if active > 0
        && let Some(why) = library.activation.refused(words)
    {
        dialogs.open(StandardPrompt::custom(Label::from(words.trash_refused.fill(&[("reason", why.as_str())]).to_string())).title(title));
        return;
    }
    let what = match families.as_slice() {
        [name] => name.to_string(),
        names => words.trash_families.text(names.len() as u64, &format.integer(names.len() as u64)).to_string(),
    };
    let count = plan.files.len() as u64;
    let files = words.trash_files.text(count, &format.integer(count)).to_string();
    let question = per_os(&words.trash_question, &words.trash_question_windows).fill(&[("what", what.as_str()), ("files", files.as_str())]);
    let mut prompt = StandardPrompt::custom(Label::from(question.to_string())).title(title.clone());
    if others {
        prompt = prompt.paragraph(words.trash_note.clone());
    }
    if active > 0 {
        prompt = prompt.paragraph(words.trash_deactivates.text(active, &format.integer(active)));
    }
    if installed {
        prompt = prompt.paragraph(words.trash_installed_stay.clone());
    }
    if elsewhere {
        prompt = prompt.paragraph(words.trash_elsewhere_stay.clone());
    }
    let lines = listed(&plan, words, format);
    if !lines.is_empty() {
        prompt = prompt.paragraph(words.trash_listed.clone()).lines(lines);
    }
    // Cancel is the default button, so the move is not the highlighted one.
    dialogs.open(
        prompt
            .button(PromptChoice::Proceed, title)
            .button(PromptChoice::Cancel, cancel.clone())
            .default_choice(PromptChoice::Cancel)
            .tag(TrashFiles(plan)),
    );
}

/// Starts the move the Move to Trash prompt asked about, once the user confirmed it: the fonts
/// active from its files are deactivated, and [`pump`] moves the files once they are.
pub(super) fn take_answer(library: &mut Library, answer: &mut PromptAnswer) {
    if answer.choice != PromptChoice::Proceed {
        return;
    }
    let Some(TrashFiles(plan)) = answer.take_tag::<TrashFiles>() else { return };
    // A font on its way to one of these files would be activated from it as it leaves.
    library.copies.call_off(|_, copy| plan.files.iter().any(|(path, _)| path == copy));
    let state = library.activation.state_arc();
    if state.refused.is_none() {
        let held = plan.held_faces(&state, &library.snapshot);
        let (faces, installed): (Vec<FaceId>, Vec<FaceId>) = held.into_iter().partition(|&face| changeable(state.face(face)));
        // A font installed since it was activated is still registered from its library file.
        if !installed.is_empty() {
            library.activation.request(Request::Deactivate(installed));
        }
        library.change_activation(&Target::Faces(faces), Change::Deactivate);
    }
    library.trash.waiting.push_back(plan);
}

/// Moves the files of the first waiting move none of whose fonts waits for the activation worker,
/// one move at a time and off the window's thread, and reports the move once it is done: a polite
/// announcement and a notice of the files moved, which offers Undo, and a prompt listing each file
/// that stayed and why.
pub(super) fn pump(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, format: &Format) {
    if library.trash.moving.is_none() {
        let state = library.activation.state_arc();
        let ready = |plan: &Plan| !plan.faces().any(|face| *state.face(face) == FaceState::Pending);
        let next = library.trash.waiting.iter().position(ready);
        if let Some(plan) = next.and_then(|at| library.trash.waiting.remove(at)) {
            start(library, plan, &state, words);
        }
    }
    let Some(moving) = &library.trash.moving else { return };
    let result = match moving.done.try_recv() {
        Err(TryRecvError::Empty) => return,
        Ok(done) => Some(done),
        Err(TryRecvError::Disconnected) => None,
    };
    let Some(Moving { stayed: mut before, known, .. }) = library.trash.moving.take() else { return };
    let State { record, trasher, .. } = &mut library.trash;
    let (moved, back) = match result {
        Some(Moved { moved, stayed, back }) => {
            before.extend(stayed);
            (moved, back)
        }
        // The move broke off; what it did is on the record.
        None => {
            log::error!("a move to the trash broke off");
            record.read(&**trasher);
            let back = record.since(&known).cloned();
            (back.as_ref().map_or(0, |back| back.reachable), back)
        }
    };
    let (reachable, name, unsaved) = back.as_ref().map_or((0, None, None), |back| (back.reachable, Some(back.name.clone()), back.unsaved.clone()));
    if let Some(back) = back {
        record.push(back);
    }
    if moved > 0 {
        let done = per_os(&words.trash_done, &words.trash_done_windows).text(moved as u64, &format.integer(moved as u64));
        announce(&library.repaint, done.to_string(), Politeness::Polite);
        library.trash.done = Some(Done { moved, back: reachable, name, unsaved });
    }
    if !before.is_empty() {
        let count = before.len() as u64;
        let prompt = StandardPrompt::custom(words.trash_failed.text(count, &format.integer(count))).title(words.trash_failed_title.clone());
        dialogs.open(prompt.lines(file_lines(words, &before)));
    }
    // The next move starts in the next pass.
    if !library.trash.waiting.is_empty() {
        library.repaint.request_repaint();
    }
}

/// A line for each of `files` with the reason it is listed.
fn file_lines(words: &LibraryWords, files: &[(PathBuf, String)]) -> Vec<Label> {
    let line =
        |(path, why): &(PathBuf, String)| words.trash_failed_file.fill(&[("file", path.display().to_string().as_str()), ("reason", why.as_str())]);
    files.iter().map(|file| Label::from(line(file).to_string())).collect()
}

/// Puts the files of a move back into their folders, where the folder watcher finds them: the move
/// whose notice asked, else the last one Undo can take back. Says how it went: a polite
/// announcement of the files put back, and a prompt listing each file that was not and why. Those
/// stay on the record, so Undo can try them again while the trash holds them.
pub(super) fn undo(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, format: &Format) {
    let State { record, trasher, asked, done, .. } = &mut library.trash;
    let asked = asked.take();
    let Some(mut log) = record.take(&**trasher, asked.as_deref()) else { return };
    done.take_if(|done| done.name.as_deref() == Some(log.name()));
    let gone = per_os(&words.trash_gone, &words.trash_gone_windows).as_str().to_owned();
    let (mut back, mut failed, mut again) = (0_u64, Vec::new(), false);
    for entry in log.entries() {
        let from = entry.file.from.clone();
        let result = if entry.reachable() { put_back(&entry.file) } else { Err(NotBack::Gone) };
        match result {
            Ok(_) => {
                log.back(&from);
                back += 1;
            }
            Err(NotBack::Gone) => failed.push((from, gone.clone())),
            Err(NotBack::Failed(why)) => {
                failed.push((from, why));
                again = true;
            }
        }
    }
    record.put(log, again);
    if back > 0 {
        announce(&library.repaint, words.trash_put_back.text(back, &format.integer(back)).to_string(), Politeness::Polite);
    }
    if !failed.is_empty() {
        let count = failed.len() as u64;
        let prompt = StandardPrompt::custom(words.trash_undo_failed.text(count, &format.integer(count))).title(words.trash_undo_title.clone());
        dialogs.open(prompt.lines(file_lines(words, &failed)));
    }
}

/// The notice of the last move to the trash, with Undo when it can put files back. Closing it
/// leaves Undo in the menu.
pub(super) fn notices(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    let Some(Done { moved, back, name, unsaved }) = &library.trash.done else { return };
    let (moved, back) = (*moved, *back);
    let env = Env::of(ui);
    let format = env.format();
    let count = |n: usize| (n as u64, format.integer(n as u64));
    let (n, text) = count(moved);
    let mut notice = Notice::new(Tone::Good, per_os(&words.trash_done, &words.trash_done_windows).text(n, &text)).layout(NoticeLayout::Bar);
    let mut lines = Vec::new();
    if back > 0 {
        notice = notice.action(NoticeAction::new(words.trash_undo.clone()));
        if back < moved {
            let (n, text) = count(back);
            lines.push(words.trash_undo_some.text(n, &text).to_string());
        }
        if let Some(why) = unsaved {
            lines.push(words.trash_unsaved.fill(&[("reason", why.as_str())]).to_string());
        }
    }
    if !lines.is_empty() {
        notice = notice.lines(lines);
    }
    let name = name.clone();
    let out = notice.dismiss().show(ui);
    if out.action == Some(0) {
        library.trash.asked = name;
        library.ask(Action::UndoTrash);
    } else if out.dismissed {
        library.trash.done = None;
    }
}

/// Moves the files of `plan` that are not registered in the system, as `state` says, on a thread
/// of its own; the registered ones stay.
fn start(library: &mut Library, plan: Plan, state: &ActivationState, words: &LibraryWords) {
    let (busy, free): (Vec<_>, Vec<_>) = plan.files.into_iter().partition(|(path, _)| state.registered().contains_key(path));
    let still_active = words.trash_still_active.as_str().to_owned();
    let stayed: Stayed = busy.into_iter().map(|(path, _)| (path, still_active.clone())).collect();
    let (send, receive) = mpsc::channel();
    let trasher = Arc::clone(&library.trash.trasher);
    let wake = library.repaint.clone();
    let known = library.trash.record.names();
    let folder = library.trash.record.folder().map(Path::to_path_buf);
    let paths: Vec<PathBuf> = free.into_iter().map(|(path, _)| path).collect();
    let (on_thread, thread_folder, thread_send) = (paths.clone(), folder.clone(), send.clone());
    let spawned = std::thread::Builder::new().name("font-trash".into()).spawn(move || {
        let _ = thread_send.send(move_all(trasher.as_ref(), &on_thread, thread_folder.as_deref()));
        wake.request_repaint();
    });
    if let Err(e) = spawned {
        log::warn!("moving fonts to the trash on the window's thread: {e}");
        let _ = send.send(move_all(library.trash.trasher.as_ref(), &paths, folder.as_deref()));
    }
    library.trash.moving = Some(Moving { done: receive, stayed, known });
}

/// Moves each of `paths` to the trash with `trasher`: how many moved, each that stayed with the
/// reason, and the moved files, which are on the record in `folder` as they move.
fn move_all(trasher: &dyn Trasher, paths: &[PathBuf], folder: Option<&Path>) -> Moved {
    let mut done = Moved { moved: 0, stayed: Vec::new(), back: None };
    if paths.is_empty() {
        return done;
    }
    let mut log = Log::start(folder, paths);
    for some in paths.chunks(trasher.at_once().max(1)) {
        for (path, result) in some.iter().zip(trasher.trash(some)) {
            match result {
                Ok(Some(trashed)) => {
                    log.trashed(trashed);
                    done.moved += 1;
                }
                Ok(None) => {
                    log.look(trasher, path);
                    done.moved += 1;
                }
                // The system may report a file it moved.
                Err(_) if log.look(trasher, path) => done.moved += 1,
                Err(why) => done.stayed.push((path.clone(), why)),
            }
        }
    }
    done.back = Some(log.close());
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::flow_tests::temp_folder;

    /// A trash that is a folder. It dies on `dies`, after the file moved and before it says where to.
    struct Bin {
        folder: PathBuf,
        dies: &'static str,
    }

    impl Bin {
        fn at(&self, from: &Path) -> PathBuf {
            self.folder.join(from.file_name().expect("a file name"))
        }
    }

    impl Trasher for Bin {
        fn trash(&self, paths: &[PathBuf]) -> Vec<Result<Option<Trashed>, String>> {
            let one = |from: &PathBuf| {
                std::fs::rename(from, self.at(from)).map_err(|e| e.to_string())?;
                assert!(!from.ends_with(self.dies), "the move dies here, as this test wants");
                Ok(Some(Trashed { from: from.clone(), at: self.at(from), info: None }))
            };
            paths.iter().map(one).collect()
        }

        fn find(&self, from: &Path, is: &dyn Fn(&Path) -> bool) -> Option<Trashed> {
            Some(self.at(from)).filter(|at| is(at)).map(|at| Trashed { from: from.to_path_buf(), at, info: None })
        }
    }

    #[test]
    fn a_file_that_moved_as_the_app_died_is_found_in_the_trash_and_the_files_after_it_are_not_offered() {
        let (fonts, bin, data) = (temp_folder("trash-died"), temp_folder("trash-died-bin"), temp_folder("trash-died-data"));
        let paths = ["a.ttf", "b.ttf", "c.ttf"].map(|name| fonts.0.join(name));
        for path in &paths {
            std::fs::write(path, path.to_string_lossy().as_bytes()).expect("a file is written");
        }
        let trasher = Bin { folder: bin.0.clone(), dies: "b.ttf" };
        let old = data.0.join(RECORD_FILE);
        let folder = Record::open(&old, &trasher).folder().expect("a folder").to_path_buf();
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| move_all(&trasher, &paths, Some(&folder))));
        assert!(died.is_err(), "the move died");

        let mut record = Record::open(&old, &trasher);
        let log = record.take(&trasher, None).expect("a move to take back");
        let offered: Vec<PathBuf> = log.entries().into_iter().map(|entry| entry.file.from).collect();
        assert_eq!(offered, paths[..2], "the file reported and the one found, not the one that never moved");
    }

    #[test]
    fn undo_takes_back_a_move_of_this_session_whose_record_file_holds_no_whole_line() {
        for left in ["", "\n{\"moving\":{\"fr"] {
            let (fonts, bin, data) = (temp_folder("trash-full"), temp_folder("trash-full-bin"), temp_folder("trash-full-data"));
            let path = fonts.0.join("a.ttf");
            std::fs::write(&path, "font").expect("a file is written");
            let trasher = Bin { folder: bin.0.clone(), dies: "none" };
            let mut record = Record::open(&data.0.join(RECORD_FILE), &trasher);
            let folder = record.folder().expect("a folder").to_path_buf();
            let mut back = move_all(&trasher, std::slice::from_ref(&path), Some(&folder)).back.expect("a move");
            // What a full disk leaves: the file, without a whole line.
            for entry in std::fs::read_dir(&folder).expect("the record").flatten() {
                std::fs::write(entry.path(), left).expect("the lines are lost");
            }
            back.unsaved = Some("no space left".into());
            record.push(back);
            assert!(record.undoable(), "Undo is offered");
            let log = record.take(&trasher, None).expect("Undo has the move from this session");
            assert_eq!(log.entries().len(), 1, "with its file");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_whose_name_is_not_text_is_on_the_record() {
        use std::os::unix::ffi::OsStrExt as _;

        let (fonts, bin, data) = (temp_folder("trash-bytes"), temp_folder("trash-bytes-bin"), temp_folder("trash-bytes-data"));
        let path = fonts.0.join(std::ffi::OsStr::from_bytes(b"f\xff.ttf"));
        std::fs::write(&path, "font").expect("a file is written");
        let trasher = Bin { folder: bin.0.clone(), dies: "none" };
        let old = data.0.join(RECORD_FILE);
        let folder = Record::open(&old, &trasher).folder().expect("a folder").to_path_buf();
        let moved = move_all(&trasher, std::slice::from_ref(&path), Some(&folder));
        assert_eq!((moved.moved, moved.stayed), (1, Vec::new()));

        let log = Record::open(&old, &trasher).take(&trasher, None).expect("a move to take back");
        assert_eq!(log.entries().iter().map(|entry| entry.file.from.clone()).collect::<Vec<_>>(), [path]);
    }
}
