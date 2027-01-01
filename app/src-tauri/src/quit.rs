//! The unsaved-changes guard: every way out of the app that Tauri reports asks first.
//!
//! Rust decides from the engine's snapshot and emits `quit-requested`; the webview
//! shows the prompt and calls [`confirm_quit`] once the user agrees to leave.

use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
use tauri::menu::{Menu, MenuItem};
use tauri::{
    AppHandle, Builder, Emitter, Manager, RESTART_EXIT_CODE, RunEvent, State, WindowEvent, Wry,
};

use crate::Snapshot;

/// Identifies the Quit item in menu events.
#[cfg(target_os = "macos")]
const QUIT_ID: &str = "quit";

/// Set once the user confirms leaving, so the exit that follows is not guarded again.
#[derive(Default)]
pub struct ForceQuit(AtomicBool);

/// Allow the process to exit immediately without prompting for unsaved changes.
#[tauri::command]
pub fn confirm_quit(app: AppHandle, force: State<'_, ForceQuit>) {
    force.0.store(true, Ordering::SeqCst);
    app.exit(0);
}

/// Register the guard's state and, on macOS, a Quit menu item that goes through it.
pub fn install(builder: Builder<Wry>) -> Builder<Wry> {
    let builder = builder.manage(ForceQuit::default());
    #[cfg(target_os = "macos")]
    let builder = builder.menu(guarded_menu).on_menu_event(|app, event| {
        if event.id() == QUIT_ID {
            app.exit(0);
        }
    });
    builder
}

/// Hold back a window close or an exit that would lose unsaved work, and prompt instead.
pub fn guard(app: &AppHandle, event: RunEvent) {
    match event {
        RunEvent::WindowEvent {
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } if holds_unsaved_work(app, Some(0)) => {
            api.prevent_close();
            prompt(app);
        }
        RunEvent::ExitRequested { code, api, .. } if holds_unsaved_work(app, code) => {
            api.prevent_exit();
            prompt(app);
        }
        _ => {}
    }
}

/// [`must_prompt`] against the latest snapshot and the user's confirmation.
fn holds_unsaved_work(app: &AppHandle, exit_code: Option<i32>) -> bool {
    let dirty = app
        .state::<Snapshot>()
        .lock()
        .is_ok_and(|slot| slot.as_ref().is_some_and(|state| state.project_dirty));
    let confirmed = app.state::<ForceQuit>().0.load(Ordering::SeqCst);
    must_prompt(dirty, confirmed, exit_code)
}

/// Whether leaving has to wait for the user's answer.
///
/// `exit_code` is what Tauri reports, and a window close counts as a plain exit.
/// `None` means the last window is already gone, so nobody could answer. Tauri
/// never lets a restart be prevented, so prompting for one would be pointless.
fn must_prompt(dirty: bool, confirmed: bool, exit_code: Option<i32>) -> bool {
    dirty && !confirmed && exit_code.is_some_and(|code| code != RESTART_EXIT_CODE)
}

/// Ask the webview to show the prompt, in a window the user can see.
fn prompt(app: &AppHandle) {
    for window in app.webview_windows().values() {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    let _ = app.emit("quit-requested", ());
}

/// Tauri's default macOS menu with its last application item, Quit, replaced.
///
/// The predefined Quit sends `terminate:` straight to `NSApplication`, which ends
/// the process without an `ExitRequested` event. This one requests an ordinary exit.
#[cfg(target_os = "macos")]
fn guarded_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::default(app)?;
    if let Some(app_menu) = menu.items()?.first().and_then(|item| item.as_submenu()) {
        let label = format!("Quit {}", app.package_info().name);
        let quit = MenuItem::with_id(app, QUIT_ID, label, true, Some("CmdOrCtrl+Q"))?;
        app_menu.remove_at(app_menu.items()?.len() - 1)?;
        app_menu.append(&quit)?;
    }
    Ok(menu)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unconfirmed_unsaved_work_that_can_wait_prompts() {
        assert!(must_prompt(true, false, Some(0)));
        assert!(!must_prompt(false, false, Some(0)));
        assert!(!must_prompt(true, true, Some(0)));
        assert!(!must_prompt(true, false, Some(RESTART_EXIT_CODE)));
        assert!(!must_prompt(true, false, None));
    }
}
