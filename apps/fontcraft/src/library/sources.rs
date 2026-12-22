//! Where each family and face comes from, by the name a caption shows: the library folder that
//! holds it, the collection a web download came from, or the system. The names are worked out
//! once per snapshot, so a frame only looks them up. A library folder's name is the one the user
//! gave it, else its own name, with the parent folders that tell it apart from a folder of the
//! same name.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::path::{Component, MAIN_SEPARATOR, MAIN_SEPARATOR_STR, Path, PathBuf};
use std::sync::Arc;

use craft::font_store::{Caller, FontStore, InstalledFamily};
use craft_font_library::{FaceRecord, Family, FamilyKey, Installed, Origin, Snapshot};

use super::faces::sample_face;
use super::sidebar::folder_name;
use crate::words::LibraryWords;

/// A collection of the font index that fonts are downloaded from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collection {
    /// The source ID the font store records ("google/fonts").
    pub id: String,
    /// The display name ("Google Fonts").
    pub name: String,
    /// How many families the index lists in it.
    pub families: usize,
}

/// Where a face's preferred copy is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    System,
    /// A web download, from the collection at this index of the collections when known.
    Download(Option<usize>),
    /// In the library folder at this index of the snapshot's roots.
    Folder(usize),
}

/// The source names of a snapshot's families and faces, and the collections' installed counts.
pub struct Sources {
    /// The index's collections, in its order.
    collections: Arc<[Collection]>,
    store_dir: Option<PathBuf>,
    /// The font store's record of the families it installed, read for the installed list of the
    /// snapshot it was read with: the store changes only when that list does.
    store: Option<(Arc<Installed>, StoreRecord)>,
    /// The names the user gave library folders, by path.
    folder_names: Arc<BTreeMap<PathBuf, String>>,
    built: Option<Built>,
}

/// The source ID of each folder in the store that holds a family, and of each family by its
/// lower-case name.
#[derive(Default)]
struct StoreRecord {
    by_dir: HashMap<PathBuf, String>,
    by_name: HashMap<String, String>,
}

/// The names for one snapshot.
struct Built {
    snapshot: Arc<Snapshot>,
    collections: Arc<[Collection]>,
    folder_names: Arc<BTreeMap<PathBuf, String>>,
    /// The words the names were made with, so a change of language makes them again.
    system: String,
    /// Each name, and a library folder's full path.
    names: Vec<(String, Option<String>)>,
    families: HashMap<FamilyKey, u32>,
    /// The name of each web download's collection, by the path of its installed file.
    downloads: HashMap<PathBuf, u32>,
    /// Of each collection, how many families of the snapshot came from it.
    installed: Vec<u32>,
}

impl Sources {
    /// The sources of the font store in `store_dir`, with no collections until
    /// [`Sources::set_collections`] names them.
    pub fn new(store_dir: Option<PathBuf>) -> Sources {
        Sources { collections: Arc::from(Vec::new()), store_dir, store: None, folder_names: Arc::default(), built: None }
    }

    /// The names the user gave library folders, by path; the next refresh shows them.
    pub fn set_folder_names(&mut self, names: &BTreeMap<PathBuf, String>) {
        if *self.folder_names != *names {
            self.folder_names = Arc::new(names.clone());
        }
    }

    /// The labels of the library folders `roots`, in their order, as captions and the sidebar
    /// show them.
    pub fn folder_labels(&self, roots: &[PathBuf], words: &LibraryWords) -> Vec<String> {
        folder_labels(roots, &self.folder_names).into_iter().map(|label| label.text(words)).collect()
    }

    /// The index's collections, in its order.
    pub fn set_collections(&mut self, collections: Arc<[Collection]>) {
        self.collections = collections;
    }

    /// The index's collections, in its order.
    pub fn collections(&self) -> &[Collection] {
        &self.collections
    }

    /// Works the names out for `snapshot`, unless they are already its.
    pub fn refresh(&mut self, snapshot: &Arc<Snapshot>, words: &LibraryWords) {
        if let Some(built) = &self.built
            && Arc::ptr_eq(&built.snapshot, snapshot)
            && Arc::ptr_eq(&built.collections, &self.collections)
            && Arc::ptr_eq(&built.folder_names, &self.folder_names)
            && built.system == words.source_system.as_str()
        {
            return;
        }
        if !self.store.as_ref().is_some_and(|(installed, _)| Arc::ptr_eq(installed, &snapshot.installed)) {
            self.store = Some((Arc::clone(&snapshot.installed), self.read_store(snapshot)));
        }
        let store = self.store.as_ref().map(|(_, record)| record);
        self.built = Some(build(snapshot, &self.collections, &self.folder_names, store, words));
    }

