//! The icon in the system tray, or in the macOS menu bar, and its menu.

use super::Ask;

#[cfg(windows)]
use {
    super::Request,
    tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

#[cfg(target_os = "macos")]
use {
    super::Request,
    craft_font_os_macos_shim::menu_bar::{Asked, MenuBarIcon},
};

/// The app icon at the tray's size.
#[cfg(windows)]
const PNG: &[u8] = include_bytes!("../../../../assets/app-icon/hicolor/32x32/apps/ai.storyteller.fontcraft.png");

/// The ids of the menu's items. The menu handler muda keeps is the first one set, so the items of
/// every icon made later have to match the ids it compares with.
#[cfg(windows)]
const SHOW_ID: &str = "fontcraft-tray-show";
#[cfg(windows)]
const QUIT_ID: &str = "fontcraft-tray-quit";

/// The icon, in the tray until it is dropped.
#[cfg(windows)]
pub struct Icon {
    show: MenuItem,
    quit: MenuItem,
    /// `None` in tests, which leave the user's tray alone.
    _icon: Option<TrayIcon>,
}

#[cfg(windows)]
impl Icon {
    /// Puts the icon in the tray. A click on it asks for the window, and its menu for that or to quit.
    pub fn new(ask: Ask) -> Result<Self, String> {
        let (show, quit) = (MenuItem::with_id(SHOW_ID, "", true, None), MenuItem::with_id(QUIT_ID, "", true, None));
        let menu = Menu::new();
        menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit]).map_err(|e| e.to_string())?;
        let image = eframe::icon_data::from_png_bytes(PNG).map_err(|e| e.to_string())?;
        let image = tray_icon::Icon::from_rgba(image.rgba, image.width, image.height).map_err(|e| e.to_string())?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(crate::NAME)
            .with_icon(image)
            .build()
            .map_err(|e| e.to_string())?;
        let (show_id, quit_id, menu_ask) = (show.id().clone(), quit.id().clone(), ask.clone());
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == show_id {
                menu_ask(Request::Show);
            } else if event.id == quit_id {
                menu_ask(Request::Quit);
            }
        }));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                ask(Request::Show);
            }
        }));
        Ok(Icon { show, quit, _icon: Some(icon) })
    }

    /// The menu's labels, in the interface language.
    pub fn label(&mut self, show: &str, quit: &str) {
        for (item, text) in [(&self.show, show), (&self.quit, quit)] {
            if item.text() != text {
                item.set_text(text);
            }
        }
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Icon { show: MenuItem::with_id(SHOW_ID, "", true, None), quit: MenuItem::with_id(QUIT_ID, "", true, None), _icon: None }
    }
}

/// The icon at the menu bar's size, twice as dense: macOS draws it in the menu bar's own colour.
#[cfg(target_os = "macos")]
const PNG: &[u8] = include_bytes!("../../../../assets/app-icon/fontcraft-menubar-36.png");

/// The icon, in the menu bar until it is dropped. It is not tray-icon's, whose menu needs muda's menu
/// event handler: a process has one, which the app's menu bar sets ([`crate::menus`]).
#[cfg(target_os = "macos")]
pub struct Icon {
    /// `None` in tests, which leave the user's menu bar alone.
    bar: Option<MenuBarIcon>,
}

#[cfg(target_os = "macos")]
impl Icon {
    /// Puts the icon in the menu bar. A click on it opens its menu, which asks for the window or to quit.
    pub fn new(ask: Ask) -> Result<Self, String> {
        let bar = MenuBarIcon::new(PNG, crate::NAME, move |asked| {
            ask(match asked {
                Asked::Show => Request::Show,
                Asked::Quit => Request::Quit,
            });
        })?;
        Ok(Icon { bar: Some(bar) })
    }

    /// The menu's labels, in the interface language.
    pub fn label(&mut self, show: &str, quit: &str) {
        if let Some(bar) = &self.bar {
            bar.label(show, quit);
        }
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Icon { bar: None }
    }
}

/// No icon: see [`super::AVAILABLE`].
#[cfg(not(any(windows, target_os = "macos")))]
pub struct Icon;

#[cfg(not(any(windows, target_os = "macos")))]
impl Icon {
    pub fn new(_: Ask) -> Result<Self, String> {
        Err("only Windows and macOS have one".to_owned())
    }

    pub fn label(&mut self, _: &str, _: &str) {}

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Icon
    }
}
