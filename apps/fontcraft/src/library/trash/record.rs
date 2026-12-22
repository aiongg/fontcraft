//! The record of the moves to the trash, which Undo reads: a file for each move, in a folder of
//! the app's data. A move writes the files it is about to move first, then a line as each one has
//! moved, stayed or come back, so a move or an Undo cut short at any point leaves what it did on
//! the record. So are the fonts turned off for the move, before they are, until they are on again or
//! their file is in the trash. A deletion in Settings › Duplicates has a file for its fonts alone. Lines are only ever added, and the file is locked while its move or its Undo runs:
//! windows of the app never write over each other's moves, and an unlocked file whose move has no
//! end was cut short. Reading it finds out what became of the files it left open, and finishes the
//! way back of a file an Undo was moving.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use craft_font_library::FaceId;
use craft_font_library::id::path_bytes;
use serde::{Deserialize, Serialize};

use super::{Disk, Listing, NotBack, Steps, Trashed, finish_undo, free_name, mount_of, mounted, put_back, to_free_name};

/// How many moves the record keeps whose files the trash no longer holds, unreadable ones included.
/// A move Undo can take back stays for as long as the trash holds a file of it.
const KEPT: usize = 20;

/// How many moves the record keeps whose files are in a trash that is away, such as on a drive that
/// is not plugged in.
const KEPT_AWAY: usize = 500;

/// How much older than the start of its move a file's copy in the trash may look, in nanoseconds:
/// file systems keep times as coarse as two seconds.
const COARSE: i64 = 2_000_000_000;

/// The folder of the record, beside the record file of version 0.1.0.
const FOLDER: &str = "trash-record";

/// The extension of a move's file.
const EXTENSION: &str = "jsonl";

/// A path as text, or as the system's bytes when it is not valid text.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "PathText", into = "PathText")]
struct Saved(PathBuf);

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PathText {
    Text(String),
    Bytes(Vec<u8>),
}

impl From<PathText> for Saved {
    fn from(path: PathText) -> Saved {
        // Bytes of another system name no file here.
        Saved(match path {
            PathText::Text(text) => PathBuf::from(text),
            PathText::Bytes(bytes) => path_bytes::from_bytes(bytes).unwrap_or_default(),
        })
    }
}

impl From<Saved> for PathText {
    fn from(Saved(path): Saved) -> PathText {
        match path.to_str() {
            Some(text) => PathText::Text(text.to_owned()),
            None => PathText::Bytes(path_bytes::to_bytes(&path)),
        }
    }
}

/// What tells a file from another that takes its place: its length and modification time. A move
/// within a volume leaves both as they are, one to another volume may give it a new time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Mark {
    len: u64,
    /// In nanoseconds since 1970.
    modified: Option<i64>,
}

impl Mark {
    fn at(path: &Path) -> Option<Mark> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        let modified = meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Some(Mark { len: meta.len(), modified: modified.and_then(|since| i64::try_from(since.as_nanos()).ok()) })
    }
}

/// A line of a move's file.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    /// The move is about to move this file. `mount` is the folder its volume is mounted on
    /// ([`mount_of`]).
    Moving {
        from: Saved,
        mark: Option<Mark>,
        #[serde(default)]
        mount: Option<Saved>,
    },
    /// The file is in the trash.
    Trashed { from: Saved, at: Saved, info: Option<Saved>, mark: Option<Mark> },
    /// The file never left.
    Stayed { from: Saved },
    /// Undo is about to put the file back, under the free name `to` unless another file takes it
    /// first.
    Returning { from: Saved, to: Saved },
    /// Undo put the file back.
    Back { from: Saved },
    /// These fonts of this file are about to be turned off for the move.
    Off { from: Saved, faces: BTreeSet<FaceId> },
    /// These fonts are on again, or are to stay off.
    Settled { faces: BTreeSet<FaceId> },
}

/// A file in the trash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) file: Trashed,
    /// The file as it is in the trash. Entries of version 0.1.0 have none until the trash was seen
    /// to hold their file, and Undo leaves them alone until then.
    mark: Option<Mark>,
}

