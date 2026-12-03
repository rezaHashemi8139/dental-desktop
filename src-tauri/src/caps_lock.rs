//! Tells the frontend (src/lib/caps-lock.ts) the moment Caps Lock is turned on or
//! off, so password fields can warn about it without waiting for a key press.
//!
//! Windows sends no notification for it, so a thread reads its state every
//! `POLL_INTERVAL` and sends `EVENT` only when it changes.

use std::time::Duration;

use tauri::{AppHandle, Emitter};

/// The event the frontend listens to; its payload is whether Caps Lock is on.
pub const EVENT: &str = "caps-lock";
/// Short enough that the warning appears as the key is pressed.
const POLL_INTERVAL: Duration = Duration::from_millis(150);

#[cfg(windows)]
pub fn is_on() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL};
    /// The low bit of `GetKeyState`: the key is toggled on.
    const TOGGLED: i16 = 1;
    // SAFETY: GetKeyState takes a plain key code and only reads keyboard state.
    unsafe { GetKeyState(VK_CAPITAL.into()) & TOGGLED != 0 }
}

/// Not reported outside Windows.
#[cfg(not(windows))]
pub fn is_on() -> bool {
    false
}

/// Starts the thread that sends `EVENT` whenever Caps Lock changes.
pub fn watch(app: AppHandle) {
    let mut last = is_on();
    std::thread::Builder::new()
        .name("caps-lock".into())
        .spawn(move || loop {
            std::thread::sleep(POLL_INTERVAL);
            let on = is_on();
            if on != last {
                last = on;
                let _ = app.emit(EVENT, on);
            }
        })
        .expect("starting the caps lock thread");
}
