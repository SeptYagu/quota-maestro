//! Run alone on a Windows CI runner. No updater, account or network is used.
use super::*;

#[tokio::test]
#[ignore = "uses an isolated native Windows settings window"]
async fn minimized_exit_and_recovery_restart() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let dir = temp.join(format!("quota-lifecycle-{}", uuid::Uuid::new_v4()));
    let config = ConfigManager::with_runtime_dir(dir.clone());
    let mut settings = config::OverlaySettings::default();
    settings.language = "zh-CN".into();
    for provider in config::Provider::ALL {
        settings.preference_mut(provider).monitor_enabled = false;
    }
    config.save_settings_checked(&settings).unwrap();
    let state = Arc::new(AppState::for_test(config));
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.retain(|window| window.label == "settings");
    let definition = &mut context.config_mut().app.windows[0];
    assert!(!definition.create, "settings must stay lazy at startup");
    definition.url = tauri::WebviewUrl::External("about:blank".parse().unwrap());
    definition.data_directory = Some(dir.join("webview"));
    context.config_mut().identifier = "com.quotamaestro.native-lifecycle-test".into();
    let app = tauri::Builder::default()
        .any_thread()
        .manage(state.clone())
        .manage(exit::ExitCoordinator::default())
        .build(context)
        .unwrap();
    assert!(app.get_webview_window("settings").is_none());
    tray::open_settings_window(app.handle()).await.unwrap();
    let window = app.get_webview_window("settings").unwrap();
    assert_eq!(window.title().unwrap(), commands::settings_window_title("zh-CN"));
    assert!(window.is_visible().unwrap());
    window.hide().unwrap();
    tray::open_settings_window(app.handle()).await.unwrap();
    assert!(window.is_visible().unwrap());
    assert_eq!(app.webview_windows().len(), 1);
    remember_valid_settings_geometry(
        &state,
        window.outer_position(),
        window.inner_size(),
        window.scale_factor().unwrap(),
        window.is_minimized().unwrap(),
    );
    let before = cached_settings_geometry(&state).unwrap();
    assert!(state.config_manager.load_settings_geometry().is_none());
    assert!(state.monitors.all().iter().all(|s| s.is_current()));
    window.minimize().unwrap();
    assert!(window.is_minimized().unwrap() && window.is_visible().unwrap());

    let mut installs = 0;
    finish_exit(app.handle(), false, |_, owner| {
        assert!(owner.monitors.all().iter().all(|s| !s.is_current()));
        let saved = owner.config_manager.load_settings_geometry().unwrap();
        assert_eq!((saved.x, saved.y), (before.x, before.y));
        assert_eq!((saved.width, saved.height), (before.width, before.height));
        installs += 1;
    });
    assert_eq!(installs, 1);

    // The very same path must never call the installer on a recovery restart.
    finish_exit(app.handle(), true, |_, _| panic!("recovery raced the installer"));
    drop(window);
    drop(app);
    drop(state);
    let resolved = dir.canonicalize().unwrap();
    assert_eq!(resolved.parent(), Some(temp.as_path()));
    let _ = std::fs::remove_dir_all(resolved);
}
