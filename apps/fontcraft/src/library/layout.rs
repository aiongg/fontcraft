//! The window's body as three panes: the sidebar at the reading start, the families in the
//! middle and the details pane at the reading end, each at the width the user drags it to.
//!
//! In a body too narrow for all of them, regions give way in this order: the filter column, the
//! details pane, then the sidebar, so the families keep at least a dock column's width. A region
//! that gave way comes back when the body widens; the user's own show and hide choices stay as
//! they were. The top bar's sidebar button then shows the sidebar over the families' start.
//!
//! Widen folds the filter column and the families away, so the details pane fills the body beside
//! the sidebar. Back to list, Escape, Widen again, a click in the sidebar or a change of place
//! folds them back. A body too narrow for the pane beside the families shows it widened.

use craft::behavior::dock::SplitSize;
use craft::behavior::{Axis, Flow};
use craft::behavior::{DisplayOrder as _, Selection};
use craft::egui::{Context, Id, Rect, Ui, vec2};
use craft::i18n::Direction;
use craft::settings::SharedSettings;
use craft::ui::contract::{PaneEdge, Props as _, ShellPane, ShowContainer as _, SizeLimits, Sizing};
use craft::ui::docking::SplitArea;
use craft::ui::docking::SplitFramesCx as _;
use craft::ui::docking::tree::FrameRules;
use craft::ui::layout_components::Stack;
use craft::ui::runtime::commands::FireSource;
use craft::ui::runtime::env::Env;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::runtime::measure;
use craft::ui::shell::ShellRegion;
use craft::ui::style::SurfaceKind;

use super::{Library, Place};
use crate::prefs::Prefs;
use crate::words::LibraryWords;

/// Which of the side panes show this frame; the middle always does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub sidebar: bool,
    /// The sidebar shows over the families' start, for want of room beside them.
    pub sidebar_over: bool,
    /// The filter column shows beside the families.
    pub filters: bool,
    /// The filter column shows over the families' start, for want of room beside them.
    pub filters_over: bool,
    pub details: bool,
    /// The details pane shows the comparison.
    pub comparing: bool,
    /// The details pane fills the body beside the sidebar, in place of the filter column and the
    /// families.
    pub widened: bool,
}

/// What the body's width left room for in the last frame, and the regions opened over the
/// families for want of room beside them.
#[derive(Debug)]
pub struct Room {
    shown: Shown,
    /// The panes the last frame drew; `shown` is a measuring run's too.
    drawn: Shown,
    /// The body has room for the sidebar beside the families.
    sidebar_fits: bool,
    /// The body has room for the filter column beside the families.
    filters_fit: bool,
    /// The place the top bar's sidebar button opened the sidebar over the families in; it closes when the
    /// place changes or the sidebar fits beside them again.
    sidebar_over: Option<Place>,
    /// The place the Filters button opened the filter column over the families in, closing as
    /// the sidebar's does.
    filters_over: Option<Place>,
    /// The body has room for the details pane beside the families.
    details_fit: bool,
    /// The place the details pane was widened in; the families come back when the place changes.
    /// Never saved: the window opens on the families.
    widened: Option<Place>,
}

impl Default for Room {
    fn default() -> Self {
        Room {
            shown: Shown::default(),
            drawn: Shown::default(),
            sidebar_fits: true,
            filters_fit: true,
            sidebar_over: None,
            filters_over: None,
            details_fit: true,
            widened: None,
        }
    }
}

