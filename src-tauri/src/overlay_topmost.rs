//! Repair the overlay's actual Z order when a normal foreground window
//! covers it despite the overlay retaining its Win32 topmost flag.

use std::sync::Arc;

use tauri::{AppHandle, Manager};
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
    UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
        IsIconic, IsWindowVisible, SetWindowPos, GWL_EXSTYLE, GW_HWNDPREV, HWND_TOPMOST,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WS_EX_TOPMOST,
    },
};

use crate::commands::AppState;

const MAX_PRECEDING_WINDOWS: usize = 32;

pub(crate) fn check(app: &AppHandle, state: &Arc<AppState>) {
    let Some(overlay) = candidate_window(app, state) else {
        return;
    };
    let Some(foreground) = covering_foreground(overlay) else {
        return;
    };
    let expected_foreground = foreground.0 as usize;
    let expected_overlay = overlay.0 as usize;
    let app = app.clone();
    let state = Arc::downgrade(state);
    let _ = app.clone().run_on_main_thread(move || {
        let Some(state) = state.upgrade() else {
            return;
        };
        let Some(overlay) = candidate_window(&app, &state) else {
            return;
        };
        if overlay.0 as usize == expected_overlay
            && covering_foreground(overlay)
                .is_some_and(|window| window.0 as usize == expected_foreground)
        {
            // SAFETY: The handles and foreground relationship were checked on
            // this window thread. Preserve geometry, focus and activation.
            let _ = unsafe {
                SetWindowPos(
                    overlay,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                )
            };
        }
    });
}

fn candidate_window(app: &AppHandle, state: &AppState) -> Option<HWND> {
    if state.dock.info().hidden
        || state.dock.is_interacting()
        || state.dock.is_awaiting_resize()
        || app
            .get_webview_window("tray-menu")
            .is_some_and(|menu| menu.is_visible().unwrap_or(false))
    {
        return None;
    }
    let hwnd = app.get_webview_window("main")?.hwnd().ok()?;
    visible(hwnd).then_some(hwnd)
}

fn visible(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut cloaked = 0u32;
    // SAFETY: All calls only read window state and the output has the API's DWORD size.
    unsafe {
        IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4)
                .is_ok()
            && cloaked == 0
    }
}

