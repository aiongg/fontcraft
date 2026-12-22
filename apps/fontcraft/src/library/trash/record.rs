//! The record of the moves to the trash, which Undo reads: a file for each move, in a folder of
//! the app's data. A move writes the files it is about to move first, then a line as each one has
//! moved, stayed or come back, so a move or an Undo cut short at any point leaves what it did on
//! the record. Lines are only ever added, and the file is locked while its move or its Undo runs:
//! windows of the app never write over each other's moves, and an unlocked file whose move has no
//! end was cut short. Reading it finds out what became of the files it left open.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use craft_font_library::id::path_bytes;
use serde::{Deserialize, Serialize};

use super::{Trashed, Trasher, place};

/// How many moves the record keeps.
const KEPT: usize = 20;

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

/// What tells a file from another that takes its place: its length and modification time, which a
/// move leaves as they are.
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
    /// The move is about to move this file.
    Moving { from: Saved, mark: Option<Mark> },
    /// The file is in the trash.
    Trashed { from: Saved, at: Saved, info: Option<Saved>, mark: Option<Mark> },
    /// The file never left.
    Stayed { from: Saved },
    /// Undo put the file back.
    Back { from: Saved },
}

/// A file in the trash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) file: Trashed,
    /// The file as it was moved; entries of version 0.1.0 have none.
    mark: Option<Mark>,
}

impl Entry {
    /// Whether the trash still holds the file where this app can reach it. macOS keeps apps
    /// without Full Disk Access out of the Trash folder; this check fails there without asking the
    /// user anything, so Undo is not offered until it can.
    pub(super) fn reachable(&self) -> bool {
        Mark::at(&self.file.at).is_some_and(|now| self.mark.is_none_or(|mark| mark == now))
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
}

impl Files {
    fn is_empty(&self) -> bool {
        self.trashed.is_empty() && self.open.is_empty()
    }

    fn apply(&mut self, line: Line) {
        match line {
            Line::Moving { from: Saved(from), mark } => {
                self.open.insert(from, mark);
            }
            Line::Trashed { from: Saved(from), at: Saved(at), info, mark } => {
                self.open.remove(&from);
                let file = Trashed { from: from.clone(), at, info: info.map(|Saved(info)| info) };
                self.trashed.insert(from, Entry { file, mark });
            }
            Line::Stayed { from: Saved(from) } => {
                self.open.remove(&from);
            }
            Line::Back { from: Saved(from) } => {
                self.trashed.remove(&from);
            }
        }
    }

    /// The line for the open file `from`, which was as `mark` says: in the trash where `trasher`
    /// finds it, or still in its place. `None` while neither shows, such as in a trash this app
    /// can't reach.
    fn found(&self, trasher: &dyn Trasher, from: &Path, mark: Option<Mark>) -> Option<Line> {
        let stayed = || Line::Stayed { from: Saved(from.to_path_buf()) };
        let Some(mark) = mark else { return Some(stayed()) };
        if Mark::at(from) == Some(mark) {
            return Some(stayed());
        }
        let taken = |at: &Path| self.trashed.values().any(|entry| entry.file.at == at);
        let file = trasher.find(from, &|at| Mark::at(at) == Some(mark) && !taken(at))?;
        Some(Entry { file, mark: Some(mark) }.line())
    }
}

/// A move while its file is open and locked, which keeps other windows from it.
pub(super) struct Log {
    /// Its file's name, which sorts by when the move started; unique among the moves.
    name: String,
    path: Option<PathBuf>,
    file: Option<File>,
    files: Files,
    /// Lines were written since the last flush.
    dirty: bool,
    /// Why the file lacks lines, when some could not be written.
    unsaved: Option<String>,
}

impl Log {
    /// Starts the record of a move of `paths` in `folder`: each is on it before it moves.
    pub(super) fn start(folder: Option<&Path>, paths: &[PathBuf]) -> Log {
        // Without a file the name still has to be this move's alone.
        static UNFILED: AtomicU32 = AtomicU32::new(0);
        let name = format!("{}-m{}", name_at(now()), UNFILED.fetch_add(1, Ordering::Relaxed));
        let mut log = Log { name, path: None, file: None, files: Files::default(), dirty: false, unsaved: None };
        if let Some(folder) = folder {
            match create(folder) {
                Ok((name, path, file)) => (log.name, log.path, log.file) = (name, Some(path), Some(file)),
                Err(e) => log.failed(&e),
            }
        }
        let lines = paths.iter().map(|from| Line::Moving { from: Saved(from.clone()), mark: Mark::at(from) }).collect();
        log.add(lines);
        log.flush();
        log
    }