impl Library {
    /// Fits the panes the user shows into the body `ui` lays out, and keeps what fits for this
    /// frame's commands and families. Call once per frame, before [`panes`].
    pub fn fit_panes(&mut self, ui: &Ui) -> Shown {
        let place = &self.place;
        let room = &mut self.room;
        for over in [&mut room.sidebar_over, &mut room.filters_over, &mut room.widened] {
            if over.as_ref().is_some_and(|opened| opened != place) {
                *over = None;
            }
        }
        // A click in the sidebar last pass folds the families back, as a change of place does.
        let clicked = ui.ctx().data_mut(|data| data.remove_temp::<bool>(sidebar_click_id())).unwrap_or(false);
        if clicked || !self.can_widen() {
            self.room.widened = None;
        }
        let mut want = self.panes_shown();
        want.sidebar_over = self.room.sidebar_over.is_some();
        want.filters_over = self.room.filters_over.is_some();
        want.widened = self.room.widened.is_some();
        let (shown, sidebar_fits, filters_fit, details_fit) = fit(ui, &self.settings, want);
        if sidebar_fits {
            self.room.sidebar_over = None;
        }
        if filters_fit {
            self.room.filters_over = None;
        }
        self.room.shown = shown;
        self.room.sidebar_fits = sidebar_fits;
        self.room.filters_fit = filters_fit;
        self.room.details_fit = details_fit;
        if !measure::active(ui.ctx()) {
            // Keys asked for a pane this frame doesn't show are not kept for one it shows later.
            self.details.focus &= shown.details && !shown.comparing;
            // Keys in a pane that goes, or that turns to the comparison or back, go to the place's list.
            let before = std::mem::replace(&mut self.room.drawn, shown);
            if before.details && (!shown.details || shown.comparing != before.comparing) {
                self.leave_pane(ui.ctx());
            }
            self.regain_keys(ui.ctx(), shown.details && !shown.comparing);
        }
        shown
    }

    /// Whether the details pane can fill the body: a library family shows in it, not the comparison.
    fn can_widen(&self) -> bool {
        matches!(self.place, Place::Library(_)) && !self.comparing() && self.details_family().is_some()
    }

    /// Whether the details pane fills the body in place of the families.
    pub(crate) fn widened(&self) -> bool {
        self.room.widened.is_some()
    }

    /// Whether the last frame's body had room for the details pane beside the families.
    pub(crate) fn details_fit(&self) -> bool {
        self.room.details_fit
    }

    /// Widen Details: folds the families away so the details pane fills the body, or folds them
    /// back. A key or menu that widens puts the keys in the pane, as the families leave.
    pub(crate) fn toggle_widened(&mut self, ctx: &Context, source: FireSource) {
        if self.widened() {
            self.fold_back(ctx);
        } else {
            self.widen(source != FireSource::Pointer);
        }
    }

    /// Folds the families away, for the family the pane shows; with `keys`, the pane's activation
    /// line takes the keys.
    pub(crate) fn widen(&mut self, keys: bool) {
        if self.can_widen() {
            self.room.widened = Some(self.place.clone());
            self.room.filters_over = None;
            self.details.focus |= keys;
        }
    }

    /// Back to list: the families come back as they were, and take the keys.
    pub(crate) fn fold_back(&mut self, ctx: &Context) {
        if self.room.widened.take().is_some() {
            focus::request(ctx, FocusTarget::Id(super::view::families_id()));
        }
    }

    /// Whether the widened pane can step to an earlier family of the list, and to a later one.
    pub(crate) fn family_steps(&self) -> (bool, bool) {
        let at = self.families.as_ref().zip(self.selection_lead()).and_then(|(families, lead)| Some((families.index_of(&lead)?, families.len())));
        at.map_or((false, false), |(at, len)| (at > 0, at + 1 < len))
    }

    /// Next Family and Previous Family: selects the family after the lead in the list's order, or
    /// the one before it, for the widened pane to show.
    pub(crate) fn step_family(&mut self, forward: bool) {
        let Some(lead) = self.selection_lead() else { return };
        let families = self.families();
        let Some(at) = families.index_of(&lead) else { return };
        let to = if forward { at + 1 } else { at.wrapping_sub(1) };
        if to < families.len() {
            self.selection = Selection::single(families.key(to));
        }
    }

