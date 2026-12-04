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

use portable_update_archive::{executable_digest, BRIDGES, NEW_APP, PORTABLE_APP};

const UPDATE_LOCK_NAME: &str = ".quota-maestro-portable-update.lock";
const UPDATE_LOCK_MARKER: &[u8] = b"QuotaMaestro portable update lock v1\n";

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
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(".quota-maestro-update-"));
        if directory.parent() != Some(install_directory)
            || staged_app.file_name().and_then(|name| name.to_str()) != Some(PORTABLE_APP)
            || !id
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(invalid());
        }
        Ok(Self {
            directory,
            install_directory,
        })
    }

    fn install_bridges(&self, check_root: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
        for bridge in BRIDGES {
            let staged = self.directory.join(bridge);
            match fs::symlink_metadata(&staged) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                result => { result?; }
            }
            check_root()?;
            fs::rename(staged, self.install_directory.join(bridge))
                .map_err(|error| io::Error::other(format!("Could not replace {bridge}: {error}")))?;
        }
        Ok(())
    }
}

fn publish_executable_copy(
    source: &Path,
    target: &Path,
    replace: bool,
    check_root: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    check_root()?;
    let mut source = fs::File::open(source)?;
    let temporary = target.with_extension(format!("exe.update-{}", uuid::Uuid::new_v4().simple()));
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    let copied = io::copy(&mut source, &mut file).and_then(|_| file.sync_all());
    drop(file);
    let result = copied.and_then(|()| check_root()).and_then(|()| {
        if replace { fs::rename(&temporary, target) } else { move_without_replace(&temporary, target) }
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Keep the old standard entry usable and start the branded entry on future
/// updates. A different executable at either name belongs to the user.
fn sync_portable_names(
    current: &Path,
    backup: &Path,
    check_root: &dyn Fn() -> io::Result<()>,
) -> io::Result<PathBuf> {
    let name = current.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    let from_legacy = name.eq_ignore_ascii_case(PORTABLE_APP);
    let alternate = if from_legacy {
        current.with_file_name(NEW_APP)
    } else if name.eq_ignore_ascii_case(NEW_APP) {
        current.with_file_name(PORTABLE_APP)
    } else {
        return Ok(current.to_path_buf());
    };
    let replace = match fs::symlink_metadata(&alternate) {
        Ok(metadata) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Ok(current.to_path_buf());
                }
            }
            if !metadata.is_file() || executable_digest(&alternate)? != executable_digest(backup)? {
                return Ok(current.to_path_buf());
            }
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound && from_legacy => false,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(current.to_path_buf()),
        Err(error) => return Err(error),
    };
    publish_executable_copy(current, &alternate, replace, check_root)?;
    Ok(if from_legacy { alternate } else { current.to_path_buf() })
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

/// Serializes cooperating new helpers for one installation directory. This is
/// not a migration writer barrier: old helpers and other processes ignore it.
#[cfg(windows)]
fn acquire_update_lock(current: &Path) -> io::Result<fs::File> {
    use std::{
        io::{Read, Write},
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    if !current.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "update path must be absolute",
        ));
    }
    let path = current
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing update directory"))?
        .join(UPDATE_LOCK_NAME);
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .write(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    match options.create_new(true).open(&path) {
        Ok(mut file) => {
            file.write_all(UPDATE_LOCK_MARKER)?;
            file.sync_all()?;
            Ok(file)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let mut options = fs::OpenOptions::new();
            let mut file = options
                .read(true)
                .write(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(&path)?;
            let metadata = file.metadata()?;
            if !metadata.is_file()
                || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
                || metadata.len() != UPDATE_LOCK_MARKER.len() as u64
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unrecognized update lock",
                ));
            }
            let mut marker = [0; UPDATE_LOCK_MARKER.len()];
            file.read_exact(&mut marker)?;
            if marker != UPDATE_LOCK_MARKER {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unrecognized update lock",
                ));
            }
            Ok(file)
        }
        Err(error) => Err(error),
    }
}

#[cfg(not(windows))]
fn acquire_update_lock(_current: &Path) -> io::Result<fs::File> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
}

#[cfg(windows)]
fn wait_for_process(pid: u32) -> Result<(), Box<dyn Error>> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
    };

    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid)? };
    let status = unsafe { WaitForSingleObject(process, INFINITE) };
    let wait_error = (status != WAIT_OBJECT_0).then(io::Error::last_os_error);
    unsafe {
        let _ = CloseHandle(process);
    }
    if let Some(error) = wait_error {
        return Err(format!("Could not confirm the old process exited: {error}").into());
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
    let root_guard = agent_bridge::LegacyWriteGuard::new(agent_bridge::runtime_dir());
    let check_root = || root_guard.check().map_err(|_| io::Error::other("Data location requires recovery; update was not installed"));
    check_root()?;
    wait_for_process(pid)?;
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
        &check_root,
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
    install_update_checked(current, staged, helper_target, restart_args, staging, None, &|| Ok(()))
}

