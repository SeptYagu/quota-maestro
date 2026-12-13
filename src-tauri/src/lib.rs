#[cfg(windows)]
mod audio;
mod antigravity;
mod claude;
mod codex;
mod commands;
mod config;
mod dock;
mod dsh;
mod dsh_control;
mod geometry;
mod history;
mod live_poll;
mod notify;
mod pause_control;
mod pause_message;
mod presentation;
mod display;
mod polling;
mod monitor;
mod tray;
mod update_channel;
mod portable_update;
mod webview_recovery;
#[cfg(windows)]
mod overlay_topmost;
mod weekly_activation;
mod weekly_window;
mod workspace;

use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
use std::time::Duration;
use tauri::{AppHandle, Listener, Manager};

use commands::AppState;
use config::ConfigManager;
use tray::setup_tray;

/// Called only after the single-instance plugin has initialized. This limits
/// duplicate main-program startup writes; it is not a legacy writer barrier.
fn prepare_user_state() -> (Arc<AppState>, config::OverlaySettings) {
    let runtime_dir = agent_bridge::runtime_dir();
    let config_manager = ConfigManager::new(runtime_dir);
    let initial_settings = match config_manager.initialize_settings() {
        Ok(settings) => settings,
        Err(error) => abort_settings_startup(&error, config_manager.runtime_dir()),
    };
    // Before any provider-specific state is loaded below.
    config_manager.set_source(&initial_settings);
    if let Err(error) = claude::install::write_guard_config(config_manager.runtime_dir(), &initial_settings) {
        eprintln!("Could not write the Claude guard preferences: {error}");
    }
    if let Err(error) = antigravity::install::write_guard_config(config_manager.runtime_dir(), &initial_settings) {
        eprintln!("Could not write the Antigravity guard preferences: {error}");
    }
    if let (Some(settings_path), Some(hooks_path), Some(bridge)) = (
        antigravity::install::cli_settings_path(),
        antigravity::install::hooks_path(),
        antigravity::install::bridge_path(),
    ) {
        if let Err(error) = antigravity::install::repair_if_needed(&settings_path, &hooks_path, config_manager.runtime_dir(), &bridge) {
            eprintln!("Could not repair the Antigravity bridge registration: {error}");
        }
    }

    let app_state = Arc::new(AppState::new(config_manager, initial_settings.clone()));
    (app_state, initial_settings)
}

struct StartupSettings(config::OverlaySettings);

#[derive(Default)]
struct SettingsCloseDelegation(AtomicBool);

