//! The comparison: up to six families in one text, size and colours. Its members and their styles
//! are saved in `[compare]`; the sheet shows one member per full-width band, a caption line over
//! the text drawn at the exact size. Compare mode shows the sheet in the details pane beside the
//! families, where a click on a family adds it or takes it out; Show Comparison gives the sheet
//! a place of its own.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use craft::behavior::{DisplayOrder, EditEvent, IconId, ItemSource, PointerButton, ReorderKeys, Selection, SelectionChange};
use craft::egui::epaint::text::PlacedRow;
use craft::egui::{Context, Id, Pos2, Rect, Ui, UiBuilder};
use craft::font_manager::axes::{AxesButton, AxisValues};
use craft::i18n::{Direction, Format};
use craft::theme::variant::Tone;
use craft::theme::{ColorTokens, Contrast, Rgba, non_text_contrast_min};
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::choice::Segmented;
use craft::ui::contract::{
    Bind, CollectionEvent, Entry, Gap, LeadSource, Politeness, Props as _, ReorderRule, RowAlign, Show as _, ShowCollection as _, ShowContainer as _,
    Sizing, announce,
};
use craft::ui::layout_components::Row;
use craft::ui::list::ThumbAspect;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::{Select, SelectLook};
use craft::ui::primitives::{ContentPainterCx, Dashes, PaintShape, StrokeWidth, TextRun};
use craft::ui::runtime::commands::FireSource;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::runtime::pointer;
use craft::ui::style::{DataColor, StyleColor, StyleCx, TypeRole, UiTokens};
use craft::ui::tile_grid::{CaptionPlace, ColumnRule, GridZoom, Tile, TileGrid, TilePartEvent};
use craft_font_library::traits::SCRIPT_LATIN;
use craft_font_library::{FaceFacts, FaceFlags, FaceId, FaceRecord, Family, FamilyKey, Grouping, Heights, Snapshot};

use super::activation::Target;
use super::commands::LibraryCommand;
use super::faces::{Sample, Shown, exact_baseline, lay_out_block, on_inverse, paint_block_gaps, paint_exact, sample_face};
use super::facts_cache::Facts;
use super::features_ui;
use super::preview::Tag;
use super::print;
use super::samples::{self, Pick};
use super::view::SIZES;
use super::{Library, Place, Problem, View};
use crate::prefs::{CompareLayout, CompareMember, ComparePrefs, LibraryView, SAMPLE_SIZE};
use crate::words::LibraryWords;

/// The most families a comparison holds.
pub const MOST: usize = 6;
/// A sample line's height as a multiple of its size: room for the line gap of most faces.
const LINE_HEIGHT: f32 = 1.4;

/// The narrowest a member's column is laid out at; a narrower pane wraps columns to further rows.
const MIN_COLUMN: f32 = 280.0;
/// The lines of a column's paragraph the member's tile has room for, at the sample's line height.
const COLUMN_LINES: f32 = 6.0;

/// A family in the comparison.
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub family: FamilyKey,
    /// The family's name as the library last had it; empty until it was seen there.
    pub name: Arc<str>,
    /// The style shown; none shows the family's sample face.
    pub style: Option<Arc<str>>,
    /// The variation coordinates the user set on the member's axes.
    pub coords: BTreeMap<Tag, f32>,
}

impl Member {
    fn new(family: FamilyKey) -> Self {
        Member { family, name: Arc::from(""), style: None, coords: BTreeMap::new() }
    }

    /// The name to show: the family's in `snapshot`, else, for a family gone from the library, the
    /// one it had, or its folded one when that isn't known.
    fn name_in(&self, snapshot: &Snapshot) -> String {
        match snapshot.family(&self.family) {
            Some(family) => family.name.to_string(),
            None if self.name.is_empty() => self.family.folded_family().to_owned(),
            None => self.name.to_string(),
        }
    }
}

/// A change to the comparison, announced once the window has the words for it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Said {
    ModeOn,
    ModeOff,
    Added(usize),
    Removed(usize),
    Moved { family: FamilyKey, to: usize },
    Cleared,
    Full,
}

/// The comparison and what its sheet keeps between frames.
#[derive(Debug, Default)]
pub struct State {
    members: Vec<Member>,
    layout: CompareLayout,
    /// Whether guide lines are drawn across each member.
    guides: bool,
    /// The OpenType features every member is drawn with; not saved.
    features: BTreeMap<Tag, u32>,
    /// The members selected in the sheet.
    pub(crate) selection: Selection<FamilyKey>,
    /// The tallest sample the columns last drew.
    fitted: Option<Fitted>,
    /// The place shown before the comparison, which Close Comparison returns to.
    pub(super) before: Option<Place>,
    /// The changes not announced yet.
    said: Vec<Said>,
    /// Compare mode is on: the details pane shows the sheet, and a click on a family adds it or
    /// takes it out. Not saved.
    mode: bool,
    /// What the last click on a family did to the comparison, which the second click of a double
    /// click, which changes the family's activation instead, puts back.
    clicked: Option<Click>,
}

/// The tallest sample the columns drew.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fitted {
    /// What it was drawn for ([`fit_key`]).
    key: u64,
    tallest: f32,
    /// The text size it was drawn at.
    size: f32,
}

/// What a click on a family did to the comparison.
#[derive(Clone, Debug, PartialEq)]
enum Click {
    Added(FamilyKey),
    /// The member taken out, and where it stood.
    Removed(usize, Member),
}

/// The key of the family a saved member is.
fn saved_key(saved: &CompareMember) -> FamilyKey {
    FamilyKey(Arc::from(saved.family.as_str()))
}

impl State {
    /// The comparison the settings saved.
    pub fn from_prefs(prefs: &ComparePrefs) -> Self {
        let mut members: Vec<Member> = Vec::new();
        for saved in &prefs.members {
            let family = saved_key(saved);
            if members.len() < MOST && !members.iter().any(|m| m.family == family) {
                let coords = saved.coords.iter().filter_map(|(tag, &value)| Some((<Tag>::try_from(tag.as_bytes()).ok()?, value))).collect();
                members.push(Member { family, name: Arc::from(saved.name.as_str()), style: saved.style.as_deref().map(Arc::from), coords });
            }
        }
        State { members, layout: prefs.layout, guides: prefs.guides, ..State::default() }
    }

    fn prefs(&self) -> ComparePrefs {
        let members = self
            .members
            .iter()
            .map(|m| CompareMember {
                family: m.family.0.to_string(),
                name: m.name.to_string(),
                style: m.style.as_deref().map(str::to_owned),
                coords: m.coords.iter().map(|(tag, &value)| (String::from_utf8_lossy(tag).into_owned(), value)).collect(),
            })
            .collect();
        ComparePrefs { members, layout: self.layout, guides: self.guides }
    }

