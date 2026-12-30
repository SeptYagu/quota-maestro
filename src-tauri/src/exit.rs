//! Ordinary Quit and manual updates drain the same writers. System shutdown
//! and recovery never wait on a webview or an interactive decision.
use crate::commands::{resolve_locale, AppState};
use crate::tray::{HISTORY_WINDOW_LABEL, TRAY_MENU_WINDOW_LABEL};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};
use tokio::sync::{oneshot, Notify};

#[cfg(test)]
mod tests;

const WRITERS: [&str; 3] = ["settings", TRAY_MENU_WINDOW_LABEL, HISTORY_WINDOW_LABEL];
const WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    request_id: u64,
    retry: bool,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Waiting(BTreeMap<&'static str, Option<bool>>),
    Deciding,
    Exiting,
}

#[derive(Default)]
struct ExitState {
    id: u64,
    phase: Phase,
}

impl ExitState {
    fn begin(
        &mut self,
        previous: Option<u64>,
        windows: impl IntoIterator<Item = &'static str>,
    ) -> Option<Request> {
        match (&self.phase, previous) {
            (Phase::Idle, None) => {}
            (Phase::Deciding, Some(id)) if id == self.id => {}
            _ => return None,
        }
        self.id += 1;
        self.phase = Phase::Waiting(windows.into_iter().map(|label| (label, None)).collect());
        Some(Request {
            request_id: self.id,
            retry: previous.is_some(),
        })
    }

    fn report(&mut self, id: u64, label: &str, saved: bool) -> bool {
        let Phase::Waiting(reports) = &mut self.phase else {
            return false;
        };
        let Some(report) = reports.get_mut(label) else {
            return false;
        };
        if id != self.id || report.is_some() {
            return false;
        }
        *report = Some(saved);
        true
    }

    fn ready(&self) -> bool {
        !matches!(&self.phase, Phase::Waiting(reports) if reports.values().any(Option::is_none))
    }

    // Freeze the decision once per round. Treat newly opened windows as
    // unconfirmed too, even if every original writer reported success.
    fn review(
        &mut self,
        id: u64,
        windows: impl IntoIterator<Item = &'static str>,
    ) -> Option<Vec<&'static str>> {
        let Phase::Waiting(reports) = &mut self.phase else {
            return None;
        };
        if id != self.id {
            return None;
        }
        for label in windows {
            reports.entry(label).or_default();
        }
        let failed = WRITERS
            .into_iter()
            .filter(|label| matches!(reports.get(label), Some(None | Some(false))))
            .collect();
        self.phase = Phase::Deciding;
        Some(failed)
    }

    fn authorized(&self, id: u64) -> bool {
        self.id == id && matches!(self.phase, Phase::Deciding)
    }

    fn finish(&mut self, id: u64, exit: bool) -> bool {
        if !self.authorized(id) {
            return false;
        }
        self.phase = if exit { Phase::Exiting } else { Phase::Idle };
        true
    }

    fn stop(&mut self) {
        self.phase = Phase::Exiting;
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Choice {
    Retry,
    Discard,
    Cancel,
}

struct Prompt {
    text: &'static str,
    names: [&'static str; 3],
    retry: &'static str,
    discard: &'static str,
    cancel: &'static str,
}

fn prompt(locale: &str) -> Prompt {
    match locale {
        "zh-CN" => Prompt {
            text: "以下窗口保存失败或未响应。放弃并退出可能丢失未保存的更改。",
            names: ["设置", "托盘菜单", "历史记录"],
            retry: "重试",
            discard: "放弃并退出",
            cancel: "取消退出",
        },
        "zh-Hant" => Prompt {
            text: "以下視窗儲存失敗或未回應。放棄並結束可能遺失尚未儲存的變更。",
            names: ["設定", "系統匣選單", "歷史記錄"],
            retry: "重試",
            discard: "放棄並結束",
            cancel: "取消結束",
        },
        "ru-RU" => Prompt {
            text: "Не удалось подтвердить сохранение в следующих окнах. При выходе несохранённые изменения могут быть потеряны.",
            names: ["Настройки", "Меню в трее", "История"],
            retry: "Повторить",
            discard: "Выйти без сохранения",
            cancel: "Отменить выход",
        },
        _ => Prompt {
            text: "These windows could not confirm saving. Quitting may lose unsaved changes.",
            names: ["Settings", "Tray menu", "History"],
            retry: "Retry",
            discard: "Discard and quit",
            cancel: "Cancel quit",
        },
    }
}

impl Prompt {
    fn message(&self, failed: &[&str]) -> String {
        let names = WRITERS
            .into_iter()
            .zip(self.names)
            .filter_map(|(label, name)| failed.contains(&label).then_some(name))
            .collect::<Vec<_>>();
        format!("{}\n\n{}", self.text, names.join("\n"))
    }

    fn choice(&self, button: Option<&str>) -> Choice {
        match button {
            Some(value) if value == self.retry => Choice::Retry,
            Some(value) if value == self.discard => Choice::Discard,
            _ => Choice::Cancel,
        }
    }
}

#[derive(Default)]
pub(crate) struct ExitCoordinator {
    state: Mutex<ExitState>,
    changed: Notify,
}

impl ExitCoordinator {
    pub(crate) fn while_idle(&self, f: impl FnOnce()) {
        let state = self.lock();
        if matches!(state.phase, Phase::Idle) {
            f();
        }
    }

    pub(crate) fn is_pending(&self) -> bool {
        !matches!(self.lock().phase, Phase::Idle)
    }

    // A history window normally closes instead of hiding. Keep its edits
    // available for an explicit retry while an ordinary Quit is pending.
    pub(crate) fn holds_writers(&self) -> bool {
        matches!(self.lock().phase, Phase::Waiting(_) | Phase::Deciding)
    }

    fn lock(&self) -> MutexGuard<'_, ExitState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn report(&self, id: u64, label: &str, saved: bool) {
        if self.lock().report(id, label, saved) {
            self.changed.notify_one();
        }
    }

    pub(crate) fn stop(&self) {
        self.lock().stop();
        self.changed.notify_one();
    }

    async fn wait(&self) {
        // Only one waiter. notify_one retains a permit even if a response
        // arrives between checking the condition and registering the waiter.
        let _ = tokio::time::timeout(WAIT, async {
            while !self.lock().ready() {
                self.changed.notified().await;
            }
        })
        .await;
    }
}

#[tauri::command]
pub(crate) fn close_saved_history(
    window: tauri::Window,
    coordinator: tauri::State<'_, ExitCoordinator>,
) -> Result<(), String> {
    if window.label() != HISTORY_WINDOW_LABEL {
        return Err("Only the history window can finish its close request".into());
    }
    // Quit may have taken its writer census while the last save was in flight.
    let mut result = Ok(());
    coordinator.while_idle(|| result = window.destroy().map_err(|error| error.to_string()));
    result
}

#[tauri::command]
pub(crate) fn settings_exit_ack(
    window: tauri::Window,
    coordinator: tauri::State<'_, ExitCoordinator>,
    request_id: u64,
    saved: bool,
) {
    coordinator.report(request_id, window.label(), saved);
}

fn writers(app: &AppHandle) -> Vec<&'static str> {
    WRITERS
        .into_iter()
        .filter(|label| *label != TRAY_MENU_WINDOW_LABEL || !crate::tray::tray_retiring())
        .filter(|label| app.get_webview_window(label).is_some())
        .collect()
}