#[tauri::command]
fn settings_close_delegation_ready(window: tauri::Window, delegate: tauri::State<'_, SettingsCloseDelegation>) {
    if window.label() == "settings" {
        delegate.0.store(true, Ordering::Release);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(SettingsCloseDelegation::default())
        .on_page_load(|webview, payload| {
            if webview.label() == "settings" && payload.event() == tauri::webview::PageLoadEvent::Started {
                webview.state::<SettingsCloseDelegation>().0.store(false, Ordering::Release);
            }
        })
        .on_window_event(|window, event| {
            let Some(window_state) = window.app_handle().try_state::<Arc<AppState>>() else {
                return;
            };
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } if window.label() == "settings" => {
                    api.prevent_close();
                    let cached = cached_settings_geometry(window_state.inner());
                    persist_settings_geometry(
                        &window_state.config_manager,
                        window.outer_position(),
                        window.inner_size(),
                        window.scale_factor().unwrap_or(1.0),
                        window.is_minimized().unwrap_or(false),
                        cached.as_ref(),
                    );
                    // The registered settings listener waits for weekly edits before hiding.
                    // Keep the startup fallback when the webview isn't ready yet.
                    if !window.state::<SettingsCloseDelegation>().0.load(Ordering::Acquire) {
                        let _ = window.hide();
                    }
                }
                tauri::WindowEvent::CloseRequested { api, .. }
                    if window.label() == tray::TRAY_MENU_WINDOW_LABEL =>
                {
                    api.prevent_close();
                    let _ = window.hide();
                }
                // Nothing recreates the overlay once it is destroyed, so a close
                // request must never reach it. It has no close button, but it takes
                // focus whenever the tray shows it, so Alt+F4 lands here, as does a
                // WM_CLOSE from `taskkill` without /F. Hiding and exiting go through
                // the tray and the overlay menu instead.
                tauri::WindowEvent::CloseRequested { api, .. } if window.label() == "main" => {
                    api.prevent_close();
                }
                // The only point where the "pre-minimize" geometry can still be
                // observed. A minimized window reports a 0x0 client rect (and
                // fires a degenerate `Resized`), so the reading is filtered and
                // only a healthy one refreshes the cache.
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_)
                    if window.label() == "settings" =>
                {
                    remember_valid_settings_geometry(
                        window_state.inner(),
                        window.outer_position(),
                        window.inner_size(),
                        window.scale_factor().unwrap_or(1.0),
                        window.is_minimized().unwrap_or(false),
                    );
                }
                tauri::WindowEvent::Focused(focused)
                    if window.label() == tray::TRAY_MENU_WINDOW_LABEL =>
                {
                    if handle_tray_menu_focus_event(*focused, || {
                        tray::on_tray_menu_blur(window.app_handle())
                    }) {
                        let _ = window.hide();
                    }
                }
                tauri::WindowEvent::ScaleFactorChanged { .. } if window.label() == "main" => {
                    let app = window.app_handle().clone();
                    let state = window_state.inner().clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        dock::keep_in_work_area(&app, &state).await;
                    });
                }
                _ => {}
            }
        })
        .on_menu_event(|app, event| {
            tray::handle_menu_action(app, event.id().as_ref());
        })
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let Some(state) = app.try_state::<Arc<AppState>>().map(|value| value.inner().clone()) else { return; };
                if let Some(window) = app.get_webview_window("main") {
                    if !window.is_visible().unwrap_or(false) { dock::toggle_overlay_window(&app, &state).await; }
                    let _ = window.set_focus();
                }
            });
        }))
        // Tauri initializes plugins in registration order, before windows.
        // Do not move data access above the single-instance plugin.
        .plugin(tauri::plugin::Builder::<tauri::Wry>::new("prepare-user-state")
            .setup(|app, _api| {
                let (state, settings) = prepare_user_state();
                app.manage(state);
                app.manage(StartupSettings(settings));
                Ok(())
            })
            .build())
        .plugin(tauri_plugin_autostart::Builder::new()
            // Keep one Windows startup entry across the product rename.
            .app_name("codex-usage-overlay")
            .args(["--minimized"])
            .build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            weekly_activation::weekly_activation_status,
            weekly_activation::weekly_activation_models,
            weekly_activation::begin_weekly_activation_edit,
            weekly_activation::set_local_weekly_model,
            weekly_activation::configure_weekly_activation,
            settings_close_delegation_ready,
            weekly_activation::retry_antigravity_weekly_activation,
            commands::fetch_usage,
            commands::get_settings,
            pause_message::get_pause_templates,
            monitor::get_monitor_snapshots,
            display::get_display_state,
            display::set_display_interaction,
            monitor::cycle_display_provider,
            commands::dsh_discover,
            commands::dsh_connection_status,
            commands::dsh_connect,
            commands::dsh_disconnect,
            commands::dsh_auto_retry,
            commands::dsh_auto_setup,
            commands::dsh_bind_targets,
            commands::get_auto_pause_status,
            pause_control::workspace::list_codex_workspaces,
            antigravity::workspace::list_antigravity_workspaces,
            commands::cancel_resume_plans,
            commands::resume_chat,
            commands::patch_settings,
            commands::open_settings_window,
            commands::open_history_window,
            commands::get_usage_history_revision,
            commands::get_usage_history_series,
            commands::get_usage_history,
            commands::clear_usage_history,
            commands::preview_usage_history_retention,
            commands::is_installed_version,
            commands::get_tray_menu_generation,
            commands::layout_tray_menu,
            notify::get_notification_status,
            commands::pick_sound_file,
            commands::preview_sound,
            commands::stop_preview_sound,
            commands::set_autostart,
            commands::start_dragging,
            commands::get_dock_state,
            commands::dock_mouse_enter,
            commands::dock_mouse_leave,
            commands::dock_window_resized,
            commands::exit_app,
            commands::show_overlay_menu,
            commands::toggle_overlay_window,
            commands::show_overlay_window,
            commands::check_for_updates,
            commands::get_update_snapshot,
            commands::get_available_update,
            commands::get_update_error,
            commands::get_update_installing,
            commands::get_update_ready,
            commands::install_update,
            commands::claude_connection_status,
            commands::claude_connect,
            commands::claude_disconnect,
            commands::antigravity_connection_status,
            commands::install_antigravity_cli,
            commands::sign_in_antigravity_cli,
            commands::antigravity_connect,
            commands::antigravity_disconnect,
        ])
        .setup(move |app| {
            let app_state_clone = app.state::<Arc<AppState>>().inner().clone();
            let initial_settings = app.state::<StartupSettings>().0.clone();
            // Every window, including ones opened later, takes this theme.
            app.handle().set_theme(initial_settings.theme.window_theme());
            // Setup system tray
            let tray_ready = match setup_tray(app.handle(), &initial_settings) {
                Ok(_) => true,
                Err(error) => {
                    eprintln!("Could not start system tray: {error}");
                    false
                }
            };

            #[cfg(windows)]
            match audio::spawn_worker(app.handle().clone()) {
                Ok(audio) => {
                    let _ = app_state_clone.audio.set(audio);
                }
                Err(error) => eprintln!("Could not start audio worker: {error}"),
            }

            // Set initial settings window title based on language
            if let Some(settings_win) = app.get_webview_window("settings") {
                let _ = settings_win.set_title(commands::settings_window_title(&initial_settings.language));
                webview_recovery::watch(&settings_win);
            }

            // Setup main overlay window position and initial size
            if let Some(main_win) = app.get_webview_window("main") {
                dock::restore_startup(&main_win, &app_state_clone.dock, &initial_settings);
                if !tray_ready && app_state_clone.dock.info().hidden {
                    app_state_clone.dock.set_manual_hidden(false);
                    let _ = main_win.show();
                }
                if let Err(error) = dock::install_native_window_hook(&main_win, app.handle()) {
                    eprintln!("Could not install the main window event hook: {error}");
                }
                webview_recovery::watch(&main_win);
            }
            if initial_settings.mouse_passthrough {
                let restored =
                    tray_ready && commands::set_main_mouse_passthrough(app.handle(), true).is_ok();
                if !restored {
                    eprintln!(
                        "Saved mouse passthrough was not restored; keeping the overlay interactive"
                    );
                    let mut safe_settings = initial_settings.clone();
                    safe_settings.mouse_passthrough = false;
                    if let Err(error) = app_state_clone
                        .config_manager
                        .save_settings_checked(&safe_settings)
                    {
                        eprintln!("Could not persist the safe mouse passthrough fallback: {error}");
                    }
                    if let Ok(mut settings) = app_state_clone.settings.try_lock() {
                        *settings = safe_settings;
                    }
                }
            }

            // Capture the actual end of a native drag, plus native menu open/close locks.
            let drag_state = app_state_clone.clone();
            app.listen("window_drag_started", move |_| drag_state.dock.begin_drag());
            let drag_state = app_state_clone.clone();
            let drag_app = app.handle().clone();
            app.listen("window_drag_ended", move |_| {
                let state = drag_state.clone();
                let app = drag_app.clone();
                tauri::async_runtime::spawn(async move {
                    dock::drag_ended(&app, &state).await;
                });
            });
            let menu_state = app_state_clone.clone();
            app.listen("overlay_menu_opened", move |_| menu_state.dock.begin_menu());
            let menu_state = app_state_clone.clone();
            let menu_app = app.handle().clone();
            app.listen("overlay_menu_closed", move |_| {
                dock::menu_changed(&menu_app, &menu_state, false);
            });
            // Display and taskbar changes re-place the overlay right away instead
            // of waiting for the next usage refresh.
            let layout_state = app_state_clone.clone();
            let layout_app = app.handle().clone();
            app.listen("display_layout_changed", move |_| {
                dock::display_layout_changed(&layout_app, &layout_state);
            });

            display::start(app.handle(), &app_state_clone);
            monitor::start(app.handle(), &app_state_clone);
            dsh::auto::start(app.handle().clone(), app_state_clone.clone());
            let status_handle = app.handle().clone();
            let status_state = app_state_clone.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    // Staleness is a function of time, so wake when the next
                    // reading is due to expire instead of on the 15 s fallback.
                    let mut fallback = 15u64;
                    for runtime in status_state.monitors.all() {
                        let settings = runtime.settings.lock().await.clone();
                        let pref = settings.preference(runtime.provider);
                        let fetched_at = runtime.last_usage.lock().await.as_ref().map(|usage| usage.fetched_at);
                        if let Some(fetched_at) = fetched_at.filter(|_| pref.monitor_enabled) {
                            let healthy = runtime.polling.lock().unwrap_or_else(|p| p.into_inner()).healthy_interval_seconds(&pref);
                            if let Some(wait) = polling::seconds_until_stale(
                                codex::reader::unix_now(), fetched_at, u64::from(pref.refresh_interval_seconds), healthy) {
                                fallback = fallback.min(wait);
                            }
                        }
                        let codex_pref = settings.preference(config::Provider::Codex);
                        if runtime.provider == config::Provider::Codex
                            && codex_pref.monitor_enabled
                            && codex_pref.protection_enabled
                        {
                            pause_control::probe_bridge_status(&runtime);
                        }
                        pause_control::status::publish(&status_handle, &runtime).await;
                    }
                    status_state.monitors.publish(&status_handle).await;
                    tokio::select! {
                        _ = status_state.services.status_wake.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(fallback)) => {}
                    }
                }
            });

            // Listen for manual trigger from tray
            let handle_for_trigger = app.handle().clone();
            let state_for_trigger = app_state_clone.clone();
            app.listen("trigger_refresh", move |_| {
                let h = handle_for_trigger.clone();
                let s = state_for_trigger.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = fetch_usage_background(&h, &s).await;
                });
            });

            if let Ok(current) = std::env::current_exe() {
                portable_update::mark_startup_ready(&current);
            }

            // With automatic checks on, check right at launch and then every 12
            // hours. A failed check (no network yet after sign-in, say) retries
            // after 30 s, 2 min and 10 min before falling back to that interval.
            let update_handle = app.handle().clone();
            let update_state = app_state_clone.clone();
            tauri::async_runtime::spawn(async move {
                // Run portable backup cleanup before the first auto-update check so
                // neither contends on legacy_msi_owner's single-flight BUSY flag.
                let _ = tokio::task::spawn_blocking(|| {
                    if config::is_installed_environment() { return; }
                    if let Ok(current) = std::env::current_exe() {
                        if portable_update::has_previous_updates(&current)
                            && legacy_msi_owner::reject_detected_msi_for_portable_update(&current).is_ok()
                        {
                            portable_update::cleanup_previous_updates(&current);
                        }
                    }
                }).await;
                let mut failures = 0;
                loop {
                    let auto_check = update_state.settings.lock().await.auto_check_updates;
                    let checked = !auto_check
                        || commands::check_and_notify_auto_update(&update_handle, &update_state).await;
                    failures = if checked { 0 } else { failures + 1 };
                    tokio::time::sleep(commands::next_update_check_delay(checked, failures)).await;
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit) {
                // WebView2 processes going away from here on are part of the
                // shutdown, not a failure to recover from.
                webview_recovery::note_exiting();
            }
            if matches!(event, tauri::RunEvent::Exit) {
                // The settings window is hidden (not destroyed) when the user closes
                // it, so a user who resizes it and then quits straight from the tray
                // never hits `CloseRequested`. Persist here as a fallback; the run
                // loop invokes this before windows are torn down.
                if let Some(window) = app.get_webview_window("settings") {
                    // Only when it is actually on screen: a never-opened settings
                    // window still reports the OS default placement, and persisting
                    // that would override the centered-on-first-open default.
                    //
                    // A minimized window still reports `is_visible() == true` on
                    // Windows while its client rect collapses to 0x0, so the live
                    // reading is rejected inside `persist_settings_geometry` and the
                    // last known-good geometry captured from `Moved`/`Resized` is
                    // written instead — that is what makes "resize, minimize, quit
                    // from the tray" restore correctly.
                    if window.is_visible().unwrap_or(false) {
                        let state = app.state::<Arc<AppState>>();
                        let cached = cached_settings_geometry(state.inner());
                        persist_settings_geometry(
                            &state.config_manager,
                            window.outer_position(),
                            window.inner_size(),
                            window.scale_factor().unwrap_or(1.0),
                            window.is_minimized().unwrap_or(false),
                            cached.as_ref(),
                        );
                    }
                }
                app.state::<Arc<AppState>>().monitors.shutdown();
                commands::shutdown_audio(app);
                // A WebView2 recovery restart relaunches this binary right after
                // this event, and an update installed now would race that launch
                // (the portable updater replaces the exe once this process is
                // gone). With automatic checks on, the relaunched app prepares the
                // update again at startup.
                if !webview_recovery::restarting() {
                    commands::install_prepared_update_on_exit(
                        app,
                        app.state::<Arc<AppState>>().inner(),
                    );
                }
            }
        });
}

