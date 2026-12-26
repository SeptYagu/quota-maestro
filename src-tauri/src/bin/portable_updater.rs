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

// The app and helper use different entry points into these shared operations.
#[allow(dead_code)]
#[path = "../portable_update.rs"]
mod portable_update;
use portable_update::{
    acquire_update_lock, cleanup_while_locked, is_staging_name,
    STARTUP_READY_FILE, STARTUP_STAGE_ENV,
};
#[cfg(test)]
use portable_update::{UPDATE_LOCK_MARKER, UPDATE_LOCK_NAME};
use portable_update_archive::{executable_digest, BRIDGES, NEW_APP, PORTABLE_APP};

struct StagedUpdate<'a> {
    directory: &'a Path,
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
            .and_then(|name| name.to_str());
        if directory.parent() != Some(install_directory)
            || staged_app.file_name().and_then(|name| name.to_str()) != Some(PORTABLE_APP)
            || !id.is_some_and(is_staging_name)
        {
            return Err(invalid());
        }
        Ok(Self {
            directory,
            install_directory,
        })
    }

}

struct ReplacedFile {
    target: PathBuf,
    // The alternate name is a copy. Only the original payload goes back to staging.
    staged: Option<PathBuf>,
    backup: Option<PathBuf>,
    installed_digest: [u8; 32],
}

impl ReplacedFile {
    fn install(target: &Path, staged: &Path) -> io::Result<Self> {
        let installed_digest = executable_digest(staged)?;
        let replace = match fs::symlink_metadata(target) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        let backup = publish_with_backup(target, replace, |_| move_with_retry(staged, target))?;
        Ok(Self {
            target: target.to_owned(),
            staged: Some(staged.to_owned()),
            backup,
            installed_digest,
        })
    }

    fn rollback(&self) -> io::Result<()> {
        verify_contents(&self.target, self.installed_digest)?;
        let destination = self.staged.clone().unwrap_or_else(|| {
            self.target.with_extension(format!("exe.update-{}", uuid::Uuid::new_v4().simple()))
        });
        move_with_retry(&self.target, &destination)?;
        // Another writer could replace the file between inspection and rename.
        if let Err(error) = verify_contents(&destination, self.installed_digest) {
            restore_backup_if_absent(&self.target, &destination, &error)?;
            return Err(error);
        }
        if let Some(backup) = &self.backup {
            move_with_retry(backup, &self.target)?;
        }
        if self.staged.is_none() {
            fs::remove_file(destination)?;
        }
        Ok(())
    }
}

fn verify_contents(path: &Path, expected: [u8; 32]) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_file() || executable_digest(path)? != expected {
        return Err(io::Error::other(format!("File changed during the update: {}", path.display())));
    }
    Ok(())
}

fn publish_with_backup(
    target: &Path,
    replace: bool,
    publish: impl FnOnce(Option<&Path>) -> io::Result<()>,
) -> io::Result<Option<PathBuf>> {
    let backup = if replace {
        let path = target.with_extension(format!("exe.previous-{}", uuid::Uuid::new_v4().simple()));
        move_with_retry(target, &path)?;
        Some(path)
    } else {
        None
    };
    if let Err(error) = publish(backup.as_deref()) {
        if let Some(backup) = &backup {
            restore_backup_if_absent(target, backup, &error)?;
        }
        return Err(error);
    }
    Ok(backup)
}