    /// The members, in the sheet's order.
    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// The selected member the details pane follows: the lead, or the last one selected.
    pub(crate) fn lead(&self) -> Option<FamilyKey> {
        let lead = self.selection.lead.as_ref().filter(|key| self.selection.contains(key));
        lead.or_else(|| self.selection.items.last()).cloned()
    }

    /// Where the lead member stands in the sheet.
    pub(crate) fn lead_at(&self) -> Option<usize> {
        let lead = self.lead()?;
        self.members.iter().position(|m| m.family == lead)
    }

    /// Keeps only selected members that are still in the comparison.
    fn prune(&mut self) {
        let members = &self.members;
        let held = |key: &FamilyKey| members.iter().any(|m| m.family == *key);
        self.selection.items.retain(held);
        self.selection.lead.take_if(|key| !held(key));
        self.selection.anchor.take_if(|key| !held(key));
    }
}

impl Library {
    /// The families a comparison command acts on: those a family menu was opened on, else the
    /// selected ones, in the list's order.
    pub(super) fn compare_target(&mut self, source: FireSource) -> Vec<FamilyKey> {
        let menu = if source == FireSource::Menu { self.menu_target.take() } else { None };
        if let Some(Target::Families(keys)) = menu {
            return keys;
        }
        let mut keys = self.selection.items.clone();
        if matches!(self.place, Place::Library(_)) {
            let families = self.families();
            keys.sort_by_key(|key| families.index_of(key).unwrap_or(usize::MAX));
        }
        keys
    }

    /// Whether compare mode is on: a library place shows, with the sheet in the details pane.
    pub(crate) fn comparing(&self) -> bool {
        self.compare.mode && matches!(self.place, Place::Library(_))
    }

    /// Turns compare mode on, when it is off, and adds the families of `keys` that fit.
    pub(crate) fn start_comparing(&mut self, keys: Vec<FamilyKey>) {
        if !matches!(self.place, Place::Library(_)) {
            return;
        }
        if !self.compare.mode {
            self.compare.mode = true;
            self.compare.clicked = None;
            self.compare.said.push(Said::ModeOn);
        }
        self.add_to_comparison(keys);
    }

    /// Turns compare mode off; the comparison stays.
    pub(crate) fn stop_comparing(&mut self) {
        if self.compare.mode {
            self.compare.mode = false;
            self.compare.clicked = None;
            self.compare.said.push(Said::ModeOff);
        }
    }

    /// Turns compare mode off. Keys in the details pane go back to the families, as the pane turns
    /// back to the details.
    pub(crate) fn leave_comparing(&mut self, ctx: &Context) {
        if focus::focus_in_scope(ctx, super::layout::details_pane_id()) == Some(true) {
            focus::request(ctx, FocusTarget::Id(super::view::families_id()));
        }
        self.stop_comparing();
    }

    /// While comparing, a click on the family `key`, or Space on it: adds it to the comparison,
    /// or takes it out when it is in. `click` remembers it for a double click to put back.
    pub(crate) fn toggle_member(&mut self, key: FamilyKey, click: bool) {
        let done = match self.compare.members.iter().position(|m| m.family == key) {
            Some(at) => {
                let member = self.compare.members[at].clone();
                self.remove_from_comparison(std::slice::from_ref(&key));
                Some(Click::Removed(at, member))
            }
            None => {
                let before = self.compare.members.len();
                self.add_to_comparison(vec![key.clone()]);
                (self.compare.members.len() > before).then_some(Click::Added(key))
            }
        };
        self.compare.clicked = done.filter(|_| click);
    }

    /// The second click of a double click on `key` changes its activation: what its first click
    /// did to the comparison is put back, unannounced.
    pub(crate) fn undo_click(&mut self, key: &FamilyKey) {
        let Some(click) = self.compare.clicked.take() else { return };
        match click {
            Click::Added(family) if family == *key => {
                self.compare.members.retain(|m| m.family != family);
                self.compare.prune();
            }
            Click::Removed(at, member) if member.family == *key => {
                let at = at.min(self.compare.members.len());
                self.compare.members.insert(at, member);
            }
            _ => return,
        }
        self.save_comparison();
    }

    /// Adds the families of `keys` the comparison lacks, at its end. Those that would take it past
    /// [`MOST`] are left out, and a notice says the limit.
    pub(crate) fn add_to_comparison(&mut self, keys: Vec<FamilyKey>) {
        let mut added: Vec<Member> = Vec::new();
        for family in keys {
            if !self.compare.members.iter().chain(&added).any(|m| m.family == family) {
                added.push(Member::new(family));
            }
        }
        let room = MOST.saturating_sub(self.compare.members.len());
        if added.len() > room {
            added.truncate(room);
            self.refuse_comparison();
        }
        if added.is_empty() {
            return;
        }
        self.compare.said.push(Said::Added(added.len()));
        self.compare.members.extend(added);
        self.save_comparison();
    }

    fn refuse_comparison(&mut self) {
        self.problem = Some(Problem::ComparisonFull);
        self.compare.said.push(Said::Full);
    }

    /// Shows the comparison in its own place, when it has members; compare mode ends.
    pub(crate) fn show_comparison(&mut self) {
        if !self.compare.members.is_empty() {
            self.stop_comparing();
            self.place = Place::Compare;
        }
    }

    /// Takes the families of `keys` out of the comparison. Without members its place closes.
    pub(crate) fn remove_from_comparison(&mut self, keys: &[FamilyKey]) {
        let before = self.compare.members.len();
        self.compare.members.retain(|m| !keys.contains(&m.family));
        let removed = before - self.compare.members.len();
        if removed == 0 {
            return;
        }
        self.compare.prune();
        self.compare.said.push(Said::Removed(removed));
        if self.compare.members.is_empty() && self.place == Place::Compare {
            self.close_comparison();
        }
        self.save_comparison();
    }

    /// Moves the members of `keys` together to `to`, counted among the members left once they
    /// are taken out.
    pub(crate) fn move_members(&mut self, keys: &[FamilyKey], to: usize) {
        let (moved, mut rest): (Vec<Member>, Vec<Member>) = self.compare.members.drain(..).partition(|m| keys.contains(&m.family));
        let to = to.min(rest.len());
        let lead = moved.first().map(|m| m.family.clone());
        rest.splice(to..to, moved);
        let changed = rest != self.compare.members;
        self.compare.members = rest;
        if let Some(family) = lead {
            self.compare.said.push(Said::Moved { family, to });
        }
        if changed {
            self.save_comparison();
        }
    }

