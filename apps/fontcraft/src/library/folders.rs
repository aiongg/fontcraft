//! The folder tree the sidebar shows under Folders: each library folder with the folders below it
//! that hold fonts, from the files of a snapshot.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use craft::i18n::Collator;
use craft_font_library::Snapshot;

use super::sidebar::folder_name;
use super::sources::given_name;
use crate::prefs::FolderOrder;

/// One folder of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderNode {
    /// The folder.
    pub path: PathBuf,
    /// Levels below its library folder: 0 for the library folder itself.
    pub depth: usize,
    /// The families with a face in this folder or below it.
    pub families: u32,
    /// Folders below it hold fonts.
    pub has_children: bool,
}

/// What one folder has counted so far.
#[derive(Default)]
struct Tally {
    families: u32,
    /// The last family counted, plus one, so a family with several faces there counts once.
    last: u32,
}

impl Tally {
    fn count(&mut self, family: u32) {
        if self.last != family + 1 {
            self.last = family + 1;
            self.families += 1;
        }
    }
}

/// Each of `roots`, followed by the folders below it that hold fonts (directly or further down),
/// depth first. The roots, and the folders in each folder, are in `order` by name as `collator`
/// sorts names, a root by the name the user gave it in `names` when it has one; roots of one name are
/// in `order` by path. A folder under two roots appears under both.
pub fn folder_tree(
    roots: &[PathBuf],
    snapshot: &Snapshot,
    order: FolderOrder,
    names: &BTreeMap<PathBuf, String>,
    collator: &Collator,
) -> Vec<FolderNode> {
    let name_of = |root: &PathBuf| given_name(names, root).map_or_else(|| folder_name(root), str::to_owned);
    let mut roots: Vec<&PathBuf> = roots.iter().collect();
    roots.sort_by(|a, b| ordered(collator.compare(&name_of(a), &name_of(b)).then_with(|| a.cmp(b)), order));
    let mut nodes = Vec::new();
    for root in roots {
        // Paths relative to the root, so their order is the tree's: a folder before what is in it.
        let mut below: BTreeMap<PathBuf, Tally> = BTreeMap::new();
        let mut own = Tally::default();
        // Faces are grouped by family, so one family's faces come together.
        for face in &snapshot.faces {
            for copy in snapshot.copies(face) {
                let Some(file) = snapshot.files.get(copy.file as usize) else { continue };
                let Ok(relative) = file.key.path.strip_prefix(root) else { continue };
                own.count(face.family);
                let mut dir = relative.parent();
                while let Some(at) = dir.filter(|at| !at.as_os_str().is_empty()) {
                    below.entry(at.to_path_buf()).or_default().count(face.family);
                    dir = at.parent();
                }
            }
        }
        nodes.push(FolderNode { path: root.clone(), depth: 0, families: own.families, has_children: !below.is_empty() });
        let start = nodes.len();
        let mut below: Vec<(PathBuf, Tally)> = below.into_iter().collect();
        below.sort_by(|(a, _), (b, _)| tree_cmp(a, b, order, collator));
        for (relative, tally) in below {
            nodes.push(FolderNode { path: root.join(&relative), depth: depth_of(&relative), families: tally.families, has_children: false });
        }
        for at in start..nodes.len() {
            let deeper = nodes.get(at + 1).is_some_and(|next| next.depth > nodes[at].depth);
            nodes[at].has_children = deeper;
        }
    }
    nodes
}

/// `by_name` turned around for [`FolderOrder::Descending`].
fn ordered(by_name: Ordering, order: FolderOrder) -> Ordering {
    match order {
        FolderOrder::Ascending => by_name,
        FolderOrder::Descending => by_name.reverse(),
    }
}

/// The order of two folders below one root in the tree: a folder before what is in it, folders in
/// one folder in `order` by name.
fn tree_cmp(a: &Path, b: &Path, order: FolderOrder, collator: &Collator) -> Ordering {
    let (mut x, mut y) = (a.components(), b.components());
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(m), Some(n)) => {
                let (m, n) = (m.as_os_str(), n.as_os_str());
                // Names that aren't Unicode can read the same; told apart, each keeps the folders below it.
                let by_name = ordered(collator.compare(&m.to_string_lossy(), &n.to_string_lossy()).then_with(|| m.cmp(n)), order);
                if by_name != Ordering::Equal {
                    return by_name;
                }
            }
        }
    }
}