impl Entry {
    /// Whether the trash still holds the file where this app can reach it. macOS keeps apps
    /// without Full Disk Access out of the Trash folder; this check fails there without asking the
    /// user anything, so Undo is not offered until it can.
    pub(super) fn reachable(&self) -> bool {
        self.mark.is_some_and(|mark| Mark::at(&self.file.at) == Some(mark))
    }

    /// Whether the trash the file is in can't be looked at now, so the file may still be there.
    fn away(&self) -> bool {
        let gone = |e: io::Error| e.kind() == ErrorKind::NotFound && self.file.at.parent().is_some_and(Path::is_dir);
        std::fs::symlink_metadata(&self.file.at).is_err_and(|e| !gone(e))
    }

    fn line(&self) -> Line {
        let Trashed { from, at, info } = self.file.clone();
        Line::Trashed { from: Saved(from), at: Saved(at), info: info.map(Saved), mark: self.mark }
    }
}

/// The files of a move, by where they were.
#[derive(Clone, Debug, Default)]
struct Files {
    /// The files in the trash.
    trashed: BTreeMap<PathBuf, Entry>,
    /// The files the move was about to move, until it is known what became of them.
    open: BTreeMap<PathBuf, Option<Mark>>,
    /// The files of `trashed` an Undo was about to put back, each with the free name it had.
    returning: BTreeMap<PathBuf, PathBuf>,
    /// The folder each file's volume is mounted on, for those not on the system's own.
    mounts: BTreeMap<PathBuf, PathBuf>,
    /// The fonts turned off for the move, by the files that hold them: those not known to be in the
    /// trash.
    off: BTreeMap<PathBuf, BTreeSet<FaceId>>,
}

impl Files {
    fn is_empty(&self) -> bool {
        self.trashed.is_empty() && self.open.is_empty() && self.off.is_empty()
    }

    fn apply(&mut self, line: Line) {
        match line {
            Line::Moving { from: Saved(from), mark, mount } => {
                if let Some(Saved(mount)) = mount {
                    self.mounts.insert(from.clone(), mount);
                }
                self.open.insert(from, mark);
            }
            Line::Trashed { from: Saved(from), at: Saved(at), info, mark } => {
                self.open.remove(&from);
                self.returning.remove(&from);
                self.off.remove(&from);
                let file = Trashed { from: from.clone(), at, info: info.map(|Saved(info)| info) };
                self.trashed.insert(from, Entry { file, mark });
            }
            Line::Stayed { from: Saved(from) } => {
                self.open.remove(&from);
            }
            Line::Returning { from: Saved(from), to: Saved(to) } => {
                self.returning.insert(from, to);
            }
            Line::Back { from: Saved(from) } => {
                self.trashed.remove(&from);
                self.returning.remove(&from);
            }
            Line::Off { from: Saved(from), faces } => self.off.entry(from).or_default().extend(faces),
            Line::Settled { faces } => self.off.retain(|_, off| {
                off.retain(|face| !faces.contains(face));
                !off.is_empty()
            }),
        }
    }

    /// The line for the open file `from`, which was as `mark` says: in the trash where `trash`
    /// lists it, or still in its place. `None` while neither shows, such as in a trash this app
    /// can't reach. A file that went to another volume may have a new time there, no older than
    /// `began`, the start of the move: it is found by its old path and its length, where the trash
    /// keeps the path.
    fn found(&self, trash: &Listing, from: &Path, mark: Option<Mark>, began: Option<i64>) -> Option<Line> {
        let stayed = || Line::Stayed { from: Saved(from.to_path_buf()) };
        let Some(mark) = mark else { return Some(stayed()) };
        if Mark::at(from) == Some(mark) {
            return Some(stayed());
        }
        let taken = |at: &Path| self.trashed.values().any(|entry| entry.file.at == at);
        let held: Vec<_> = trash.of(from).into_iter().filter(|held| !taken(&held.at)).filter_map(|held| Some((held, Mark::at(&held.at)?))).collect();
        let copied = |now: &Mark| now.len == mark.len && began.zip(now.modified).is_some_and(|(began, modified)| modified >= began - COARSE);
        let (held, now) =
            held.iter().find(|(_, now)| *now == mark).or_else(|| held.iter().filter(|(held, _)| held.from.is_some()).find(|(_, now)| copied(now)))?;
        let file = Trashed { from: from.to_path_buf(), at: held.at.clone(), info: held.info.clone() };
        Some(Entry { file, mark: Some(*now) }.line())
    }
}