    /// Moves the lead member one place later, or earlier.
    pub(crate) fn step_lead_member(&mut self, later: bool) {
        let Some(at) = self.compare.lead_at() else { return };
        let to = if later { at + 1 } else { at.wrapping_sub(1) };
        if to >= self.compare.members.len() {
            return;
        }
        let key = self.compare.members[at].family.clone();
        self.move_members(&[key], to);
    }

    /// Shows for the member `family` its style that shows as `style`. The member keeps the style's
    /// name in the font: the one it shows can change with the other styles of the family. The style
    /// shows at its own values: the axes moved on the one before are put back.
    pub(crate) fn set_member_style(&mut self, family: &FamilyKey, style: &str) {
        let snapshot = Arc::clone(&self.snapshot);
        let faces = snapshot.family(family).map(|family| snapshot.faces_of(family)).unwrap_or_default();
        let Some(face) = faces.iter().find(|face| *face.style == *style) else { return };
        let style: Option<Arc<str>> = Some(Arc::from(snapshot.style_in_font(face)));
        if let Some(member) = self.compare.members.iter_mut().find(|m| m.family == *family)
            && member.style != style
        {
            member.style = style;
            member.coords.clear();
            self.save_comparison();
        }
    }

    /// Sets the variation coordinates of the member `family`.
    pub(crate) fn set_member_coords(&mut self, family: &FamilyKey, coords: BTreeMap<Tag, f32>) {
        if let Some(member) = self.compare.members.iter_mut().find(|m| m.family == *family)
            && member.coords != coords
        {
            member.coords = coords;
            self.save_comparison();
        }
    }

    /// Empties the comparison; its place closes.
    pub(crate) fn clear_comparison(&mut self) {
        if self.compare.members.is_empty() {
            return;
        }
        self.compare.members.clear();
        self.compare.prune();
        self.compare.said.push(Said::Cleared);
        if self.place == Place::Compare {
            self.close_comparison();
        }
        self.save_comparison();
    }

    /// Returns from the comparison to the place shown before it.
    pub(crate) fn close_comparison(&mut self) {
        if self.place == Place::Compare {
            self.place = self.compare.before.clone().unwrap_or(Place::Library(View::All));
        }
    }

    /// Moves the comparison, and the member its details pane is closed on, onto the entries of a
    /// snapshot grouped otherwise than `before`: each member to the entry that holds the face it
    /// shows. The saved members move the same way, those another window saved with them.
    pub(super) fn regroup_comparison(&mut self, before: &Snapshot) {
        let after = Arc::clone(&self.snapshot);
        let state = &mut self.compare;
        let mut moves: Vec<(FamilyKey, FamilyKey)> = Vec::new();
        let mut members: Vec<Member> = Vec::new();
        for mut member in std::mem::take(&mut state.members) {
            if let Some((family, style)) = super::regrouped(before, &after, &member.family, member.style.as_deref()) {
                moves.push((member.family.clone(), family.clone()));
                member.family = family;
                member.style = (after.grouping == Grouping::Families).then_some(style);
            }
            if !members.iter().any(|m| m.family == member.family) {
                members.push(member);
            }
        }
        state.members = members;
        let map = |key: &FamilyKey| moves.iter().find(|(old, _)| old == key).map_or_else(|| key.clone(), |(_, new)| new.clone());
        let mut items: Vec<FamilyKey> = Vec::new();
        for key in state.selection.items.iter().map(map) {
            if !items.contains(&key) {
                items.push(key);
            }
        }
        state.selection.items = items;
        state.selection.lead = state.selection.lead.as_ref().map(map);
        state.selection.anchor = state.selection.anchor.as_ref().map(map);
        self.details.closed_comparison = self.details.closed_comparison.as_ref().map(map);
        state.clicked = None;
        state.prune();
        let mut settings = self.settings.lock();
        let mut saved: Vec<CompareMember> = Vec::new();
        for mut member in settings.get().compare.members.iter().cloned() {
            if let Some((family, style)) = super::regrouped(before, &after, &saved_key(&member), member.style.as_deref()) {
                member.family = family.0.to_string();
                member.style = (after.grouping == Grouping::Families).then(|| style.to_string());
            }
            if !saved.iter().any(|kept| kept.family == member.family) {
                saved.push(member);
            }
        }
        if settings.get().compare.members != saved {
            settings.update(|prefs| prefs.compare.members = saved);
        }
    }

    /// Takes the names the library has now for the families compared, here and in the settings,
    /// whose members stay as they are otherwise: another window may have saved other ones.
    pub(super) fn name_comparison(&mut self) {
        let snapshot = &self.snapshot;
        for member in &mut self.compare.members {
            if let Some(family) = snapshot.family(&member.family) {
                member.name = Arc::clone(&family.name);
            }
        }
        let mut settings = self.settings.lock();
        let mut saved = settings.get().compare.members.clone();
        for member in &mut saved {
            if let Some(family) = snapshot.family(&saved_key(member)) {
                member.name = family.name.to_string();
            }
        }
        if settings.get().compare.members != saved {
            settings.update(|prefs| prefs.compare.members = saved);
        }
    }

    /// Saves the comparison where it changed, each member with the name its family has now.
    pub(super) fn save_comparison(&mut self) {
        for member in &mut self.compare.members {
            if let Some(family) = self.snapshot.family(&member.family) {
                member.name = Arc::clone(&family.name);
            }
        }
        let prefs = self.compare.prefs();
        let mut settings = self.settings.lock();
        if settings.get().compare != prefs {
            settings.update(|saved| saved.compare = prefs);
        }
    }
}

/// The id of the comparison's grid. It is fixed, so the grid keeps the keyboard focus when the
/// details pane opens or closes beside it.
pub(super) fn members_id() -> Id {
    Id::unique("library-comparison")
}

/// Remembers the place shown before the comparison, and ends compare mode away from the library's
/// places. Call once per frame.
pub(super) fn follow_place(library: &mut Library) {
    if library.place != Place::Compare && library.compare.before.as_ref() != Some(&library.place) {
        library.compare.before = Some(library.place.clone());
    }
    if library.compare.mode && !matches!(library.place, Place::Library(_)) {
        library.stop_comparing();
    }
}

