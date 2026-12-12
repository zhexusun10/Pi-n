#[cfg(target_os = "macos")]
use crate::macos_window;
#[cfg(target_os = "macos")]
use tauri::Manager;

#[cfg(target_os = "macos")]
pub(crate) fn handle_macos_close_requested(window: &tauri::Window, api: &tauri::CloseRequestApi) {
    if window.label() != "main" {
        return;
    }
    api.prevent_close();
    // On macOS, calling `window.hide()` while in native fullscreen can leave an
    // empty fullscreen Space; hiding the app switches Spaces cleanly.
    if window.is_fullscreen().unwrap_or(false) {
        let _ = window.app_handle().hide();
    } else {
        let _ = window.hide();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacosMenuLabels {
    pub about: &'static str,
    pub services: &'static str,
    pub hide: &'static str,
    pub hide_others: &'static str,
    pub show_all: &'static str,
    pub quit: &'static str,
    pub file: &'static str,
    pub close_window: &'static str,
    pub edit: &'static str,
    pub undo: &'static str,
    pub redo: &'static str,
    pub cut: &'static str,
    pub copy: &'static str,
    pub paste: &'static str,
    pub select_all: &'static str,
    pub view: &'static str,
    pub fullscreen: &'static str,
    pub window: &'static str,
    pub minimize: &'static str,
    pub maximize: &'static str,
}

pub fn macos_menu_labels_for_language_tag(tag: &str) -> MacosMenuLabels {
    let lower = tag.trim().to_ascii_lowercase();
    if lower.starts_with("zh") {
        let is_traditional = lower.contains("hant")
            || (!lower.contains("hans")
                && (lower.contains("-tw")
                    || lower.contains("_tw")
                    || lower.contains("-hk")
                    || lower.contains("_hk")
                    || lower.contains("-mo")
                    || lower.contains("_mo")));
        if is_traditional {
            return MacosMenuLabels {
                about: "關於 Pi^n",
                services: "服務",
                hide: "隱藏 Pi^n",
                hide_others: "隱藏其他",
                show_all: "顯示全部",
                quit: "結束 Pi^n",
                file: "檔案",
                close_window: "關閉視窗",
                edit: "編輯",
                undo: "還原",
                redo: "重做",
                cut: "剪下",
                copy: "拷貝",
                paste: "貼上",
                select_all: "全選",
                view: "顯示方式",
                fullscreen: "進入全螢幕",
                window: "視窗",
                minimize: "縮到最小",
                maximize: "縮放",
            };
        }
        return MacosMenuLabels {
            about: "关于 Pi^n",
            services: "服务",
            hide: "隐藏 Pi^n",
            hide_others: "隐藏其他",
            show_all: "全部显示",
            quit: "退出 Pi^n",
            file: "文件",
            close_window: "关闭窗口",
            edit: "编辑",
            undo: "撤销",
            redo: "重做",
            cut: "剪切",
            copy: "拷贝",
            paste: "粘贴",
            select_all: "全选",
            view: "显示",
            fullscreen: "进入全屏幕",
            window: "窗口",
            minimize: "最小化",
            maximize: "缩放",
        };
    }
    MacosMenuLabels {
        about: "About Pi^n",
        services: "Services",
        hide: "Hide Pi^n",
        hide_others: "Hide Others",
        show_all: "Show All",
        quit: "Quit Pi^n",
        file: "File",
        close_window: "Close Window",
        edit: "Edit",
        undo: "Undo",
        redo: "Redo",
        cut: "Cut",
        copy: "Copy",
        paste: "Paste",
        select_all: "Select All",
        view: "View",
        fullscreen: "Enter Full Screen",
        window: "Window",
        minimize: "Minimize",
        maximize: "Zoom",
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn build_macos_app_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{AboutMetadata, Menu, PredefinedMenuItem, Submenu};

    let labels = match macos_window::preferred_menu_language() {
        macos_window::MacosMenuLanguage::SimplifiedChinese => {
            macos_menu_labels_for_language_tag("zh-Hans")
        }
        macos_window::MacosMenuLanguage::TraditionalChinese => {
            macos_menu_labels_for_language_tag("zh-Hant")
        }
        macos_window::MacosMenuLanguage::English => macos_menu_labels_for_language_tag("en"),
    };

    let pkg_info = app.package_info();
    let app_name = pkg_info.name.clone();
    let about_metadata = AboutMetadata {
        name: Some(app_name.clone()),
        version: Some(pkg_info.version.to_string()),
        ..Default::default()
    };

    let app_menu = Submenu::with_items(
        app,
        &app_name,
        true,
        &[
            &PredefinedMenuItem::about(app, Some(labels.about), Some(about_metadata))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, Some(labels.services))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, Some(labels.hide))?,
            &PredefinedMenuItem::hide_others(app, Some(labels.hide_others))?,
            &PredefinedMenuItem::show_all(app, Some(labels.show_all))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, Some(labels.quit))?,
        ],
    )?;

    let file_menu = Submenu::with_items(
        app,
        labels.file,
        true,
        &[&PredefinedMenuItem::close_window(
            app,
            Some(labels.close_window),
        )?],
    )?;

    let edit_menu = Submenu::with_items(
        app,
        labels.edit,
        true,
        &[
            &PredefinedMenuItem::undo(app, Some(labels.undo))?,
            &PredefinedMenuItem::redo(app, Some(labels.redo))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, Some(labels.cut))?,
            &PredefinedMenuItem::copy(app, Some(labels.copy))?,
            &PredefinedMenuItem::paste(app, Some(labels.paste))?,
            &PredefinedMenuItem::select_all(app, Some(labels.select_all))?,
        ],
    )?;

    let view_menu = Submenu::with_items(
        app,
        labels.view,
        true,
        &[&PredefinedMenuItem::fullscreen(
            app,
            Some(labels.fullscreen),
        )?],
    )?;

    let window_menu = Submenu::with_items(
        app,
        labels.window,
        true,
        &[
            &PredefinedMenuItem::minimize(app, Some(labels.minimize))?,
            &PredefinedMenuItem::maximize(app, Some(labels.maximize))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, Some(labels.close_window))?,
        ],
    )?;

    Menu::with_items(
        app,
        &[&app_menu, &file_menu, &edit_menu, &view_menu, &window_menu],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_menu_labels_follow_preferred_language_tag() {
        let zh_cn = macos_menu_labels_for_language_tag("zh-Hans-CN");
        assert_eq!(zh_cn.file, "文件");
        assert_eq!(zh_cn.edit, "编辑");
        assert_eq!(zh_cn.copy, "拷贝");
        assert_eq!(zh_cn.quit, "退出 Pi^n");

        let zh_tw = macos_menu_labels_for_language_tag("zh-Hant-TW");
        assert_eq!(zh_tw.file, "檔案");
        assert_eq!(zh_tw.edit, "編輯");
        assert_eq!(zh_tw.quit, "結束 Pi^n");

        // Explicit Hans script subtag takes precedence over regional HK/TW subtags.
        let zh_hans_hk = macos_menu_labels_for_language_tag("zh-Hans-HK");
        assert_eq!(zh_hans_hk.file, "文件");
        assert_eq!(zh_hans_hk.quit, "退出 Pi^n");

        let en = macos_menu_labels_for_language_tag("en-US");
        assert_eq!(en.file, "File");
        assert_eq!(en.edit, "Edit");
        assert_eq!(en.quit, "Quit Pi^n");
    }
}