    /// Whether the filter column shows beside the families: the user shows it and it fits.
    pub(crate) fn filter_column_shown(&self) -> bool {
        self.room.shown.filters
    }

    /// Whether the filter column shows over the families.
    pub(crate) fn filters_over_shown(&self) -> bool {
        self.room.shown.filters_over
    }

    /// Whether the filter column shows, beside or over the families.
    pub(crate) fn filters_visible(&self) -> bool {
        self.room.shown.filters || self.room.shown.filters_over
    }

    /// Whether the sidebar shows, beside or over the families.
    pub fn sidebar_shown(&self) -> bool {
        self.room.shown.sidebar || self.room.shown.sidebar_over
    }

    /// Whether the sidebar or the filter column shows over the families.
    pub(crate) fn region_over_shown(&self) -> bool {
        self.room.shown.sidebar_over || self.room.shown.filters_over
    }

    /// The top bar's sidebar button: shows or hides the sidebar beside the families, saved; in a body
    /// with no room for it there, shows or hides it over them instead, and saves nothing.
    pub(crate) fn toggle_sidebar(&mut self) {
        if self.room.sidebar_fits {
            self.settings.lock().update(|prefs| prefs.sidebar.shown = !prefs.sidebar.shown);
        } else if self.room.sidebar_over.take().is_none() {
            self.room.sidebar_over = Some(self.place.clone());
            self.room.filters_over = None;
        }
    }

    /// The Filters button: shows or hides the filter column beside the families, saved; in a body
    /// with no room for it there, shows or hides it over them instead, and saves nothing.
    pub(crate) fn toggle_filters(&mut self) {
        if self.room.filters_fit {
            self.view.filter_column = !self.view.filter_column;
            self.save_view();
        } else if self.room.filters_over.take().is_none() {
            self.room.filters_over = Some(self.place.clone());
            self.room.sidebar_over = None;
        }
    }

    /// Escape over the families: closes the region shown over them and takes the keys back to
    /// the families.
    pub(crate) fn close_region_over(&mut self, ctx: &Context) {
        self.room.sidebar_over = None;
        self.room.filters_over = None;
        focus::request(ctx, FocusTarget::Id(super::view::families_id()));
    }
}

/// What of `want` fits in the body `ui` lays out, and whether the sidebar, the filter column and the
/// details pane would fit beside the families. The filter column gives way first, then the details
/// pane, then the sidebar, each when the families would be narrower than a dock column beside it.
/// A widened pane shows in place of the families and the filter column.
fn fit(ui: &Ui, settings: &SharedSettings<Prefs>, want: Shown) -> (Shown, bool, bool, bool) {
    let column = Env::of(ui).tokens.size.dock.column;
    let room = ui.available_width();
    let (sidebar, details) = {
        let prefs = settings.lock();
        let prefs = prefs.get();
        let (start, least, most) = sidebar_widths(column);
        let sidebar = prefs.sidebar.width.unwrap_or(start).clamp(least, most);
        let (start, least, most) = details_widths(column, room);
        (sidebar, prefs.details.width.unwrap_or(start).clamp(least, most))
    };
    let middle = |shown: &Shown| room - if shown.sidebar { sidebar } else { 0.0 } - if shown.details { details } else { 0.0 };
    let filters_fit = middle(&want) >= column + super::filters::width(column, middle(&want));
    let sidebar_fits = room >= sidebar + column;
    let mut shown = want;
    shown.filters &= filters_fit;
    let details_fit = middle(&Shown { details: true, ..shown }) >= column;
    shown.details &= want.widened || details_fit;
    shown.sidebar &= sidebar_fits;
    shown.sidebar_over = want.sidebar_over && !sidebar_fits;
    shown.filters_over = want.filters_over && !filters_fit;
    if want.widened {
        (shown.filters, shown.filters_over) = (false, false);
    }
    (shown, sidebar_fits, filters_fit, details_fit)
}

