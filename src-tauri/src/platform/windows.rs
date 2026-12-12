pub(crate) fn shell_execute_open(target: &str, failure_prefix: &str) -> Result<(), String> {
    use windows_sys::Win32::{
        Foundation::{S_FALSE, S_OK},
        System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        },
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };
    struct ComUninitGuard(bool);
    impl Drop for ComUninitGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }
    let operation: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let target_wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    // ShellExecuteW delegates URL/file handling to the user's registered handler
    // and may invoke COM verb handlers, so initialize STA COM on this worker thread.
    let hr = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    let _com_guard = ComUninitGuard(hr == S_OK || hr == S_FALSE);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target_wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err(format!(
            "{failure_prefix} (ShellExecuteW: {})",
            result as isize
        ));
    }
    Ok(())
}

fn disable_windows_browser_accelerators(window: &tauri::WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
    use windows_core::Interface;

    let result = window.with_webview(|webview| unsafe {
        let Ok(core) = webview.controller().CoreWebView2() else {
            eprintln!("[Pi^n-desktop] Warning: failed to access WebView2 for browser accelerator configuration");
            return;
        };
        let Ok(settings) = core.Settings() else {
            eprintln!("[Pi^n-desktop] Warning: failed to access WebView2 settings for browser accelerator configuration");
            return;
        };
        let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>() else {
            eprintln!("[Pi^n-desktop] Warning: WebView2 does not support browser accelerator configuration");
            return;
        };
        if let Err(error) = settings3.SetAreBrowserAcceleratorKeysEnabled(false) {
            eprintln!("[Pi^n-desktop] Warning: failed to disable WebView2 browser accelerators: {error}");
        }
    });
    if let Err(error) = result {
        eprintln!(
            "[Pi^n-desktop] Warning: failed to configure WebView2 browser accelerators: {error}"
        );
    }
}

fn install_windows_composer_accelerator(window: &tauri::WebviewWindow) {
    use webview2_com::{
        AcceleratorKeyPressedEventHandler,
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
            COREWEBVIEW2_PHYSICAL_KEY_STATUS,
        },
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_PROCESSKEY, VK_RWIN, VK_SHIFT,
    };

    let view = window.clone();
    let setup = window.with_webview(move |webview| unsafe {
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
            let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
            let mut key = 0;
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
            args.PhysicalKeyStatus(&mut status)?;
            // An input method can report VK_PROCESSKEY instead of the virtual
            // letter; WebView2 still reports the underlying S scan code.
            let is_s = key == u32::from(b'S')
                || (key == u32::from(VK_PROCESSKEY) && status.ScanCode == 0x1f);
            if !is_s
                || !matches!(
                    kind,
                    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN | COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                )
                || !(status.IsMenuKeyDown.as_bool() || GetKeyState(i32::from(VK_MENU)) < 0)
                || [VK_CONTROL, VK_SHIFT, VK_LWIN, VK_RWIN]
                    .into_iter()
                    .any(|key| GetKeyState(i32::from(key)) < 0)
            {
                return Ok(());
            }
            // Consume the native accelerator before forwarding to the DOM. This
            // works even when WebView2 doesn't emit a keydown, without double-sending
            // on installations that do. The composer still owns focus/IME guards.
            args.SetHandled(true)?;
            if !status.WasKeyDown.as_bool() {
                let _ = view.eval(
                    r#"if (document.hasFocus()) {
                        (document.activeElement || document.body)?.dispatchEvent(new KeyboardEvent('keydown', {
                            key: 's', code: 'KeyS', altKey: true, bubbles: true, cancelable: true
                        }));
                    }"#,
                );
            }
            Ok(())
        }));
        if let Err(error) = webview.controller().add_AcceleratorKeyPressed(&handler, &mut 0) {
            eprintln!("[Pi^n-desktop] Warning: failed to install Alt+S accelerator: {error}");
        }
    });
    if let Err(error) = setup {
        eprintln!("[Pi^n-desktop] Warning: failed to access WebView2 for Alt+S: {error}");
    }
}

pub(crate) fn set_windows_webview_hidden_state(window: &tauri::WebviewWindow, hidden: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use windows_core::Interface;

    let visible = !hidden;
    if let Err(error) = window.with_webview(move |webview| unsafe {
        let controller = webview.controller();
        if let Err(err) = controller.SetIsVisible(visible) {
            eprintln!(
                "[Pi^n-desktop] Warning: failed to set WebView2 visibility to {visible}: {err}"
            );
        }
        // Lower WebView2's V8/Blink memory target when hidden in the tray without
        // calling `TrySuspend()`, so background completion notifications keep running.
        if let Ok(core) = controller.CoreWebView2() {
            if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                let level = if hidden {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                } else {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                };
                if let Err(err) = core19.SetMemoryUsageTargetLevel(level) {
                    eprintln!(
                        "[Pi^n-desktop] Warning: failed to set WebView2 memory target level (hidden={hidden}): {err}"
                    );
                }
            }
        }
    }) {
        eprintln!(
            "[Pi^n-desktop] Warning: failed to access WebView2 controller for hidden={hidden}: {error}"
        );
    }
}

pub(crate) fn mark_windows_webview_autostart(window: &tauri::WebviewWindow, start_hidden: bool) {
    use windows_core::PCWSTR;

    let script = if start_hidden {
        "window.__PI_N_WINDOWS_AUTOSTART__ = true; window.__PI_N_START_HIDDEN__ = true;"
    } else {
        "window.__PI_N_WINDOWS_AUTOSTART__ = true;"
    };
    let source: Vec<u16> = script.encode_utf16().chain([0]).collect();
    let _ = window.with_webview(move |webview| unsafe {
        if let Ok(core) = webview.controller().CoreWebView2() {
            let _ = core.AddScriptToExecuteOnDocumentCreated(PCWSTR(source.as_ptr()), None);
        }
    });
    let _ = window.eval(script);
    if start_hidden {
        set_windows_webview_hidden_state(window, true);
        let _ = window.hide();
    }
}

fn set_windows_corner_preference<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    use std::{ffi::c_void, mem::size_of_val};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };

    let Ok(hwnd) = window.hwnd() else {
        eprintln!(
            "[Pi^n-desktop] Warning: failed to get the Windows window handle for rounded corners"
        );
        return;
    };
    let preference = DWMWCP_ROUND;
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd.0,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&preference as *const i32).cast::<c_void>(),
            size_of_val(&preference) as u32,
        )
    };
    if result != 0 {
        // Windows 10 and older Windows 11 builds may not support this DWM
        // attribute. The app remains usable with the platform default corners.
        eprintln!(
            "[Pi^n-desktop] Warning: failed to set rounded Windows window corners (HRESULT 0x{result:08X})"
        );
    }
}

pub(crate) fn configure_main_window(window: &tauri::WebviewWindow) {
    disable_windows_browser_accelerators(window);
    install_windows_composer_accelerator(window);
    set_windows_corner_preference(window);
    crate::windows_backdrop::configure_mica(window);
    crate::windows_dialog::install_webview_dialog_centering(window);
}
