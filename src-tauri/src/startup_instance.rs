//! A narrow check of the Tauri single-instance notification window.
//!
//! This catches the plugin's existing-mutex / missing-window fallthrough and
//! a failed window creation before user data is touched. It does not prove
//! mutex ownership or coordinate helpers, other sessions, or old binaries.

#[cfg(windows)]
pub(crate) fn verify_local_instance_window(identifier: &str) -> Result<(), ()> {
    use windows::{
        core::PCWSTR,
        Win32::{
            System::Threading::GetCurrentThreadId,
            UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId},
        },
    };
    if identifier.is_empty() || identifier.contains('\0') {
        return Err(());
    }
    let class: Vec<u16> = format!("{identifier}-sic").encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = format!("{identifier}-siw").encode_utf16().chain(Some(0)).collect();
    let window = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(title.as_ptr())) }
        .map_err(|_| ())?;
    let mut process_id = 0;
    let thread_id = unsafe { GetWindowThreadProcessId(window, Some(&mut process_id)) };
    if thread_id == 0
        || process_id != std::process::id()
        || thread_id != unsafe { GetCurrentThreadId() }
    {
        return Err(());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn verify_local_instance_window(_identifier: &str) -> Result<(), ()> {
    // The guard above relies on the Windows implementation of the plugin.
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn missing_or_invalid_window_is_refused() {
        assert!(verify_local_instance_window("").is_err());
        assert!(verify_local_instance_window("invalid\0identifier").is_err());
        assert!(verify_local_instance_window(&format!("quota-test-{}", uuid::Uuid::new_v4())).is_err());
    }
}