    /// The file of the move `name` at `path`, locked; `None` while another window has it or is about
    /// to write its first line, and for a file without a readable line, which is left alone.
    fn open(name: String, path: PathBuf) -> io::Result<Option<Log>> {
        let mut file = OpenOptions::new().read(true).append(true).open(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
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
            return Ok(None);
        }
        Ok(Some(Log { name, path: Some(path), file: Some(file), files, dirty: false, unsaved: None }))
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

    fn flush(&mut self) {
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

    /// Finds out what became of `from`, which the trash didn't say, and returns whether it is in
    /// the trash. While that doesn't show, the file stays open on the record, and the next session
    /// looks again.
    pub(super) fn look(&mut self, trasher: &dyn Trasher, from: &Path) -> bool {
        let Some(mark) = self.files.open.get(from).copied() else { return false };
        let line = self.files.found(trasher, from, mark);
        self.add(line.into_iter().collect());
        self.files.trashed.contains_key(from)
    }

    /// [`Log::look`] for each file the move left open.
    fn settle(&mut self, trasher: &dyn Trasher) {
        let open: Vec<PathBuf> = self.files.open.keys().cloned().collect();
        for from in open {
            self.look(trasher, &from);
        }
    }

    /// Undo put the file from `from` back.
    pub(super) fn back(&mut self, from: &Path) {
        self.add(vec![Line::Back { from: Saved(from.to_path_buf()) }]);
    }

    /// The files in the trash.
    pub(super) fn entries(&self) -> Vec<Entry> {
        self.files.trashed.values().cloned().collect()
    }

    /// Lets go of the file, or removes it when Undo has nothing more to find on it.
    pub(super) fn close(mut self) -> Move {
        self.flush();
        if self.files.is_empty()
            && let Some(path) = &self.path
            && let Err(e) = std::fs::remove_file(path)
        {
            log::warn!("removing the trash record {}: {e}", path.display());
        }
        let mut done = Move { name: self.name, path: self.path, files: self.files, unsaved: self.unsaved, reachable: 0, tried: false };
        done.count();
        done
    }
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
}

/// The moves to the trash Undo can take back.
#[derive(Default)]
pub(super) struct Record {
    folder: Option<PathBuf>,
    /// By name, so the latest last.
    moves: Vec<Move>,
}

impl Record {
    /// The record in the folder beside `old`, the record file of version 0.1.0, whose moves join
    /// it. `trasher` finds the files of a move that was cut short.
    pub(super) fn open(old: &Path, trasher: &dyn Trasher) -> Record {
        let folder = old.with_file_name(FOLDER);
        let imported = import(old, &folder);
        let mut record = Record { folder: Some(folder), moves: imported };
        record.read(trasher);
        record
    }

    pub(super) fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// Whether Undo could reach a file when last looked.
    pub(super) fn undoable(&self) -> bool {
        self.moves.iter().any(|done| done.reachable > 0)
    }

    /// Adds the moves the folder holds, other windows' included, and looks again at which files
    /// Undo can reach. A move whose file lacks something stays as this session knows it, and so
    /// does one whose file is gone.
    pub(super) fn read(&mut self, trasher: &dyn Trasher) {
        for (name, path) in self.folder.as_deref().map(files_in).unwrap_or_default() {
            let known = self.moves.iter().position(|done| done.name == name);
            if known.is_some_and(|at| self.moves.get(at).is_some_and(|done| done.unsaved.is_some())) {
                continue;
            }
            let mut log = match Log::open(name, path.clone()) {
                Ok(Some(log)) => log,
                Ok(None) => continue,
                Err(e) => {
                    log::warn!("reading the trash record {}: {e}", path.display());
                    continue;
                }
            };
            log.settle(trasher);
            let mut found = log.close();
            if let Some(at) = known {
                found.tried = self.moves.remove(at).tried;
            }
            self.moves.push(found);
        }
        self.tidy();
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
        let over = self.moves.len().saturating_sub(KEPT);
        for old in self.moves.drain(..over) {
            if let Some(path) = old.path
                && let Err(e) = std::fs::remove_file(&path)
                && e.kind() != ErrorKind::NotFound
            {
                log::warn!("removing the trash record {}: {e}", path.display());
            }
        }
        self.moves.iter_mut().for_each(Move::count);
    }

    /// The names of the moves.
    pub(super) fn names(&self) -> Vec<String> {
        self.moves.iter().map(|done| done.name.clone()).collect()
    }

    /// The latest move that is not among `known`.
    pub(super) fn since(&self, known: &[String]) -> Option<&Move> {
        self.moves.iter().rev().find(|done| !known.contains(&done.name))
    }

    /// Opens the move Undo takes back next, to be given to [`Record::put`] after: the move `asked`
    /// for, else the latest one with a file Undo can reach. Moves an Undo failed for
    /// come after the others, so they are in no other move's way. `None` when there is none, or
    /// another window has it.
    pub(super) fn take(&mut self, trasher: &dyn Trasher, asked: Option<&str>) -> Option<Log> {
        self.read(trasher);
        let last = |wanted: &dyn Fn(&Move) -> bool| self.moves.iter().rposition(wanted);
        let at = match asked {
            Some(name) => last(&|done| done.name == name),
            None => last(&|done| done.reachable > 0 && !done.tried)
                .or_else(|| last(&|done| done.reachable > 0))
                .or_else(|| last(&|done| !done.files.trashed.is_empty())),
        }?;
        if self.moves.iter().all(|done| done.reachable == 0 || done.tried) {
            self.moves.iter_mut().for_each(|done| done.tried = false);
        }
        let done = self.moves.get(at)?;
        // What this session knows beyond the file goes on from here, as well as it can be written.
        let kept = || Log {
            name: done.name.clone(),
            path: done.path.clone(),
            file: None,
            files: done.files.clone(),
            dirty: false,
            unsaved: done.unsaved.clone(),
        };
        let Some(path) = &done.path else { return Some(kept()) };
        match Log::open(done.name.clone(), path.clone()) {
            Ok(Some(log)) if done.unsaved.is_none() => Some(log),
            Ok(Some(log)) => Some(Log { file: log.file, ..kept() }),
            Ok(None) => None,
            Err(e) => {
                log::warn!("reading the trash record {}: {e}", path.display());
                Some(kept())
            }
        }
    }

    /// Closes a move [`Record::take`] opened; `failed` when its Undo left files Undo can reach.
    pub(super) fn put(&mut self, log: Log, failed: bool) {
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
fn import(old: &Path, folder: &Path) -> Vec<Move> {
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
                Ok(file) => done.apply(Entry { file, mark: None }.line()),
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
        match place(old, &old.with_extension("damaged.json")) {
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