/// The bodies of the two splits: the outer one puts the sidebar before the rest, the inner one
/// the details pane after the middle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Pane {
    Sidebar,
    Middle,
    Rest,
    Details,
}

/// The id of the details pane, the focus scope that Escape leaves for the families.
pub(super) fn details_pane_id() -> Id {
    Id::unique("library-details-pane")
}

/// The id of the sidebar's pane, the focus scope in which the activation keys act on the view it
/// shows.
pub(super) fn sidebar_pane_id() -> Id {
    Id::unique("library-sidebar-pane")
}

/// Where a click in the sidebar beside the widened pane waits for the next frame's
/// [`Library::fit_panes`]: the sidebar is drawn by a function that doesn't know the library.
fn sidebar_click_id() -> Id {
    Id::unique("library-sidebar-click")
}

/// The sidebar's width limits under the theme's dock column width `column`: the width it starts
/// at, the least and the most. It starts narrower than a dock column, so the samples keep most of
/// the window.
fn sidebar_widths(column: f32) -> (f32, f32, f32) {
    (column * 0.7, column / 2.0, column * 2.0)
}

/// The details pane's width limits under the dock column width `column` in a body `room` wide:
/// the width it starts at, the least and the most.
fn details_widths(column: f32, room: f32) -> (f32, f32, f32) {
    let least = column;
    (column * 1.25, least, (room / 2.0).max(least))
}

/// What a split's rules read, as the revision `SplitArea` keys its layout by.
fn revision(values: &[f32]) -> u128 {
    values.iter().fold(0u128, |key, value| key.rotate_left(32) ^ u128::from(value.to_bits()))
}

/// The panes `shown` over the body, at the widths the user gave them in `settings`. A drag of a
/// divider or its arrow keys save the new width there; a double click on it sets the default
/// back. The middle keeps at least a dock column's width; when the body is too narrow for the
/// details pane beside the rest, the details pane leaves first. A widened details pane takes the
/// middle's place.
///
/// The control with the keys keeps them when a split around it comes or goes.
pub fn panes<S>(
    ui: &mut Ui,
    settings: &SharedSettings<Prefs>,
    shown: Shown,
    state: &mut S,
    sidebar: impl FnMut(&mut Ui, &mut S),
    middle: impl FnMut(&mut Ui, &mut S),
    details: impl FnMut(&mut Ui, &mut S),
) {
    let ctx = ui.ctx().clone();
    let before = focus::focused_rec(&ctx);
    draw_panes(ui, settings, shown, state, sidebar, middle, details);
    // egui's focus for a button or slider in a split is on the split's id, not on the control's own
    // (`Stop::root`), and egui drops it with the split. Asking for the control again moves it to the
    // id that holds it in this frame.
    if let (Some(before), Some(now)) = (before, focus::focused_rec(&ctx)) {
        let (before, now) = (before.stop, now.stop);
        if (before.id, before.part) == (now.id, now.part) && before.root != now.root {
            focus::request(&ctx, now.part.map_or(FocusTarget::Id(now.id), |part| FocusTarget::Part(now.id, part)));
        }
    }
}

/// Draws the panes of [`panes`].
fn draw_panes<S>(
    ui: &mut Ui,
    settings: &SharedSettings<Prefs>,
    shown: Shown,
    state: &mut S,
    mut sidebar: impl FnMut(&mut Ui, &mut S),
    mut middle: impl FnMut(&mut Ui, &mut S),
    mut details: impl FnMut(&mut Ui, &mut S),
) {
    let words = Env::of(ui).words::<LibraryWords>().clone();
    let column = Env::of(ui).tokens.size.dock.column;
    if shown.widened {
        rest(ui, settings, shown, state, &mut sidebar, column, &mut |ui: &mut Ui, rect: Rect, state: &mut S| {
            details_pane(ui, rect, &words, shown, state, &mut details);
        });
        return;
    }
    if !shown.details {
        rest(ui, settings, shown, state, &mut sidebar, column, &mut |ui: &mut Ui, rect: Rect, state: &mut S| {
            show_middle(ui, rect, state, &mut middle);
        });
        return;
    }
    let room = ui.available_width();
    let (start, least, most) = details_widths(column, room);
    let width = settings.lock().get().details.width.unwrap_or(start).clamp(least, most);
    // The sidebar's split holds the details pane's, so its divider comes first in Tab order, as it
    // does on screen.
    rest(ui, settings, shown, state, &mut sidebar, column + width, &mut |ui: &mut Ui, rect: Rect, state: &mut S| {
        let split = DetailsSplit { settings, words: &words, shown, column, room, width, least, most };
        details_split(ui, rect, &split, state, &mut middle, &mut details);
    });
}

