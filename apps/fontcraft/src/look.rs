//! The suite's appearance: the theme, mode, contrast and sizes the user chose in any Craft app
//! (`selection.json` of the suite folder), this app's own choice over the suite's, followed while the
//! app runs. The app writes it only through the Appearance group of the settings; fields nobody
//! chose show the app's defaults.

use std::sync::{Arc, LazyLock};

use craft::egui::Context;
use craft::theme::{AppDefaults, AppId, AppSizes, ColorToken, ComponentSet, ModeChoice, Rgba, Size, ThemeDef, ThemeId, ThemePair, builtins};
use craft::theme_store::{AppearanceAction, AppearanceDraft, SuiteView};
use craft::ui::runtime::env::RootEnv;
use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::shell::SuiteFollow;

/// The theme the window shows while nobody chose one: Graphite, a quiet neutral theme for a
/// designer's tool.
const DEFAULT_THEME: &str = "craft.graphite";

/// Graphite's edge lines in light and dark mode, a step further from its surfaces than its own:
/// the lines between the panes have to part them clearly in both modes.
const GRAPHITE_EDGES: (Rgba, Rgba) = (Rgba::rgb(0xbc, 0xbc, 0xc3), Rgba::rgb(0x5a, 0x5a, 0x63));

/// Graphite with the app's edge lines, built once.
fn graphite() -> Option<&'static Arc<ThemeDef>> {
    static GRAPHITE: LazyLock<Option<Arc<ThemeDef>>> = LazyLock::new(|| {
        let mut def = builtins().iter().find(|def| def.id.as_str() == DEFAULT_THEME)?.clone();
        def.pins.light.colors.insert(ColorToken::LineBorder, GRAPHITE_EDGES.0);
        def.pins.dark.colors.insert(ColorToken::LineBorder, GRAPHITE_EDGES.1);
        Some(Arc::new(def))
    });
    GRAPHITE.as_ref()
}

/// The app's size overrides: buttons with the controls' corners rather than pills, and in the
/// comfortable size set slightly lower controls and list rows and slightly smaller body text.
const SIZES: &[u8] = include_bytes!("sizes.json");

/// The size overrides, parsed once: the root keeps one `Arc`, so the runtime's caches, which key
/// on its identity, resolve once.
fn app_sizes() -> &'static Arc<AppSizes> {
    static SIZES_ONCE: LazyLock<Arc<AppSizes>> = LazyLock::new(|| Arc::new(AppSizes::parse_or_default(SIZES)));
    &SIZES_ONCE
}

/// What the window shows for each suite field nobody chose.
fn defaults() -> AppDefaults {
    AppDefaults {
        theme: ThemePair::same(ThemeId::parse(DEFAULT_THEME).unwrap_or_else(|_| ThemeId::suite_default())),
        mode: ModeChoice::System,
        size: Size::Comfortable,
        sizes: (**app_sizes()).clone(),
        set: ComponentSet::default(),
    }
}

/// The suite's selection as the root values the runtime reads: craft-libs' follow of this app's
/// choice, with Graphite's edges and the app's sizes over it.
pub struct SuiteLook {
    /// `None` only if the app's id were malformed: the window then shows the app's defaults.
    follow: Option<SuiteFollow>,
    /// The root before the follow applies the selection: the app's size overrides.
    base: RootEnv,
}

impl SuiteLook {
    /// Follows the suite folder on a worker thread, which repaints `ctx` when the selection changes.
    pub fn open(ctx: &Context) -> Self {
        SuiteLook::with(app_id().map(|app| SuiteFollow::open(ctx, app, defaults())))
    }

    /// A suite kept in memory, for tests.
    #[cfg(test)]
    pub fn memory() -> Self {
        SuiteLook::with(app_id().map(|app| SuiteFollow::new(craft::theme_store::SuiteClient::memory(), app, defaults())))
    }

    fn with(follow: Option<SuiteFollow>) -> Self {
        let mut base = RootEnv::new();
        base.sizes = Arc::clone(app_sizes());
        SuiteLook { follow, base }
    }

    /// The suite as the Appearance group reads it, with the changes on their way applied. A size
    /// set nobody chose shows as the app's own, which the window uses, rather than the group's
    /// fallback.
    pub fn view(&self) -> Option<SuiteView> {
        let mut view = self.follow.as_ref()?.view();
        view.shown.size = view.shown.size.or(Some(Size::Comfortable));
        Some(view)
    }

    /// Writes the Appearance group's draft; it shows in the window once the suite accepts it.
    pub fn commit(&mut self, draft: AppearanceDraft) {
        if let Some(follow) = &mut self.follow {
            follow.commit(draft);
        }
    }

    /// Runs the Appearance group's Import, Remove or Favorite.
    pub fn run(&mut self, action: AppearanceAction) {
        if let Some(follow) = &mut self.follow {
            follow.run(action);
        }
    }

    /// The root this frame starts from, before [`frame`](Self::frame) applies the selection.
    pub fn root(&self) -> RootEnv {
        self.base.clone()
    }

    /// The follow's work for a frame on `input`, whose root came from [`root`](Self::root): the
    /// selection, theme imports and removals, and `.crafttheme` drops. Graphite, shown, gets the
    /// app's edge lines.
    pub fn frame(&mut self, ctx: &Context, input: &mut FrameInput) {
        let Some(follow) = &mut self.follow else { return };
        follow.frame(ctx, input);
        let mode = input.root.resolved(ctx).mode;
        if follow.selection().theme.slot(mode).as_str() == DEFAULT_THEME
            && let Some(def) = graphite()
        {
            input.root.set_library_theme(Arc::clone(def));
        }
    }

    /// Takes the `.crafttheme` files dropped on a window from `output`, before the app reads it.
    pub fn take_dropped(&mut self, output: &mut FrameOutput) {
        if let Some(follow) = &mut self.follow {
            follow.take_dropped(output);
        }
    }
}

/// The app's id in the suite's selection: its `AppInfo::id`.
fn app_id() -> Option<AppId> {
    AppId::parse(crate::prefs::SETTINGS_ID).inspect_err(|e| log::error!("the app id doesn't parse: {e}")).ok()
}

#[cfg(test)]
mod tests {
    use craft::theme::AppSizes;

    /// A path the framework doesn't know would be dropped silently at run time.
    #[test]
    fn size_overrides_parse() {
        assert!(AppSizes::parse(super::SIZES).is_ok());
    }
}