fn abort_settings_startup(error: &str, directory: &std::path::Path) -> ! {
    eprintln!("Could not safely load or save settings: {error}");
    #[cfg(windows)]
    unsafe {
        use windows::{
            core::{w, PCWSTR},
            Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK},
        };
        let message = format!("The app could not safely read its settings, so it did not start. Check file access, fix or remove the damaged settings.json, or use the newer app version that created it.\n\n无法安全读取设置，程序未启动。请检查文件权限、修复或备份后移除损坏的 settings.json，或使用创建该设置的更高版本程序。\n\n{}", directory.display());
        let wide: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
        let _ = MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            w!("QuotaMaestro settings / 设置"),
            MB_OK | MB_ICONERROR,
        );
    }
    std::process::exit(1);
}

/// Converts a raw window reading into a persistable logical record.
///
/// Returns `None` for any unusable reading: a minimized window (on Windows it
/// still reports `is_visible() == true` while its client rect collapses to 0x0),
/// a degenerate zero-sized rect, an unreadable position/size, or a scale factor
/// that is not a positive finite number.
fn sanitize_geometry(
    position: Result<tauri::PhysicalPosition<i32>, tauri::Error>,
    size: Result<tauri::PhysicalSize<u32>, tauri::Error>,
    scale: f64,
    is_minimized: bool,
) -> Option<config::SettingsWindowGeometry> {
    if is_minimized {
        return None;
    }
    let (position, size) = (position.ok()?, size.ok()?);
    if size.width == 0 || size.height == 0 {
        return None;
    }
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    Some(config::SettingsWindowGeometry {
        x: position.x as f64 / scale,
        y: position.y as f64 / scale,
        width: size.width as f64 / scale,
        height: size.height as f64 / scale,
        scale_factor: Some(scale),
    })
}