fn install_update_checked(
    current: &Path,
    staged: &Path,
    helper_target: &Path,
    restart_args: Option<&[std::ffi::OsString]>,
    staging: Option<&StagedUpdate<'_>>,
    expected_base: Option<[u8; 32]>,
    check_root: &dyn Fn() -> io::Result<()>,
) -> Result<(), Box<dyn Error>> {
    check_root()?;
    let _update_lock = acquire_update_lock(current)?;
    if let Some(expected) = expected_base {
        if portable_update_archive::executable_digest(current)? != expected {
            return Err(
                "The program changed after this update was prepared; update was not installed"
                    .into(),
            );
        }
    }
    check_root()?;
    // A successful spawn, a short-lived process, or an update on exit is not
    // proof of application health. Keep a distinct old executable for every
    // attempt until a future, verified recovery/retention policy can retire it.
    let backup = current.with_extension(format!("exe.previous-{}", uuid::Uuid::new_v4().simple()));
    move_without_replace(current, &backup)?;
    if let Err(error) = move_without_replace(staged, current) {
        restore_backup_if_absent(current, &backup, &error)?;
        return Err(error.into());
    }

    let launch = sync_portable_names(current, &backup, check_root)?;
    if let Some(restart_args) = restart_args {
        // Once the new program is published, a launch or another entry point
        // may have written data. Keep both executables on ambiguous failure;
        // an old binary must not be restarted without a migration decision.
        let mut updated_app = Command::new(launch).args(restart_args).spawn()?;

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

    // Keep each staged bridge until it has been moved successfully.
    if let Some(staging) = staging {
        staging.install_bridges(check_root)?;
    }

    publish_executable_copy(&env::current_exe()?, helper_target, true, check_root)?;
    if let Some(staging) = staging {
        let _ = fs::remove_dir(staging.directory);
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
            let message = match error.downcast_ref::<legacy_msi_owner::PortableUpdateRisk>() {
                Some(legacy_msi_owner::PortableUpdateRisk::DetectedMsi) =>
                    w!("This program belongs to an MSI installation. The portable update was stopped. Keep the installation and its data and use the project's recovery instructions.\n\n此程序属于 MSI 安装，已停止便携更新。请保留安装和数据，并查阅项目的恢复说明。"),
                Some(_) =>
                    w!("MSI ownership could not be checked. The portable update was stopped.\n\n无法核对 MSI 安装归属，已停止便携更新。"),
                None =>
                    w!("The update could not be completed. In the application folder, keep any .exe.previous or .exe.previous-* backup and .quota-maestro-update-* folder. Do not overwrite your data. See the recovery instructions in README.md or README.en.md before restoring an older version."),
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
    fn busy_bridge_leaves_both_versions_available_for_recovery() {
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
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
    }

    #[test]
    fn failed_helper_copy_keeps_the_previous_helper() {
        let (fixture, _, _) = Fixture::new();
        let target = fixture.0.join("CodexUsageUpdater.exe");
        fs::write(&target, b"old helper").unwrap();
        assert!(publish_executable_copy(&fixture.0.join("missing.exe"), &target, true, &|| Ok(())).is_err());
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
            &|| Ok(())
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
            &|| Ok(()),
        )
        .unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"staged update");
        assert_eq!(fs::read(only_backup(&current)).unwrap(), b"old executable");
    }

    #[test]
    fn new_root_conflict_before_or_during_preflight_preserves_both_programs() {
        use std::cell::Cell;
        for conflict_at in [1, 2] {
            let (fixture, current, staged) = Fixture::new();
            fs::write(&staged, b"staged update").unwrap();
            let target = fixture.0.join("QuotaMaestro");
            let guard = agent_bridge::LegacyWriteGuard::new(fixture.0.join("CodexUsageOverlay"));
            let calls = Cell::new(0);
            let check = || {
                calls.set(calls.get() + 1);
                if calls.get() == conflict_at { fs::create_dir(&target)?; }
                guard.check().map_err(|_| io::Error::other("fixture root conflict"))
            };
            assert!(install_update_checked(&current, &staged, &fixture.0.join("helper.exe"), None, None, None, &check).is_err());
            assert_eq!(fs::read(&current).unwrap(), b"old executable");
            assert_eq!(fs::read(&staged).unwrap(), b"staged update");
            assert!(retained_backups(&current).is_empty());
            assert_eq!(fs::read(fixture.0.join(BRIDGES[0])).unwrap(), b"old bridge");
        }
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
