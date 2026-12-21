//! X11 desktop automation helpers backed by xdotool/xwininfo/ImageMagick.
//!
//! All commands are executed as direct child processes (never through a shell)
//! with bounded timeouts.

#![allow(unused_imports)]

mod apps;
mod backend;
mod input;
mod screenshot;
mod types;
mod window;

pub use apps::{list_apps, open_app, open_file};
pub use backend::{adapter_raw_call, detect_backends, stub_backend_name};
pub use input::{keys, mouse_location, pointer_click, pointer_drag, pointer_move, pointer_scroll};
pub use screenshot::{invalidate_screenshots, resolve_pointer, screenshot_with_options};
pub use types::{
    query_user_activity, ResolvedPointer, ScreenshotRequest, UiTreeQuery, UserActivity, WindowInfo,
    WindowTarget,
};
pub use window::{
    active_window_identity, enumerate_windows, focus_window_target, resolve_window_target,
    ui_action, ui_tree,
};

#[cfg(test)]
use backend::{macos_keys_script, windows_screenshot_script, windows_sendkeys_sequence};
#[cfg(test)]
use screenshot::register_screenshot;
#[cfg(test)]
use std::path::Path;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_macos_and_windows_input_scripts() {
        assert_eq!(
            macos_keys_script(Some("cmd+c"), None).unwrap(),
            "tell application \"System Events\" to keystroke \"c\" using {command down}"
        );
        assert_eq!(
            macos_keys_script(None, Some("hi\"")).unwrap(),
            "tell application \"System Events\" to keystroke \"hi\\\"\""
        );
        assert!(macos_keys_script(Some("enter"), None)
            .unwrap()
            .contains("key code 36"));
        assert!(macos_keys_script(Some("hyper+x"), None).is_err());

        assert_eq!(windows_sendkeys_sequence(Some("ctrl+a"), None).unwrap(), "^a");
        assert_eq!(windows_sendkeys_sequence(None, Some("a+b")).unwrap(), "a{+}b");
        assert_eq!(
            windows_sendkeys_sequence(Some("alt+enter"), None).unwrap(),
            "%{ENTER}"
        );
        assert!(windows_sendkeys_sequence(Some("hyper+a"), None).is_err());
        let screenshot = windows_screenshot_script(Path::new(r"C:\Users\O'Brien\shot.png"));
        assert!(screenshot.contains(r"'C:\Users\O''Brien\shot.png'"));
        assert!(screenshot.contains("CopyFromScreen"));
    }

    #[test]
    fn pointer_respects_screenshot_bounds_run_and_freshness() {
        let id = register_screenshot(Some("run-unit-cua"), 100, 80, 40, 60);
        let resolved = resolve_pointer("run-unit-cua", Some(&id), 10, 20, Some((90, 70)))
            .expect("valid screenshot coordinates");
        assert_eq!(resolved.x, 50);
        assert_eq!(resolved.y, 80);
        assert_eq!(resolved.to, Some((130, 130)));
        assert_eq!(resolved.width, Some(100));
        assert_eq!(resolved.height, Some(80));
        assert!(resolve_pointer("run-unit-cua", Some(&id), 100, 0, None).is_err());
        assert!(resolve_pointer("run-other", Some(&id), 1, 1, None).is_err());
        invalidate_screenshots("run-unit-cua");
        assert!(resolve_pointer("run-unit-cua", Some(&id), 1, 1, None).is_err());
        let absolute = resolve_pointer("run-unit-cua", None, 120, 80, None).unwrap();
        assert_eq!((absolute.x, absolute.y), (120, 80));
        assert!(resolve_pointer("run-unit-cua", None, -1, 0, None).is_err());
    }
}
