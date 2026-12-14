//! Recover an individual renderer in place. A WebView2 browser exit affects
//! every hosted window and requires a single application restart.
#![cfg_attr(not(windows), allow(dead_code))]

mod policy;

use policy::{Action, Policy};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, WebviewWindow};

static STARTED: OnceLock<Instant> = OnceLock::new();
static POLICY: OnceLock<Mutex<Policy>> = OnceLock::new();
static EXITING: AtomicBool = AtomicBool::new(false);
static RESTARTING: AtomicBool = AtomicBool::new(false);

fn policy() -> MutexGuard<'static, Policy> {
    POLICY.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

fn uptime() -> Duration {
    STARTED.get_or_init(Instant::now).elapsed()
}

pub fn page_started(label: &str) {
    policy().started(label);
}

#[tauri::command]
pub(crate) fn webview_ready(window: tauri::Window) {
    policy().ready(window.label());
}

pub fn note_exiting() {
    EXITING.store(true, Ordering::SeqCst);
    policy().cancel_all();
}

pub fn restarting() -> bool {
    RESTARTING.load(Ordering::SeqCst)
}

fn stopping() -> bool {
    EXITING.load(Ordering::SeqCst) || restarting()
}

pub(crate) fn can_release(label: &str) -> bool {
    !stopping() && policy().can_release(label)
}

fn claim_restart(exiting: &AtomicBool, restarting: &AtomicBool) -> bool {
    !exiting.load(Ordering::SeqCst) && !restarting.swap(true, Ordering::SeqCst)
}

fn restart(app: &AppHandle) {
    if claim_restart(&EXITING, &RESTARTING) {
        app.request_restart();
    }
}

fn current(label: &str, id: u64) -> bool {
    !stopping() && policy().current(label, id)
}

// Ordinary Quit may be waiting on unsaved edits or a native decision. A
// cancellation returns to Idle. A confirmed exit invalidates all timers.
#[cfg(windows)]
async fn can_recover(app: &AppHandle, label: &str, id: u64) -> bool {
    while current(label, id) {
        if !app.try_state::<crate::exit::ExitCoordinator>().is_some_and(|exit| exit.is_pending()) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    false
}

fn question(locale: &str) -> &'static str {
    match locale {
        "zh-CN" => "WebView2 页面未能恢复。现在重启额度指挥家吗？未保存的更改可能会丢失。",
        "zh-Hant" => "WebView2 頁面未能恢復。現在重新啟動額度指揮家嗎？未儲存的變更可能會遺失。",
        "ru-RU" => "Не удалось восстановить страницу WebView2. Перезапустить QuotaMaestro? Несохранённые изменения могут быть потеряны.",
        _ => "The WebView2 page could not recover. Restart QuotaMaestro now? Unsaved changes may be lost.",
    }
}

#[cfg(windows)]
fn ask(app: AppHandle, label: String, id: u64) {
    use crate::commands::{resolve_locale, AppState};
    use std::sync::Arc;
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    let locale = app
        .try_state::<Arc<AppState>>()
        .and_then(|s| s.settings.try_lock().ok().map(|v| resolve_locale(&v.language)))
        .unwrap_or_else(|| resolve_locale("auto"));
    let dialog = app
        .dialog()
        .message(question(locale))
        .title("QuotaMaestro")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNo);
    dialog.show(move |yes| {
        if yes {
            tauri::async_runtime::spawn(async move {
                if can_recover(&app, &label, id).await {
                    restart(&app);
                }
            });
        }
    });
}

#[cfg(windows)]
async fn reload(window: &WebviewWindow, label: String, id: u64) -> bool {
    // Dispatch succeeding only means the callback was queued. Charge cooldown
    // for a successful COM Reload call, never for a failed dispatch or call.
    let (send, receive) = tokio::sync::oneshot::channel();
    let scheduled = window.with_webview(move |view| {
        if !current(&label, id) {
            return;
        }
        let result = unsafe { view.controller().CoreWebView2().and_then(|core| core.Reload()) };
        if let Err(error) = &result {
            eprintln!("Could not reload WebView2 for {label}: {error}");
        }
        let _ = send.send(result.is_ok());
    });
    scheduled.is_ok() && matches!(tokio::time::timeout(Duration::from_secs(5), receive).await, Ok(Ok(true)))
}

#[cfg(windows)]
async fn recover(app: AppHandle, label: String, mut action: Action) {
    while !stopping() {
        let (id, delay) = match action {
            Action::Ignore => return,
            Action::Restart { id } => (id, Duration::ZERO),
            Action::Reload { id, delay } | Action::Ask { id, delay } => (id, delay),
        };
        tokio::time::sleep(delay).await;
        if !can_recover(&app, &label, id).await {
            return;
        }
        if matches!(action, Action::Restart { .. }) {
            return restart(&app);
        }
        if matches!(action, Action::Ask { .. }) {
            return ask(app, label, id);
        }
        let Some(window) = app.get_webview_window(&label) else { return };
        let ok = reload(&window, label.clone(), id).await;
        action = policy().attempted(&label, id, ok, uptime());
    }
}

/// Register once on creation, including windows opened after startup.
#[cfg(windows)]
pub fn watch(window: &WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PROCESS_FAILED_KIND;
    use webview2_com::ProcessFailedEventHandler;

    STARTED.get_or_init(Instant::now);
    let app = window.app_handle().clone();
    let label = window.label().to_string();
    policy().watch(&label);
    let scheduled = window.with_webview(move |webview| {
        let handler_label = label.clone();
        let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            if stopping() || (handler_label == crate::tray::TRAY_MENU_WINDOW_LABEL && crate::tray::tray_retiring()) {
                return Ok(());
            }
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            unsafe { args.ProcessFailedKind(&mut kind)? };
            let action = policy().failed(&handler_label, kind.0, uptime());
            if action != Action::Ignore {
                tauri::async_runtime::spawn(recover(app.clone(), handler_label.clone(), action));
            }
            Ok(())
        }));
        let mut token = 0i64;
        let registered = unsafe { webview.controller().CoreWebView2() }
            .and_then(|core| unsafe { core.add_ProcessFailed(&handler, &mut token) });
        if let Err(error) = registered {
            eprintln!("Could not watch the {label} window's WebView2 for process failures: {error}");
        }
    });
    if let Err(error) = scheduled {
        eprintln!("Could not reach a window's WebView2 to watch for process failures: {error}");
    }
}

#[cfg(not(windows))]
pub fn watch(_window: &WebviewWindow) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_restart_is_requested_per_browser_failure_and_none_during_exit() {
        let (exiting, restarting) = (AtomicBool::new(false), AtomicBool::new(false));
        assert!(claim_restart(&exiting, &restarting));
        assert!(!claim_restart(&exiting, &restarting));

        let (exiting, restarting) = (AtomicBool::new(true), AtomicBool::new(false));
        assert!(!claim_restart(&exiting, &restarting));
        assert!(!restarting.load(Ordering::SeqCst));
    }

    #[test]
    fn native_prompt_warns_about_unsaved_changes_in_each_locale() {
        assert!(question("zh-CN").contains("未保存"));
        assert!(question("zh-Hant").contains("未儲存"));
        assert!(question("ru-RU").contains("Несохранённые"));
        assert!(question("en-US").contains("Unsaved"));
    }
}
