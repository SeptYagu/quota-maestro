//! Narrow Windows leaf-directory lease prototype.
//!
//! It requests delete access and denies delete sharing on one directory object;
//! effectiveness depends on the actual filesystem and must be verified. It does
//! not validate or protect parent components, prevent writes inside the
//! directory, validate ACLs, or establish data authority. It is not connected
//! to production migration or recovery.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafError {
    UnsupportedPath,
    OpenFailed,
    NotDirectory,
    ReparsePoint,
}

#[cfg(windows)]
mod windows_impl {
    use super::LeafError;
    use std::{
        ffi::OsStr,
        os::windows::ffi::OsStrExt,
        path::{Component, Path, Prefix},
    };
    use windows::{
        core::PCWSTR,
        Win32::{
            Foundation::{CloseHandle, HANDLE},
            Storage::FileSystem::{
                CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE,
                FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
                FILE_SHARE_WRITE, OPEN_EXISTING,
            },
        },
    };

    pub struct LeafDirectoryLease(HANDLE);

    impl Drop for LeafDirectoryLease {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    fn safe_component(value: &OsStr) -> bool {
        let units: Vec<u16> = value.encode_wide().collect();
        !units.is_empty()
            && !units.iter().any(|unit| *unit == 0 || *unit == b':' as u16)
            && !matches!(units.last(), Some(value) if *value == b'.' as u16 || *value == b' ' as u16)
    }

    fn validate(path: &Path) -> Result<(), LeafError> {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(LeafError::UnsupportedPath);
        };
        if !matches!(prefix.kind(), Prefix::Disk(_))
            || !matches!(parts.next(), Some(Component::RootDir))
        {
            return Err(LeafError::UnsupportedPath);
        }
        let mut count = 0usize;
        for part in parts {
            let Component::Normal(name) = part else {
                return Err(LeafError::UnsupportedPath);
            };
            if !safe_component(name) {
                return Err(LeafError::UnsupportedPath);
            }
            count += 1;
        }
        if count == 0 {
            return Err(LeafError::UnsupportedPath);
        }
        Ok(())
    }

    pub fn acquire(path: &Path) -> Result<LeafDirectoryLease, LeafError> {
        validate(path)?;
        let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let handle = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                FILE_READ_ATTRIBUTES.0 | DELETE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|_| LeafError::OpenFailed)?;
        let lease = LeafDirectoryLease(handle);
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(lease.0, &mut info) }
            .map_err(|_| LeafError::OpenFailed)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(LeafError::ReparsePoint);
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
            return Err(LeafError::NotDirectory);
        }
        Ok(lease)
    }
}

#[cfg(windows)]
pub use windows_impl::LeafDirectoryLease;

#[cfg(windows)]
pub fn acquire_leaf_directory(path: &Path) -> Result<LeafDirectoryLease, LeafError> {
    windows_impl::acquire(path)
}

#[cfg(not(windows))]
pub struct LeafDirectoryLease;

#[cfg(not(windows))]
pub fn acquire_leaf_directory(_path: &Path) -> Result<LeafDirectoryLease, LeafError> {
    Err(LeafError::UnsupportedPath)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn held_leaf_blocks_competing_rename_then_releases() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("qm-leaf-lease-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let child = root.join("child");
        let renamed = root.join("renamed");
        fs::create_dir(&child).unwrap();
        let absolute_root = fs::canonicalize(&root).unwrap();
        assert_eq!(
            fs::canonicalize(child.parent().unwrap()).unwrap(),
            absolute_root
        );
        assert_eq!(
            fs::canonicalize(renamed.parent().unwrap()).unwrap(),
            absolute_root
        );
        let lease = acquire_leaf_directory(&child).unwrap();
        assert!(fs::rename(&child, &renamed).is_err());
        drop(lease);
        fs::rename(&child, &renamed).unwrap();
        fs::remove_dir(&renamed).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn relative_parent_and_volume_root_are_rejected() {
        assert!(matches!(
            acquire_leaf_directory(Path::new("relative")),
            Err(LeafError::UnsupportedPath)
        ));
        assert!(matches!(
            acquire_leaf_directory(Path::new(r"C:\")),
            Err(LeafError::UnsupportedPath)
        ));
        let path = std::env::temp_dir().join("..").join("not-a-safe-root");
        assert!(matches!(
            acquire_leaf_directory(&path),
            Err(LeafError::UnsupportedPath)
        ));
    }
}