/// While comparing, takes what the families' grid reported this pass: a plain click on a family,
/// or Space on the lead, adds it to the comparison or takes it out.
pub(super) fn follow_families(ctx: &Context, library: &mut Library, events: &[CollectionEvent<FamilyKey, TilePartEvent>]) {
    if !library.comparing() {
        return;
    }
    // A primary click picks as its press ends; a secondary press picks the row its menu opens on.
    let click = pointer::press_state(ctx).release == Some(PointerButton::Primary);
    let mut toggled: Vec<(FamilyKey, bool)> = Vec::new();
    for event in events {
        match event {
            CollectionEvent::Selection { change: SelectionChange::Set(keys), by: LeadSource::Pointer, mods }
                if click && !mods.shift && !mods.cmd && keys.len() == 1 =>
            {
                toggled.push((keys[0].clone(), true));
            }
            CollectionEvent::Picked { key, mods } if click && !mods.shift && !mods.cmd => toggled.push((key.clone(), true)),
            CollectionEvent::Preview(key) => toggled.push((key.clone(), false)),
            _ => {}
        }
    }
    for (key, click) in toggled {
        library.toggle_member(key, click);
    }
}

/// Announces the comparison's changes since the last call, politely.
pub(super) fn say(library: &mut Library, words: &LibraryWords, format: &Format) {
    let said = std::mem::take(&mut library.compare.said);
    for said in said {
        let count = |n: usize| (n as u64, format.integer(n as u64));
        let text = match said {
            Said::ModeOn => words.compare_mode_on.as_str().to_owned(),
            Said::ModeOff => words.compare_mode_off.as_str().to_owned(),
            Said::Added(n) => {
                let (n, shown) = count(n);
                words.compare_added.text(n, &shown).to_string()
            }
            Said::Removed(n) => {
                let (n, shown) = count(n);
                words.compare_removed.text(n, &shown).to_string()
            }
            Said::Moved { family, to } => {
                let member = library.compare.members.iter().find(|member| member.family == family);
                let name = member.map_or_else(|| family.folded_family().to_owned(), |member| member.name_in(&library.snapshot));
                let (at, total) = (format.integer(to as u64 + 1), format.integer(library.compare.members.len() as u64));
                words.compare_moved.fill(&[("family", &name), ("at", &at), ("total", &total)]).to_string()
            }
            Said::Cleared => words.compare_cleared.as_str().to_owned(),
            Said::Full => full_text(words, format),
        };
        announce(&library.repaint, text, Politeness::Polite);
    }
}

/// The notice of a refused addition: the comparison's limit.
pub(super) fn full_text(words: &LibraryWords, format: &Format) -> String {
    words.compare_full.fill(&[("most", &format.integer(MOST as u64))]).to_string()
}

/// The members in the sheet's order, for the tile grid.
struct Members<'a>(&'a [Member]);

impl DisplayOrder<FamilyKey> for Members<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> FamilyKey {
        self.0.get(at).map_or_else(|| FamilyKey(Arc::from("")), |m| m.family.clone())
    }

    fn index_of(&self, key: &FamilyKey) -> Option<usize> {
        self.0.iter().position(|m| m.family == *key)
    }

    fn text(&self, _at: usize) -> Option<Cow<'_, str>> {
        None
    }
}

impl ItemSource<FamilyKey> for Members<'_> {}

/// The caption lines at the top of a member's tile: the name, the controls (the axes and the style
/// choice) and the notes of features the face lacks. The controls share the name's line, or take a
/// line of their own where the tile is narrow.
#[derive(Clone, Copy)]
struct Band {
    /// Whether the interface reads right to left.
    rtl: bool,
    /// The room between the picture's edges and the caption lines.
    inset: f32,
    /// The height of the name's line and the controls' line.
    line: f32,
    /// The room the hover action takes at the name line's end.
    action: f32,
    /// The controls' line below the name's, from the tile's top, when it has its own.
    controls_top: Option<f32>,
    /// The notes' line, from the tile's top, when a member has a note.
    note_top: Option<f32>,
    /// The notes' line height.
    note_line: f32,
    /// The band's height, from the picture's top.
    height: f32,
}

impl Band {
    fn of(style: &StyleCx<'_>, own_controls_line: bool, notes: bool) -> Band {
        let rtl = style.direction == Direction::Rtl;
        let tokens = style.tokens;
        let tight = tokens.space.gap.tight;
        let inset = tight;
        let line = style.button_height().max(tokens.typography.get(TypeRole::Label).line_height);
        let note_line = tokens.typography.get(TypeRole::Caption).line_height;
        let action = style.button_height().max(tokens.size.icon.md) + tight + tokens.space.gap.inline;
        let mut y = inset + line;
        let controls_top = own_controls_line.then(|| {
            let top = y + tight;
            y = top + line;
            top
        });
        let note_top = notes.then(|| {
            let top = y + tight;
            y = top + note_line;
            top
        });
        Band { rtl, inset, line, action, controls_top, note_top, note_line, height: y + tight }
    }

    /// The line of `rect`, a member's tile, that holds the name.
    fn name(&self, rect: Rect) -> Rect {
        let rtl = self.rtl;
        let (top, room) = (rect.top() + self.inset, rect.width() - 2.0 * self.inset);
        let width = if self.controls_top.is_some() { room - self.action } else { room / 2.0 - self.inset };
        let (left, right) = if rtl {
            (rect.right() - self.inset - width, rect.right() - self.inset)
        } else {
            (rect.left() + self.inset, rect.left() + self.inset + width)
        };
        Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, top + self.line))
    }

    /// The line of `rect` that holds the controls: the end half of the name's line, before the
    /// hover action, or a line of its own.
    fn controls(&self, rect: Rect) -> Rect {
        let rtl = self.rtl;
        if let Some(top) = self.controls_top {
            let top = rect.top() + top;
            return Rect::from_min_max(Pos2::new(rect.left() + self.inset, top), Pos2::new(rect.right() - self.inset, top + self.line));
        }
        let (top, bottom) = (rect.top() + self.inset, rect.top() + self.inset + self.line);
        let (start, end) = (rect.center().x, if rtl { rect.left() + self.action } else { rect.right() - self.action });
        Rect::from_min_max(Pos2::new(start.min(end), top), Pos2::new(start.max(end), bottom))
    }

    /// The line of `rect` that holds the notes.
    fn notes(&self, rect: Rect) -> Option<Rect> {
        let top = rect.top() + self.note_top?;
        Some(Rect::from_min_max(Pos2::new(rect.left() + self.inset, top), Pos2::new(rect.right() - self.inset, top + self.note_line)))
    }
}

