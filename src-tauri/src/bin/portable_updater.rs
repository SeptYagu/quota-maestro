// The helper runs unattended while the overlay restarts; a console-subsystem
// build would open a terminal window on every portable update.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    env,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

const BRIDGES: [&str; 2] = ["claude-usage-bridge.exe", "antigravity-usage-bridge.exe"];

struct StagedUpdate<'a> {
    directory: &'a Path,
    staged_app: &'a Path,
    install_directory: &'a Path,
}

impl<'a> StagedUpdate<'a> {
    fn new(staged_app: &'a Path, current_app: &'a Path) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid portable staging directory",
            )
        };
        let directory = staged_app.parent().ok_or_else(invalid)?;
        let install_directory = current_app.parent().ok_or_else(invalid)?;
        let id = directory
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(".quota-maestro-update-"));
        if directory.parent() != Some(install_directory)
            || staged_app.file_name().and_then(|name| name.to_str())
                != Some("CodexUsageOverlay.exe")
            || !id
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(invalid());
        }
        Ok(Self {
            directory,
            staged_app,
            install_directory,
        })
    }

    fn install_bridges(&self) {
        for bridge in BRIDGES {
            // A missing entry or a bridge in use leaves the old copy intact.
            let _ = fs::rename(
                self.directory.join(bridge),
                self.install_directory.join(bridge),
            );
        }
    }
}

impl StagedUpdate<'_> {
    // Only discard staged artifacts after successful installation. On failure,
    // leave them in place for diagnosis and recovery.
    fn cleanup_after_success(&self) {
        let _ = fs::remove_file(self.staged_app);
        for bridge in BRIDGES {
            let _ = fs::remove_file(self.directory.join(bridge));
        }
        let _ = fs::remove_dir(self.directory);
    }
}

#[cfg(windows)]
fn move_without_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::PCWSTR,
        Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS},
    };
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    if from[..from.len() - 1].contains(&0) || to[..to.len() - 1].contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains NUL",
        ));
    }
    // No MOVEFILE_REPLACE_EXISTING or COPY_ALLOWED: a pre-existing recovery
    // destination is never replaced and cross-volume moves do not become copies.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(io::Error::other)
}

#[cfg(not(windows))]
fn move_without_replace(_current: &Path, _backup: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
}

#[cfg(windows)]
fn wait_for_process(pid: u32) -> Result<(), Box<dyn Error>> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
    };

    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid)? };
    unsafe {
        WaitForSingleObject(process, INFINITE);
        let _ = CloseHandle(process);
    }
    Ok(())
}

#[cfg(not(windows))]
fn wait_for_process(_pid: u32) -> Result<(), Box<dyn Error>> {
    Err("The portable updater helper is only supported on Windows".into())
}

fn restore_backup_if_absent(
    current: &Path,
    backup: &Path,
    cause: &dyn std::fmt::Display,
) -> io::Result<()> {
    move_without_replace(backup, current).map_err(|error| {
        io::Error::other(format!(
            "{cause}; could not safely restore {backup:?}: {error}"
        ))
    })
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let missing =
        || std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing updater argument");
    let pid = args
        .next()
        .ok_or_else(missing)?
        .to_string_lossy()
        .parse::<u32>()?;
    let current = PathBuf::from(args.next().ok_or_else(missing)?);
    let staged = PathBuf::from(args.next().ok_or_else(missing)?);
    let helper_target = PathBuf::from(args.next().ok_or_else(missing)?);
    let (restart, staging) = match args.next().ok_or_else(missing)?.to_string_lossy().as_ref() {
        // Published clients pass these modes when running the new package's helper.
        "--restart" => (true, None),
        "--no-restart" => (false, None),
        "--restart-staged" => (true, Some(StagedUpdate::new(&staged, &current)?)),
        "--no-restart-staged" => (false, Some(StagedUpdate::new(&staged, &current)?)),
        _ => return Err("invalid updater restart mode".into()),
    };
    let restart_args: Vec<_> = args.collect();
    wait_for_process(pid)?;
    install_update(
        &current,
        &staged,
        &helper_target,
        restart.then_some(&restart_args),
        staging.as_ref(),
    )
}

