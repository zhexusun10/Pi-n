//! OS-specific window integration; menu labels are also tested off macOS.
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::{build_macos_app_menu, handle_macos_close_requested};
pub use macos::{macos_menu_labels_for_language_tag, MacosMenuLabels};
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub(crate) use windows::{
    configure_main_window, mark_windows_webview_autostart, set_windows_webview_hidden_state,
    shell_execute_open,
};