/// What a member's face states, for its caption and guides.
struct Info {
    family: FamilyKey,
    /// The face shown.
    face: Option<FaceId>,
    /// The face's facts, once read.
    facts: Option<Arc<FaceFacts>>,
}

/// The note of the features turned on that `facts` lacks, such as "No small capitals".
fn note_of(words: &LibraryWords, list: &[features_ui::Entry], features: &BTreeMap<Tag, u32>, facts: Option<&FaceFacts>) -> String {
    let Some(facts) = facts else { return String::new() };
    let named = |tag: Tag| {
        let entry = list.iter().find(|entry| entry.tag == tag);
        let name = entry.map_or_else(|| Label::from(String::from_utf8_lossy(&tag).into_owned()), |entry| features_ui::name_of(words, entry));
        // A registered name starts a sentence in the popover; a font's own name keeps its case.
        let own = entry.is_some_and(|entry| entry.name.as_ref().is_some_and(|name| !name.is_empty()));
        let text = name.as_str();
        let mut chars = text.chars();
        match chars.next() {
            Some(first) if !own => first.to_lowercase().chain(chars).collect::<String>(),
            _ => text.to_owned(),
        }
    };
    let notes: Vec<String> =
        features_ui::lacking(features, facts).into_iter().map(|tag| words.compare_no_feature.fill(&[("feature", &named(tag))]).to_string()).collect();
    notes.join(", ")
}

/// The member `member`'s face: the style it shows, else its family's sample face.
fn face_of<'a>(snapshot: &'a Snapshot, family: &Family, member: &Member) -> Option<&'a FaceRecord> {
    let picked = member.style.as_deref().and_then(|style| snapshot.styled(family, style));
    picked.or_else(|| sample_face(snapshot, family))
}

/// The printed comparison: each member's style, at the coordinates set on its axes, and the text
/// its band reads. A member whose family or file is gone has a style without a path, which can't be
/// read, so the preview and the print's outcome name it as left out. None without members.
pub(super) fn print_request(library: &Library) -> Option<print::Request> {
    let snapshot = &library.snapshot;
    let members = &library.compare.members;
    let families: Vec<Option<&Family>> = members.iter().map(|m| snapshot.family(&m.family)).collect();
    let texts = texts(&library.view, &families);
    if members.is_empty() {
        return None;
    }
    let (mut styles, mut compared) = (Vec::new(), Vec::new());
    for ((member, family), text) in members.iter().zip(&families).zip(&texts).take(MOST) {
        let face = family.and_then(|family| face_of(snapshot, family, member));
        let style = face.and_then(|face| {
            let (file, scanned) = library.file_shown(snapshot, face)?;
            let coords = print::coords_of(&scanned.variations, &member.coords);
            Some(print::Style { name: face.style.to_string(), path: file.key.path.clone(), index: scanned.index, coords })
        });
        styles.push(style.unwrap_or_else(|| print::Style {
            name: String::new(),
            path: PathBuf::new(),
            index: 0,
            coords: print::sheets::Coords::default(),
        }));
        compared.push((member.name_in(snapshot), samples::one_line(text)));
    }
    let look = print::glyph_look(library, None);
    Some(print::Request {
        kind: print::Kind::Comparison,
        family: String::new(),
        styles,
        shown: 0,
        sample: String::new(),
        paragraph: String::new(),
        look,
        page: Box::default(),
        compared,
    })
}

/// What a column's height is measured for: the members, their text, the size, alignment and
/// features, and the column's width. Any change measures again.
fn fit_key(members: &[Member], texts: &[&str], view: &LibraryView, width: f32, features: &[(Tag, u32)]) -> u64 {
    let mut hasher = DefaultHasher::new();
    format!("{members:?}{texts:?}{features:?}{:?}", view.align).hash(&mut hasher);
    view.size.to_bits().hash(&mut hasher);
    width.round().to_bits().hash(&mut hasher);
    hasher.finish()
}

/// The height the columns give their samples of the text size `size`: what the last drawn ones
/// took, as `fitted` says, with `pad` under it. A change of text or width keeps that height, and a
/// change of size scales it, until the changed samples are drawn and measured, so the columns don't
/// jump while the text is typed or the size dragged. Before any was drawn, all of `room`.
fn column_height(fitted: Option<Fitted>, pad: f32, size: f32, room: f32) -> f32 {
    fitted.map_or(room, |last| fitted_height(last.tallest * size / last.size, pad, size, room))
}

/// The height a column gives its sample: the `tallest` one drawn with `pad` under it, at least a
/// line at `size` so a stand-in has room, and at most `room`.
fn fitted_height(tallest: f32, pad: f32, size: f32, room: f32) -> f32 {
    (tallest + pad).max(LINE_HEIGHT * size).min(room)
}