fn covering_foreground(overlay: HWND) -> Option<HWND> {
    // SAFETY: The results are treated as snapshots. No handle is retained or
    // dereferenced. A missing or invalid native window ends the check.
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground == overlay || !visible(foreground) {
            return None;
        }
        let mut process = 0;
        if GetWindowThreadProcessId(foreground, Some(&mut process)) == 0
            || process == 0
            || process == std::process::id()
            || GetWindowLongPtrW(foreground, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0
            || GetWindowLongPtrW(overlay, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize == 0
        {
            return None;
        }
        let (mut overlay_rect, mut foreground_rect) = (RECT::default(), RECT::default());
        GetWindowRect(overlay, &mut overlay_rect).ok()?;
        GetWindowRect(foreground, &mut foreground_rect).ok()?;
        if !intersects(overlay_rect, foreground_rect) {
            return None;
        }
        precedes(overlay, foreground, |window| {
            GetWindow(window, GW_HWNDPREV).ok()
        })
        .then_some(foreground)
    }
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.left.max(b.left) < a.right.min(b.right) && a.top.max(b.top) < a.bottom.min(b.bottom)
}

fn precedes<T: Copy + Eq>(
    mut window: T,
    target: T,
    mut previous: impl FnMut(T) -> Option<T>,
) -> bool {
    for _ in 0..MAX_PRECEDING_WINDOWS {
        let Some(next) = previous(window) else {
            return false;
        };
        if next == target {
            return true;
        }
        window = next;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires switching between Photos and Discord on an interactive Windows desktop"]
    fn native_photos_discord_probe() {
        use crate::config::{ConfigManager, OverlaySettings, Provider};
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::time::{Duration, Instant};
        use tauri::{PhysicalPosition, WebviewUrl, WebviewWindowBuilder};
        use windows::Win32::UI::WindowsAndMessaging::IsZoomed;

        fn window_rect(hwnd: HWND) -> Option<RECT> {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
            Some(rect)
        }

        fn order_index(window: HWND) -> usize {
            std::iter::successors(Some(window), |window| unsafe {
                GetWindow(*window, GW_HWNDPREV).ok()
            })
            .take(257)
            .count() - 1
        }

        let dir = std::env::temp_dir().join(format!("quota-z-order-{}", uuid::Uuid::new_v4()));
        let config = ConfigManager::with_runtime_dir(dir.clone());
        let mut settings = OverlaySettings::default();
        for provider in Provider::ALL {
            settings.preference_mut(provider).monitor_enabled = false;
        }
        config.save_settings_checked(&settings).unwrap();
        let state = Arc::new(AppState::for_test(config));

        let mut context = tauri::generate_context!();
        context.config_mut().app.windows.clear();
        context.config_mut().identifier = "com.quotamaestro.z-order-probe".into();
        let app = tauri::Builder::default().any_thread().build(context).unwrap();
        let window = WebviewWindowBuilder::new(
            &app,
            "main",
            WebviewUrl::External("about:blank".parse().unwrap()),
        )
        .title("QuotaMaestro Z-order probe")
        .inner_size(380., 90.)
        .center()
        .focused(false)
        .visible(false)
        .decorations(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .data_directory(dir.join("webview"))
        .build()
        .unwrap();
        if let Some(rect) = window_rect(unsafe { GetForegroundWindow() }) {
            let size = window.outer_size().unwrap();
            window
                .set_position(PhysicalPosition::new(
                    rect.left + (rect.right - rect.left - size.width as i32) / 2,
                    rect.top + (rect.bottom - rect.top - size.height as i32) / 2,
                ))
                .unwrap();
        }
        window.show().unwrap();
        println!("READY: switch between Photos and Discord during the next 90 seconds");
        let handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            let deadline = Instant::now() + Duration::from_secs(90);
            let previous_foreground = Arc::new(AtomicU32::new(0));
            while Instant::now() < deadline {
                let app = handle.clone();
                let state = state.clone();
                let previous_foreground = previous_foreground.clone();
                let _ = handle.run_on_main_thread(move || {
                    let Some(overlay) = candidate_window(&app, &state) else {
                        return;
                    };
                    let current = unsafe { GetForegroundWindow() };
                    let mut process = 0;
                    if !current.is_invalid() {
                        unsafe { GetWindowThreadProcessId(current, Some(&mut process)) };
                    }
                    if process != previous_foreground.swap(process, Ordering::Relaxed) {
                        let overlay_rect = window_rect(overlay);
                        let foreground_rect = window_rect(current);
                        let overlap = overlay_rect.zip(foreground_rect).is_some_and(|(overlay, foreground)| {
                            intersects(overlay, foreground)
                        });
                        let (foreground_topmost, overlay_topmost, maximized) = unsafe {
                            (
                                GetWindowLongPtrW(current, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0,
                                GetWindowLongPtrW(overlay, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0,
                                IsZoomed(current).as_bool(),
                            )
                        };
                        println!(
                            "foreground pid={process} maximized={maximized} topmost={foreground_topmost} z={} overlay_topmost={overlay_topmost} overlay_z={} overlap={overlap}",
                            order_index(current),
                            order_index(overlay),
                        );
                    }
                    if let Some(covering) = covering_foreground(overlay) {
                        let started = Instant::now();
                        println!("COVERED: overlay={overlay:?} foreground={covering:?} pid={process}");
                        check(&app, &state);
                        let focus_preserved = unsafe { GetForegroundWindow() } == covering;
                        let recovered = order_index(overlay) < order_index(covering);
                        println!(
                            "RECOVERY: recovered={recovered} focus_preserved={focus_preserved} elapsed_ms={}",
                            started.elapsed().as_millis(),
                        );
                    }
                });
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            handle.exit(0);
        });
        assert_eq!(app.run_return(|_, _| {}), 0);
        drop(window);
    }

    #[test]
    fn isolated_screens_and_touching_edges_do_not_overlap() {
        let a = RECT {
            left: -150,
            top: 0,
            right: -40,
            bottom: 20,
        };
        assert!(!intersects(
            a,
            RECT {
                left: -40,
                top: 0,
                right: 10,
                bottom: 20
            }
        ));
        assert!(intersects(
            a,
            RECT {
                left: -41,
                top: -100,
                right: 10,
                bottom: 90
            }
        ));
    }

    #[test]
    fn find_the_foreground_above_within_a_fixed_budget() {
        assert!(precedes(3i32, 1, |window| window.checked_sub(1)));
        assert!(!precedes(3i32, 4, |window| (window > 0).then_some(window - 1)));
        let mut steps = 0;
        assert!(!precedes(0, 50, |window| {
            steps += 1;
            Some(window + 1)
        }));
        assert_eq!(steps, MAX_PRECEDING_WINDOWS);
    }
}