    /// The font store's record, when the snapshot has web downloads to name.
    fn read_store(&self, snapshot: &Snapshot) -> StoreRecord {
        let Some(dir) = self.store_dir.as_deref() else { return StoreRecord::default() };
        if !snapshot.installed.values().any(|origin| *origin == Origin::Store) {
            return StoreRecord::default();
        }
        record_of(&FontStore::new(dir.to_path_buf(), Caller::User).installed(), dir)
    }

    /// The source name of `family`.
    pub fn family(&self, key: &FamilyKey) -> Option<&str> {
        self.named(self.built.as_ref()?.families.get(key)).map(|(name, _)| name)
    }

    /// The ID of the collection `family` was downloaded from, when its source is one.
    pub fn family_collection(&self, key: &FamilyKey) -> Option<&str> {
        let built = self.built.as_ref()?;
        let at = (*built.families.get(key)? as usize).checked_sub(2)?;
        built.collections.get(at).map(|c| c.id.as_str())
    }

    /// Whether `family` is a web download whose collection isn't known.
    pub fn family_unknown_download(&self, key: &FamilyKey) -> bool {
        self.built.as_ref().and_then(|built| built.families.get(key)) == Some(&1)
    }

    /// The full path of `family`'s library folder, when it comes from one.
    pub fn family_path(&self, key: &FamilyKey) -> Option<&str> {
        self.named(self.built.as_ref()?.families.get(key)).and_then(|(_, path)| path)
    }

    /// The collection the installed web download at `path` came from ("Google Fonts"), when known.
    pub fn download(&self, path: &Path) -> Option<&str> {
        self.named(self.built.as_ref()?.downloads.get(path)).map(|(name, _)| name)
    }

    /// How many families of the snapshot came from the collection at `at`.
    pub fn installed_from(&self, at: usize) -> u32 {
        self.built.as_ref().and_then(|built| built.installed.get(at)).copied().unwrap_or(0)
    }

    fn named(&self, at: Option<&u32>) -> Option<(&str, Option<&str>)> {
        let (name, path) = self.built.as_ref()?.names.get(*at? as usize)?;
        Some((name.as_str(), path.as_deref()))
    }
}

/// The record of the store in `dir` from the families it installed.
fn record_of(installed: &[InstalledFamily], dir: &Path) -> StoreRecord {
    let mut record = StoreRecord::default();
    for family in installed {
        record.by_dir.insert(dir.join(&family.dir), family.source.clone());
        record.by_name.entry(family.family.to_lowercase()).or_insert_with(|| family.source.clone());
    }
    record
}

impl StoreRecord {
    /// The source ID of the store family whose folder holds `path`, else of the one named
    /// `family` (the store's copy in the system's font folder is outside the store).
    fn source(&self, path: &Path, family: &str) -> Option<&str> {
        let by_dir = path.ancestors().skip(1).find_map(|dir| self.by_dir.get(dir));
        by_dir.or_else(|| self.by_name.get(&family.to_lowercase())).map(String::as_str)
    }
}