fn move_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    for delay in [25, 50, 100, 200, 400] {
        match move_without_replace(from, to) {
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32 | 33)) => {
                thread::sleep(Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    move_without_replace(from, to)
}

fn publish_executable_copy(
    source: &Path,
    target: &Path,
    replace: bool,
) -> io::Result<()> {
    let mut source = fs::File::open(source)?;
    let temporary = target.with_extension(format!("exe.update-{}", uuid::Uuid::new_v4().simple()));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    let copied = io::copy(&mut source, &mut file).and_then(|_| file.sync_all());
    drop(file);
    let result = copied.and_then(|()| {
        if replace {
            agent_bridge::rename_with_retry(&temporary, target)
        } else {
            move_with_retry(&temporary, target)
        }
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Keep the old standard entry usable and start the branded entry on future
/// updates. A different executable at either name belongs to the user.
fn sync_portable_names(app: &ReplacedFile) -> io::Result<Option<ReplacedFile>> {
    let current = &app.target;
    let name = current.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    let from_legacy = name.eq_ignore_ascii_case(PORTABLE_APP);
    let alternate = if from_legacy {
        current.with_file_name(NEW_APP)
    } else if name.eq_ignore_ascii_case(NEW_APP) {
        current.with_file_name(PORTABLE_APP)
    } else {
        return Ok(None);
    };
    let previous_digest = match fs::symlink_metadata(&alternate) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Ok(None);
            }
            let Some(backup) = &app.backup else { return Ok(None); };
            let previous = executable_digest(backup)?;
            if executable_digest(&alternate)? != previous {
                return Ok(None);
            }
            Some(previous)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound && from_legacy => None,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let backup = publish_with_backup(&alternate, previous_digest.is_some(), |backup| {
        if let (Some(path), Some(expected)) = (backup, previous_digest) {
            verify_contents(path, expected)?;
        }
        // Never overwrite a file that appeared after the ownership check.
        publish_executable_copy(current, &alternate, false)
    })?;
    Ok(Some(ReplacedFile {
        target: alternate,
        staged: None,
        backup,
        installed_digest: app.installed_digest,
    }))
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
    .map_err(|_| io::Error::last_os_error())
}

#[cfg(not(windows))]
fn move_without_replace(_current: &Path, _backup: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
}

#[cfg(windows)]
fn ensure_target_unlocked(target: &Path) -> Result<(), Box<dyn Error>> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .share_mode(0)
        .open(target)
        .map(|_| ())
        .map_err(|error| format!("The update target is still in use: {error}").into())
}

#[cfg(windows)]
fn wait_for_process(pid: u32, target: &Path) -> Result<(), Box<dyn Error>> {
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, WAIT_FAILED, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

    let process = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(process) => process,
        Err(error) if error.code() == windows::core::HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) => return Ok(()),
        Err(error) if error.code() == windows::core::HRESULT::from_win32(ERROR_ACCESS_DENIED.0) => {
            // Exited PID may have been reused by an elevated or protected process.
            return ensure_target_unlocked(target);
        }
        Err(error) => return Err(error.into()),
    };
    // A legacy caller only passes a raw PID. It may have been reused by a
    // different process, so fall back to checking the actual update target.
    let status = unsafe { WaitForSingleObject(process, 15_000) };
    let wait_error = (status == WAIT_FAILED).then(io::Error::last_os_error);
    let _ = unsafe { CloseHandle(process) };
    match status {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_TIMEOUT => ensure_target_unlocked(target),
        _ => Err(format!("Could not confirm the old process exited: {wait_error:?}").into()),
    }
}

#[cfg(not(windows))]
fn wait_for_process(_pid: u32, _target: &Path) -> Result<(), Box<dyn Error>> {
    Err("The portable updater helper is only supported on Windows".into())
}

