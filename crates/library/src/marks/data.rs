//! The user's data about fonts, as stored in `config.toml`.

use std::fmt;
use std::path::PathBuf;

use craft::settings::{MergeRule, Settings};
use serde::{Deserialize, Serialize};

use super::ids::MarkId;
use crate::FaceId;

/// The settings folder name of the library data, beside the app's own.
pub const LIBRARY_ID: &str = "fontcraft-library";

/// Unix seconds.
pub type Time = u64;

/// A folder the library scans. The list's order is the user's preference order for choosing
/// which copy of a duplicated face is preferred.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderEntry {
    pub id: MarkId,
    pub path: PathBuf,
    pub added: Time,
}

impl Default for FolderEntry {
    fn default() -> Self {
        Self { id: MarkId(0), path: PathBuf::new(), added: 0 }
    }
}

/// A named group of faces with a colour of the palette.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Collection {
    pub id: MarkId,
    pub name: String,
    /// A place in the palette the app shows: the theme's colours, or the user's own once edited.
    pub colour: u8,
    /// Stored in [`LibraryData`]'s own `members` list.
    #[serde(skip)]
    pub members: Vec<FaceId>,
    pub created: Time,
    pub modified: Time,
}

impl Default for Collection {
    fn default() -> Self {
        Self { id: MarkId(0), name: String::new(), colour: 0, members: Vec::new(), created: 0, modified: 0 }
    }
}

/// A named label on faces.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tag {
    pub id: MarkId,
    pub name: String,
    /// A place in the palette, as a collection's colour is. A tag stored before tags had
    /// colours reads as [`NO_COLOUR`] and is given one when the data is loaded.
    #[serde(default = "no_colour")]
    pub colour: u8,
    /// Stored in [`LibraryData`]'s own `members` list.
    #[serde(skip)]
    pub members: Vec<FaceId>,
    pub created: Time,
    pub modified: Time,
}

/// How many colours the palette has until the user adds one: the theme's categorical series.
pub const PALETTE: u8 = 8;

/// What a tag's `colour` reads as when its file has none.
const NO_COLOUR: u8 = u8::MAX;

fn no_colour() -> u8 {
    NO_COLOUR
}

impl Default for Tag {
    fn default() -> Self {
        Self { id: MarkId(0), name: String::new(), colour: 0, members: Vec::new(), created: 0, modified: 0 }
    }
}

/// What a smart-filter rule looks at. A name this build doesn't know reads as `Other` with the
/// name as written, which matches nothing and is written back unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Field {
    Name,
    Designer,
    Foundry,
    Class,
    AutoTag,
    Tag,
    Collection,
    Folder,
    Script,
    Format,
    Variable,
    Favourite,
    Styles,
    Added,
    Activation,
    /// The family's [`crate::Category`], by [`crate::Category::id`].
    Category,
    /// The family's main script, by ISO 15924 code. [`Field::Script`] is any script it covers.
    PrimaryScript,
    /// The step of the family's weight, by its id ([`crate::Measure::steps`]); so are the three
    /// below.
    Weight,
    Width,
    XHeight,
    Contrast,
    Other(String),
}

impl Field {
    /// The look measure a rule on this field compares.
    pub fn measure(&self) -> Option<crate::Measure> {
        match self {
            Field::Weight => Some(crate::Measure::Weight),
            Field::Width => Some(crate::Measure::Width),
            Field::XHeight => Some(crate::Measure::XHeight),
            Field::Contrast => Some(crate::Measure::Contrast),
            _ => None,
        }
    }
}

/// How a rule compares. `Before` and `After` apply to `Added` and to `Styles` counts. A name this
/// build doesn't know reads as `Other`, as [`Field`] does.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Op {
    #[default]
    Is,
    IsNot,
    Contains,
    NotContains,
    Before,
    After,
    Other(String),
}

/// The names the file uses for the known variants of a rule's field or comparison.
macro_rules! named {
    ($ty:ident { $($variant:ident = $name:literal,)* }) => {
        impl $ty {
            /// The name the file uses.
            pub fn name(&self) -> &str {
                match self {
                    $($ty::$variant => $name,)*
                    $ty::Other(name) => name,
                }
            }
        }

        impl From<String> for $ty {
            fn from(name: String) -> Self {
                match name.as_str() {
                    $($name => $ty::$variant,)*
                    _ => $ty::Other(name),
                }
            }
        }

        impl From<$ty> for String {
            fn from(value: $ty) -> String {
                match value {
                    $ty::Other(name) => name,
                    known => known.name().to_owned(),
                }
            }
        }
    };
}

