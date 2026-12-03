//! Narrow Windows leaf-directory lease prototype.
//!
//! It requests delete access and denies delete sharing on one directory object;
//! effectiveness depends on the actual filesystem and must be verified. It does
//! not validate or protect ancestors of the initial handle, prevent writes
//! inside the directory, validate ACLs, or establish data authority. Relative
//! child handles retain their parent lease, but this does not establish the
//! initial root's trust or a writer barrier. Read-only ancestor references
//! intentionally do not prevent rename. This is not connected to production.

use std::{fs::File, marker::PhantomData, path::Path};

/// A single fixed-name file relative to a held parent directory. This holds
/// the parent borrow and never exposes its handle outside this crate.
pub struct RelativeJournalFile<'a> {
    file: File,
    created: bool,
    #[cfg(windows)]
    acl: crate::private_acl::PrivateAcl,
    _parent: PhantomData<&'a ()>,
}

/// A separate fixed-name, private authority record. The parent and its
/// ancestors still require independent trust and durability checks.
#[cfg(windows)]
pub struct RelativeAuthorityFile<'a> {
    file: File,
    created: bool,
    acl: crate::private_acl::PrivateAcl,
    _parent: PhantomData<&'a ()>,
}

#[cfg(windows)]
impl RelativeAuthorityFile<'_> {
    pub(crate) fn file_mut(&mut self) -> &mut File {
        &mut self.file
    }
    pub(crate) fn was_created(&self) -> bool {
        self.created
    }
    pub(crate) fn validate(
        &self,
        user: &crate::user_context::UserContext,
    ) -> Result<(), LeafError> {
        use std::os::windows::io::AsRawHandle;
        let handle = windows::Win32::Foundation::HANDLE(self.file.as_raw_handle());
        windows_impl::check_journal_handle(handle)?;
        crate::stage_file::inspect(&self.file).map_err(|_| LeafError::NotRegularFile)?;
        self.acl
            .validate(handle, user, false)
            .map_err(|_| LeafError::UntrustedAcl)
    }
}

