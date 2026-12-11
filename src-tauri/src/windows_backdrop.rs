//! Opt in to the public Windows 11 DWM backdrop without changing the Windows 10 window.

use std::{ffi::c_void, mem::size_of_val};
use tauri::{window::Color, WebviewWindow};
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Controller2, COREWEBVIEW2_COLOR};
use windows_core::{Interface, HRESULT, PCWSTR};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_AUTO, DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
    },
};

const MARK_MICA: &str = r#"
if (window === window.top) {
    const markMica = () => document.documentElement.setAttribute('data-windows-titlebar-mica', '');
    if (document.documentElement) markMica();
    else document.addEventListener('DOMContentLoaded', markMica, { once: true });
}
"#;

fn set_light_mode(hwnd: HWND) {
    let dark_mode: i32 = 0;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark_mode as *const i32).cast::<c_void>(),
            size_of_val(&dark_mode) as u32,
        );
    }
}

fn set_backdrop(hwnd: HWND, backdrop: i32) -> windows_core::Result<()> {
    unsafe {
        HRESULT(DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            (&backdrop as *const i32).cast::<c_void>(),
            size_of_val(&backdrop) as u32,
        ))
        .ok()
    }
}

pub fn configure_mica(window: &WebviewWindow) {
    let main_window = window.clone();
    if let Err(error) = window.with_webview(move |webview| {
        let Ok(hwnd) = main_window.hwnd() else { return };
        // Standard light Mica matches the canvas. Mica Alt deliberately uses a
        // darker base to contrast with a tab strip, which this window doesn't have.
        // Windows 10 and early Windows 11 builds reject this public attribute;
        // keep both layers opaque until DWM has accepted the material.
        set_light_mode(hwnd.0);
        if set_backdrop(hwnd.0, DWMSBT_MAINWINDOW).is_err() {
            return;
        }

        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let controller = webview.controller();
            // noRedirectionBitmap lets DWM show through the transparent WebView2
            // surface without darkening Mica with legacy blur-behind or extending
            // the frame (which can duplicate caption buttons when maximized).
            unsafe {
                controller
                    .cast::<ICoreWebView2Controller2>()?
                    .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                        A: 0,
                        R: 0,
                        G: 0,
                        B: 0,
                    })?;
                let source: Vec<_> = MARK_MICA.encode_utf16().chain([0]).collect();
                controller
                    .CoreWebView2()?
                    .AddScriptToExecuteOnDocumentCreated(PCWSTR(source.as_ptr()), None)?;
            }
            // Also mark the current page if its navigation started before native setup.
            let _ = main_window.eval(MARK_MICA);
            Ok(())
        })();
        if let Err(error) = result {
            let _ = main_window.set_background_color(Some(Color(255, 255, 255, 255)));
            let _ = set_backdrop(hwnd.0, DWMSBT_AUTO);
            eprintln!("[Pi^n-desktop] Warning: failed to configure Mica: {error}");
        }
    }) {
        eprintln!("[Pi^n-desktop] Warning: failed to access WebView2 for Mica: {error}");
    }
}