/// A move while its file is open and locked, which keeps other windows from it.
pub(super) struct Log {
    /// Its file's name, which sorts by when the move started; unique among the moves.
    name: String,
    path: Option<PathBuf>,
    file: Option<File>,
    files: Files,
    /// The library's folders, for [`Log::put_back`].
    roots: Vec<PathBuf>,
    /// Lines were written since the last flush.
    dirty: bool,
    /// Why the file lacks lines, when some could not be written.
    unsaved: Option<String>,
}

/// What a move's file turns out to be.
enum Opened {
    /// The move, its file locked.
    Log(Box<Log>),
    /// Another window has it, or is about to write its first line.
    Locked,
    /// It holds no readable line: a full disk left it empty, or it is damaged.
    Unreadable(File),
}

impl Log {
    /// Starts the record of a move of `paths` in `folder`: each is on it before it moves, and the
    /// fonts `off`, by the file that holds them, before they are turned off.
    pub(super) fn start(folder: Option<&Path>, paths: &[PathBuf], off: BTreeMap<PathBuf, BTreeSet<FaceId>>) -> Log {
        // Without a file the name still has to be this move's alone.
        static UNFILED: AtomicU32 = AtomicU32::new(0);
        let name = format!("{}-m{}", name_at(now()), UNFILED.fetch_add(1, Ordering::Relaxed));
        let mut log = Log { name, path: None, file: None, files: Files::default(), roots: Vec::new(), dirty: false, unsaved: None };
        if let Some(folder) = folder {
            match create(folder) {
                Ok((name, path, file)) => (log.name, log.path, log.file) = (name, Some(path), Some(file)),
                Err(e) => log.failed(&e),
            }
        }
        let line = |from: &PathBuf| Line::Moving { from: Saved(from.clone()), mark: Mark::at(from), mount: mount_of(from).map(Saved) };
        let fonts = off.into_iter().map(|(from, faces)| Line::Off { from: Saved(from), faces });
        log.add(paths.iter().map(line).chain(fonts).collect());
        log.flush();
        log
    }

    /// The file of the move `name` at `path`, locked.
    fn open(name: String, path: PathBuf) -> io::Result<Opened> {
        let mut file = OpenOptions::new().read(true).append(true).open(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(Opened::Locked),
            Err(TryLockError::Error(e)) => log::debug!("{} can't be locked: {e}", path.display()),
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let (mut files, mut damaged) = (Files::default(), 0_usize);
        for line in bytes.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
            match serde_json::from_slice(line) {
                Ok(line) => files.apply(line),
                Err(_) => damaged += 1,
            }
        }
        if damaged > 0 {
            log::warn!("{damaged} lines of the trash record {} are unreadable and left as they are", path.display());
        }
        if bytes.is_empty() || (damaged > 0 && files.is_empty()) {
            return Ok(Opened::Unreadable(file));
        }
        Ok(Opened::Log(Box::new(Log { name, path: Some(path), file: Some(file), files, roots: Vec::new(), dirty: false, unsaved: None })))
    }

    /// Writes `lines` in one go. A new line starts each, so one cut short spoils no other.
    fn add(&mut self, lines: Vec<Line>) {
        if lines.is_empty() {
            return;
        }
        let mut text = Vec::new();
        for line in lines {
            text.push(b'\n');
            if let Err(e) = serde_json::to_writer(&mut text, &line) {
                self.failed(&e.into());
            }
            self.files.apply(line);
        }
        text.push(b'\n');
        self.dirty = true;
        if let Some(Err(e)) = self.file.as_mut().map(|file| file.write_all(&text)) {
            self.failed(&e);
        }
    }

    pub(super) fn flush(&mut self) {
        if std::mem::take(&mut self.dirty)
            && let Some(Err(e)) = self.file.as_ref().map(File::sync_data)
        {
            self.failed(&e);
        }
    }

