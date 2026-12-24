//! Makes the web view behave like an app window, not a browser: no browser
//! context menu, no browser shortcuts (find, print, reload, zoom, view source,
//! save page, DevTools, back/forward), no autofill or "save password" prompts,
//! no zoom or swipe navigation. Text editing keys (copy, paste, cut, select all,
//! undo) still work in inputs. Text selection is turned off in CSS (src/index.css).
//! The app's own page may use the microphone (a recording for «دندان هوشمند») without the browser's
//! question; no other page may.

use tauri::WebviewWindow;

pub fn apply(window: &WebviewWindow) {
    #[cfg(windows)]
    {
        let result = window.with_webview(|webview| {
            // SAFETY: plain WebView2 COM calls, run by Tauri on the web view's own thread.
            if let Err(e) = unsafe { windows::apply(&webview.controller()) } {
                eprintln!("Could not lock down the web view: {e}");
            }
        });
        if let Err(e) = result {
            eprintln!("Could not reach the web view to lock it down: {e}");
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

#[cfg(windows)]
mod windows {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2Controller, ICoreWebView2Settings3, ICoreWebView2Settings4, ICoreWebView2Settings5,
        ICoreWebView2Settings6, COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
        COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DENY,
    };
    use webview2_com::{take_pwstr, PermissionRequestedEventHandler};
    use windows_core::{Interface, Result, PWSTR};

    pub unsafe fn apply(controller: &ICoreWebView2Controller) -> Result<()> {
        let webview = controller.CoreWebView2()?;
        let settings = webview.Settings()?;

        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.cast::<ICoreWebView2Settings3>()?.SetAreBrowserAcceleratorKeysEnabled(false)?;

        // Older WebView2 runtimes lack these; the settings above are the important ones.
        if let Ok(settings) = settings.cast::<ICoreWebView2Settings4>() {
            settings.SetIsGeneralAutofillEnabled(false)?;
            settings.SetIsPasswordAutosaveEnabled(false)?;
        }
        if let Ok(settings) = settings.cast::<ICoreWebView2Settings5>() {
            settings.SetIsPinchZoomEnabled(false)?;
        }
        if let Ok(settings) = settings.cast::<ICoreWebView2Settings6>() {
            settings.SetIsSwipeNavigationEnabled(false)?;
        }

        answer_microphone(&webview)?;

        // No Reload() here: this runs before the first page has committed, and a
        // reload then cancels that navigation and leaves the window on about:blank.
        // Settings applied now already hold for that first page.
        Ok(())
    }

    unsafe fn answer_microphone(webview: &ICoreWebView2) -> Result<()> {
        let handler = PermissionRequestedEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            args.PermissionKind(&mut kind)?;
            if kind != COREWEBVIEW2_PERMISSION_KIND_MICROPHONE {
                return Ok(());
            }
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let own = super::is_own_page(&take_pwstr(uri), tauri::is_dev());
            args.SetState(if own { COREWEBVIEW2_PERMISSION_STATE_ALLOW } else { COREWEBVIEW2_PERMISSION_STATE_DENY })
        }));
        webview.add_PermissionRequested(&handler, &mut 0)
    }
}

/// Whether `uri` is a page of this app: Tauri's own address, or the dev server's on this computer.
#[cfg(windows)]
fn is_own_page(uri: &str, dev: bool) -> bool {
    let Ok(uri) = tauri::Url::parse(uri) else { return false };
    match (uri.scheme(), uri.host_str()) {
        ("http" | "https", Some("tauri.localhost")) => uri.port().is_none(),
        ("http", Some("localhost")) => dev,
        _ => false,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::is_own_page;

    #[test]
    fn only_the_apps_own_page_gets_the_microphone() {
        assert!(is_own_page("http://tauri.localhost/assistant", false));
        assert!(is_own_page("http://localhost:1424/", true));
        for foreign in ["http://localhost:1424/", "https://example.com/", "http://tauri.localhost.example.com/", "http://tauri.localhost:81/", "about:blank"] {
            assert!(!is_own_page(foreign, false), "{foreign}");
        }
    }
}