impl RelativeJournalFile<'_> {
    pub(crate) fn file_mut(&mut self) -> &mut File {
        &mut self.file
    }
    pub(crate) fn was_created(&self) -> bool {
        self.created
    }

    #[cfg(windows)]
    pub(crate) fn validate(
        &self,
        user: &crate::user_context::UserContext,
    ) -> Result<(), LeafError> {
        use std::os::windows::io::AsRawHandle;
        let handle = windows::Win32::Foundation::HANDLE(self.file.as_raw_handle());
        windows_impl::check_journal_handle(handle)?;
        crate::stage_file::inspect(&self.file).map_err(|_| LeafError::NotRegularFile)?;
        self.acl
            .validate(handle, user, false)
            .map_err(|_| LeafError::UntrustedAcl)
    }

    #[cfg(not(windows))]
    pub(crate) fn validate(
        &self,
        _user: &crate::user_context::UserContext,
    ) -> Result<(), LeafError> {
        Err(LeafError::UnsupportedPath)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafError {
    UnsupportedPath,
    OpenFailed,
    NotDirectory,
    ReparsePoint,
    NotRegularFile,
    MultipleLinks,
    UntrustedAcl,
}

#[cfg(windows)]
mod windows_impl {
    use super::{LeafError, RelativeAuthorityFile, RelativeJournalFile};
    use std::{
        ffi::OsStr,
        marker::PhantomData,
        os::windows::{ffi::OsStrExt, io::FromRawHandle},
        path::{Component, Path, Prefix},
    };
    use windows::{
        core::{PCWSTR, PWSTR},
        Wdk::{
            Foundation::OBJECT_ATTRIBUTES,
            Storage::FileSystem::{
                NtCreateFile, FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
                FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
            },
        },
        Win32::{
            Foundation::{CloseHandle, HANDLE, UNICODE_STRING},
            Storage::FileSystem::{
                CreateFileW, GetFileInformationByHandle, GetFileType, BY_HANDLE_FILE_INFORMATION,
                DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
                FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
                FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ,
                FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
                OPEN_EXISTING, READ_CONTROL, SYNCHRONIZE,
            },
            System::IO::IO_STATUS_BLOCK,
        },
    };

    pub struct LeafDirectoryLease(HANDLE);

    /// Borrows its parent so callers cannot accidentally drop that handle while
    /// this child is in use. Does not prove the original root or ACL is safe.
    pub struct RelativeDirectoryLease<'a> {
        handle: DirectoryHandle,
        _parent: PhantomData<&'a ()>,
    }

    /// An ancestor reference that permits rename; it is not a path lock.
    pub struct DirectoryReference<'a> {
        handle: DirectoryHandle,
        _parent: PhantomData<&'a ()>,
    }

    /// A drive-root handle only. Drive mapping and user ownership remain unverified.
    pub struct VolumeAnchor(DirectoryHandle);

    struct DirectoryHandle(HANDLE);

    impl Drop for LeafDirectoryLease {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    impl Drop for DirectoryHandle {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    impl LeafDirectoryLease {
        pub(crate) fn raw_directory_handle(&self) -> HANDLE {
            self.0
        }

        pub fn create_journal(
            &self,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeJournalFile<'_>, LeafError> {
            open_journal(self.0, true, user)
        }

        pub fn open_journal(
            &self,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeJournalFile<'_>, LeafError> {
            open_journal(self.0, false, user)
        }
        pub fn create_authority(
            &self,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeAuthorityFile<'_>, LeafError> {
            open_authority(self.0, true, user)
        }
        pub fn open_authority(
            &self,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeAuthorityFile<'_>, LeafError> {
            open_authority(self.0, false, user)
        }

        pub fn create_child<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            Ok(RelativeDirectoryLease {
                handle: create_directory(self.0, name, None)?,
                _parent: PhantomData,
            })
        }

        pub(crate) fn create_private_child<'a>(
            &'a self,
            name: &OsStr,
            acl: &crate::private_acl::PrivateAcl,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            let handle = create_directory(self.0, name, Some(acl.descriptor()))?;
            acl.validate(handle.0, user, true)
                .map_err(|_| LeafError::UntrustedAcl)?;
            Ok(RelativeDirectoryLease {
                handle,
                _parent: PhantomData,
            })
        }

        pub fn open_child<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            Ok(RelativeDirectoryLease {
                handle: open_relative(self.0, name, true)?,
                _parent: PhantomData,
            })
        }

        pub fn open_child_reference<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<DirectoryReference<'a>, LeafError> {
            Ok(DirectoryReference {
                handle: open_relative(self.0, name, false)?,
                _parent: PhantomData,
            })
        }
    }

    impl RelativeDirectoryLease<'_> {
        pub(crate) fn raw_directory_handle(&self) -> HANDLE {
            self.handle.0
        }

        pub fn create_journal(
            &self,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeJournalFile<'_>, LeafError> {
            open_journal(self.handle.0, true, user)
        }

        pub fn open_journal(
            &self,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeJournalFile<'_>, LeafError> {
            open_journal(self.handle.0, false, user)
        }
        pub fn create_authority(
            &self,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeAuthorityFile<'_>, LeafError> {
            open_authority(self.handle.0, true, user)
        }
        pub fn open_authority(
            &self,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeAuthorityFile<'_>, LeafError> {
            open_authority(self.handle.0, false, user)
        }

        pub fn create_child<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            Ok(RelativeDirectoryLease {
                handle: create_directory(self.handle.0, name, None)?,
                _parent: PhantomData,
            })
        }

        pub(crate) fn create_private_child<'a>(
            &'a self,
            name: &OsStr,
            acl: &crate::private_acl::PrivateAcl,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            let handle = create_directory(self.handle.0, name, Some(acl.descriptor()))?;
            acl.validate(handle.0, user, true)
                .map_err(|_| LeafError::UntrustedAcl)?;
            Ok(RelativeDirectoryLease {
                handle,
                _parent: PhantomData,
            })
        }

        pub(crate) fn validate_private(
            &self,
            acl: &crate::private_acl::PrivateAcl,
            user: &crate::user_context::UserContext,
        ) -> Result<(), LeafError> {
            acl.validate(self.handle.0, user, true)
                .map_err(|_| LeafError::UntrustedAcl)
        }

        pub(crate) fn open_private_child<'a>(
            &'a self,
            name: &OsStr,
            acl: &crate::private_acl::PrivateAcl,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            let handle = open_relative_with_acl_access(self.handle.0, name, true, true, false)?;
            acl.validate(handle.0, user, true)
                .map_err(|_| LeafError::UntrustedAcl)?;
            Ok(RelativeDirectoryLease {
                handle,
                _parent: PhantomData,
            })
        }

        pub(crate) fn open_private_child_for_metadata<'a>(
            &'a self,
            name: &OsStr,
            acl: &crate::private_acl::PrivateAcl,
            user: &crate::user_context::UserContext,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            let handle = open_relative_with_acl_access(self.handle.0, name, true, true, true)?;
            acl.validate(handle.0, user, true)
                .map_err(|_| LeafError::UntrustedAcl)?;
            Ok(RelativeDirectoryLease {
                handle,
                _parent: PhantomData,
            })
        }

        pub fn open_child<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            Ok(RelativeDirectoryLease {
                handle: open_relative(self.handle.0, name, true)?,
                _parent: PhantomData,
            })
        }

        pub fn open_child_reference<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<DirectoryReference<'a>, LeafError> {
            Ok(DirectoryReference {
                handle: open_relative(self.handle.0, name, false)?,
                _parent: PhantomData,
            })
        }
    }

    impl VolumeAnchor {
        pub fn open_child<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            Ok(RelativeDirectoryLease {
                handle: open_relative(self.0 .0, name, true)?,
                _parent: PhantomData,
            })
        }

        pub fn open_child_reference<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<DirectoryReference<'a>, LeafError> {
            Ok(DirectoryReference {
                handle: open_relative(self.0 .0, name, false)?,
                _parent: PhantomData,
            })
        }
    }

    impl DirectoryReference<'_> {
        pub fn open_child_reference<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<DirectoryReference<'a>, LeafError> {
            Ok(DirectoryReference {
                handle: open_relative(self.handle.0, name, false)?,
                _parent: PhantomData,
            })
        }

        pub fn open_child<'a>(
            &'a self,
            name: &OsStr,
        ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
            Ok(RelativeDirectoryLease {
                handle: open_relative(self.handle.0, name, true)?,
                _parent: PhantomData,
            })
        }
    }

    fn check_directory(handle: DirectoryHandle) -> Result<DirectoryHandle, LeafError> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(handle.0, &mut info) }
            .map_err(|_| LeafError::OpenFailed)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(LeafError::ReparsePoint);
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
            return Err(LeafError::NotDirectory);
        }
        Ok(handle)
    }

    fn create_directory(
        parent: HANDLE,
        name: &OsStr,
        security: Option<*mut std::ffi::c_void>,
    ) -> Result<DirectoryHandle, LeafError> {
        let mut units =
            crate::stage_file::valid_name(name).map_err(|_| LeafError::UnsupportedPath)?;
        let bytes = u16::try_from(units.len() * 2).map_err(|_| LeafError::UnsupportedPath)?;
        let unicode = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: PWSTR(units.as_mut_ptr()),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent,
            ObjectName: &unicode,
            SecurityDescriptor: security.map_or(std::ptr::null(), |value| value.cast()),
            ..Default::default()
        };
        let mut handle = HANDLE::default();
        let mut status_block = IO_STATUS_BLOCK::default();
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_READ_ATTRIBUTES
                    | FILE_LIST_DIRECTORY
                    | DELETE
                    | SYNCHRONIZE
                    | if security.is_some() {
                        READ_CONTROL | FILE_WRITE_ATTRIBUTES
                    } else {
                        Default::default()
                    },
                &attributes,
                &mut status_block,
                None,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                None,
                0,
            )
        };
        if status.0 != 0 {
            if !handle.is_invalid() {
                let _ = unsafe { CloseHandle(handle) };
            }
            return Err(LeafError::OpenFailed);
        }
        check_directory(DirectoryHandle(handle))
    }

    fn open_authority<'a>(
        parent: HANDLE,
        created: bool,
        user: &crate::user_context::UserContext,
    ) -> Result<RelativeAuthorityFile<'a>, LeafError> {
        let acl = crate::private_acl::PrivateAcl::new(user).map_err(|_| LeafError::UntrustedAcl)?;
        let mut units: Vec<u16> = "quota-maestro-authority.record".encode_utf16().collect();
        let bytes = u16::try_from(units.len() * 2).map_err(|_| LeafError::UnsupportedPath)?;
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: PWSTR(units.as_mut_ptr()),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent,
            ObjectName: &name,
            SecurityDescriptor: if created {
                acl.descriptor().cast()
            } else {
                std::ptr::null_mut()
            },
            ..Default::default()
        };
        let mut handle = HANDLE::default();
        let mut status_block = IO_STATUS_BLOCK::default();
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_READ_DATA
                    | FILE_WRITE_DATA
                    | FILE_READ_ATTRIBUTES
                    | DELETE
                    | SYNCHRONIZE
                    | READ_CONTROL,
                &attributes,
                &mut status_block,
                None,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                FILE_SHARE_MODE(0),
                if created { FILE_CREATE } else { FILE_OPEN },
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                None,
                0,
            )
        };
        if status.0 != 0 {
            if !handle.is_invalid() {
                let _ = unsafe { CloseHandle(handle) };
            }
            return Err(LeafError::OpenFailed);
        }
        let owned = DirectoryHandle(handle);
        check_journal_handle(owned.0)?;
        acl.validate(owned.0, user, false)
            .map_err(|_| LeafError::UntrustedAcl)?;
        let raw = owned.0 .0;
        std::mem::forget(owned);
        let file = unsafe { std::fs::File::from_raw_handle(raw.cast()) };
        Ok(RelativeAuthorityFile {
            file,
            created,
            acl,
            _parent: PhantomData,
        })
    }

    fn open_journal<'a>(
        parent: HANDLE,
        created: bool,
        user: &crate::user_context::UserContext,
    ) -> Result<RelativeJournalFile<'a>, LeafError> {
        let acl = crate::private_acl::PrivateAcl::new(user).map_err(|_| LeafError::UntrustedAcl)?;
        let mut units: Vec<u16> = "quota-maestro-migration.journal".encode_utf16().collect();
        let bytes = u16::try_from(units.len() * 2).map_err(|_| LeafError::UnsupportedPath)?;
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: PWSTR(units.as_mut_ptr()),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent,
            ObjectName: &name,
            SecurityDescriptor: if created {
                acl.descriptor().cast()
            } else {
                std::ptr::null_mut()
            },
            ..Default::default()
        };
        let mut handle = HANDLE::default();
        let mut status_block = IO_STATUS_BLOCK::default();
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_READ_DATA
                    | FILE_WRITE_DATA
                    | FILE_READ_ATTRIBUTES
                    | DELETE
                    | SYNCHRONIZE
                    | READ_CONTROL,
                &attributes,
                &mut status_block,
                None,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                FILE_SHARE_MODE(0),
                if created { FILE_CREATE } else { FILE_OPEN },
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                None,
                0,
            )
        };
        if status.0 != 0 {
            if !handle.is_invalid() {
                let _ = unsafe { CloseHandle(handle) };
            }
            return Err(LeafError::OpenFailed);
        }
        let owned = DirectoryHandle(handle);
        check_journal_handle(owned.0)?;
        acl.validate(owned.0, user, false)
            .map_err(|_| LeafError::UntrustedAcl)?;
        let raw = owned.0 .0;
        std::mem::forget(owned);
        let file = unsafe { std::fs::File::from_raw_handle(raw.cast()) };
        let leased = RelativeJournalFile {
            file,
            created,
            acl,
            _parent: PhantomData,
        };
        leased.validate(user)?;
        Ok(leased)
    }

    pub(super) fn check_journal_handle(handle: HANDLE) -> Result<(), LeafError> {
        if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
            return Err(LeafError::NotRegularFile);
        }
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(handle, &mut info) }
            .map_err(|_| LeafError::OpenFailed)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(LeafError::ReparsePoint);
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            return Err(LeafError::NotRegularFile);
        }
        if info.nNumberOfLinks != 1 {
            return Err(LeafError::MultipleLinks);
        }
        Ok(())
    }

    pub fn volume_anchor(drive: char) -> Result<VolumeAnchor, LeafError> {
        if !drive.is_ascii_alphabetic() {
            return Err(LeafError::UnsupportedPath);
        }
        let root = [
            drive.to_ascii_uppercase() as u16,
            b':' as u16,
            b'\\' as u16,
            0,
        ];
        let handle = unsafe {
            CreateFileW(
                PCWSTR(root.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|_| LeafError::OpenFailed)?;
        Ok(VolumeAnchor(check_directory(DirectoryHandle(handle))?))
    }

    fn open_relative(
        parent: HANDLE,
        name: &OsStr,
        protect_rename: bool,
    ) -> Result<DirectoryHandle, LeafError> {
        open_relative_with_acl_access(parent, name, protect_rename, false, false)
    }

    fn open_relative_with_acl_access(
        parent: HANDLE,
        name: &OsStr,
        protect_rename: bool,
        read_control: bool,
        write_attributes: bool,
    ) -> Result<DirectoryHandle, LeafError> {
        let mut units: Vec<u16> = name.encode_wide().collect();
        if units.is_empty()
            || units == [b'.' as u16]
            || units == [b'.' as u16, b'.' as u16]
            || units.iter().any(|&unit| {
                unit < 0x20 || matches!(unit, 34 | 42 | 47 | 58 | 60 | 62 | 63 | 92 | 124)
            })
            || matches!(units.last(), Some(unit) if *unit == b'.' as u16 || *unit == b' ' as u16)
        {
            return Err(LeafError::UnsupportedPath);
        }
        let byte_len = units
            .len()
            .checked_mul(2)
            .and_then(|len| u16::try_from(len).ok())
            .ok_or(LeafError::UnsupportedPath)?;
        let unicode = UNICODE_STRING {
            Length: byte_len,
            MaximumLength: byte_len,
            Buffer: PWSTR(units.as_mut_ptr()),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent,
            ObjectName: &unicode,
            ..Default::default()
        };
        let mut handle = HANDLE::default();
        let mut status_block = IO_STATUS_BLOCK::default();
        let access = if protect_rename {
            FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY | DELETE | SYNCHRONIZE
        } else {
            FILE_READ_ATTRIBUTES | SYNCHRONIZE
        } | if read_control {
            READ_CONTROL
        } else {
            Default::default()
        } | if write_attributes {
            FILE_WRITE_ATTRIBUTES
        } else {
            Default::default()
        };
        let sharing = if protect_rename {
            FILE_SHARE_READ | FILE_SHARE_WRITE
        } else {
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        };
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                access,
                &attributes,
                &mut status_block,
                None,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                sharing,
                FILE_OPEN,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                None,
                0,
            )
        };
        if status.0 != 0 {
            if !handle.is_invalid() {
                let _ = unsafe { CloseHandle(handle) };
            }
            return Err(LeafError::OpenFailed);
        }
        check_directory(DirectoryHandle(handle))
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
                FILE_READ_ATTRIBUTES.0 | FILE_LIST_DIRECTORY.0 | DELETE.0,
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
pub use windows_impl::{
    DirectoryReference, LeafDirectoryLease, RelativeDirectoryLease, VolumeAnchor,
};

#[cfg(windows)]
pub fn acquire_volume_anchor(drive: char) -> Result<VolumeAnchor, LeafError> {
    windows_impl::volume_anchor(drive)
}

#[cfg(windows)]
pub fn acquire_leaf_directory(path: &Path) -> Result<LeafDirectoryLease, LeafError> {
    windows_impl::acquire(path)
}

#[cfg(not(windows))]
pub struct LeafDirectoryLease;

#[cfg(not(windows))]
pub struct RelativeDirectoryLease<'a>(std::marker::PhantomData<&'a ()>);