    fn failed(&mut self, e: &io::Error) {
        log::warn!("writing the trash record {}: {e}", self.name);
        self.unsaved.get_or_insert_with(|| e.to_string());
    }

    /// The name of the move on the record.
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// `file` moved to the trash.
    pub(super) fn trashed(&mut self, file: Trashed) {
        // A trash this app can't reach doesn't show the file; it is as it was before the move.
        let mark = Mark::at(&file.at).or_else(|| self.files.open.get(&file.from).copied().flatten());
        self.add(vec![Entry { file, mark }.line()]);
    }

    /// The file at `from` was not moved.
    pub(super) fn stayed(&mut self, from: &Path) {
        self.add(vec![Line::Stayed { from: Saved(from.to_path_buf()) }]);
    }

    /// The fonts turned off for the move that it may still have to turn on again, by the files that
    /// hold them.
    pub(super) fn off(&self) -> &BTreeMap<PathBuf, BTreeSet<FaceId>> {
        &self.files.off
    }

    /// The fonts `faces` are on again, or are to stay off.
    pub(super) fn settled(&mut self, faces: &BTreeSet<FaceId>) {
        if self.files.off.values().any(|off| !off.is_disjoint(faces)) {
            self.add(vec![Line::Settled { faces: faces.clone() }]);
        }
    }

    /// Whether the file that was at `from` is in the trash.
    pub(super) fn holds(&self, from: &Path) -> bool {
        self.files.trashed.contains_key(from)
    }

    /// When the move started, in nanoseconds since 1970: its name says it in milliseconds.
    fn began(&self) -> Option<i64> {
        self.name.split('-').next()?.parse::<i64>().ok()?.checked_mul(1_000_000)
    }

    /// Finds out what became of `from`, which the trash didn't say, and returns whether it is in
    /// the trash. While that doesn't show, the file stays open on the record, and the next session
    /// looks again.
    pub(super) fn look(&mut self, trash: &Listing, from: &Path) -> bool {
        let Some(mark) = self.files.open.get(from).copied() else { return false };
        let line = self.files.found(trash, from, mark, self.began());
        self.add(line.into_iter().collect());
        self.files.trashed.contains_key(from)
    }

    /// Finishes what was cut short: the way back of each file an Undo was moving, and where `trash`
    /// may be listed, [`Log::look`] for each file the move left open and a look at each file of
    /// version 0.1.0.
    pub(super) fn settle(&mut self, trash: &Listing) {
        for (from, to) in self.files.returning.clone() {
            let Some(entry) = self.files.trashed.get(&from).cloned() else { continue };
            match finish_undo(&entry.file, &self.aside(&from), &to) {
                Some(true) => self.add(vec![Line::Back { from: Saved(from) }]),
                Some(false) => self.add(vec![entry.line()]),
                // The trash is away.
                None => {}
            }
        }
        if !trash.lists() {
            return;
        }
        let open: Vec<PathBuf> = self.files.open.keys().cloned().collect();
        for from in open {
            self.look(trash, &from);
        }
        let unmarked: Vec<Trashed> = self.files.trashed.values().filter(|entry| entry.mark.is_none()).map(|entry| entry.file.clone()).collect();
        let held = unmarked.into_iter().map(|file| seen(file, trash)).filter(|entry| entry.mark.is_some());
        self.add(held.map(|entry| entry.line()).collect());
    }

    /// Where Undo keeps its copy of the file from `from` until the copy is whole: beside `from`,
    /// under a name that is this move's alone and no font's. Undo copies one file at a time.
    fn aside(&self, from: &Path) -> PathBuf {
        from.with_file_name(format!(".fontcraft-undo-{}", self.name))
    }

    /// Takes the library's folders `roots`, in which [`Log::put_back`] may make folders.
    pub(super) fn set_roots(&mut self, roots: Vec<PathBuf>) {
        self.roots = roots;
    }