/// The names of `snapshot`'s families and faces.
fn build(
    snapshot: &Arc<Snapshot>,
    collections: &Arc<[Collection]>,
    folder_names: &Arc<BTreeMap<PathBuf, String>>,
    store: Option<&StoreRecord>,
    words: &LibraryWords,
) -> Built {
    let at: HashMap<&str, usize> = collections.iter().enumerate().map(|(i, c)| (c.id.as_str(), i)).collect();
    let folders = folder_labels(&snapshot.roots, folder_names);
    let mut names: Vec<(String, Option<String>)> =
        vec![(words.source_system.as_str().to_owned(), None), (words.source_download.as_str().to_owned(), None)];
    names.extend(collections.iter().map(|c| (c.name.clone(), None)));
    names.extend(snapshot.roots.iter().zip(folders).map(|(root, label)| (label.text(words), Some(root.display().to_string()))));
    let index = |source: Source| -> u32 {
        let i = match source {
            Source::System => 0,
            Source::Download(None) => 1,
            Source::Download(Some(c)) => 2 + c,
            Source::Folder(r) => 2 + collections.len() + r,
        };
        i as u32
    };
    let collection = |path: &Path, family: &str| store.and_then(|s| s.source(path, family)).and_then(|id| at.get(id).copied());

    let mut faces = HashMap::with_capacity(snapshot.faces.len());
    let mut families = HashMap::with_capacity(snapshot.families.len());
    let mut downloads = HashMap::new();
    let mut installed = vec![0u32; collections.len()];
    let mut counted = vec![usize::MAX; collections.len()];
    for (n, family) in snapshot.families.iter().enumerate() {
        for face in snapshot.faces_of(family) {
            if let Some(source) = face_source(snapshot, face, &family.name, &collection) {
                faces.insert(face.id, index(source));
            }
            // A family counts once for each collection any of its copies came from.
            for copy in snapshot.copies(face) {
                let Some(file) = snapshot.files.get(copy.file as usize) else { continue };
                let path = file.key.path.as_path();
                if snapshot.installed.get(path) != Some(&Origin::Store) {
                    continue;
                }
                let Some(c) = collection(path, &family.name) else { continue };
                downloads.entry(path.to_path_buf()).or_insert_with(|| index(Source::Download(Some(c))));
                if let Some(seen) = counted.get_mut(c)
                    && *seen != n
                {
                    *seen = n;
                    if let Some(count) = installed.get_mut(c) {
                        *count += 1;
                    }
                }
            }
        }
        if let Some(face) = preferred_face(snapshot, family)
            && let Some(&name) = faces.get(&face.id)
        {
            families.insert(family.key.clone(), name);
        }
    }
    Built {
        snapshot: Arc::clone(snapshot),
        collections: Arc::clone(collections),
        folder_names: Arc::clone(folder_names),
        system: words.source_system.as_str().to_owned(),
        names,
        families,
        downloads,
        installed,
    }
}

/// The face whose source names the family: the one its samples are drawn in, unless that one is
/// installed and another face is in the library, which then wins.
fn preferred_face<'a>(snapshot: &'a Snapshot, family: &Family) -> Option<&'a FaceRecord> {
    let face = sample_face(snapshot, family)?;
    if face.in_library() || !family.in_library() {
        return Some(face);
    }
    snapshot.faces_of(family).iter().find(|face| face.in_library())
}

/// Where `face`'s preferred copy is: the innermost library folder that holds it, else where it
/// is installed from; `collection` finds a web download's collection by its path and family name.
fn face_source(snapshot: &Snapshot, face: &FaceRecord, family: &str, collection: &impl Fn(&Path, &str) -> Option<usize>) -> Option<Source> {
    let (file, _) = snapshot.preferred(face)?;
    let path = file.key.path.as_path();
    let root = snapshot.roots.iter().enumerate().filter(|(_, root)| path.starts_with(root)).max_by_key(|(_, root)| root.as_os_str().len());
    if let Some((at, _)) = root {
        return Some(Source::Folder(at));
    }
    match snapshot.installed.get(path)? {
        Origin::System => Some(Source::System),
        Origin::Store => Some(Source::Download(collection(path, family))),
    }
}

/// A library folder's label: the name the user gave it, else its own name, with the parent folders
/// that tell it apart only when another library folder has that name.
#[derive(Debug, PartialEq, Eq)]
struct FolderLabel {
    name: String,
    /// The nearest parent folders, as many as no other folder of the same name shares, after "…"
    /// when they don't reach the top: `…/Clients`, or the whole parent path. None for a folder the
    /// user named, the top of the file system, or a folder no other shares a name with.
    parent: Option<String>,
}

impl FolderLabel {
    /// The label as it shows: "Fonts (…/Clients)".
    fn text(&self, words: &LibraryWords) -> String {
        match &self.parent {
            Some(parent) => words.folder_in.fill(&[("folder", &self.name), ("parent", parent)]).to_string(),
            None => self.name.clone(),
        }
    }
}