/// The text each member shows, on screen and printed, as the view picks it ([`samples::Pick`]): the
/// preview toolbar's text when it has one with something to show ([`samples::typed`]); else a
/// sentence in a script every member covers; else each member's own sample. A picked script, or a
/// right-to-left script every member covers with right to left on, gives its sentence in place of
/// the toolbar's text.
fn texts<'a>(view: &'a LibraryView, families: &[Option<&'a Family>]) -> Vec<&'a str> {
    let pick = Pick::of(view);
    let known = families.iter().flatten().map(|f| f.scripts).filter(|&scripts| scripts != 0);
    let common = known.reduce(|a, b| a & b).unwrap_or(0);
    let typed = samples::typed(&view.sample);
    if !typed.is_empty() {
        // Counted as Latin, the toolbar's text stands unless the pick asks for a sentence.
        return vec![samples::for_family(typed, common | SCRIPT_LATIN, "", pick); families.len()];
    }
    if common != 0 {
        let shared = samples::for_family("", common, "", pick);
        // A pangram for scripts without Latin means no sentence fits them all.
        if common & SCRIPT_LATIN != 0 || shared != samples::PANGRAM {
            return vec![shared; families.len()];
        }
    }
    families.iter().map(|f| f.map_or(samples::PANGRAM, |f| samples::for_family("", f.scripts, &f.own_sample, pick))).collect()
}

/// Fills the body with the comparison's sheet: its controls over the members' bands. The sample
/// bar at the bottom of the window sets their text, size, alignment and colours.
pub(super) fn show(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    if library.compare.members.is_empty() {
        library.close_comparison();
        ui.ctx().request_repaint();
        return;
    }
    sheet(ui, library, words, false);
}

/// Fills the details pane with the sheet while comparing.
pub(super) fn show_pane(ui: &mut Ui, library: &mut Library, words: &LibraryWords) {
    if library.compare.members.is_empty() {
        Notice::new(Tone::Neutral, words.compare_empty.clone()).layout(NoticeLayout::Centred).title(words.comparison.clone()).show(ui);
        return;
    }
    sheet(ui, library, words, true);
}

/// The sheet: its controls over the members' bands, in its own place or, with `pane`, in the
/// details pane.
fn sheet(ui: &mut Ui, library: &mut Library, words: &LibraryWords, pane: bool) {
    let snapshot = Arc::clone(&library.snapshot);
    let members = library.compare.members.clone();
    let families: Vec<Option<&Family>> = members.iter().map(|m| snapshot.family(&m.family)).collect();
    let infos: Vec<Info> = members
        .iter()
        .zip(&families)
        .map(|(member, family)| {
            let face = family.and_then(|family| face_of(&snapshot, family, member));
            let facts = face.and_then(|face| match library.facts.get(&snapshot, face) {
                Facts::Ready(facts) => Some(facts),
                _ => None,
            });
            Info { family: member.family.clone(), face: face.map(|face| face.id), facts }
        })
        .collect();
    let list = features_ui::union(infos.iter().filter_map(|info| Some((info.face?, info.facts.as_deref()?))));
    let saved = (library.compare.layout, library.compare.guides);
    let layouts = [Entry::new(CompareLayout::Rows, words.compare_rows.clone()), Entry::new(CompareLayout::Columns, words.compare_columns.clone())];
    Bar::new(words.compare_controls.clone(), BarKind::Tool).tab_stops().gap(Gap::Item).wrap().show(ui, |ui, _| {
        let id = ui.scope_id().with("compare-features");
        let faces = features_ui::SampleFaces { snapshot: &snapshot, loader: &library.faces };
        features_ui::control(ui, words, id, &list, &mut library.compare.features, &faces);
        Segmented::new(words.compare_layout.clone(), Bind::bound(&mut library.compare.layout), &layouts).show(ui);
        ToggleButton::new(words.compare_guides.clone(), Bind::bound(&mut library.compare.guides)).show(ui);
        if pane {
            Button::command(LibraryCommand::ShowComparison).show(ui);
        }
        Button::command(LibraryCommand::PrintComparison).show(ui);
        Button::command(LibraryCommand::ClearComparison).show(ui);
    });
    if saved != (library.compare.layout, library.compare.guides) {
        library.save_comparison();
    }
    let size = library.view.size;
    library.view.size = if size.is_finite() { size.clamp(*SIZES.start() as f32, *SIZES.end() as f32) } else { SAMPLE_SIZE };
    let view = library.view.clone();
    let loader = library.faces.clone();
    let features: Vec<(Tag, u32)> = library.compare.features.iter().map(|(&tag, &value)| (tag, value)).collect();
    let (columns, guides) = (library.compare.layout == CompareLayout::Columns, library.compare.guides);
    let env = Env::of(ui);
    let style = StyleCx::of_env(ui.ctx(), &env);
    let notes: Vec<String> = infos.iter().map(|info| note_of(words, &list, &library.compare.features, info.facts.as_deref())).collect();
    let band = Band::of(&style, columns, notes.iter().any(|note| !note.is_empty()));
    let texts = texts(&view, &families);
    let width = ui.available_width();
    let across = if columns { ((width / MIN_COLUMN).floor() as usize).clamp(1, members.len()) } else { 1 };
    let picture = (width / across as f32 - 2.0 * band.inset).max(1.0);
    let lines = if columns { COLUMN_LINES } else { 1.0 };
    let room = LINE_HEIGHT * lines * view.size;
    // Columns are as high as the tallest sample needs, measured as they are drawn, and never higher
    // than the room of `COLUMN_LINES`.
    let key = columns.then(|| fit_key(&members, &texts, &view, picture, &features));
    let text_height = if columns { column_height(library.compare.fitted, band.inset, view.size, room) } else { room };
    let aspect = picture / (band.height + text_height);
    let (tallest, drawn) = (Cell::new(0.0_f32), Cell::new(0_usize));
    let (tallest, drawn) = (&tallest, &drawn);

    let source = Members(&members);
    let grid = TileGrid::new(words.comparison.clone())
        .id(members_id())
        .selection(Bind::bound(&mut library.compare.selection))
        .zoom(GridZoom::Fixed(1.0))
        .column_rule(ColumnRule::Exactly(across))
        .caption(CaptionPlace::None)
        .aspect(aspect)
        .reorder(ReorderRule::new().keys(ReorderKeys::AltArrows))
        .deletable(true);
    let out = grid.show_items(ui, &source, &mut |_, item| {
        let (Some(member), Some(text)) = (members.get(item.at), texts.get(item.at).copied()) else { return Tile::new(Label::Empty) };
        let family = families.get(item.at).copied().flatten();
        let face = family.and_then(|family| face_of(&snapshot, family, member));
        let name = member.name_in(&snapshot);
        let style_name = face.map_or_else(String::new, |face| face.style.to_string());
        let caption_note = notes.get(item.at).map(String::as_str).unwrap_or_default();
        let named = if caption_note.is_empty() {
            words.compare_member.fill(&[("family", &name), ("style", &style_name)])
        } else {
            words.compare_member_noted.fill(&[("family", &name), ("style", &style_name), ("note", caption_note)])
        }
        .to_string();
        let tile = Tile::new(named).detail(text.to_owned()).action_named(
            IconId::new("close"),
            LibraryCommand::RemoveFromComparison,
            words.compare_remove_member.fill(&[("family", &name)]),
        );
        let align = samples::align_for(view.align, text, samples::Pick::of(&view));
        let (snapshot, loader, points, inverted) = (&*snapshot, &loader, view.size, view.inverted);
        let note = if family.is_none() { &words.unavailable } else { &words.unreadable };
        let heights = infos.get(item.at).and_then(|info| info.facts.as_deref()).map(|facts| facts.heights).unwrap_or_default();
        let coords: Vec<(Tag, f32)> = member.coords.iter().map(|(&tag, &value)| (tag, value)).collect();
        let features = &features;
        // The letters the face lacks show as boxes, as they print.
        let scanned = face.and_then(|face| snapshot.preferred(face)).and_then(|(_, scanned)| scanned.traits.as_ref());
        let covers = scanned.map(|traits| &traits.coverage).filter(|coverage| !coverage.is_empty());
        tile.thumb(ThumbAspect::from_ratio(aspect), move |cx, rect| {
            let style = cx.style_cx();
            let tokens = style.tokens;
            let normal = style.color(tokens.color.text.normal);
            let muted = style.color(tokens.color.text.muted);
            cx.with_draw(|draw| draw.text(band.name(rect), &TextRun::new(name.as_str()).role(TypeRole::Label).color(normal).elide()));
            if let Some(line) = band.notes(rect).filter(|_| !caption_note.is_empty()) {
                cx.with_draw(|draw| draw.text(line, &TextRun::new(caption_note).role(TypeRole::Caption).color(muted).elide()));
            }
            let area = Rect::from_min_max(
                Pos2::new(rect.left() + band.inset, rect.top() + band.height),
                Pos2::new(rect.right() - band.inset, rect.bottom()),
            );
            if area.width() <= 0.0 || area.height() <= 0.0 {
                return;
            }
            let (ink, note_ink) = if inverted {
                let fill = Rect::from_min_max(Pos2::new(rect.left(), area.top()), rect.max);
                cx.with_draw(|draw| {
                    draw.fill(&PaintShape::Rect(fill, UiTokens::corner(tokens.shape.radius.sm)), style.color(tokens.color.surface.inverse))
                });
                let ink = style.color(tokens.color.text.on_inverse);
                (ink, ink)
            } else {
                (normal, muted)
            };
            let shown = face.map_or(Shown::Unavailable, |face| loader.shown(cx, snapshot, face, text));
            match shown {
                Shown::Ready(font) => {
                    let sample =
                        Sample { features, coords: &coords, inverted, covers, ..Sample::new(text, &font, points, DataColor::new(ink.egui())) };
                    let baselines: Vec<f32> = if columns {
                        let block = lay_out_block(cx, area, sample, align);
                        tallest.set(tallest.get().max(block.galley.size().y));
                        drawn.set(drawn.get() + 1);
                        let clip = area.intersect(cx.painter.clip_rect());
                        cx.painter.with_clip_rect(clip).galley(block.at, block.galley.clone(), ink.egui());
                        paint_block_gaps(cx, clip, &block);
                        let rows = block.galley.rows.iter();
                        // A stand-in for a missing letter sits on the interface face's baseline.
                        let own = |placed: &PlacedRow| placed.row.glyphs.iter().find(|glyph| Some(glyph.chr) != block.gap).map(|glyph| glyph.pos.y);
                        rows.filter_map(|placed| own(placed).map(|y| block.at.y + placed.pos.y + y)).collect()
                    } else {
                        paint_exact(cx, area, sample, align);
                        vec![area.top() + exact_baseline(cx, area, sample)]
                    };
                    if guides {
                        draw_guides(cx, area, &baselines, points, heights, inverted);
                    }
                }
                // The text shows once the face lands; the registry wakes the window.
                Shown::Loading => {}
                Shown::TooLarge => {
                    drawn.set(drawn.get() + 1);
                    stand_in(cx, area, &words.too_large, note_ink);
                }
                Shown::Unavailable => {
                    drawn.set(drawn.get() + 1);
                    stand_in(cx, area, note, note_ink);
                }
            }
        })
    });
    if let Some(key) = key {
        // With every member drawn the tallest is known; with some out of view it can only grow.
        let seen = library.compare.fitted.filter(|last| last.key == key && drawn.get() < members.len()).map_or(0.0, |last| last.tallest);
        let fitted = Some(Fitted { key, tallest: tallest.get().max(seen), size: view.size });
        if drawn.get() > 0 && fitted != library.compare.fitted {
            library.compare.fitted = fitted;
            ui.ctx().request_repaint();
        }
    }

    let ctx = ui.ctx().clone();
    for event in &out.response.events {
        match event {
            // Enter takes the keys to the details pane, which follows the lead member; in the
            // details pane the sheet is all there is.
            CollectionEvent::Activate(_) if !pane => library.open_details(),
            CollectionEvent::Delete(keys) => {
                library.menu_target = Some(Target::Families(keys.clone()));
                library.run(&ctx, LibraryCommand::RemoveFromComparison, FireSource::Menu);
            }
            CollectionEvent::Reorder(EditEvent::Set { after, .. } | EditEvent::Commit { after, .. }) => library.move_members(&after.keys, after.to),
            // The tile's one action removes it, or the selection when the tile is in it.
            CollectionEvent::Item(key, TilePartEvent::Action(_)) => {
                let selection = &library.compare.selection;
                let keys = if selection.contains(key) { selection.items.clone() } else { vec![key.clone()] };
                library.menu_target = Some(Target::Families(keys));
                library.run(&ctx, LibraryCommand::RemoveFromComparison, FireSource::Menu);
            }
            _ => {}
        }
    }
    controls(ui, library, words, &infos, &out.response.shown, out.response.response.rect, &band);
}

/// Lines across `area` at each of `baselines` and at the face's x-height and cap-height above it:
/// the baseline solid, the x-height dashed, the cap-height dotted, each in its own theme colour.
/// `inverted`: `area` is filled with the inverse surface.
fn draw_guides(cx: &ContentPainterCx<'_>, area: Rect, baselines: &[f32], points: f32, heights: Heights, inverted: bool) {
    let style = cx.style_cx();
    let [base, x, cap] = guide_colours(&style.tokens.color, style.contrast(), inverted).map(|colour| style.color(colour));
    cx.with_draw(|draw| {
        let theme = draw.dashes();
        let (dashed, dotted) = (Dashes::new(theme.dash, theme.gap), Dashes::new(theme.dash / 3.0, theme.gap));
        let across = |y: f32| [Pos2::new(area.left(), y), Pos2::new(area.right(), y)];
        for &y in baselines.iter().filter(|&&y| y <= area.bottom()) {
            draw.stroke(&PaintShape::Path(across(y).to_vec()), StrokeWidth::Thin, base);
            if let Some(height) = heights.x_height {
                draw.dashed(&across(y - height * points), dashed, StrokeWidth::Thin, x);
            }
            if let Some(height) = heights.cap_height {
                draw.dashed(&across(y - height * points), dotted, StrokeWidth::Thin, cap);
            }
        }
    });
}

/// The colours of the baseline, the x-height and the cap-height guides.
fn guide_colours(colors: &ColorTokens, contrast: Contrast, inverted: bool) -> [Rgba; 3] {
    let guides = [colors.accent.indicator, colors.status.info.solid, colors.status.warn.solid];
    if inverted { guides.map(|colour| on_inverse(colors, colour, non_text_contrast_min(contrast))) } else { guides }
}

/// The axes and the style choice of each member band in view, on the caption's controls line,
/// before the band's hover action. The tile grid draws its tiles' insides, so the controls stand
/// over them.
fn controls(
    ui: &mut Ui,
    library: &mut Library,
    words: &LibraryWords,
    infos: &[Info],
    shown: &[craft::ui::contract::ShownRow<FamilyKey>],
    view: Rect,
    band: &Band,
) {
    let snapshot = Arc::clone(&library.snapshot);
    let mut picked: Vec<(FamilyKey, String)> = Vec::new();
    let mut moved: Vec<(FamilyKey, BTreeMap<Tag, f32>)> = Vec::new();
    for row in shown {
        let Some(member) = library.compare.members.iter().find(|m| m.family == row.key) else { continue };
        let Some(family) = snapshot.family(&member.family) else { continue };
        let Some(face) = face_of(&snapshot, family, member) else { continue };
        let line = band.controls(row.rect);
        if !view.contains_rect(line) || line.width() <= 0.0 {
            continue;
        }
        let facts = infos.iter().find(|info| info.family == member.family).and_then(|info| info.facts.as_deref());
        // A member keeps its style by name, so versions of a style that share a name are one entry.
        let mut styles: Vec<&str> = Vec::new();
        for face in snapshot.faces_of(family) {
            if !styles.contains(&&*face.style) {
                styles.push(&face.style);
            }
        }
        let entries: Vec<Entry<String>> = styles.iter().map(|&style| Entry::new(style.to_owned(), Label::from(style.to_owned()))).collect();
        let mut style = face.style.to_string();
        let label = words.compare_style.fill(&[("family", &family.name)]);
        let held: AxisValues = member.coords.iter().map(|(&tag, &value)| (tag, value)).collect();
        let mut values = held.clone();
        let mut child = ui.new_child(UiBuilder::new().max_rect(line).id_salt(("compare-style", &*member.family.0)));
        let align = if band.controls_top.is_some() { RowAlign::Start } else { RowAlign::End };
        Row::new().sizing(Sizing::FillWidth).align(align).show(&mut child, |ui, _| {
            if let Some(facts) = facts.filter(|facts| !facts.axes.is_empty()) {
                AxesButton::new(words.compare_axes.clone(), &facts.axes, Bind::bound(&mut values))
                    .instances(&facts.instances)
                    .weight(f32::from(face.weight))
                    .italic(face.flags.contains(FaceFlags::ITALIC))
                    .edit_target(face.id.0)
                    .show(ui);
            }
            if entries.len() < 2 {
                super::tabs::one_choice(ui, label.clone(), &face.style, TypeRole::Caption);
            } else {
                Select::new(label.clone(), Bind::bound(&mut style), &entries).look(SelectLook::Caption).show(ui);
            }
        });
        if *style != *face.style {
            picked.push((member.family.clone(), style));
        }
        if values != held {
            moved.push((member.family.clone(), values.into_iter().collect()));
        }
    }
    for (family, style) in picked {
        library.set_member_style(&family, &style);
    }
    for (family, coords) in moved {
        library.set_member_coords(&family, coords);
    }
}

/// A muted `note` in place of a member's text that can't be drawn.
fn stand_in(cx: &ContentPainterCx<'_>, rect: Rect, note: &Label, ink: StyleColor) {
    cx.with_draw(|draw| draw.text(rect, &TextRun::new(note.as_str()).role(TypeRole::Caption).color(ink).elide()));
}

#[cfg(test)]
mod tests {
    use craft::theme::{
        Appearance, Contrast, Mode, Rgba, Size, TextSize, builtins, contrast_ratio, non_text_contrast_min, resolve, text_contrast_min,
    };

    use super::super::faces::mark_colour;
    use super::{COLUMN_LINES, Fitted, LINE_HEIGHT, column_height, fitted_height, guide_colours};

    #[test]
    fn guides_and_marks_of_missing_letters_read_on_a_swapped_sample_in_every_theme() {
        let looks = [Mode::Light, Mode::Dark].into_iter().flat_map(|mode| [(mode, Contrast::Standard), (mode, Contrast::High)]);
        for (theme, (mode, contrast)) in builtins().iter().flat_map(|theme| looks.clone().map(move |look| (theme, look))) {
            let appearance = Appearance { mode, contrast, size: Size::Comfortable, text_size: TextSize::Small, reduced_motion: false };
            let colors = resolve(theme, appearance, None).tokens.color;
            let on = colors.surface.inverse;
            // A surface halfway between black and white leaves no colour more than this.
            let most = contrast_ratio(Rgba::BLACK, on).max(contrast_ratio(Rgba::WHITE, on));
            let [base, x, cap] = guide_colours(&colors, contrast, true);
            let guide = non_text_contrast_min(contrast);
            let marks = [("missing letter", mark_colour(&colors, contrast, true), text_contrast_min(contrast))];
            for (what, colour, least) in marks.into_iter().chain([("baseline", base, guide), ("x-height", x, guide), ("cap-height", cap, guide)]) {
                let ratio = contrast_ratio(colour, on);
                assert!(ratio >= least.min(most), "{} {mode:?} {contrast:?}: the {what} has {ratio}", theme.id.as_str());
            }
        }
    }

    #[test]
    fn a_column_is_as_high_as_its_tallest_sample_within_a_line_and_the_paragraph_room() {
        let (size, pad) = (48.0, 8.0);
        let room = LINE_HEIGHT * COLUMN_LINES * size;
        let two_lines = 2.0 * LINE_HEIGHT * size;
        let fitted = fitted_height(two_lines, pad, size, room);
        assert!(fitted < room, "two lines take less than the paragraph's room");
        assert!(fitted >= two_lines, "and the sample still fits");
        assert!(fitted_height(0.0, pad, size, room) >= LINE_HEIGHT * size, "a stand-in keeps a line");
        assert!(fitted_height(room * 2.0, pad, size, room) <= room, "a long sample is cut at the room");
    }

    #[test]
    fn columns_keep_their_height_while_the_text_changes_and_follow_the_size() {
        let (pad, room) = (8.0, |size: f32| LINE_HEIGHT * COLUMN_LINES * size);
        assert_eq!(column_height(None, pad, 48.0, room(48.0)), room(48.0), "nothing measured yet: all of the room");
        let measured = |size: f32| Some(Fitted { key: 1, tallest: 2.0 * LINE_HEIGHT * size, size });
        let drawn = column_height(measured(48.0), pad, 48.0, room(48.0));
        assert!(drawn < room(48.0), "two lines take less than the room");
        let larger = column_height(measured(48.0), pad, 60.0, room(60.0));
        assert!((larger - column_height(measured(60.0), pad, 60.0, room(60.0))).abs() < 0.01, "a larger size takes the lines it had, larger");
    }
}