    /// Makes the folder of the file that was at `from` where it is gone: only in a library folder
    /// that is there, and with the file's volume mounted. Elsewhere the file would go to a place
    /// that is hidden, or not looked at, once the folder is back.
    fn make_folder(&self, from: &Path) -> Result<(), NotBack> {
        let Some(folder) = from.parent() else { return Ok(()) };
        if self.files.mounts.get(from).is_some_and(|mount| !mounted(mount)) {
            return Err(NotBack::Away);
        }
        if folder.is_dir() {
            return Ok(());
        }
        if !self.roots.iter().any(|root| folder.starts_with(root) && root.is_dir()) {
            return Err(NotBack::Away);
        }
        std::fs::create_dir_all(folder).map_err(|e| NotBack::Failed(e.to_string()))
    }

    /// Moves every file of the move that the trash holds back with `disk`: how many came back, and
    /// each that did not with the reason. All that can come back are on the record as coming back
    /// first, so one cut short is finished or tried again.
    pub(super) fn put_back(&mut self, disk: &dyn Steps) -> (u64, Vec<(PathBuf, NotBack)>) {
        let (mut back, mut failed) = (0, Vec::new());
        let (here, away): (Vec<Entry>, Vec<Entry>) = self.entries().into_iter().partition(Entry::reachable);
        let mut coming = Vec::new();
        for entry in here {
            match self.make_folder(&entry.file.from) {
                Ok(()) => coming.push(entry),
                Err(why) => failed.push((entry.file.from, why)),
            }
        }
        let line = |entry: &Entry| Line::Returning { from: Saved(entry.file.from.clone()), to: Saved(free_name(&entry.file.from)) };
        self.add(coming.iter().map(line).collect());
        self.flush();
        for entry in coming {
            let from = entry.file.from.clone();
            match put_back(disk, &entry.file, &self.aside(&from)) {
                Ok(_) => {
                    self.add(vec![Line::Back { from: Saved(from) }]);
                    back += 1;
                }
                Err(why) => {
                    self.add(vec![entry.line()]);
                    failed.push((from, why));
                }
            }
        }
        failed.extend(away.into_iter().map(|entry| (entry.file.from, NotBack::Gone)));
        (back, failed)
    }

    /// The files in the trash.
    pub(super) fn entries(&self) -> Vec<Entry> {
        self.files.trashed.values().cloned().collect()
    }

    /// Lets go of the file, or removes it when there is nothing more to find on it: the move as it
    /// is now. This log is empty then.
    pub(super) fn close(&mut self) -> Move {
        self.flush();
        self.file = None;
        if self.files.is_empty()
            && let Some(path) = &self.path
            && let Err(e) = std::fs::remove_file(path)
        {
            log::warn!("removing the trash record {}: {e}", path.display());
        }
        let (path, files, unsaved) = (self.path.take(), std::mem::take(&mut self.files), self.unsaved.take());
        let mut done = Move { name: self.name.clone(), path, files, unsaved, reachable: 0, tried: false };
        done.count();
        done
    }
}

/// `file`, an entry of version 0.1.0, with its mark when `trash` holds it: another file may have
/// taken its place there.
fn seen(file: Trashed, trash: &Listing) -> Entry {
    let mark = Mark::at(&file.at).filter(|_| trash.holds(&file));
    Entry { file, mark }
}

/// A move on the record.
#[derive(Clone, Debug)]
pub(super) struct Move {
    pub(super) name: String,
    path: Option<PathBuf>,
    files: Files,
    /// Why its file lacks something, when it does: Undo then has it from here, in this session.
    pub(super) unsaved: Option<String>,
    /// How many of its files Undo could reach when last looked.
    pub(super) reachable: usize,
    /// An Undo of it failed since every other move was tried.
    tried: bool,
}

impl Move {
    fn count(&mut self) {
        self.reachable = self.files.trashed.values().filter(|entry| entry.reachable()).count();
    }

    /// Opens the move's file to go on with it; `None` while another window has it. What this session
    /// knows beyond the file goes on from here, as well as it can be written.
    fn reopen(&self) -> Option<Log> {
        let kept = || Log {
            name: self.name.clone(),
            path: self.path.clone(),
            file: None,
            files: self.files.clone(),
            roots: Vec::new(),
            dirty: false,
            unsaved: self.unsaved.clone(),
        };
        let Some(path) = &self.path else { return Some(kept()) };
        Some(match Log::open(self.name.clone(), path.clone()) {
            Ok(Opened::Log(log)) if self.unsaved.is_none() => *log,
            Ok(Opened::Log(log)) => Log { file: log.file, ..kept() },
            Ok(Opened::Unreadable(file)) => Log { file: Some(file), ..kept() },
            Ok(Opened::Locked) => return None,
            Err(e) => {
                log::warn!("reading the trash record {}: {e}", path.display());
                kept()
            }
        })
    }
}

