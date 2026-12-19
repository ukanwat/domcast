//! macOS menu bar. Without one, Cmd+Q, Cmd+W and the clipboard shortcuts (needed for
//! copy mode) don't work in a WKWebView window.

use crate::app::UserEvent;
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use std::sync::{Arc, Mutex};
use tao::event_loop::EventLoopProxy;

pub(crate) struct AppMenu {
    _menu: Menu,
    pub open: MenuId,
}

pub(crate) fn install(proxy: EventLoopProxy<UserEvent>) -> muda::Result<AppMenu> {
    let sep = PredefinedMenuItem::separator;
    let open = MenuItem::new(
        "Open…",
        true,
        Some(Accelerator::new(Modifiers::META, Code::KeyO)),
    );
    let app_menu = Submenu::with_items(
        "domcast",
        true,
        &[
            &PredefinedMenuItem::about(None, None),
            &sep(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::show_all(None),
            &sep(),
            &PredefinedMenuItem::quit(None),
        ],
    )?;
    let file_menu = Submenu::with_items(
        "File",
        true,
        &[&open, &sep(), &PredefinedMenuItem::close_window(None)],
    )?;
    let edit_menu = Submenu::with_items(
        "Edit",
        true,
        &[
            &PredefinedMenuItem::copy(None),
            &PredefinedMenuItem::select_all(None),
        ],
    )?;
    let window_menu = Submenu::with_items(
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(None),
            &PredefinedMenuItem::fullscreen(None),
        ],
    )?;
    let menu = Menu::new();
    for sub in [&app_menu, &file_menu, &edit_menu, &window_menu] {
        menu.append(sub)?;
    }
    menu.init_for_nsapp();
    window_menu.set_as_windows_menu_for_nsapp();

    // muda wants a Send + Sync handler; the proxy is only Send.
    let proxy = Arc::new(Mutex::new(proxy));
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        if let Ok(p) = proxy.lock() {
            let _ = p.send_event(UserEvent::Menu(e.id));
        }
    })));

    Ok(AppMenu {
        _menu: menu,
        open: open.id().clone(),
    })
}
