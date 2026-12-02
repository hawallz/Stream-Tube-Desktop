//! macOS integration: Homebrew on the PATH, trackpad swipe settings and the
//! application menu bar.
use crate::ui::app::{Reload, Route, navigate, restore_window, save_session};
use gpui_kit::*;
use std::ffi::OsString;
use std::path::Path;

pub fn homebrew_prefix() -> &'static Path {
    Path::new(if cfg!(target_arch = "aarch64") { "/opt/homebrew" } else { "/usr/local" })
}

/// Finder and Dock launches don't get the shell's PATH, so Homebrew's yt-dlp, Deno or
/// Node.js wouldn't be found: the PATH with Homebrew's `bin` added, when it's missing.
pub fn path_with_homebrew() -> Option<OsString> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths: Vec<_> = std::env::split_paths(&path).filter(|dir| !dir.as_os_str().is_empty()).collect();
    let bin = homebrew_prefix().join("bin");
    if paths.contains(&bin) || !bin.is_dir() {
        return None;
    }
    paths.push(bin);
    std::env::join_paths(paths).ok()
}

/// Whether "Swipe between pages" is set to two fingers (System Settings → Trackpad →
/// More Gestures), as browsers check before going back and forward on a sideways swipe.
pub fn swipe_between_pages() -> bool {
    unsafe { objc2::msg_send![objc2::class!(NSEvent), isSwipeTrackingFromScrollEventsEnabled] }
}

/// Whether scrolling is "natural" (the content follows the fingers), the default.
pub fn natural_scrolling() -> bool {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    let key = objc2_foundation::NSString::from_str("com.apple.swipescrolldirection");
    unsafe {
        let defaults: Retained<AnyObject> = objc2::msg_send![objc2::class!(NSUserDefaults), standardUserDefaults];
        let set: Option<Retained<AnyObject>> = objc2::msg_send![&defaults, objectForKey: &*key];
        set.is_none() || objc2::msg_send![&defaults, boolForKey: &*key]
    }
}

actions!(streamtube_macos, [OpenSettings, Quit]);

/// The main window (the picture-in-picture window is the other one).
fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    let pip = crate::ui::pip::handle(cx);
    cx.windows().into_iter().find(|w| Some(*w) != pip)
}

/// The menu bar: Stream Tube (Settings Cmd+,, Quit Cmd+Q), View (Reload Cmd+R) and
/// Window. AppKit fills the Window menu itself (Fill, Center, Move & Resize, tiling);
/// the system's tiling shortcuts and window managers such as Swish go through those
/// items, so the window animates to its new frame instead of jumping there.
pub fn init_menu(cx: &mut App) {
    cx.on_action(|_: &OpenSettings, cx| {
        // a menu action can arrive while its window is being updated
        cx.defer(|cx| {
            let Some(main) = main_window(cx) else { return };
            let _ = main.update(cx, |_, window, cx| {
                restore_window(window);
                window.activate_window();
                navigate(Route::Settings, window, cx);
            });
        });
    });
    cx.on_action(|_: &Quit, cx| {
        cx.defer(|cx| {
            let Some(main) = main_window(cx) else {
                cx.quit();
                return;
            };
            // as the menu bar icon's Quit: closing without `on_window_should_close`
            // (which may only hide the window) ends the app through `on_window_closed`,
            // which saves playback positions and sends the watch-history reports
            let _ = main.update(cx, |_, window, cx| {
                crate::save_window_bounds(window, cx);
                save_session(cx);
                window.remove_window();
            });
        });
    });
    cx.bind_keys([KeyBinding::new("cmd-,", OpenSettings, None), KeyBinding::new("cmd-q", Quit, None)]);
    cx.set_menus([
        Menu::new("Stream Tube").items([
            MenuItem::action(crate::i18n::t("Settings"), OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit Stream Tube", Quit),
        ]),
        Menu::new("View").items([MenuItem::action("Reload Page", Reload)]),
        Menu::new("Window").items([]),
    ]);
}