/// The move [`Record::take`] opens.
pub(super) enum Taken {
    Open(Box<Log>),
    /// Another window has it.
    Busy,
    /// There is none, or another window took it back.
    Nothing,
}

/// The moves to the trash Undo can take back.
#[derive(Default)]
pub(super) struct Record {
    folder: Option<PathBuf>,
    /// By name, so the latest last.
    moves: Vec<Move>,
    /// The names and files of the moves in the folder without a readable line.
    unread: Vec<(String, PathBuf)>,
}

impl Record {
    /// The record in the folder beside `old`, the record file of version 0.1.0, whose moves join
    /// it. `trash` finds the files of a move that was cut short.
    pub(super) fn open(old: &Path, trash: &Listing) -> Record {
        let folder = old.with_file_name(FOLDER);
        let imported = import(old, &folder, trash);
        let mut record = Record { folder: Some(folder), moves: imported, unread: Vec::new() };
        record.read(trash);
        record
    }

    /// The moves in the folder beside `old`, without a look at the trash or at `old` itself, and
    /// whether every one could be read ([`Record::read`]).
    pub(super) fn beside(old: &Path) -> (Record, bool) {
        let mut record = Record { folder: Some(old.with_file_name(FOLDER)), ..Record::default() };
        let whole = record.read(&Listing::unlisted());
        (record, whole)
    }

    pub(super) fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// Whether Undo could reach a file when last looked.
    pub(super) fn undoable(&self) -> bool {
        self.moves.iter().any(|done| done.reachable > 0)
    }

    /// Whether the move `name` is on the record, with a file Undo could reach when last looked.
    pub(super) fn holds(&self, name: &str) -> bool {
        self.moves.iter().any(|done| done.name == name && done.reachable > 0)
    }

    /// Adds the moves the folder holds, other windows' included, and looks again at which files
    /// Undo can reach. A move whose file lacks something stays as this session knows it. One whose
    /// file is gone keeps what the trash still holds of it: another window took the rest back.
    /// Returns whether no move was left out as it is open, in this window or another.
    pub(super) fn read(&mut self, trash: &Listing) -> bool {
        self.unread.clear();
        let mut whole = true;
        for (name, path) in self.folder.as_deref().map(files_in).unwrap_or_default() {
            let known = self.moves.iter().position(|done| done.name == name);
            if known.is_some_and(|at| self.moves.get(at).is_some_and(|done| done.unsaved.is_some())) {
                continue;
            }
            let mut log = match Log::open(name.clone(), path.clone()) {
                Ok(Opened::Log(log)) => *log,
                Ok(Opened::Locked) => {
                    whole = false;
                    continue;
                }
                Ok(Opened::Unreadable(_)) => {
                    if known.is_none() {
                        self.unread.push((name, path));
                    }
                    continue;
                }
                Err(e) => {
                    log::warn!("reading the trash record {}: {e}", path.display());
                    continue;
                }
            };
            log.settle(trash);
            let mut found = log.close();
            if let Some(at) = known {
                found.tried = self.moves.remove(at).tried;
            }
            self.moves.push(found);
        }
        let gone = |done: &Move| done.unsaved.is_none() && done.path.as_ref().is_some_and(|path| matches!(path.try_exists(), Ok(false)));
        for done in self.moves.iter_mut().filter(|done| gone(done)) {
            done.files.open.clear();
            done.files.off.clear();
            done.files.trashed.retain(|_, entry| entry.reachable());
        }
        self.tidy();
        whole
    }

    /// Adds a move that ended.
    pub(super) fn push(&mut self, done: Move) {
        self.moves.retain(|other| other.name != done.name);
        self.moves.push(done);
        self.tidy();
    }