/// What the details pane's split works from: the settings it saves the pane's width in, the
/// words, the panes shown, the dock column, the body's width, and the pane's width with its least
/// and most.
#[derive(Clone, Copy)]
struct DetailsSplit<'a> {
    settings: &'a SharedSettings<Prefs>,
    words: &'a LibraryWords,
    shown: Shown,
    column: f32,
    room: f32,
    width: f32,
    least: f32,
    most: f32,
}

/// The families and the details pane beside them at `rect`.
fn details_split<S>(
    ui: &mut Ui,
    rect: Rect,
    split: &DetailsSplit<'_>,
    state: &mut S,
    middle: &mut impl FnMut(&mut Ui, &mut S),
    details: &mut impl FnMut(&mut Ui, &mut S),
) {
    let DetailsSplit { settings, words, shown, column, room, width, least, most } = *split;
    let limits = move |pane: &Pane| match pane {
        Pane::Details => SizeLimits::new(vec2(least, 0.0), vec2(most, SizeLimits::BOUND)),
        _ => SizeLimits::at_least(vec2(column, 0.0)),
    };
    let stripless = |_: &Pane| true;
    let rules = FrameRules::new(&limits).stripless(&stripless);
    let mut saved = None;
    Stack::new().sizing(Sizing::Fill).show_at(ui, rect, |ui, _| {
        let area = SplitArea::pair(
            words.panes.clone(),
            Axis::X,
            (Pane::Middle, Pane::Details),
            SplitSize::FixedSecond(width),
            rules,
            revision(&[column, room]),
        )
        .first_alone_when_tight()
        .divider_label(words.resize_details.clone())
        .show(ui, |ui, cx| {
            for (pane, rect) in cx.group_frames::<Pane>() {
                match pane {
                    Pane::Details => details_pane(ui, rect, words, shown, state, details),
                    _ => show_middle(ui, rect, state, middle),
                }
            }
        });
        for event in area.output.pair_size() {
            if let Some(SplitSize::FixedSecond(width)) = event.value() {
                saved = Some(Some(width.clamp(least, most)));
            }
        }
        if area.output.reset.is_some() {
            saved = Some(None);
        }
    });
    if let Some(width) = saved {
        settings.lock().update(|prefs| prefs.details.width = width);
    }
}

/// The details pane at `rect`, about the family or the comparison.
fn details_pane<S>(ui: &mut Ui, rect: Rect, words: &LibraryWords, shown: Shown, state: &mut S, details: &mut impl FnMut(&mut Ui, &mut S)) {
    let pane = ShellPane::new("details").edge(PaneEdge::End).extent(rect.width()).at(rect);
    ShellRegion::pane(pane)
        .id(details_pane_id())
        .surface(SurfaceKind::Panel)
        .label(if shown.comparing { words.comparison.clone() } else { words.details.clone() })
        .show(ui, |ui, _| details(ui, state));
}