#[cfg(not(windows))]
pub struct DirectoryReference<'a>(std::marker::PhantomData<&'a ()>);

#[cfg(not(windows))]
pub struct VolumeAnchor;

#[cfg(not(windows))]
pub fn acquire_volume_anchor(_drive: char) -> Result<VolumeAnchor, LeafError> {
    Err(LeafError::UnsupportedPath)
}

#[cfg(not(windows))]
impl LeafDirectoryLease {
    pub fn create_child<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn create_journal(
        &self,
        _user: &crate::user_context::UserContext,
    ) -> Result<RelativeJournalFile<'_>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn open_journal(
        &self,
        _user: &crate::user_context::UserContext,
    ) -> Result<RelativeJournalFile<'_>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn open_child<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn open_child_reference<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<DirectoryReference<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
}

#[cfg(not(windows))]
impl RelativeDirectoryLease<'_> {
    pub fn create_child<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn create_journal(
        &self,
        _user: &crate::user_context::UserContext,
    ) -> Result<RelativeJournalFile<'_>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn open_journal(
        &self,
        _user: &crate::user_context::UserContext,
    ) -> Result<RelativeJournalFile<'_>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn open_child<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn open_child_reference<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<DirectoryReference<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
}

#[cfg(not(windows))]
impl VolumeAnchor {
    pub fn open_child<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }

    pub fn open_child_reference<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<DirectoryReference<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
}