/// The labels of `roots`: the name the user gave a folder in `given`, else the folder's name alone;
/// for folders that share a name, with the fewest nearest parent folders that tell each apart
/// from the others. Where a folder is shows in Settings › Library and through Show in Folder.
fn folder_labels(roots: &[PathBuf], given: &BTreeMap<PathBuf, String>) -> Vec<FolderLabel> {
    let names: Vec<String> = roots.iter().map(|root| folder_name(root)).collect();
    let parents: Vec<Vec<&OsStr>> = roots.iter().map(|root| parent_names(root)).collect();
    let named = |root: &PathBuf| given_name(given, root);
    roots
        .iter()
        .enumerate()
        .map(|(i, root)| {
            if let Some(name) = named(root) {
                return FolderLabel { name: name.to_owned(), parent: None };
            }
            if root.parent().is_none() {
                return FolderLabel { name: names[i].clone(), parent: None };
            }
            let others: Vec<usize> = (0..roots.len()).filter(|&j| j != i && names[j] == names[i] && named(&roots[j]).is_none()).collect();
            if others.is_empty() {
                return FolderLabel { name: names[i].clone(), parent: None };
            }
            let own = &parents[i];
            let k = (1..=own.len()).find(|&k| others.iter().all(|&j| tail(&parents[j], k) != tail(own, k))).unwrap_or(own.len());
            let parent = if k >= own.len() {
                root.parent().map_or_else(String::new, |parent| parent.display().to_string())
            } else {
                let shown: Vec<String> = tail(own, k).iter().map(|name| name.to_string_lossy().into_owned()).collect();
                format!("…{MAIN_SEPARATOR}{}", shown.join(MAIN_SEPARATOR_STR))
            };
            FolderLabel { name: names[i].clone(), parent: Some(parent) }
        })
        .collect()
}

/// The name the user gave `folder` in `given`, trimmed; `None` when it has none or a blank one.
pub(super) fn given_name<'n>(given: &'n BTreeMap<PathBuf, String>, folder: &Path) -> Option<&'n str> {
    given.get(folder).map(|name| name.trim()).filter(|name| !name.is_empty())
}

/// The last `k` of `names`, or all of them when there are fewer.
fn tail<'n, 'a>(names: &'n [&'a OsStr], k: usize) -> &'n [&'a OsStr] {
    names.get(names.len().saturating_sub(k)..).unwrap_or_default()
}

/// The names of the folders above `path`, outermost first.
fn parent_names(path: &Path) -> Vec<&OsStr> {
    path.parent()
        .map(|parent| {
            parent
                .components()
                .filter_map(|c| match c {
                    Component::Normal(name) => Some(name),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(family: &str, source: &str, dir: &str) -> InstalledFamily {
        InstalledFamily {
            family: family.to_owned(),
            source: source.to_owned(),
            dir: dir.to_owned(),
            license: "OFL".to_owned(),
            license_file: None,
            files: Vec::new(),
            available_to_all: None,
        }
    }

    #[test]
    fn a_web_download_s_collection_follows_its_folder_in_the_store_before_its_name() {
        let store = Path::new("/fonts/store");
        let record = record_of(&[installed("Inter", "google/fonts", "google-fonts/inter"), installed("Inter", "notofonts", "noto/inter")], store);
        assert_eq!(record.source(&store.join("noto/inter/Inter.ttf"), "Inter"), Some("notofonts"));
        // The store's copy in the system's font folder is found by its name.
        let copy = Path::new("/home/fonts/Craft-Inter.ttf");
        assert_eq!(record.source(copy, "inter"), Some("google/fonts"));
        assert_eq!(record.source(copy, "Other"), None);
    }

    #[test]
    fn a_folder_label_is_its_name_folders_that_share_a_name_differ_by_a_parent_and_a_given_name_wins() {
        let roots: Vec<PathBuf> =
            ["/work/Clients/fonts", "/work/Personal/fonts", "/archive/Personal/fonts", "/work/Display"].iter().map(PathBuf::from).collect();
        let words = LibraryWords::default();
        let texts =
            |given: &BTreeMap<PathBuf, String>| -> Vec<String> { folder_labels(&roots, given).iter().map(|label| label.text(&words)).collect() };
        let plain = texts(&BTreeMap::new());
        for (i, label) in plain.iter().enumerate() {
            assert!(plain.iter().enumerate().all(|(j, other)| i == j || other != label), "every label is its own: {plain:?}");
        }
        // A folder alone with its name shows the name only, not where it is.
        assert_eq!(plain[3], "Display", "{plain:?}");
        // The nearest parent alone tells the first apart; the other two need one more.
        assert!(plain[0].contains("Clients") && plain[0].len() < plain[1].len() && plain[0].len() < plain[2].len(), "{plain:?}");

        // A name the user gave shows instead, and the folders still sharing a name stay apart.
        let given = BTreeMap::from([(roots[1].clone(), "Personal work".to_owned()), (roots[3].clone(), "  ".to_owned())]);
        let named = texts(&given);
        assert_eq!(named[1], "Personal work");
        assert_ne!(named[0], named[2], "{named:?}");
        assert_eq!(named[3], plain[3], "an empty name keeps the folder's own label");
    }
}