named!(Field {
    Name = "name",
    Designer = "designer",
    Foundry = "foundry",
    Class = "class",
    AutoTag = "auto-tag",
    Tag = "tag",
    Collection = "collection",
    Folder = "folder",
    Script = "script",
    Format = "format",
    Variable = "variable",
    Favourite = "favourite",
    Styles = "styles",
    Added = "added",
    Activation = "activation",
    Category = "category",
    PrimaryScript = "primary-script",
    Weight = "weight",
    Width = "width",
    XHeight = "x-height",
    Contrast = "contrast",
});

named!(Op {
    Is = "is",
    IsNot = "is-not",
    Contains = "contains",
    NotContains = "not-contains",
    Before = "before",
    After = "after",
});

impl Default for Field {
    /// A rule written without a field: one this build doesn't know.
    fn default() -> Self {
        Field::Other(String::new())
    }
}

/// One condition of a smart filter. `value` is text; the query engine reads it by field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub field: Field,
    pub op: Op,
    pub value: String,
}

/// A saved query: faces matching all rules, or any rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartFilter {
    pub id: MarkId,
    pub name: String,
    /// True: every rule must match. False: one is enough.
    pub all: bool,
    pub rules: Vec<Rule>,
}

impl Default for SmartFilter {
    fn default() -> Self {
        Self { id: MarkId(0), name: String::new(), all: true, rules: Vec::new() }
    }
}

/// Everything the user keeps about their library. Faces appear only as [`FaceId`]s.
///
/// In `config.toml` the faces of every collection and tag are one `members` list of
/// `"<mark id>/<face id>"` entries, so two instances that add faces to the same collection
/// merge face by face.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Stored", into = "Stored")]
pub struct LibraryData {
    pub folders: Vec<FolderEntry>,
    pub collections: Vec<Collection>,
    pub tags: Vec<Tag>,
    pub favourites: Vec<FaceId>,
    pub smart_filters: Vec<SmartFilter>,
}

/// [`LibraryData`] as `config.toml` holds it.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    folders: Vec<FolderEntry>,
    collections: Vec<Collection>,
    tags: Vec<Tag>,
    favourites: Vec<FaceId>,
    smart_filters: Vec<SmartFilter>,
    /// Each collection's faces in order, then each tag's.
    members: Vec<Member>,
}

/// One face of one collection or tag.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Member {
    mark: MarkId,
    face: FaceId,
}

impl fmt::Display for Member {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.mark, self.face)
    }
}

impl Serialize for Member {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Member {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        let (mark, face) = text.split_once('/').ok_or_else(|| serde::de::Error::custom("a member is \"<mark id>/<face id>\""))?;
        Ok(Member { mark: mark.parse().map_err(serde::de::Error::custom)?, face: face.parse().map_err(serde::de::Error::custom)? })
    }
}

impl From<Stored> for LibraryData {
    fn from(stored: Stored) -> Self {
        let Stored { folders, mut collections, mut tags, favourites, smart_filters, members } = stored;
        // Members of a collection or tag that is gone (another instance deleted it) are dropped.
        for Member { mark, face } in members {
            let list = match collections.iter_mut().find(|c| c.id == mark) {
                Some(c) => &mut c.members,
                None => match tags.iter_mut().find(|t| t.id == mark) {
                    Some(t) => &mut t.members,
                    None => continue,
                },
            };
            if !list.contains(&face) {
                list.push(face);
            }
        }
        // A tag from before tags had colours gets the colour of its place once, so deleting a tag
        // before it doesn't change the colours of those after it.
        for (at, tag) in tags.iter_mut().enumerate() {
            if tag.colour == NO_COLOUR {
                tag.colour = (at % usize::from(PALETTE)) as u8;
            }
        }
        LibraryData { folders, collections, tags, favourites, smart_filters }
    }
}

impl From<LibraryData> for Stored {
    fn from(data: LibraryData) -> Self {
        let members = data
            .collections
            .iter()
            .map(|c| (c.id, &c.members))
            .chain(data.tags.iter().map(|t| (t.id, &t.members)))
            .flat_map(|(mark, faces)| faces.iter().map(move |&face| Member { mark, face }))
            .collect();
        let LibraryData { folders, collections, tags, favourites, smart_filters } = data;
        Stored { folders, collections, tags, favourites, smart_filters, members }
    }
}

impl Settings for LibraryData {
    const APP_ID: &'static str = LIBRARY_ID;
    const SCHEMA_VERSION: u32 = 1;

    fn merge_rule(path: &[&str]) -> MergeRule {
        match path {
            ["folders" | "collections" | "tags" | "smart_filters"] => {
                MergeRule::Entries { key: |v| v.as_inline_table()?.get("id")?.as_str().map(str::to_owned) }
            }
            ["favourites" | "members"] => MergeRule::Entries { key: |v| v.as_str().map(str::to_owned) },
            _ => MergeRule::ByKey,
        }
    }
}