fn install_update(
    current: &Path,
    staged: &Path,
    helper_target: &Path,
    restart_args: Option<&[std::ffi::OsString]>,
    staging: Option<&StagedUpdate<'_>>,
) -> Result<(), Box<dyn Error>> {
    // A successful spawn, a short-lived process, or an update on exit is not
    // proof of application health. Keep a distinct old executable for every
    // attempt until a future, verified recovery/retention policy can retire it.
    let backup = current.with_extension(format!("exe.previous-{}", uuid::Uuid::new_v4().simple()));
    move_without_replace(current, &backup)?;
    if let Err(error) = move_without_replace(staged, current) {
        restore_backup_if_absent(current, &backup, &error)?;
        return Err(error.into());
    }

    if let Some(restart_args) = restart_args {
        // Once the new program is published, a launch or another entry point
        // may have written data. Keep both executables on ambiguous failure;
        // an old binary must not be restarted without a migration decision.
        let mut updated_app = Command::new(current).args(restart_args).spawn()?;

        for _ in 0..30 {
            if let Some(status) = updated_app.try_wait()? {
                if !status.success() {
                    return Err(format!("Updated application exited with {status}").into());
                }
                break;
            }
            thread::sleep(Duration::from_secs(1));
        }
    }

    // Leave both old bridges available throughout restart and any rollback.
    if let Some(staging) = staging {
        staging.install_bridges();
    }

    let _ = fs::copy(env::current_exe()?, helper_target);
    if let Some(staging) = staging {
        staging.cleanup_after_success();
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Portable update failed: {error}");
        #[cfg(windows)]
        unsafe {
            use windows::{
                core::w,
                Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK},
            };
            let _ = MessageBoxW(
                None,
                w!("The update could not be completed. In the application folder, keep any .exe.previous or .exe.previous-* backup and .quota-maestro-update-* folder. Do not overwrite your data. See the recovery instructions in README.md or README.en.md before restoring an older version."),
                w!("QuotaMaestro update"),
                MB_OK | MB_ICONERROR,
            );
        }
        std::process::exit(1);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> (Self, PathBuf, PathBuf) {
            let id = uuid::Uuid::new_v4().simple().to_string();
            let root = env::temp_dir().join(format!("portable-updater-test-{id}"));
            let staging = root.join(format!(".quota-maestro-update-{id}"));
            fs::create_dir_all(&staging).unwrap();
            let current = root.join("CustomOverlay.exe");
            let staged = staging.join("CodexUsageOverlay.exe");
            fs::write(&current, b"old executable").unwrap();
            for bridge in BRIDGES {
                fs::write(root.join(bridge), b"old bridge").unwrap();
                fs::write(staging.join(bridge), b"new bridge").unwrap();
            }
            (Self(root), current, staged)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn retained_backups(current: &Path) -> Vec<PathBuf> {
        let prefix = format!(
            "{}.previous-",
            current.file_name().unwrap().to_string_lossy()
        );
        fs::read_dir(current.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&prefix)
            })
            .collect()
    }

    fn only_backup(current: &Path) -> PathBuf {
        let backups = retained_backups(current);
        assert_eq!(backups.len(), 1);
        backups.into_iter().next().unwrap()
    }

    #[test]
    fn commits_available_bridges_after_replacing_the_app_without_restart() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        fs::write(&staged, b"new executable").unwrap();
        fs::remove_file(staging.directory.join(BRIDGES[1])).unwrap();
        let helper = fixture.0.join("CodexUsageUpdater.exe");

        install_update(&current, &staged, &helper, None, Some(&staging)).unwrap();

        assert_eq!(fs::read(&current).unwrap(), b"new executable");
        assert_eq!(fs::read(fixture.0.join(BRIDGES[0])).unwrap(), b"new bridge");
        assert_eq!(fs::read(fixture.0.join(BRIDGES[1])).unwrap(), b"old bridge");
        assert!(helper.is_file());
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
        assert!(!staged.parent().unwrap().exists());
    }

    #[test]
    fn failed_restart_preserves_both_programs_and_bridge_versions() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        let cmd = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
        fs::copy(&cmd, &staged).unwrap();
        let helper = fixture.0.join("CodexUsageUpdater.exe");
        fs::write(&helper, b"old updater").unwrap();
        let args = ["/D".into(), "/C".into(), "exit 59".into()];

        let error =
            install_update(&current, &staged, &helper, Some(&args), Some(&staging)).unwrap_err();

        assert!(
            error.to_string().contains("Updated application exited"),
            "{error}"
        );
        assert_eq!(fs::read(&current).unwrap(), fs::read(&cmd).unwrap());
        for bridge in BRIDGES {
            assert_eq!(fs::read(fixture.0.join(bridge)).unwrap(), b"old bridge");
        }
        assert_eq!(fs::read(helper).unwrap(), b"old updater");
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
        assert!(staged.parent().unwrap().exists());
        for bridge in BRIDGES {
            assert_eq!(
                fs::read(staged.parent().unwrap().join(bridge)).unwrap(),
                b"new bridge"
            );
        }
    }

    #[test]
    fn failed_spawn_preserves_both_programs() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        fs::write(&staged, b"not an executable").unwrap();
        assert!(install_update(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            Some(&[]),
            Some(&staging)
        )
        .is_err());
        assert_eq!(fs::read(&current).unwrap(), b"not an executable");
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
        for bridge in BRIDGES {
            assert_eq!(
                fs::read(staging.directory.join(bridge)).unwrap(),
                b"new bridge"
            );
        }
    }

    #[test]
    fn existing_legacy_backup_is_never_overwritten() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        fs::write(&staged, b"new executable").unwrap();
        let backup = current.with_extension("exe.previous");
        fs::write(&backup, b"recovery backup").unwrap();

        install_update(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            None,
            Some(&staging),
        )
        .unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"new executable");
        assert_eq!(fs::read(&backup).unwrap(), b"recovery backup");
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
    }

    #[test]
    fn failed_staged_move_restores_the_original_and_keeps_staged_bridges() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        assert!(install_update(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            None,
            Some(&staging)
        )
        .is_err());
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
        assert!(retained_backups(&current).is_empty());
        for bridge in BRIDGES {
            assert_eq!(
                fs::read(staging.directory.join(bridge)).unwrap(),
                b"new bridge"
            );
        }
    }

    #[test]
    fn concurrent_destination_is_not_overwritten_by_publish_or_restore() {
        let (fixture, current, staged) = Fixture::new();
        fs::write(&staged, b"staged program").unwrap();
        let backup = fixture.0.join("backup.exe");
        fs::write(&backup, b"backup program").unwrap();
        assert!(move_without_replace(&staged, &current).is_err());
        assert!(restore_backup_if_absent(&current, &backup, &"conflict").is_err());
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
        assert_eq!(fs::read(&staged).unwrap(), b"staged program");
        assert_eq!(fs::read(&backup).unwrap(), b"backup program");
    }

    #[test]
    fn consecutive_updates_keep_distinct_backups_without_blocking() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        fs::write(&staged, b"first update").unwrap();
        install_update(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            None,
            Some(&staging),
        )
        .unwrap();
        let second = fixture.0.join("second-update.exe");
        fs::write(&second, b"second update").unwrap();
        install_update(&current, &second, &fixture.0.join("helper.exe"), None, None).unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"second update");
        let mut contents: Vec<Vec<u8>> = retained_backups(&current)
            .iter()
            .map(|path| fs::read(path).unwrap())
            .collect();
        contents.sort();
        assert_eq!(
            contents,
            vec![b"first update".to_vec(), b"old executable".to_vec()]
        );
    }

    #[test]
    fn early_successful_exit_does_not_delete_the_backup() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        let cmd = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
        fs::copy(cmd, &staged).unwrap();
        let args = ["/D".into(), "/C".into(), "exit 0".into()];
        install_update(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            Some(&args),
            Some(&staging),
        )
        .unwrap();
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
    }
}