async fn ask(app: &AppHandle, failed: &[&str]) -> Choice {
    // A stuck settings writer must not also prevent the timeout prompt.
    let state = app.state::<Arc<AppState>>();
    let locale = state
        .settings
        .try_lock()
        .map(|settings| resolve_locale(&settings.language))
        .unwrap_or_else(|_| resolve_locale("auto"));
    let prompt = prompt(locale);
    let (send, receive) = oneshot::channel();
    app.dialog()
        .message(prompt.message(failed))
        .title("QuotaMaestro")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            prompt.retry.into(),
            prompt.discard.into(),
            prompt.cancel.into(),
        ))
        .show_with_result(move |result| {
            let _ = send.send(result);
        });
    match receive.await {
        Ok(MessageDialogResult::Custom(button)) => prompt.choice(Some(&button)),
        _ => Choice::Cancel,
    }
}

// Keep writers frozen while the installer starts. A failed dispatch, a changed
// channel or a failed installer must release them just like a cancelled Quit.
pub(crate) struct ExitPermit<'a> {
    app: &'a AppHandle,
    id: u64,
}

impl ExitPermit<'_> {
    pub(crate) fn finish(self) -> bool {
        !crate::webview_recovery::restarting()
            && self.app.state::<ExitCoordinator>().lock().finish(self.id, true)
    }

    // Serialize only the synchronous scheduling step with shutdown. Never
    // execute an installer or wait for an async operation under this lock.
    pub(crate) fn schedule<T>(&self, dispatch: impl FnOnce() -> T) -> Option<T> {
        let coordinator = self.app.state::<ExitCoordinator>();
        let state = coordinator.lock();
        (state.authorized(self.id) && !crate::webview_recovery::restarting()).then(dispatch)
    }
}

impl Drop for ExitPermit<'_> {
    fn drop(&mut self) {
        cancel(self.app, self.id);
    }
}

fn cancel(app: &AppHandle, id: u64) {
    if app.state::<ExitCoordinator>().lock().finish(id, false) {
        let _ = app.emit("settings_exit_cancelled", id);
    }
}

fn begin(app: &AppHandle) -> Option<Request> {
    // Serialize the initial writer census with an idle tray destruction.
    app.state::<ExitCoordinator>().lock().begin(None, writers(app))
}

async fn drain(app: &AppHandle, mut round: Request) -> Option<ExitPermit<'_>> {
    let coordinator = app.state::<ExitCoordinator>();
    loop {
        if crate::webview_recovery::restarting()
            || !matches!(coordinator.lock().phase, Phase::Waiting(_))
        {
            return None;
        }
        // Broadcast once and validate each reply against its originating window.
        if app.emit("settings_exit_requested", round).is_ok() {
            coordinator.wait().await;
        }
        let id = round.request_id;
        let windows = writers(app);
        let failed = coordinator.lock().review(id, windows)?;
        if crate::webview_recovery::restarting() {
            return None;
        }
        if failed.is_empty() {
            return Some(ExitPermit { app, id });
        }
        match ask(app, &failed).await {
            Choice::Retry => {
                let windows = writers(app);
                round = coordinator.lock().begin(Some(id), windows)?;
            }
            Choice::Cancel => {
                cancel(app, id);
                return None;
            }
            Choice::Discard => return Some(ExitPermit { app, id }),
        }
    }
}

pub(crate) async fn before_manual_install(app: &AppHandle) -> Option<ExitPermit<'_>> {
    drain(app, begin(app)?).await
}

pub(crate) fn request(app: &AppHandle) {
    let Some(round) = begin(app) else { return; };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if drain(&app, round).await.is_some_and(ExitPermit::finish) {
            crate::commands::shutdown_audio(&app);
            app.exit(0);
        }
    });
}