/// The sidebar, when it shows, beside the rest or over its start; `rest_of` draws the rest at the
/// rect it is given, which keeps at least `rest_least` beside the sidebar.
fn rest<S>(
    ui: &mut Ui,
    settings: &SharedSettings<Prefs>,
    shown: Shown,
    state: &mut S,
    sidebar: &mut impl FnMut(&mut Ui, &mut S),
    rest_least: f32,
    rest_of: &mut impl FnMut(&mut Ui, Rect, &mut S),
) {
    let env = Env::of(ui);
    let words = env.words::<LibraryWords>().clone();
    let column = env.tokens.size.dock.column;
    let (start, least, most) = sidebar_widths(column);
    let width = settings.lock().get().sidebar.width.unwrap_or(start).clamp(least, most);
    if !shown.sidebar {
        let rect = ui.available_rect_before_wrap();
        rest_of(ui, rect, state);
        if shown.sidebar_over {
            // Drawn after the families, so it lies on them and takes the presses on its surface.
            let (over, _) = Flow::new(rect, env.direction == Direction::Rtl).take_start(width.min(rect.width()));
            let pane = ShellPane::new("library").edge(PaneEdge::Start).extent(over.width()).at(over);
            ShellRegion::chrome(pane).id(sidebar_pane_id()).senses_surface().label(words.sidebar.clone()).show(ui, |ui, _| sidebar(ui, state));
            note_sidebar_click(ui, shown, over);
        }
        return;
    }
    let limits = move |pane: &Pane| match pane {
        Pane::Sidebar => SizeLimits::new(vec2(least, 0.0), vec2(most, SizeLimits::BOUND)),
        _ => SizeLimits::at_least(vec2(rest_least, 0.0)),
    };
    let stripless = |_: &Pane| true;
    let rules = FrameRules::new(&limits).stripless(&stripless);
    let area = SplitArea::pair(
        words.library.clone(),
        Axis::X,
        (Pane::Sidebar, Pane::Rest),
        SplitSize::FixedFirst(width),
        rules,
        revision(&[column, rest_least]),
    )
    .divider_label(words.resize_sidebar.clone())
    .show(ui, |ui, cx| {
        for (pane, rect) in cx.group_frames::<Pane>() {
            match pane {
                // The sidebar's pane looks as an edge slot of the shell does, with the divider as its rule.
                Pane::Sidebar => {
                    let pane = ShellPane::new("library").edge(PaneEdge::Start).extent(rect.width()).at(rect);
                    ShellRegion::pane(pane)
                        .id(sidebar_pane_id())
                        .surface(SurfaceKind::Chrome)
                        .label(words.sidebar.clone())
                        .show(ui, |ui, _| sidebar(ui, state));
                    note_sidebar_click(ui, shown, rect);
                }
                _ => rest_of(ui, rect, state),
            }
        }
    });
    let mut saved = None;
    for event in area.output.pair_size() {
        if let Some(SplitSize::FixedFirst(width)) = event.value() {
            saved = Some(Some(width.clamp(least, most)));
        }
    }
    if area.output.reset.is_some() {
        saved = Some(None);
    }
    if let Some(width) = saved {
        settings.lock().update(|prefs| prefs.sidebar.width = width);
    }
}

/// Beside the widened pane, keeps a primary click in the sidebar at `rect` for the next frame's
/// [`Library::fit_panes`], which folds the families back. A click on the place already shown
/// changes no place, so the click itself is what counts.
fn note_sidebar_click(ui: &Ui, shown: Shown, rect: Rect) {
    if shown.widened && ui.input(|input| input.pointer.primary_clicked() && input.pointer.interact_pos().is_some_and(|at| rect.contains(at))) {
        ui.ctx().data_mut(|data| data.insert_temp(sidebar_click_id(), true));
        ui.ctx().request_repaint();
    }
}

fn show_middle<S>(ui: &mut Ui, rect: Rect, state: &mut S, middle: &mut impl FnMut(&mut Ui, &mut S)) {
    // The families sit on the panel surface, lighter than the window's background, as the panes
    // beside them do.
    Stack::new().sizing(Sizing::Fill).surface(SurfaceKind::Panel).show_at(ui, rect, |ui, _| middle(ui, state));
}
