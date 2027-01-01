//! Portable updater coordination shared by the app and the update helper.

use std::{fs, io, path::Path};

pub(crate) use portable_update_archive::BRIDGES;
pub(crate) const UPDATE_LOCK_NAME: &str = ".quota-maestro-portable-update.lock";
pub(crate) const UPDATE_LOCK_MARKER: &[u8] = b"QuotaMaestro portable update lock v1\n";

pub(crate) fn is_staging_name(name: &str) -> bool {
    name.strip_prefix(".quota-maestro-update-")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub(crate) const STARTUP_STAGE_ENV: &str = "QUOTA_MAESTRO_PORTABLE_STARTUP_STAGE";
pub(crate) const STARTUP_READY_FILE: &str = "startup-ready";

pub(crate) fn mark_startup_ready(current: &Path) {
    let Some(stage) = std::env::var_os(STARTUP_STAGE_ENV) else { return; };
    if !stage.to_str().is_some_and(is_staging_name) { return; }
    if let Some(parent) = current.parent() {
        let _ = fs::OpenOptions::new().write(true).create_new(true)
            .open(parent.join(stage).join(STARTUP_READY_FILE));
    }
}

/// Serializes portable staging, replacement, and cleanup in one install folder.
#[cfg(windows)]
pub(crate) fn acquire_update_lock(current: &Path) -> io::Result<fs::File> {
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
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unrecognized update lock",
                ));
            }
            if metadata.len() == 0 {
                file.write_all(UPDATE_LOCK_MARKER)?;
                file.sync_all()?;
                return Ok(file);
            }
            if metadata.len() != UPDATE_LOCK_MARKER.len() as u64 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unrecognized update lock"));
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
pub(crate) fn acquire_update_lock(_current: &Path) -> io::Result<fs::File> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
}

fn backup_target<'a>(name: &'a str, executable: &str) -> Option<&'a str> {
    let lower = name.to_ascii_lowercase();
    let index = lower.rfind(".previous")?;
    let suffix = &lower[index..];
    if suffix != ".previous" && !suffix.strip_prefix(".previous-")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return None;
    }
    let target = &name[..index];
    let standard = executable.eq_ignore_ascii_case(portable_update_archive::PORTABLE_APP)
        || executable.eq_ignore_ascii_case(portable_update_archive::NEW_APP);
    let extra: &[&str] = if standard {
        &[portable_update_archive::PORTABLE_APP, portable_update_archive::NEW_APP]
    } else {
        &[]
    };
    std::iter::once(executable).chain(extra.iter().copied()).chain(BRIDGES)
        .any(|exe| target.eq_ignore_ascii_case(exe)).then_some(target)
}

fn update_entries(current: &Path) -> Option<Vec<fs::DirEntry>> {
    let directory = current.parent()?;
    let executable = current.file_name()?.to_str()?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory).ok()? {
        let entry = entry.ok()?;
        if entry.file_name().to_str().is_some_and(|name|
            is_staging_name(name) || backup_target(name, executable).is_some())
        {
            entries.push(entry);
        }
    }
    Some(entries)
}

pub(crate) fn has_previous_updates(current: &Path) -> bool {
    update_entries(current).is_some_and(|entries| !entries.is_empty())
}

/// Remove generated artifacts for this executable and its provider bridges.
pub(crate) fn cleanup_while_locked(current: &Path, active_staging: Option<&Path>) {
    let Some(entries) = update_entries(current) else { return; };
    let Some(executable) = current.file_name().and_then(|name| name.to_str()) else { return; };
    // A failed rollback may leave the only working bridge in its backup.
    // Legacy backups have no batch ID, so retain all staging until restored.
    for entry in &entries {
        let name = entry.file_name();
        if let Some(target) = name.to_str().and_then(|n| backup_target(n, executable)) {
            let path = entry.path().with_file_name(target);
            if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
                eprintln!("Portable update recovery required for {}", path.display());
                return;
            }
        }
    }
    for entry in entries {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue; };
        let Ok(ty) = entry.file_type() else { continue; };
        if ty.is_dir() && !ty.is_symlink() && is_staging_name(name) {
            if active_staging.and_then(Path::file_name) == Some(entry.file_name().as_os_str()) {
                continue;
            }
            let _ = fs::remove_dir_all(entry.path());
        } else if ty.is_file() && !is_staging_name(name) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub(crate) fn cleanup_previous_updates(current: &Path) {
    if !has_previous_updates(current) { return; }
    if let Ok(_lock) = acquire_update_lock(current) {
        cleanup_while_locked(current, None);
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    #[test]
    fn incomplete_bridge_rollback_protects_backup_and_staging_until_recovered() {
        let dir = std::env::temp_dir().join(format!("quota-cleanup-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let current = dir.join(portable_update_archive::NEW_APP);
        let bridge = dir.join(BRIDGES[0]);
        let backup = bridge.with_extension("exe.previous-12345678901234567890123456789012");
        let staging = dir.join(".quota-maestro-update-01234567890123456789012345678901");
        fs::create_dir(&staging).unwrap();
        fs::write(&current, b"restored main").unwrap();
        fs::write(&backup, b"old bridge").unwrap();
        fs::write(staging.join(BRIDGES[0]), b"new bridge").unwrap();
        for _ in 0..2 {
            cleanup_while_locked(&current, None);
            assert_eq!(fs::read(&backup).unwrap(), b"old bridge");
            assert_eq!(fs::read(staging.join(BRIDGES[0])).unwrap(), b"new bridge");
        }
        fs::copy(&backup, &bridge).unwrap();
        cleanup_while_locked(&current, None);
        assert!(!staging.exists() && !backup.exists());
        assert_eq!(fs::read(&bridge).unwrap(), b"old bridge");
        fs::remove_dir_all(&dir).unwrap();
    }
}