fn depth_of(relative: &Path) -> usize {
    relative.components().count()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use craft::i18n::Collator;
    use craft_font_library::{Snapshot, read_file};

    use super::folder_tree;
    use crate::prefs::FolderOrder;

    /// Writes each font of `files` at its path under `root` and builds the library of them.
    fn library(root: &Path, files: &[(&str, &[u8])]) -> Snapshot {
        let entries: Vec<_> = files
            .iter()
            .map(|(path, bytes)| {
                let at = root.join(path);
                std::fs::create_dir_all(at.parent().expect("a parent")).expect("a folder");
                std::fs::write(&at, bytes).expect("a written font");
                Arc::new(read_file(&at).expect("a font"))
            })
            .collect();
        Snapshot::build(1, &[root.to_path_buf()], Arc::default(), entries)
    }

    #[test]
    fn folders_count_each_family_once_and_nest_under_their_root() {
        let root = std::env::temp_dir().join(format!("cfm-folder-tree-{}", std::process::id()));
        let (hack, ubuntu) = (epaint_default_fonts::HACK_REGULAR, epaint_default_fonts::UBUNTU_LIGHT);
        let snapshot =
            library(&root, &[("a/one/Hack.ttf", hack), ("a/one/deep/Hack copy.ttf", hack), ("a/two/Ubuntu.ttf", ubuntu), ("Top.ttf", hack)]);
        let tree = folder_tree(std::slice::from_ref(&root), &snapshot, FolderOrder::Ascending, &Default::default(), &Collator::new("en"));
        std::fs::remove_dir_all(&root).ok();

        let at = |p: &str| tree.iter().position(|n| n.path == root.join(p)).expect(p);
        let top: PathBuf = tree[0].path.clone();
        assert_eq!(top, root);
        assert!(tree[0].has_children);
        // Every folder comes after the folder it is in, one level deeper.
        assert!(at("a") < at("a/one") && at("a/one") < at("a/one/deep"));
        assert!(tree[at("a/one/deep")].depth > tree[at("a/one")].depth);
        assert!(!tree[at("a/one/deep")].has_children);
        // Hack counts once in `a/one` although two copies are under it; `a` has both families.
        assert_eq!(tree[at("a/one")].families, 1);
        assert!(tree[at("a")].families > tree[at("a/one")].families);
        assert_eq!(tree[0].families, tree[at("a")].families);
    }

    #[test]
    fn folders_are_listed_by_name_as_a_file_manager_sorts_them_a_to_z_or_z_to_a() {
        let base = std::env::temp_dir().join(format!("cfm-folder-order-{}", std::process::id()));
        let (zeta, alpha) = (base.join("zeta"), base.join("Alpha"));
        let hack = epaint_default_fonts::HACK_REGULAR;
        let files = [
            ("CLIENTES/Hack.ttf", hack),
            ("__Fixas/Hack.ttf", hack),
            ("Folder 10/Hack.ttf", hack),
            ("folder 2/Hack.ttf", hack),
            ("Área/Hack.ttf", hack),
            ("Économie/Hack.ttf", hack),
        ];
        let mut entries = Vec::new();
        for root in [&zeta, &alpha] {
            for (path, bytes) in files {
                let at = root.join(path);
                std::fs::create_dir_all(at.parent().expect("a parent")).expect("a folder");
                std::fs::write(&at, bytes).expect("a written font");
                entries.push(Arc::new(read_file(&at).expect("a font")));
            }
        }
        let roots = vec![zeta.clone(), alpha.clone()];
        let snapshot = Snapshot::build(1, &roots, Arc::default(), entries);
        let collator = Collator::new("en");
        let names = |order| -> Vec<String> {
            folder_tree(&roots, &snapshot, order, &Default::default(), &collator)
                .iter()
                .map(|node| node.path.strip_prefix(&base).expect("under the base").display().to_string().replace('\\', "/"))
                .collect()
        };
        let a_to_z = names(FolderOrder::Ascending);
        let z_to_a = names(FolderOrder::Descending);
        // A name the user gave a library folder is the name it is sorted by, as its row shows it: trimmed, and its
        // own name while the given one is blank.
        let first = |given: &str| -> PathBuf {
            folder_tree(&roots, &snapshot, FolderOrder::Ascending, &[(zeta.clone(), given.to_owned())].into(), &collator)[0].path.clone()
        };
        let (renamed, padded, blank) = (first("Aardvark"), first("  Aardvark"), first("  "));
        std::fs::remove_dir_all(&base).ok();

        let order = |folder: &str| -> Vec<String> {
            ["__Fixas", "Área", "CLIENTES", "Économie", "folder 2", "Folder 10"].iter().map(|name| format!("{folder}/{name}")).collect()
        };
        let mut expected = vec!["Alpha".to_owned()];
        expected.extend(order("Alpha"));
        expected.push("zeta".to_owned());
        expected.extend(order("zeta"));
        assert_eq!(a_to_z, expected, "case and accents are ignored, numbers go by value and _ comes before letters");
        let mut reversed = vec!["zeta".to_owned()];
        reversed.extend(order("zeta").into_iter().rev());
        reversed.push("Alpha".to_owned());
        reversed.extend(order("Alpha").into_iter().rev());
        assert_eq!(z_to_a, reversed, "Z to A turns every level around and keeps each folder before what is in it");
        assert_eq!((renamed, padded), (zeta.clone(), zeta), "a renamed library folder sorts by its given name");
        assert_eq!(blank, alpha, "and by its own while that is blank");
    }
}