    fn tidy(&mut self) {
        self.moves.retain(|done| !done.files.is_empty());
        self.moves.sort_by(|a, b| a.name.cmp(&b.name));
        self.moves.iter_mut().for_each(Move::count);
        let (mut idle, mut away): (Vec<(String, Option<PathBuf>)>, Vec<_>) =
            (self.unread.iter().map(|(name, path)| (name.clone(), Some(path.clone()))).collect(), Vec::new());
        for done in self.moves.iter().filter(|done| done.reachable == 0 && done.files.off.is_empty()) {
            let list = if done.files.trashed.values().any(Entry::away) { &mut away } else { &mut idle };
            list.push((done.name.clone(), done.path.clone()));
        }
        for (list, kept) in [(&mut idle, KEPT), (&mut away, KEPT_AWAY)] {
            list.sort();
            list.truncate(list.len().saturating_sub(kept));
        }
        for (name, path) in idle.into_iter().chain(away) {
            self.moves.retain(|done| done.name != name);
            self.unread.retain(|(unread, _)| *unread != name);
            if let Some(path) = path
                && let Err(e) = std::fs::remove_file(&path)
                && e.kind() != ErrorKind::NotFound
            {
                log::warn!("removing the trash record {}: {e}", path.display());
            }
        }
    }

    /// The names of the moves.
    #[cfg(test)]
    pub(super) fn names(&self) -> Vec<String> {
        self.moves.iter().map(|done| done.name.clone()).collect()
    }

    /// The fonts that moves turned off and did not turn on again yet, with the file each was in, and
    /// whether the file's volume is mounted.
    pub(super) fn off(&self) -> impl Iterator<Item = (&Path, FaceId, bool)> {
        self.moves.iter().flat_map(|done| {
            done.files.off.iter().flat_map(move |(from, faces)| {
                let there = done.files.mounts.get(from).is_none_or(|mount| mounted(mount));
                faces.iter().map(move |face| (from.as_path(), *face, there))
            })
        })
    }

    /// Takes the fonts `faces` off [`Record::off`]: they are on again, or are to stay off. Returns
    /// whether every move heard it; one another window has open is to be told again.
    pub(super) fn settled(&mut self, faces: &BTreeSet<FaceId>) -> bool {
        let concerns = |done: &Move| done.files.off.values().any(|off| !off.is_disjoint(faces));
        let (concerned, others): (Vec<Move>, Vec<Move>) = std::mem::take(&mut self.moves).into_iter().partition(concerns);
        if concerned.is_empty() {
            self.moves = others;
            return true;
        }
        let mut all = true;
        self.moves = others;
        for done in concerned {
            let Some(mut log) = done.reopen() else {
                all = false;
                self.moves.push(done);
                continue;
            };
            log.settled(faces);
            self.moves.push(Move { tried: done.tried, ..log.close() });
        }
        self.tidy();
        all
    }

    /// Opens the move Undo takes back next, to be given to [`Record::put`] after: the move `asked`
    /// for, else the latest one with a file Undo can reach. Moves an Undo failed for
    /// come after the others, so they are in no other move's way.
    pub(super) fn take(&mut self, trash: &Listing, asked: Option<&str>) -> Taken {
        self.read(trash);
        let last = |wanted: &dyn Fn(&Move) -> bool| self.moves.iter().rposition(wanted);
        let at = match asked {
            Some(name) => last(&|done| done.name == name),
            None => last(&|done| done.reachable > 0 && !done.tried)
                .or_else(|| last(&|done| done.reachable > 0))
                .or_else(|| last(&|done| !done.files.trashed.is_empty())),
        };
        if self.moves.iter().all(|done| done.reachable == 0 || done.tried) {
            self.moves.iter_mut().for_each(|done| done.tried = false);
        }
        let Some(done) = at.and_then(|at| self.moves.get(at)) else { return Taken::Nothing };
        done.reopen().map_or(Taken::Busy, |log| Taken::Open(Box::new(log)))
    }

    /// Closes a move [`Record::take`] opened; `failed` when its Undo left files Undo can reach.
    pub(super) fn put(&mut self, mut log: Log, failed: bool) {
        let done = Move { tried: failed, ..log.close() };
        self.push(done);
    }
}