#[cfg(not(windows))]
impl DirectoryReference<'_> {
    pub fn open_child_reference<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<DirectoryReference<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
    pub fn open_child<'a>(
        &'a self,
        _name: &std::ffi::OsStr,
    ) -> Result<RelativeDirectoryLease<'a>, LeafError> {
        Err(LeafError::UnsupportedPath)
    }
}

#[cfg(not(windows))]
pub fn acquire_leaf_directory(_path: &Path) -> Result<LeafDirectoryLease, LeafError> {
    Err(LeafError::UnsupportedPath)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{
        ffi::OsStr,
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn create_child_never_reuses_existing_directory_or_follows_link() {
        let root =
            std::env::temp_dir().join(format!("quota-create-child-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let existing = root.join("existing");
        fs::create_dir(&existing).unwrap();
        fs::write(existing.join("keep"), b"unchanged").unwrap();
        let parent = acquire_leaf_directory(&root).unwrap();
        assert!(parent.create_child(OsStr::new("existing")).is_err());
        assert_eq!(fs::read(existing.join("keep")).unwrap(), b"unchanged");
        let target = root.join("uncreated-target");
        let link = root.join("link");
        if std::os::windows::fs::symlink_dir(&target, &link).is_ok() {
            assert!(parent.create_child(OsStr::new("link")).is_err());
            assert!(!target.exists());
            fs::remove_dir(link).unwrap();
        }
        drop(parent);
        fs::remove_file(existing.join("keep")).unwrap();
        fs::remove_dir(existing).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn relative_journal_refuses_hardlinks_and_preserves_existing_data() {
        let user = crate::user_context::current_user_context().unwrap();
        let root =
            std::env::temp_dir().join(format!("quota-journal-links-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let target = root.join("original");
        let journal = root.join("quota-maestro-migration.journal");
        fs::write(&target, b"preserve fixture data").unwrap();
        fs::hard_link(&target, &journal).unwrap();
        let parent = acquire_leaf_directory(&root).unwrap();
        assert!(matches!(
            parent.open_journal(&user),
            Err(LeafError::MultipleLinks)
        ));
        assert!(parent.create_journal(&user).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"preserve fixture data");
        drop(parent);
        fs::remove_file(journal).unwrap();
        fs::remove_file(target).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn relative_journal_rejects_wrong_user_and_unprotected_existing_file() {
        let root = std::env::temp_dir().join(format!("quota-journal-acl-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let wrong = crate::user_context::UserContext::for_test([0; 32]);
        let path = root.join("quota-maestro-migration.journal");
        let parent = acquire_leaf_directory(&root).unwrap();
        assert!(matches!(
            parent.create_journal(&wrong),
            Err(LeafError::UntrustedAcl)
        ));
        assert!(!path.exists());
        fs::write(&path, b"preserve untrusted journal").unwrap();
        assert!(matches!(
            parent.open_journal(&user),
            Err(LeafError::UntrustedAcl)
        ));
        assert_eq!(fs::read(&path).unwrap(), b"preserve untrusted journal");
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn relative_journal_refuses_file_symlinks_when_available() {
        let user = crate::user_context::current_user_context().unwrap();
        let root =
            std::env::temp_dir().join(format!("quota-journal-symlink-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let target = root.join("original");
        let journal = root.join("quota-maestro-migration.journal");
        fs::write(&target, b"preserve fixture data").unwrap();
        if std::os::windows::fs::symlink_file(&target, &journal).is_ok() {
            let parent = acquire_leaf_directory(&root).unwrap();
            assert!(parent.open_journal(&user).is_err());
            assert!(parent.create_journal(&user).is_err());
            assert_eq!(fs::read(&target).unwrap(), b"preserve fixture data");
            drop(parent);
            fs::remove_file(journal).unwrap();
        }
        fs::remove_file(target).unwrap();
        fs::remove_dir(root).unwrap();
    }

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

    #[test]
    fn relative_children_are_opened_one_component_at_a_time() {
        let root =
            std::env::temp_dir().join(format!("qm-relative-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir(&root).unwrap();
        let parent = root.join("目录 空格");
        let child = parent.join("child");
        let moved = parent.join("moved");
        let regular = root.join("ordinary-file");
        fs::create_dir(&parent).unwrap();
        fs::create_dir(&child).unwrap();
        fs::write(&regular, b"fixture").unwrap();
        let root_lease = acquire_leaf_directory(&root).unwrap();
        for name in [
            "",
            ".",
            "..",
            "parent\\child",
            "parent/child",
            "C:child",
            "child.",
            "child ",
        ] {
            assert!(matches!(
                root_lease.open_child(OsStr::new(name)),
                Err(LeafError::UnsupportedPath)
            ));
        }
        assert!(root_lease.open_child(OsStr::new("ordinary-file")).is_err());
        let parent_reference = root_lease
            .open_child_reference(OsStr::new("目录 空格"))
            .unwrap();
        let child_reference = parent_reference
            .open_child_reference(OsStr::new("child"))
            .unwrap();
        drop(child_reference);
        let child_from_reference = parent_reference.open_child(OsStr::new("child")).unwrap();
        drop(child_from_reference);
        drop(parent_reference);
        let parent_lease = root_lease.open_child(OsStr::new("目录 空格")).unwrap();
        let child_lease = parent_lease.open_child(OsStr::new("child")).unwrap();
        assert!(fs::rename(&child, &moved).is_err());
        assert!(fs::rename(&parent, root.join("parent-moved")).is_err());
        drop(child_lease);
        drop(parent_lease);
        drop(root_lease);
        fs::rename(&child, &moved).unwrap();
        fs::remove_dir(&moved).unwrap();
        fs::remove_dir(&parent).unwrap();
        fs::remove_file(&regular).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn invalid_drive_anchor_is_refused() {
        assert!(matches!(
            acquire_volume_anchor('?'),
            Err(LeafError::UnsupportedPath)
        ));
    }

    #[test]
    #[ignore = "Read-only metadata probe of the shared Windows Users directory"]
    fn shared_users_directory_accepts_a_readonly_reference() {
        let drive = std::env::var("SystemDrive").unwrap();
        let bytes = drive.as_bytes();
        assert!(bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':');
        let anchor = acquire_volume_anchor(bytes[0] as char).unwrap();
        let _reference = anchor.open_child_reference(OsStr::new("Users")).unwrap();
    }

    #[test]
    fn relative_reparse_child_is_not_followed_when_symlinks_are_available() {
        let root = std::env::temp_dir().join(format!(
            "qm-relative-link-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir(&root).unwrap();
        let target = root.join("target");
        let link = root.join("link");
        fs::create_dir(&target).unwrap();
        if std::os::windows::fs::symlink_dir(&target, &link).is_ok() {
            let root_lease = acquire_leaf_directory(&root).unwrap();
            assert!(root_lease.open_child(OsStr::new("link")).is_err());
            drop(root_lease);
            fs::remove_dir(&link).unwrap();
        }
        fs::remove_dir(&target).unwrap();
        fs::remove_dir(&root).unwrap();
    }
}