/// Remembers the settings window's current geometry as the last known-good value,
/// skipping minimized and degenerate readings so the cache can never be poisoned
/// by the unusable window state that follows a minimize.
fn remember_valid_settings_geometry(
    state: &Arc<AppState>,
    position: Result<tauri::PhysicalPosition<i32>, tauri::Error>,
    size: Result<tauri::PhysicalSize<u32>, tauri::Error>,
    scale: f64,
    is_minimized: bool,
) {
    remember_valid_settings_geometry_into(
        &state.last_valid_settings_geometry,
        position,
        size,
        scale,
        is_minimized,
    );
}

/// The cache half of `remember_valid_settings_geometry`, driven by the bare mutex
/// so the capture path can be exercised without a window, an `AppState` or an
/// event loop.
fn remember_valid_settings_geometry_into(
    cache: &std::sync::Mutex<Option<config::SettingsWindowGeometry>>,
    position: Result<tauri::PhysicalPosition<i32>, tauri::Error>,
    size: Result<tauri::PhysicalSize<u32>, tauri::Error>,
    scale: f64,
    is_minimized: bool,
) {
    let Some(geometry) = sanitize_geometry(position, size, scale, is_minimized) else {
        return;
    };
    if let Ok(mut guard) = cache.lock() {
        *guard = Some(geometry);
    }
}