/// The moves' files in `folder`, by name.
fn files_in(folder: &Path) -> Vec<(String, PathBuf)> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                log::warn!("reading the trash record {}: {e}", folder.display());
            }
            return Vec::new();
        }
    };
    let paths = entries.flatten().map(|entry| entry.path()).filter(|path| path.extension() == Some(OsStr::new(EXTENSION)));
    let mut files: Vec<(String, PathBuf)> = paths.filter_map(|path| Some((path.file_stem()?.to_str()?.to_owned(), path))).collect();
    files.sort();
    files
}

/// Now, in milliseconds since 1970.
fn now() -> u128 {
    millis(SystemTime::now())
}

fn millis(time: SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis())
}

/// The name of a move that starts at `at`.
fn name_at(at: u128) -> String {
    format!("{at:014}")
}

/// A new file for a move in `folder`, locked, named after every other there.
fn create(folder: &Path) -> io::Result<(String, PathBuf, File)> {
    std::fs::create_dir_all(folder)?;
    let latest = files_in(folder).last().and_then(|(name, _)| name.split('-').next()?.parse::<u128>().ok());
    let mut at = now().max(latest.map_or(0, |latest| latest + 1));
    loop {
        let name = name_at(at);
        let path = folder.join(&name).with_extension(EXTENSION);
        match OpenOptions::new().read(true).append(true).create_new(true).open(&path) {
            Ok(file) => {
                // Another window reading the folder may have it for a moment.
                if let Err(e) = file.lock() {
                    log::debug!("{} can't be locked: {e}", path.display());
                }
                return Ok((name, path, file));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => at += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Writes the moves of the record file `old` of version 0.1.0 (a list of moves, each a list of
/// [`Trashed`]) to `folder` as moves of their own, older than any there, and removes `old`.
/// Returns the moves that could not be written, whose `old` then stays. An unreadable entry leaves
/// the others; the file it is in is kept under another name.
fn import(old: &Path, folder: &Path, trash: &Listing) -> Vec<Move> {
    let bytes = match std::fs::read(old) {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                log::warn!("reading the trash record {}: {e}", old.display());
            }
            return Vec::new();
        }
    };
    let groups: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap_or_else(|_| vec![serde_json::Value::Null]);
    let written = std::fs::metadata(old).and_then(|meta| meta.modified()).map_or(0, millis);
    let (mut damaged, mut unsaved) = (0_usize, Vec::new());
    for (index, group) in groups.into_iter().enumerate() {
        let serde_json::Value::Array(files) = group else {
            damaged += 1;
            continue;
        };
        let mut done = Files::default();
        for file in files {
            match serde_json::from_value::<Trashed>(file) {
                Ok(file) => done.apply(seen(file, trash).line()),
                Err(_) => damaged += 1,
            }
        }
        if done.trashed.is_empty() {
            continue;
        }
        // The same name each time, so an import cut short starts over in the same files.
        let name = format!("{}-{index:05}", name_at(written));
        let path = folder.join(&name).with_extension(EXTENSION);
        if let Err(e) = write_whole(&path, &done) {
            log::warn!("writing the trash record {}: {e}", path.display());
            unsaved.push(Move { name, path: None, files: done, unsaved: Some(e.to_string()), reachable: 0, tried: false });
        }
    }
    if !unsaved.is_empty() {
        return unsaved;
    }
    if damaged > 0 {
        match to_free_name(&Disk, old, &old.with_extension("damaged.json")) {
            Ok(aside) => log::warn!("{damaged} entries of the trash record are unreadable; the file is kept as {}", aside.display()),
            Err(e) => log::warn!("keeping the damaged trash record {} aside: {e}", old.display()),
        }
    } else if let Err(e) = std::fs::remove_file(old) {
        log::warn!("removing the trash record {}: {e}", old.display());
    }
    Vec::new()
}

/// Writes a move's file at `path` through a file beside it, so it is there whole or not at all.
fn write_whole(path: &Path, files: &Files) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut text = Vec::new();
    for entry in files.trashed.values() {
        serde_json::to_writer(&mut text, &entry.line())?;
        text.push(b'\n');
    }
    let next = path.with_extension("new");
    let mut file = File::create(&next)?;
    file.write_all(&text)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&next, path)
}