fn restore_backup_if_absent(
    current: &Path,
    backup: &Path,
    cause: &dyn std::fmt::Display,
) -> io::Result<()> {
    move_with_retry(backup, current).map_err(|error| {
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
    let (restart, staging, bound) =
        match args.next().ok_or_else(missing)?.to_string_lossy().as_ref() {
            // Published clients pass these modes when running the new package's helper.
            "--restart" => (true, None, false),
            "--no-restart" => (false, None, false),
            "--restart-staged" => (true, Some(StagedUpdate::new(&staged, &current)?), false),
            "--no-restart-staged" => (false, Some(StagedUpdate::new(&staged, &current)?), false),
            "--restart-staged-bound" => (true, Some(StagedUpdate::new(&staged, &current)?), true),
            "--no-restart-staged-bound" => {
                (false, Some(StagedUpdate::new(&staged, &current)?), true)
            }
            _ => return Err("invalid updater restart mode".into()),
        };
    let expected_base = if bound {
        let value = args.next().ok_or_else(missing)?;
        let text = value.to_str().ok_or("invalid executable digest")?;
        Some(portable_update_archive::decode_digest(text)?)
    } else {
        None
    };
    let restart_args: Vec<_> = args.collect();
    wait_for_process(pid, &current)?;
    // Published clients can launch this helper after selecting a ZIP using
    // older package detection. Recheck ownership before touching the install.
    legacy_msi_owner::reject_detected_msi_for_portable_update(&current)?;
    install_update_checked(
        &current,
        &staged,
        &helper_target,
        restart.then_some(&restart_args),
        staging.as_ref(),
        expected_base,
    )
}

// Published callers cannot provide base evidence. Kept only for regression
// tests of their existing argument contract.
#[cfg(test)]
fn install_update(
    current: &Path,
    staged: &Path,
    helper_target: &Path,
    restart_args: Option<&[std::ffi::OsString]>,
    staging: Option<&StagedUpdate<'_>>,
) -> Result<(), Box<dyn Error>> {
    install_update_checked(current, staged, helper_target, restart_args, staging, None)
}

fn install_update_checked(
    current: &Path,
    staged: &Path,
    helper_target: &Path,
    restart_args: Option<&[std::ffi::OsString]>,
    staging: Option<&StagedUpdate<'_>>,
    expected_base: Option<[u8; 32]>,
) -> Result<(), Box<dyn Error>> {
    install_with_restart(
        current, staged, helper_target, restart_args, staging, expected_base,
        |mut command, ready| {
            let mut updated_app = command.spawn()?;
            wait_for_startup(ready, || updated_app.try_wait(), thread::sleep)
        },
    )
}

fn wait_for_startup(
    ready: Option<&Path>,
    mut poll: impl FnMut() -> io::Result<Option<std::process::ExitStatus>>,
    mut wait: impl FnMut(Duration),
) -> Result<bool, Box<dyn Error>> {
    for _ in 0..80 {
        if let Some(status) = poll()? {
            if !status.success() {
                return Err(format!("Updated application exited with {status}").into());
            }
            return Ok(false);
        }
        if ready.is_some_and(|path| path.is_file()) {
            return Ok(true);
        }
        wait(Duration::from_millis(100));
    }
    // A running process may be displaying a startup error. Leave the
    // backups available unless the application actually completed setup.
    Ok(false)
}

fn install_with_restart(
    current: &Path,
    staged: &Path,
    helper_target: &Path,
    restart_args: Option<&[std::ffi::OsString]>,
    staging: Option<&StagedUpdate<'_>>,
    expected_base: Option<[u8; 32]>,
    restart: impl FnOnce(Command, Option<&Path>) -> Result<bool, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let _update_lock = acquire_update_lock(current)?;
    if let Some(expected) = expected_base {
        if portable_update_archive::executable_digest(current)? != expected {
            return Err(
                "The program changed after this update was prepared; update was not installed"
                    .into(),
            );
        }
    }
    // Keep enough evidence for recovery before starting the new version.
    if !current.is_file() { return Err("Could not locate the portable executable to replace".into()); }
    let mut installed = vec![ReplacedFile::install(current, staged)?];
    let sources: Vec<_> = staging.into_iter().flat_map(|staging| {
        BRIDGES.map(|bridge| (staging.install_directory.join(bridge), staging.directory.join(bridge)))
    }).collect();
    let outcome = (|| -> Result<bool, Box<dyn Error>> {
        for (target, source) in &sources {
            match fs::symlink_metadata(source) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
            let bridge = ReplacedFile::install(target, source)
                .map_err(|error| format!("Could not replace {}: {error}", target.display()))?;
            installed.push(bridge);
        }

        let mut launch = current.to_owned();
        if let Some(alternate) = sync_portable_names(&installed[0])? {
            if alternate.target.file_name().and_then(|name| name.to_str()) == Some(NEW_APP) {
                launch = alternate.target.clone();
            }
            installed.push(alternate);
        }
        let Some(restart_args) = restart_args else { return Ok(false); };
        let mut command = Command::new(&launch);
        command.args(restart_args).env_remove(STARTUP_STAGE_ENV);
        let ready = staging.map(|staging| staging.directory.join(STARTUP_READY_FILE));
        if let Some(name) = staging.and_then(|staging| staging.directory.file_name()) {
            command.env(STARTUP_STAGE_ENV, name);
        }
        restart(command, ready.as_deref())
    })();

    let healthy = match outcome {
        Ok(healthy) => healthy,
        Err(error) => {
            let mut rollback_errors = Vec::new();
            for file in installed.iter().rev() {
                if let Err(rollback) = file.rollback() {
                    let detail = format!("Could not roll back {}: {rollback}", file.target.display());
                    eprintln!("{detail}");
                    rollback_errors.push(detail);
                }
            }
            if rollback_errors.is_empty() {
                return Err(error);
            }
            return Err(Box::new(io::Error::other(format!("{error}; {}", rollback_errors.join("; ")))));
        }
    };
    if let Err(error) = env::current_exe().and_then(|helper| publish_executable_copy(&helper, helper_target, true)) {
        eprintln!("Could not refresh the portable helper: {error}");
    }
    if healthy {
        if let Some(staging) = staging {
            let _ = fs::remove_file(staging.directory.join(STARTUP_READY_FILE));
        }
        cleanup_while_locked(current, staging.map(|staging| staging.directory));
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Portable update failed: {error}");
        #[cfg(windows)]
        unsafe {
            use windows::{
                core::{w, PCWSTR},
                Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK},
            };
            let formatted: Vec<u16>;
            let message = match error.downcast_ref::<legacy_msi_owner::PortableUpdateRisk>() {
                Some(legacy_msi_owner::PortableUpdateRisk::DetectedMsi) =>
                    w!("This program belongs to an MSI installation. The portable update was stopped.\n\n此程序属于 MSI 安装，已停止便携更新。"),
                Some(_) =>
                    w!("MSI ownership could not be checked. The portable update was stopped.\n\n无法核对 MSI 安装归属，已停止便携更新。"),
                None => {
                    formatted = format!(
                        "The portable update could not be completed.\n\n{error}\n\nThe update files were retained in the application folder."
                    ).encode_utf16().chain(Some(0)).collect();
                    PCWSTR(formatted.as_ptr())
                }
            };
            let _ = MessageBoxW(
                None,
                message,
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
            if let (Ok(root), Ok(temp)) = (fs::canonicalize(&self.0), fs::canonicalize(env::temp_dir())) {
                if root.parent() == Some(temp.as_path())
                    && root.file_name().is_some_and(|name| name.to_string_lossy().starts_with("portable-updater-test-")) {
                    let _ = fs::remove_dir_all(root);
                }
            }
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
                    .strip_prefix(&prefix)
                    .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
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
        assert!(staged.parent().unwrap().is_dir());
    }

    #[test]
    fn busy_bridge_rolls_back_program_and_keeps_staged_bridges() {
        use std::os::windows::fs::OpenOptionsExt;

        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        fs::write(&staged, b"new executable").unwrap();
        let old_bridge = fixture.0.join(BRIDGES[0]);
        let _in_use = fs::OpenOptions::new().read(true).share_mode(1).open(&old_bridge).unwrap();
        let helper = fixture.0.join("CodexUsageUpdater.exe");
        let error = install_update(&current, &staged, &helper, None, Some(&staging)).unwrap_err();

        assert!(error.to_string().contains(BRIDGES[0]));
        assert_eq!(fs::read(&old_bridge).unwrap(), b"old bridge");
        assert_eq!(fs::read(staging.directory.join(BRIDGES[0])).unwrap(), b"new bridge");
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
        assert_eq!(fs::read(&staged).unwrap(), b"new executable");
    }

    #[test]
    fn failed_helper_copy_keeps_the_previous_helper() {
        let (fixture, _, _) = Fixture::new();
        let target = fixture.0.join("CodexUsageUpdater.exe");
        fs::write(&target, b"old helper").unwrap();
        assert!(publish_executable_copy(&fixture.0.join("missing.exe"), &target, true).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old helper");
    }

    #[test]
    fn standard_portable_upgrade_publishes_the_new_name_and_keeps_the_old_entry_current() {
        let (fixture, current, staged) = Fixture::new();
        let legacy = fixture.0.join(PORTABLE_APP);
        let branded = fixture.0.join(NEW_APP);
        let helper = fixture.0.join("helper.exe");
        fs::rename(&current, &legacy).unwrap();
        fs::write(&staged, b"renamed build").unwrap();
        install_update(&legacy, &staged, &helper, None, None).unwrap();
        assert_eq!(fs::read(&legacy).unwrap(), b"renamed build");
        assert_eq!(fs::read(&branded).unwrap(), b"renamed build");

        fs::write(&staged, b"next build").unwrap();
        install_update(&branded, &staged, &helper, None, None).unwrap();
        assert_eq!(fs::read(&legacy).unwrap(), b"next build");
        assert_eq!(fs::read(&branded).unwrap(), b"next build");

        fs::write(&legacy, b"other executable").unwrap();
        fs::write(&staged, b"newer build").unwrap();
        install_update(&branded, &staged, &helper, None, None).unwrap();
        assert_eq!(fs::read(&legacy).unwrap(), b"other executable");
        assert_eq!(fs::read(&branded).unwrap(), b"newer build");
    }

    fn fixture_files(staging: &StagedUpdate<'_>) -> std::collections::BTreeMap<PathBuf, [u8; 32]> {
        [staging.install_directory, staging.directory]
            .into_iter()
            .flat_map(|dir| fs::read_dir(dir).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .map(|path| (path.clone(), executable_digest(&path).unwrap()))
            .collect()
    }

    #[test]
    fn failed_restarts_restore_both_portable_names_and_allow_a_retry() {
        let cmd = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe");
        let args = ["/D".into(), "/C".into(), "exit 59".into()];
        for (name, alternate, old_contents, sync) in [
            (PORTABLE_APP, NEW_APP, Some("old executable"), true),
            (NEW_APP, PORTABLE_APP, Some("old executable"), true),
            (PORTABLE_APP, NEW_APP, None, true),
            (NEW_APP, PORTABLE_APP, None, false),
            (PORTABLE_APP, NEW_APP, Some("user file"), false),
            (NEW_APP, PORTABLE_APP, Some("user file"), false),
            ("CustomOverlay.exe", NEW_APP, Some("old executable"), false),
        ] {
            let (fixture, original, staged) = Fixture::new();
            let current = fixture.0.join(name);
            if original != current {
                fs::rename(original, &current).unwrap();
            }
            let alternate = fixture.0.join(alternate);
            if let Some(contents) = old_contents {
                fs::write(&alternate, contents).unwrap();
            }
            let staging = StagedUpdate::new(&staged, &current).unwrap();
            let helper = fixture.0.join("helper.exe");
            fs::write(&helper, b"old helper").unwrap();
            drop(acquire_update_lock(&current).unwrap());
            for early_exit in [false, true] {
                if early_exit {
                    fs::copy(&cmd, &staged).unwrap();
                } else {
                    fs::write(&staged, b"invalid executable").unwrap();
                }
                let before = fixture_files(&staging);
                let error = install_update(&current, &staged, &helper, Some(&args), Some(&staging))
                    .unwrap_err();
                if early_exit {
                    assert!(error.to_string().contains("exit code: 59"), "{error}");
                } else {
                    assert!(error.downcast_ref::<io::Error>().is_some(), "{error}");
                }
                assert_eq!(fixture_files(&staging), before, "{name} {old_contents:?}");
            }

            fs::write(&staged, b"retry").unwrap();
            install_update(&current, &staged, &helper, None, Some(&staging)).unwrap();
            assert_eq!(fs::read(&current).unwrap(), b"retry");
            if sync {
                assert_eq!(fs::read(&alternate).unwrap(), b"retry");
                if old_contents.is_some() {
                    assert_eq!(fs::read(only_backup(&alternate)).unwrap(), b"old executable");
                }
            } else {
                assert_eq!(fs::read_to_string(&alternate).ok().as_deref(), old_contents);
            }
        }
    }

    #[test]
    fn rollback_does_not_remove_a_changed_alternate_or_lose_its_backup() {
        for existed in [true, false] {
            let (fixture, original, staged) = Fixture::new();
            let legacy = fixture.0.join(PORTABLE_APP);
            let branded = fixture.0.join(NEW_APP);
            fs::rename(original, &legacy).unwrap();
            if existed {
                fs::copy(&legacy, &branded).unwrap();
            }
            fs::write(&staged, b"update").unwrap();
            let app = ReplacedFile::install(&legacy, &staged).unwrap();
            let alternate = sync_portable_names(&app).unwrap().unwrap();
            fs::write(&branded, b"user replacement").unwrap();
            assert!(alternate.rollback().is_err());
            app.rollback().unwrap();
            assert_eq!(fs::read(&branded).unwrap(), b"user replacement");
            assert_eq!(fs::read(&legacy).unwrap(), b"old executable");
            if existed {
                assert_eq!(fs::read(only_backup(&branded)).unwrap(), b"old executable");
            }
        }
    }

    #[test]
    fn child_sees_updated_bridges_before_restart() {
        let current = env::current_exe().unwrap();
        if current.file_name().and_then(|name| name.to_str()) != Some("CustomOverlay.exe") {
            return;
        }
        for bridge in BRIDGES {
            assert_eq!(fs::read(current.parent().unwrap().join(bridge)).unwrap(), b"new bridge");
        }
        std::process::exit(59);
    }

    #[test]
    fn replaces_bridges_before_restart_and_rolls_back_after_failed_health_check() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        let test_exe = env::current_exe().unwrap();
        fs::copy(&test_exe, &staged).unwrap();
        let helper = fixture.0.join("CodexUsageUpdater.exe");
        fs::write(&helper, b"old updater").unwrap();
        let args = ["--exact".into(), "tests::child_sees_updated_bridges_before_restart".into()];
        let error = install_update(&current, &staged, &helper, Some(&args), Some(&staging)).unwrap_err();

        assert!(error.to_string().contains("exit code: 59"), "{error}");
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
        assert_eq!(fs::read(&staged).unwrap(), fs::read(test_exe).unwrap());
        assert_eq!(fs::read(helper).unwrap(), b"old updater");
        assert!(retained_backups(&current).is_empty());
        for bridge in BRIDGES {
            assert_eq!(fs::read(fixture.0.join(bridge)).unwrap(), b"old bridge");
            assert_eq!(fs::read(staging.directory.join(bridge)).unwrap(), b"new bridge");
        }
    }

    #[test]
    fn invalid_parent_pid_does_not_abort_the_update() {
        let (_fixture, current, _) = Fixture::new();
        // Windows never allocates a process at this ID.
        wait_for_process(u32::MAX, &current).unwrap();
    }

    #[test]
    fn empty_lock_file_is_reinitialized() {
        let (fixture, current, _) = Fixture::new();
        let path = fixture.0.join(UPDATE_LOCK_NAME);
        fs::write(&path, b"").unwrap();
        drop(acquire_update_lock(&current).unwrap());
        assert_eq!(fs::read(path).unwrap(), UPDATE_LOCK_MARKER);
    }

    #[test]
    fn portable_startup_cleans_generated_artifacts_only_when_unlocked() {
        let (fixture, current, staged) = Fixture::new();
        let stage = staged.parent().unwrap();
        let backup = current.with_extension("exe.previous");
        let numbered = current.with_extension(format!("exe.previous-{}", uuid::Uuid::new_v4().simple()));
        let other = fixture.0.join("unrelated.exe.previous");
        for path in [&backup, &numbered, &other] {
            fs::write(path, b"old file").unwrap();
        }

        let lock = acquire_update_lock(&current).unwrap();
        portable_update::cleanup_previous_updates(&current);
        assert!(stage.is_dir() && backup.is_file() && numbered.is_file());

        drop(lock);
        portable_update::cleanup_previous_updates(&current);
        assert!(!stage.exists() && !backup.exists() && !numbered.exists());
        assert!(current.is_file() && other.is_file());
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
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
        assert_eq!(fs::read(&staged).unwrap(), b"not an executable");
        assert!(retained_backups(&current).is_empty());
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

    #[test]
    fn running_update_cleans_backups_only_after_confirming_startup() {
        for report_ready in [false, true] {
            let (fixture, original, staged) = Fixture::new();
            let current = fixture.0.join(NEW_APP);
            fs::rename(original, &current).unwrap();
            fs::copy(&current, fixture.0.join(PORTABLE_APP)).unwrap();
            fs::write(&staged, b"new executable").unwrap();
            let staging = StagedUpdate::new(&staged, &current).unwrap();
            let ready = staging.directory.join(STARTUP_READY_FILE);
            let previous_stage = fixture.0.join(format!(".quota-maestro-update-{}", uuid::Uuid::new_v4().simple()));
            fs::create_dir(&previous_stage).unwrap();
            let mut elapsed = Duration::ZERO;
            install_with_restart(
                &current, &staged, &fixture.0.join("helper.exe"), Some(&[]), Some(&staging),
                Some(executable_digest(&current).unwrap()),
                |command, marker| {
                    assert_eq!(command.get_program(), current.as_os_str());
                    assert!(command.get_envs().any(|(key, value)| {
                        key == STARTUP_STAGE_ENV && value == staging.directory.file_name()
                    }));
                    assert_eq!(marker, Some(ready.as_path()));
                    // The child stays alive for the whole observation period.
                    // Advance a virtual clock instead of sleeping or starting an app.
                    wait_for_startup(marker, || Ok(None), |delay| {
                        elapsed += delay;
                        if report_ready && elapsed == Duration::from_millis(300) {
                            assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
                            fs::write(&ready, b"").unwrap();
                        }
                    })
                },
            ).unwrap();
            assert_eq!(elapsed, if report_ready { Duration::from_millis(300) } else { Duration::from_secs(8) });
            assert!(staging.directory.is_dir());
            assert!(!ready.exists());
            assert_eq!(previous_stage.is_dir(), !report_ready);
            for name in [NEW_APP, PORTABLE_APP].into_iter().chain(BRIDGES) {
                let entry = fixture.0.join(name);
                let kind = if BRIDGES.contains(&name) { "bridge" } else { "executable" };
                assert_eq!(fs::read_to_string(&entry).unwrap(), format!("new {kind}"));
                if report_ready {
                    assert!(retained_backups(&entry).is_empty());
                } else {
                    assert_eq!(fs::read_to_string(only_backup(&entry)).unwrap(), format!("old {kind}"));
                }
            }
        }
    }

    #[test]
    fn concurrent_helper_is_refused_until_the_lock_is_released() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        fs::write(&staged, b"new executable").unwrap();
        let lock = acquire_update_lock(&current).unwrap();
        assert!(install_update(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            None,
            Some(&staging)
        )
        .is_err());
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
        assert_eq!(fs::read(&staged).unwrap(), b"new executable");
        assert!(retained_backups(&current).is_empty());
        drop(lock);
        install_update(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            None,
            Some(&staging),
        )
        .unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"new executable");
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
    }

    #[test]
    fn unrecognized_lock_file_is_not_modified_or_reused() {
        let (fixture, current, staged) = Fixture::new();
        fs::write(&staged, b"new executable").unwrap();
        let lock = fixture.0.join(UPDATE_LOCK_NAME);
        fs::write(&lock, b"unrecognized user data").unwrap();
        assert!(
            install_update(&current, &staged, &fixture.0.join("helper.exe"), None, None).is_err()
        );
        assert_eq!(fs::read(lock).unwrap(), b"unrecognized user data");
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
        assert_eq!(fs::read(&staged).unwrap(), b"new executable");
    }

    #[test]
    fn bound_portable_upgrade_preserves_local_data_through_rollback_retry_and_cleanup() {
        use std::os::windows::fs::OpenOptionsExt;

        let (fixture, original, staged) = Fixture::new();
        let current = fixture.0.join(NEW_APP);
        let legacy = fixture.0.join(PORTABLE_APP);
        fs::rename(original, &current).unwrap();
        fs::copy(&current, &legacy).unwrap();
        fs::write(&staged, b"new executable").unwrap();
        let helper = fixture.0.join("CodexUsageUpdater.exe");
        let settings = fixture.0.join("settings.json");
        let history = fixture.0.join("history");
        fs::create_dir(&history).unwrap();
        let month = history.join("codex-2001-01.jsonl");
        let unrelated = fixture.0.join("QuotaMaestro.exe.previous-personal");
        let data = [(&settings, "settings"), (&month, "history"), (&unrelated, "user file")];
        for (path, value) in data { fs::write(path, value).unwrap(); }
        let check_data = || {
            for (path, value) in data { assert_eq!(fs::read_to_string(path).unwrap(), value); }
        };
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        let install = |digest| install_update_checked(&current, &staged, &helper, None, Some(&staging), Some(digest));
        let base = executable_digest(&current).unwrap();
        let mut stale = base;
        stale[0] ^= 1;
        drop(acquire_update_lock(&current).unwrap());
        let before = fixture_files(&staging);
        assert!(retained_backups(&current).is_empty());
        assert!(install(stale).unwrap_err().to_string().contains("program changed"));
        assert_eq!(fixture_files(&staging), before);
        check_data();

        // Fail after publishing both the main program and the first bridge.
        let busy = fs::OpenOptions::new().read(true).share_mode(1)
            .open(fixture.0.join(BRIDGES[1])).unwrap();
        assert!(install(base).unwrap_err().to_string().contains(BRIDGES[1]));
        drop(busy);
        assert_eq!(fixture_files(&staging), before);
        check_data();

        install(base).unwrap();
        for entry in [&current, &legacy] {
            assert_eq!(fs::read(entry).unwrap(), b"new executable");
            assert_eq!(fs::read(only_backup(entry)).unwrap(), b"old executable");
        }
        for bridge in BRIDGES {
            assert_eq!(fs::read(fixture.0.join(bridge)).unwrap(), b"new bridge");
        }
        check_data();
        portable_update::cleanup_previous_updates(&current);
        assert!(!portable_update::has_previous_updates(&current));
        check_data();
    }

    #[test]
    fn changed_base_is_not_replaced_by_an_older_staged_update() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        fs::write(&staged, b"staged update").unwrap();
        let base = portable_update_archive::executable_digest(&current).unwrap();
        fs::write(&current, b"another update already installed").unwrap();
        assert!(install_update_checked(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            None,
            Some(&staging),
            Some(base),
        )
        .is_err());
        assert_eq!(
            fs::read(&current).unwrap(),
            b"another update already installed"
        );
        assert_eq!(fs::read(&staged).unwrap(), b"staged update");
        assert!(retained_backups(&current).is_empty());
    }

    #[test]
    fn matching_base_allows_the_staged_update() {
        let (fixture, current, staged) = Fixture::new();
        let staging = StagedUpdate::new(&staged, &current).unwrap();
        fs::write(&staged, b"staged update").unwrap();
        let base = portable_update_archive::executable_digest(&current).unwrap();
        install_update_checked(
            &current,
            &staged,
            &fixture.0.join("helper.exe"),
            None,
            Some(&staging),
            Some(base),
        )
        .unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"staged update");
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
    }

    #[test]
    fn child_holds_update_lock() {
        let Some(root) = env::var_os("QM_TEST_UPDATE_LOCK_DIR") else {
            return;
        };
        let root = PathBuf::from(root);
        let name = root.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("portable-updater-test-"));
        assert_eq!(
            fs::canonicalize(root.parent().unwrap()).unwrap(),
            fs::canonicalize(env::temp_dir()).unwrap()
        );
        let _lock = acquire_update_lock(&root.join("CustomOverlay.exe")).unwrap();
        fs::write(root.join("lock-ready"), b"ready").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while !root.join("lock-release").exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            root.join("lock-release").exists(),
            "parent did not release fixture"
        );
    }

    #[test]
    fn separate_process_blocks_another_helper_and_release_allows_retry() {
        let (fixture, current, staged) = Fixture::new();
        fs::write(&staged, b"new executable").unwrap();
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--exact", "tests::child_holds_update_lock", "--nocapture"])
            .env("QM_TEST_UPDATE_LOCK_DIR", &fixture.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !fixture.0.join("lock-ready").exists() && std::time::Instant::now() < deadline {
            assert!(
                child.try_wait().unwrap().is_none(),
                "fixture process exited before acquiring the lock"
            );
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            fixture.0.join("lock-ready").exists(),
            "fixture process did not acquire the lock"
        );
        assert!(
            install_update(&current, &staged, &fixture.0.join("helper.exe"), None, None).is_err()
        );
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
        assert_eq!(fs::read(&staged).unwrap(), b"new executable");
        fs::write(fixture.0.join("lock-release"), b"release").unwrap();
        assert!(child.wait().unwrap().success());
        install_update(&current, &staged, &fixture.0.join("helper.exe"), None, None).unwrap();
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
    }

    #[test]
    fn reparse_lock_is_rejected_when_symlinks_are_available() {
        let (fixture, current, staged) = Fixture::new();
        let target = fixture.0.join("unrelated-file");
        fs::write(&target, UPDATE_LOCK_MARKER).unwrap();
        let lock = fixture.0.join(UPDATE_LOCK_NAME);
        if std::os::windows::fs::symlink_file(&target, &lock).is_err() {
            return;
        }
        fs::write(&staged, b"new executable").unwrap();
        assert!(
            install_update(&current, &staged, &fixture.0.join("helper.exe"), None, None).is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), UPDATE_LOCK_MARKER);
        assert_eq!(fs::read(&current).unwrap(), b"old executable");
    }
}