/// Reads the cached last known-good settings geometry, if any.
fn cached_settings_geometry(state: &Arc<AppState>) -> Option<config::SettingsWindowGeometry> {
    cached_settings_geometry_from(&state.last_valid_settings_geometry)
}

/// The cache half of `cached_settings_geometry`.
fn cached_settings_geometry_from(
    cache: &std::sync::Mutex<Option<config::SettingsWindowGeometry>>,
) -> Option<config::SettingsWindowGeometry> {
    cache.lock().ok().and_then(|guard| guard.clone())
}

/// Persists the settings window's current physical geometry as logical values plus
/// the scale factor of the display it sits on, so the restore path can rebuild the
/// exact physical rectangle even in mixed-DPI layouts.
///
/// The position/size/scale/is-minimized are passed in (rather than a window handle)
/// because the two call sites — `WindowEvent::CloseRequested` and `RunEvent::Exit`
/// — hand out different window types that only share these accessors.
///
/// A minimized window must never be persisted as-is: on Windows it still reports
/// `is_visible() == true` while its client rect collapses to 0x0, so writing that
/// would overwrite a previously valid record with an unusable one. The same applies
/// to any degenerate (zero-sized) reading. Both are therefore rejected by
/// `sanitize_geometry`; when that happens and a `cached` last known-good geometry
/// exists (captured by `remember_valid_settings_geometry` on `Moved`/`Resized`), the
/// cache is persisted instead so a resize-then-minimize-then-quit session still
/// restores the user's placement.
fn persist_settings_geometry(
    config_manager: &ConfigManager,
    position: Result<tauri::PhysicalPosition<i32>, tauri::Error>,
    size: Result<tauri::PhysicalSize<u32>, tauri::Error>,
    scale: f64,
    is_minimized: bool,
    cached: Option<&config::SettingsWindowGeometry>,
) {
    match sanitize_geometry(position, size, scale, is_minimized) {
        Some(geometry) => config_manager.save_settings_geometry(&geometry),
        None => {
            if let Some(geometry) = cached {
                config_manager.save_settings_geometry(geometry);
            }
        }
    }
}

/// Pure decision for tray menu focus events: hides only when the window has lost focus
/// AND the blur evaluator (the focus grace period arbiter) determines it should hide.
pub fn handle_tray_menu_focus_event(
    is_focused: bool,
    blur_evaluator: impl FnOnce() -> bool,
) -> bool {
    if !is_focused {
        blur_evaluator()
    } else {
        false
    }
}


pub(crate) async fn fetch_usage_background(handle: &AppHandle, state: &Arc<AppState>) {
    let provider = state.settings.lock().await.provider;
    let runtime = state.monitors.get(provider);
    refresh_provider_background(handle, &runtime).await;
}
pub(crate) async fn refresh_provider_background(handle: &AppHandle, state: &Arc<commands::ProviderRuntime>) {
    if state.monitor_enabled.load(std::sync::atomic::Ordering::Acquire) {
        let _ = commands::refresh_usage(handle, state).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::{PhysicalPosition, PhysicalSize};

    fn temp_manager(tag: &str) -> (ConfigManager, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("quota-settings-geometry-{tag}-{}", uuid::Uuid::new_v4()));
        (ConfigManager::with_runtime_dir(dir.clone()), dir)
    }

    fn assert_geometry(
        geometry: Option<config::SettingsWindowGeometry>,
        expected: (f64, f64, f64, f64, f64),
    ) {
        let geometry = geometry.expect("expected a valid geometry");
        let (x, y, width, height, scale) = expected;
        assert_eq!((geometry.x, geometry.y, geometry.width, geometry.height), (x, y, width, height));
        assert_eq!(geometry.scale_factor, Some(scale));
    }

    fn unusable_geometry_samples() -> [(PhysicalSize<u32>, f64, bool); 9] {
        let size = PhysicalSize::new(480, 660);
        [
            (PhysicalSize::new(0, 0), 1.0, true),
            (size, 1.0, true),
            (PhysicalSize::new(0, 0), 1.0, false),
            (PhysicalSize::new(0, 660), 1.0, false),
            (PhysicalSize::new(480, 0), 1.0, false),
            (size, 0.0, false),
            (size, -1.0, false),
            (size, f64::NAN, false),
            (size, f64::INFINITY, false),
        ]
    }

    #[test]
    fn persistence_rejects_unusable_readings_when_no_capture_is_available() {
        let (manager, dir) = temp_manager("no-capture");
        assert!(manager.load_settings_geometry().is_none());
        persist_settings_geometry(
            &manager,
            Ok(PhysicalPosition::new(-32000, -32000)),
            Ok(PhysicalSize::new(0, 0)),
            1.0,
            true,
            None,
        );
        assert!(manager.load_settings_geometry().is_none());

        let saved = config::SettingsWindowGeometry {
            x: 120.0, y: 80.0, width: 480.0, height: 660.0, scale_factor: Some(1.0),
        };
        manager.save_settings_geometry(&saved);
        for (size, scale, minimized) in unusable_geometry_samples() {
            persist_settings_geometry(&manager, Ok(PhysicalPosition::new(10, 20)), Ok(size), scale, minimized, None);
            assert_geometry(manager.load_settings_geometry(), (120.0, 80.0, 480.0, 660.0, 1.0));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn persistence_uses_live_logical_geometry_or_falls_back_to_the_captured_value() {
        let (manager, dir) = temp_manager("live-or-captured");
        let state = Arc::new(AppState::for_test(manager.clone()));
        remember_valid_settings_geometry(
            &state,
            Ok(PhysicalPosition::new(42, 24)),
            Ok(PhysicalSize::new(520, 700)),
            1.0,
            false,
        );

        let cached = cached_settings_geometry(&state);
        let captured = (42.0, 24.0, 520.0, 700.0, 1.0);
        assert_geometry(cached.clone(), captured);
        assert!(manager.load_settings_geometry().is_none());
        persist_settings_geometry(
            &manager,
            Ok(PhysicalPosition::new(-32000, -32000)),
            Ok(PhysicalSize::new(0, 0)),
            1.0,
            true,
            cached.as_ref(),
        );
        assert_geometry(manager.load_settings_geometry(), captured);

        persist_settings_geometry(
            &manager,
            Ok(PhysicalPosition::new(300, 400)),
            Ok(PhysicalSize::new(960, 1320)),
            2.0,
            false,
            cached.as_ref(),
        );
        assert_geometry(manager.load_settings_geometry(), (150.0, 200.0, 480.0, 660.0, 2.0));

        // Even a plausible rectangle from a minimized window falls back to the cache.
        persist_settings_geometry(
            &manager,
            Ok(PhysicalPosition::new(999, 999)),
            Ok(PhysicalSize::new(300, 300)),
            1.0,
            true,
            cached.as_ref(),
        );
        assert_geometry(manager.load_settings_geometry(), captured);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cache_replaces_its_geometry_only_with_a_usable_reading() {
        let (manager, dir) = temp_manager("capture");
        let state = Arc::new(AppState::for_test(manager));
        assert!(cached_settings_geometry(&state).is_none());
        remember_valid_settings_geometry(
            &state,
            Ok(PhysicalPosition::new(300, 400)),
            Ok(PhysicalSize::new(960, 1320)),
            2.0,
            false,
        );
        let first = (150.0, 200.0, 480.0, 660.0, 2.0);
        assert_geometry(cached_settings_geometry(&state), first);

        for (size, scale, minimized) in unusable_geometry_samples() {
            remember_valid_settings_geometry(&state, Ok(PhysicalPosition::new(10, 20)), Ok(size), scale, minimized);
            assert_geometry(cached_settings_geometry(&state), first);
        }
        remember_valid_settings_geometry(
            &state,
            Err(tauri::Error::Io(std::io::Error::other("unreadable"))),
            Ok(PhysicalSize::new(480, 660)),
            1.0,
            false,
        );
        assert_geometry(cached_settings_geometry(&state), first);

        remember_valid_settings_geometry(
            &state,
            Ok(PhysicalPosition::new(100, 200)),
            Ok(PhysicalSize::new(1000, 1200)),
            2.0,
            false,
        );
        assert_geometry(cached_settings_geometry(&state), (50.0, 100.0, 500.0, 600.0, 2.0));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

// Tauri embeds the application manifest only in binaries. Production-entry unit
// tests also link TaskDialogIndirect; request Common Controls v6 for their own
// executable without adding a second manifest to the application/updater.
#[cfg(all(test, target_os = "windows", target_env = "msvc"))]
core::arch::global_asm!(
    r#".section .drectve
    .ascii " /MANIFESTDEPENDENCY:\"type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'\" "
    "#
);
