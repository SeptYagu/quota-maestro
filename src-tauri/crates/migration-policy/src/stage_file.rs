//! File-content staging primitive for controlled Windows migration experiments.
//!
//! This cannot authorize a migration: the caller must prove root identity,
//! private ACLs, ownership, full directory inventory, a continuous old-writer
//! barrier, metadata preservation, same-volume publication, recovery and power
//! failure behavior. Checks before and after copying do not prevent races.
//! Named streams, extended attributes and special file attributes are refused;
//! they are never silently omitted. This module is not connected to the app.

use crate::leaf_guard::{LeafDirectoryLease, RelativeDirectoryLease};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    marker::PhantomData,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle},
    },
};
use windows::{
    core::PWSTR,
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FileEaInformation, NtCreateFile, NtQueryInformationFile, FILE_CREATE,
            FILE_EA_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT,
        },
    },
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, UNICODE_STRING},
        Storage::FileSystem::{
            FileBasicInfo, FileStreamInfo, GetFileInformationByHandle,
            GetFileInformationByHandleEx, GetFileType, SetFileInformationByHandle, SetFileTime,
            BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_COMPRESSED,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_SPARSE_FILE, FILE_ATTRIBUTE_SYSTEM, FILE_BASIC_INFO,
            FILE_FLAGS_AND_ATTRIBUTES, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_MODE,
            FILE_SHARE_READ, FILE_TYPE_DISK, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, READ_CONTROL,
            SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageError {
    InvalidName,
    OpenFailed,
    UnsupportedMetadata,
    NotEmpty,
    AlreadyAttempted,
    TooLarge,
    Changed,
    Io,
    UntrustedAcl,
}

pub struct SourceFile<'a> {
    file: File,
    _parent: PhantomData<&'a ()>,
}
pub struct StagedFile<'a> {
    file: File,
    attempted: bool,
    _parent: PhantomData<&'a ()>,
}

/// Content and selected timestamps only; not proof of safe publication or complete metadata.
pub struct CopyReceipt {
    size: u64,
    hash: [u8; 32],
    times: FileTimes,
    attributes: u32,
}

fn file_attributes(file: &File) -> Result<u32, StageError> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(|_| StageError::Io)?;
    let attributes = info.dwFileAttributes;
    let allowed = FILE_ATTRIBUTE_ARCHIVE.0
        | FILE_ATTRIBUTE_HIDDEN.0
        | FILE_ATTRIBUTE_NORMAL.0
        | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0
        | FILE_ATTRIBUTE_READONLY.0
        | FILE_ATTRIBUTE_SYSTEM.0;
    if attributes == 0
        || attributes & !allowed != 0
        || (attributes & FILE_ATTRIBUTE_NORMAL.0 != 0 && attributes != FILE_ATTRIBUTE_NORMAL.0)
    {
        return Err(StageError::UnsupportedMetadata);
    }
    Ok(attributes)
}

fn set_file_attributes(file: &File, attributes: u32) -> Result<(), StageError> {
    set_handle_attributes(HANDLE(file.as_raw_handle()), attributes)
}

pub(crate) fn set_handle_attributes(handle: HANDLE, attributes: u32) -> Result<(), StageError> {
    let info = FILE_BASIC_INFO {
        FileAttributes: attributes,
        ..Default::default()
    };
    unsafe {
        SetFileInformationByHandle(
            handle,
            FileBasicInfo,
            (&info as *const FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .map_err(|_| StageError::Io)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileTimes {
    created: (u32, u32),
    modified: (u32, u32),
}
impl FileTimes {
    pub(crate) fn words(self) -> [u32; 4] {
        [
            self.created.0,
            self.created.1,
            self.modified.0,
            self.modified.1,
        ]
    }
}

fn file_times(file: &File) -> Result<FileTimes, StageError> {
    handle_times(HANDLE(file.as_raw_handle()))
}

pub(crate) fn handle_times(handle: HANDLE) -> Result<FileTimes, StageError> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(|_| StageError::Io)?;
    Ok(FileTimes {
        created: (
            info.ftCreationTime.dwLowDateTime,
            info.ftCreationTime.dwHighDateTime,
        ),
        modified: (
            info.ftLastWriteTime.dwLowDateTime,
            info.ftLastWriteTime.dwHighDateTime,
        ),
    })
}

fn set_file_times(file: &File, times: FileTimes) -> Result<(), StageError> {
    set_handle_times(HANDLE(file.as_raw_handle()), times)
}

pub(crate) fn set_handle_times(handle: HANDLE, times: FileTimes) -> Result<(), StageError> {
    let created = FILETIME {
        dwLowDateTime: times.created.0,
        dwHighDateTime: times.created.1,
    };
    let modified = FILETIME {
        dwLowDateTime: times.modified.0,
        dwHighDateTime: times.modified.1,
    };
    unsafe { SetFileTime(handle, Some(&created), None, Some(&modified)) }
        .map_err(|_| StageError::Io)
}
impl CopyReceipt {
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn sha256(&self) -> [u8; 32] {
        self.hash
    }
    pub(crate) fn metadata(&self) -> (u32, FileTimes) {
        (self.attributes, self.times)
    }
}

pub(crate) fn valid_name(name: &OsStr) -> Result<Vec<u16>, StageError> {
    let units: Vec<u16> = name.encode_wide().collect();
    if units.is_empty()
        || units == [46]
        || units == [46, 46]
        || units.iter().any(|&value| {
            value < 0x20 || matches!(value, 34 | 42 | 47 | 58 | 60 | 62 | 63 | 92 | 124)
        })
        || matches!(units.last(), Some(46 | 32))
        || units
            .len()
            .checked_mul(2)
            .is_none_or(|value| value > u16::MAX as usize)
    {
        return Err(StageError::InvalidName);
    }
    // Avoid DOS device aliases, including their extension forms.
    let base = String::from_utf16_lossy(&units)
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((base.starts_with("COM") || base.starts_with("LPT"))
        && matches!(
            &base[3..],
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        ))
    {
        return Err(StageError::InvalidName);
    }
    Ok(units)
}

fn open_relative(
    parent: HANDLE,
    name: &OsStr,
    create: bool,
    security: Option<*mut std::ffi::c_void>,
    read_control: bool,
) -> Result<File, StageError> {
    let mut units = valid_name(name)?;
    let bytes = u16::try_from(units.len() * 2).map_err(|_| StageError::InvalidName)?;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: PWSTR(units.as_mut_ptr()),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent,
        ObjectName: &name,
        SecurityDescriptor: security.map_or(std::ptr::null(), |value| value.cast()),
        ..Default::default()
    };
    let mut handle = HANDLE::default();
    let mut status_block = IO_STATUS_BLOCK::default();
    let access = FILE_READ_DATA
        | FILE_READ_ATTRIBUTES
        | DELETE
        | SYNCHRONIZE
        | if read_control {
            READ_CONTROL
        } else {
            Default::default()
        }
        | if create {
            FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES
        } else {
            Default::default()
        };
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut status_block,
            None,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            if create {
                FILE_SHARE_MODE(0)
            } else {
                FILE_SHARE_READ
            },
            if create { FILE_CREATE } else { FILE_OPEN },
            FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            None,
            0,
        )
    };
    if status.0 != 0 {
        if !handle.is_invalid() {
            let _ = unsafe { CloseHandle(handle) };
        }
        return Err(StageError::OpenFailed);
    }
    // The File assumes ownership immediately, including on validation failure.
    let file = unsafe { File::from_raw_handle(handle.0.cast()) };
    inspect(&file)?;
    Ok(file)
}

pub fn open_source<'a>(
    parent: &'a LeafDirectoryLease,
    name: &OsStr,
) -> Result<SourceFile<'a>, StageError> {
    Ok(SourceFile {
        file: open_relative(parent.raw_directory_handle(), name, false, None, false)?,
        _parent: PhantomData,
    })
}
pub fn open_source_in_child<'a>(
    parent: &'a RelativeDirectoryLease<'_>,
    name: &OsStr,
) -> Result<SourceFile<'a>, StageError> {
    Ok(SourceFile {
        file: open_relative(parent.raw_directory_handle(), name, false, None, false)?,
        _parent: PhantomData,
    })
}
pub fn create_stage<'a>(
    parent: &'a LeafDirectoryLease,
    name: &OsStr,
) -> Result<StagedFile<'a>, StageError> {
    Ok(StagedFile {
        file: open_relative(parent.raw_directory_handle(), name, true, None, false)?,
        attempted: false,
        _parent: PhantomData,
    })
}
pub fn create_stage_in_child<'a>(
    parent: &'a RelativeDirectoryLease<'_>,
    name: &OsStr,
) -> Result<StagedFile<'a>, StageError> {
    Ok(StagedFile {
        file: open_relative(parent.raw_directory_handle(), name, true, None, false)?,
        attempted: false,
        _parent: PhantomData,
    })
}

pub(crate) fn create_private_stage_in_child<'a>(
    parent: &'a RelativeDirectoryLease<'_>,
    name: &OsStr,
    acl: &crate::private_acl::PrivateAcl,
    user: &crate::user_context::UserContext,
) -> Result<StagedFile<'a>, StageError> {
    let file = open_relative(
        parent.raw_directory_handle(),
        name,
        true,
        Some(acl.descriptor()),
        true,
    )?;
    acl.validate(HANDLE(file.as_raw_handle()), user, false)
        .map_err(|_| StageError::UntrustedAcl)?;
    Ok(StagedFile {
        file,
        attempted: false,
        _parent: PhantomData,
    })
}

pub(crate) fn open_private_stage_for_verify<'a>(
    parent: &'a RelativeDirectoryLease<'_>,
    name: &OsStr,
    acl: &crate::private_acl::PrivateAcl,
    user: &crate::user_context::UserContext,
) -> Result<SourceFile<'a>, StageError> {
    let file = open_relative(parent.raw_directory_handle(), name, false, None, true)?;
    acl.validate(HANDLE(file.as_raw_handle()), user, false)
        .map_err(|_| StageError::UntrustedAcl)?;
    Ok(SourceFile {
        file,
        _parent: PhantomData,
    })
}

impl StagedFile<'_> {
    pub(crate) fn validate_private(
        &self,
        acl: &crate::private_acl::PrivateAcl,
        user: &crate::user_context::UserContext,
    ) -> Result<(), StageError> {
        acl.validate(HANDLE(self.file.as_raw_handle()), user, false)
            .map_err(|_| StageError::UntrustedAcl)
    }
}
impl SourceFile<'_> {
    pub(crate) fn validate_private(
        &self,
        acl: &crate::private_acl::PrivateAcl,
        user: &crate::user_context::UserContext,
    ) -> Result<(), StageError> {
        acl.validate(HANDLE(self.file.as_raw_handle()), user, false)
            .map_err(|_| StageError::UntrustedAcl)
    }
}

pub(crate) fn inspect(file: &File) -> Result<u64, StageError> {
    let handle = HANDLE(file.as_raw_handle());
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
        return Err(StageError::UnsupportedMetadata);
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(|_| StageError::Io)?;
    let forbidden = FILE_ATTRIBUTE_DIRECTORY
        | FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_ENCRYPTED
        | FILE_ATTRIBUTE_COMPRESSED
        | FILE_ATTRIBUTE_SPARSE_FILE
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    if info.dwFileAttributes & forbidden.0 != 0 || info.nNumberOfLinks != 1 {
        return Err(StageError::UnsupportedMetadata);
    }
    let mut status = IO_STATUS_BLOCK::default();
    let mut ea = FILE_EA_INFORMATION::default();
    let result = unsafe {
        NtQueryInformationFile(
            handle,
            &mut status,
            (&mut ea as *mut FILE_EA_INFORMATION).cast(),
            std::mem::size_of::<FILE_EA_INFORMATION>() as u32,
            FileEaInformation,
        )
    };
    if result.0 != 0 || ea.EaSize != 0 {
        return Err(StageError::UnsupportedMetadata);
    }
    // The aligned, bounded buffer contains a FILE_STREAM_INFO list. Require
    // exactly one unnamed default stream; unsupported/oversized queries fail.
    let mut storage = vec![0u64; 8192];
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileStreamInfo,
            storage.as_mut_ptr().cast(),
            (storage.len() * 8) as u32,
        )
    }
    .map_err(|_| StageError::UnsupportedMetadata)?;
    let bytes =
        unsafe { std::slice::from_raw_parts(storage.as_ptr().cast::<u8>(), storage.len() * 8) };
    let next = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let name_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let default: Vec<u8> = "::$DATA"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    if next != 0
        || (name_len != 0
            && (name_len != default.len()
                || bytes.get(24..24 + name_len) != Some(default.as_slice())))
    {
        return Err(StageError::UnsupportedMetadata);
    }
    Ok((u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow))
}

fn hash_file(file: &mut File, maximum: u64) -> Result<(u64, [u8; 32]), StageError> {
    file.seek(SeekFrom::Start(0)).map_err(|_| StageError::Io)?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 65536];
    loop {
        let count = file.read(&mut buffer).map_err(|_| StageError::Io)?;
        if count == 0 {
            break;
        }
        size = size.checked_add(count as u64).ok_or(StageError::TooLarge)?;
        if size > maximum {
            return Err(StageError::TooLarge);
        }
        hash.update(&buffer[..count]);
    }
    Ok((size, hash.finalize().into()))
}

/// Read a held file without modifying it. This fingerprint is not a lock or
/// proof against mapped writers, replay, or changes after this check.
pub(crate) fn fingerprint_existing(
    source: &mut SourceFile<'_>,
    maximum: u64,
) -> Result<CopyReceipt, StageError> {
    let size = inspect(&source.file)?;
    let times = file_times(&source.file)?;
    let attributes = file_attributes(&source.file)?;
    if size > maximum {
        return Err(StageError::TooLarge);
    }
    let (read_size, hash) = hash_file(&mut source.file, maximum)?;
    if read_size != size
        || inspect(&source.file)? != size
        || file_times(&source.file)? != times
        || file_attributes(&source.file)? != attributes
    {
        return Err(StageError::Changed);
    }
    Ok(CopyReceipt {
        size,
        hash,
        times,
        attributes,
    })
}

/// Copies only the default stream into a new file, flushes it and re-reads
/// both handles. On any error the staged file remains for manual recovery.
pub fn copy_verified(
    source: &mut SourceFile<'_>,
    stage: &mut StagedFile<'_>,
    maximum: u64,
) -> Result<CopyReceipt, StageError> {
    if stage.attempted {
        return Err(StageError::AlreadyAttempted);
    }
    // Even an apparently empty file may be an uncertain partial write after
    // failure. Never reuse this staging handle for another attempt.
    stage.attempted = true;
    let original_size = inspect(&source.file)?;
    let original_times = file_times(&source.file)?;
    let original_attributes = file_attributes(&source.file)?;
    if original_size > maximum {
        return Err(StageError::TooLarge);
    }
    if inspect(&stage.file)? != 0 {
        return Err(StageError::NotEmpty);
    }
    source
        .file
        .seek(SeekFrom::Start(0))
        .map_err(|_| StageError::Io)?;
    stage
        .file
        .seek(SeekFrom::Start(0))
        .map_err(|_| StageError::Io)?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 65536];
    loop {
        let count = source.file.read(&mut buffer).map_err(|_| StageError::Io)?;
        if count == 0 {
            break;
        }
        size = size.checked_add(count as u64).ok_or(StageError::TooLarge)?;
        if size > maximum {
            return Err(StageError::TooLarge);
        }
        stage
            .file
            .write_all(&buffer[..count])
            .map_err(|_| StageError::Io)?;
        hash.update(&buffer[..count]);
    }
    stage.file.sync_all().map_err(|_| StageError::Io)?;
    let expected: [u8; 32] = hash.finalize().into();
    if size != original_size
        || inspect(&source.file)? != size
        || inspect(&stage.file)? != size
        || hash_file(&mut source.file, maximum)? != (size, expected)
        || hash_file(&mut stage.file, maximum)? != (size, expected)
        || inspect(&source.file)? != size
        || inspect(&stage.file)? != size
        || file_times(&source.file)? != original_times
        || file_attributes(&source.file)? != original_attributes
    {
        return Err(StageError::Changed);
    }
    set_file_times(&stage.file, original_times)?;
    set_file_attributes(&stage.file, original_attributes)?;
    stage.file.sync_all().map_err(|_| StageError::Io)?;
    if file_times(&source.file)? != original_times
        || file_times(&stage.file)? != original_times
        || file_attributes(&source.file)? != original_attributes
        || file_attributes(&stage.file)? != original_attributes
    {
        return Err(StageError::Changed);
    }
    Ok(CopyReceipt {
        size,
        hash: expected,
        times: original_times,
        attributes: original_attributes,
    })
}

pub(crate) fn verify_against_receipt(
    source: &mut SourceFile<'_>,
    staged: &mut SourceFile<'_>,
    receipt: &CopyReceipt,
    maximum: u64,
) -> Result<(), StageError> {
    if receipt.size > maximum {
        return Err(StageError::TooLarge);
    }
    if inspect(&source.file)? != receipt.size
        || inspect(&staged.file)? != receipt.size
        || hash_file(&mut source.file, maximum)? != (receipt.size, receipt.hash)
        || hash_file(&mut staged.file, maximum)? != (receipt.size, receipt.hash)
        || inspect(&source.file)? != receipt.size
        || inspect(&staged.file)? != receipt.size
        || file_times(&source.file)? != receipt.times
        || file_times(&staged.file)? != receipt.times
        || file_attributes(&source.file)? != receipt.attributes
        || file_attributes(&staged.file)? != receipt.attributes
    {
        return Err(StageError::Changed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leaf_guard::acquire_leaf_directory;
    use std::{fs, path::PathBuf};

    struct Fixture {
        root: PathBuf,
        source: PathBuf,
        stage: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("quota-stage-file-{}", uuid::Uuid::new_v4()));
            let source = root.join("source");
            let stage = root.join("stage");
            fs::create_dir(&root).unwrap();
            fs::create_dir(&source).unwrap();
            fs::create_dir(&stage).unwrap();
            Self {
                root,
                source,
                stage,
            }
        }
        fn cleanup(self, source_names: &[&str], stage_names: &[&str]) {
            for name in source_names {
                fs::remove_file(self.source.join(name)).unwrap();
            }
            for name in stage_names {
                fs::remove_file(self.stage.join(name)).unwrap();
            }
            fs::remove_dir(self.source).unwrap();
            fs::remove_dir(self.stage).unwrap();
            fs::remove_dir(self.root).unwrap();
        }
    }

    #[test]
    fn copies_and_verifies_content_without_overwriting_existing_files() {
        let fixture = Fixture::new();
        let name = OsStr::new("历史 with spaces.jsonl");
        let source_path = fixture.source.join(name);
        let payload: Vec<u8> = (0..150_000).map(|index| (index % 251) as u8).collect();
        fs::write(&source_path, &payload).unwrap();
        let source_parent = acquire_leaf_directory(&fixture.source).unwrap();
        let stage_parent = acquire_leaf_directory(&fixture.stage).unwrap();
        let mut source = open_source(&source_parent, name).unwrap();
        let mut stage = create_stage(&stage_parent, name).unwrap();
        let receipt = copy_verified(&mut source, &mut stage, payload.len() as u64).unwrap();
        assert_eq!(receipt.size(), payload.len() as u64);
        assert_eq!(receipt.sha256(), <[u8; 32]>::from(Sha256::digest(&payload)));
        assert!(fs::OpenOptions::new()
            .write(true)
            .open(&source_path)
            .is_err());
        assert!(fs::read(fixture.stage.join(name)).is_err());
        drop(stage);
        drop(source);
        assert!(create_stage(&stage_parent, name).is_err());
        assert_eq!(fs::read(fixture.stage.join(name)).unwrap(), payload);
        assert_eq!(fs::read(&source_path).unwrap(), payload);
        drop(stage_parent);
        drop(source_parent);
        fixture.cleanup(&["历史 with spaces.jsonl"], &["历史 with spaces.jsonl"]);
    }

    #[test]
    fn preserves_file_creation_and_modification_times_and_detects_later_change() {
        use std::os::windows::fs::FileTimesExt;
        use std::time::{Duration, UNIX_EPOCH};
        let fixture = Fixture::new();
        let source_path = fixture.source.join("sample");
        let staged_path = fixture.stage.join("sample");
        fs::write(&source_path, b"content").unwrap();
        let source_handle = fs::OpenOptions::new()
            .write(true)
            .open(&source_path)
            .unwrap();
        source_handle
            .set_times(
                std::fs::FileTimes::new()
                    .set_created(UNIX_EPOCH + Duration::from_secs(1_000_000_000))
                    .set_modified(UNIX_EPOCH + Duration::from_secs(1_100_000_000)),
            )
            .unwrap();
        drop(source_handle);
        let source_parent = acquire_leaf_directory(&fixture.source).unwrap();
        let stage_parent = acquire_leaf_directory(&fixture.stage).unwrap();
        let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
        let mut stage = create_stage(&stage_parent, OsStr::new("sample")).unwrap();
        let receipt = copy_verified(&mut source, &mut stage, 100).unwrap();
        drop(stage);
        drop(source);
        let before = fs::metadata(&source_path).unwrap();
        let copied = fs::metadata(&staged_path).unwrap();
        assert_eq!(before.created().unwrap(), copied.created().unwrap());
        assert_eq!(before.modified().unwrap(), copied.modified().unwrap());
        let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
        let mut staged = open_source(&stage_parent, OsStr::new("sample")).unwrap();
        verify_against_receipt(&mut source, &mut staged, &receipt, 100).unwrap();
        drop(staged);
        drop(source);
        let staged_handle = fs::OpenOptions::new()
            .write(true)
            .open(&staged_path)
            .unwrap();
        staged_handle
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(UNIX_EPOCH + Duration::from_secs(1_200_000_000)),
            )
            .unwrap();
        drop(staged_handle);
        let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
        let mut staged = open_source(&stage_parent, OsStr::new("sample")).unwrap();
        assert_eq!(
            verify_against_receipt(&mut source, &mut staged, &receipt, 100),
            Err(StageError::Changed)
        );
        drop(staged);
        drop(source);
        drop(stage_parent);
        drop(source_parent);
        fixture.cleanup(&["sample"], &["sample"]);
    }

    #[test]
    fn preserves_supported_file_attributes_and_detects_changes() {
        use std::os::windows::fs::OpenOptionsExt;
        fn set(path: &std::path::Path, attributes: u32) {
            let file = fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES.0)
                .open(path)
                .unwrap();
            set_file_attributes(&file, attributes).unwrap();
        }
        for attributes in [
            FILE_ATTRIBUTE_NORMAL.0,
            FILE_ATTRIBUTE_ARCHIVE.0 | FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_READONLY.0,
            FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0,
        ] {
            let fixture = Fixture::new();
            let source_path = fixture.source.join("sample");
            let staged_path = fixture.stage.join("sample");
            fs::write(&source_path, b"data").unwrap();
            set(&source_path, attributes);
            let source_parent = acquire_leaf_directory(&fixture.source).unwrap();
            let stage_parent = acquire_leaf_directory(&fixture.stage).unwrap();
            let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
            let mut stage = create_stage(&stage_parent, OsStr::new("sample")).unwrap();
            let receipt = copy_verified(&mut source, &mut stage, 100).unwrap();
            drop(stage);
            drop(source);
            use std::os::windows::fs::MetadataExt;
            assert_eq!(
                fs::metadata(&source_path).unwrap().file_attributes(),
                attributes
            );
            assert_eq!(
                fs::metadata(&staged_path).unwrap().file_attributes(),
                attributes
            );
            let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
            let mut staged = open_source(&stage_parent, OsStr::new("sample")).unwrap();
            verify_against_receipt(&mut source, &mut staged, &receipt, 100).unwrap();
            drop(staged);
            drop(source);
            let changed = if attributes == FILE_ATTRIBUTE_NORMAL.0 {
                FILE_ATTRIBUTE_HIDDEN.0
            } else {
                FILE_ATTRIBUTE_READONLY.0
            };
            set(&staged_path, changed);
            let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
            let mut staged = open_source(&stage_parent, OsStr::new("sample")).unwrap();
            assert_eq!(
                verify_against_receipt(&mut source, &mut staged, &receipt, 100),
                Err(StageError::Changed)
            );
            drop(staged);
            drop(source);
            set(&source_path, FILE_ATTRIBUTE_NORMAL.0);
            set(&staged_path, FILE_ATTRIBUTE_NORMAL.0);
            drop(stage_parent);
            drop(source_parent);
            fixture.cleanup(&["sample"], &["sample"]);
        }
    }

    #[test]
    fn unsupported_temporary_attribute_preserves_the_source_and_stage() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TEMPORARY;
        let fixture = Fixture::new();
        let source_path = fixture.source.join("sample");
        fs::write(&source_path, b"preserve me").unwrap();
        let handle = fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES.0)
            .open(&source_path)
            .unwrap();
        set_file_attributes(&handle, FILE_ATTRIBUTE_TEMPORARY.0).unwrap();
        drop(handle);
        let source_parent = acquire_leaf_directory(&fixture.source).unwrap();
        let stage_parent = acquire_leaf_directory(&fixture.stage).unwrap();
        let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
        let mut stage = create_stage(&stage_parent, OsStr::new("sample")).unwrap();
        assert!(matches!(
            copy_verified(&mut source, &mut stage, 100),
            Err(StageError::UnsupportedMetadata)
        ));
        drop(stage);
        drop(source);
        assert_eq!(fs::read(&source_path).unwrap(), b"preserve me");
        assert_eq!(fs::read(fixture.stage.join("sample")).unwrap(), b"");
        let handle = fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES.0)
            .open(&source_path)
            .unwrap();
        set_file_attributes(&handle, FILE_ATTRIBUTE_NORMAL.0).unwrap();
        drop(handle);
        drop(source_parent);
        drop(stage_parent);
        fixture.cleanup(&["sample"], &["sample"]);
    }

    #[test]
    fn refuses_size_limit_existing_destination_and_open_writer() {
        let fixture = Fixture::new();
        fs::write(fixture.source.join("sample"), b"abcde").unwrap();
        fs::write(fixture.stage.join("existing"), b"preserve").unwrap();
        let source_parent = acquire_leaf_directory(&fixture.source).unwrap();
        let stage_parent = acquire_leaf_directory(&fixture.stage).unwrap();
        let writer = fs::OpenOptions::new()
            .write(true)
            .open(fixture.source.join("sample"))
            .unwrap();
        assert!(open_source(&source_parent, OsStr::new("sample")).is_err());
        drop(writer);
        assert!(create_stage(&stage_parent, OsStr::new("existing")).is_err());
        let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
        let mut stage = create_stage(&stage_parent, OsStr::new("new")).unwrap();
        assert!(matches!(
            copy_verified(&mut source, &mut stage, 4),
            Err(StageError::TooLarge)
        ));
        assert!(matches!(
            copy_verified(&mut source, &mut stage, 100),
            Err(StageError::AlreadyAttempted)
        ));
        drop(stage);
        drop(source);
        assert_eq!(
            fs::read(fixture.stage.join("existing")).unwrap(),
            b"preserve"
        );
        assert_eq!(fs::read(fixture.stage.join("new")).unwrap(), b"");
        drop(stage_parent);
        drop(source_parent);
        fixture.cleanup(&["sample"], &["existing", "new"]);
    }

    #[test]
    fn refuses_named_streams_when_supported() {
        let fixture = Fixture::new();
        let source_path = fixture.source.join("sample");
        fs::write(&source_path, b"original").unwrap();
        let stream = PathBuf::from(format!("{}:extra", source_path.display()));
        let has_stream = fs::write(&stream, b"private stream").is_ok();
        let source_parent = acquire_leaf_directory(&fixture.source).unwrap();
        let stage_parent = acquire_leaf_directory(&fixture.stage).unwrap();
        if has_stream {
            assert!(matches!(
                open_source(&source_parent, OsStr::new("sample")),
                Err(StageError::UnsupportedMetadata)
            ));
            assert_eq!(fs::read(&stream).unwrap(), b"private stream");
        }
        drop(stage_parent);
        drop(source_parent);
        fixture.cleanup(&["sample"], &[]);
    }

    #[test]
    fn refuses_stream_added_after_source_open_when_supported() {
        let fixture = Fixture::new();
        let source_path = fixture.source.join("sample");
        fs::write(&source_path, b"original").unwrap();
        let stream = PathBuf::from(format!("{}:later", source_path.display()));
        let source_parent = acquire_leaf_directory(&fixture.source).unwrap();
        let stage_parent = acquire_leaf_directory(&fixture.stage).unwrap();
        let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
        let mut stage = create_stage(&stage_parent, OsStr::new("staged")).unwrap();
        if fs::write(&stream, b"late stream").is_ok() {
            assert!(matches!(
                copy_verified(&mut source, &mut stage, 100),
                Err(StageError::UnsupportedMetadata)
            ));
        }
        drop(stage);
        drop(source);
        assert_eq!(fs::read(fixture.stage.join("staged")).unwrap(), b"");
        drop(stage_parent);
        drop(source_parent);
        fixture.cleanup(&["sample"], &["staged"]);
    }

    #[test]
    fn copies_relative_to_retained_child_directories() {
        let fixture = Fixture::new();
        fs::write(fixture.source.join("sample"), b"nested content").unwrap();
        let root = acquire_leaf_directory(&fixture.root).unwrap();
        let source_dir = root.open_child(OsStr::new("source")).unwrap();
        let stage_dir = root.open_child(OsStr::new("stage")).unwrap();
        let mut source = open_source_in_child(&source_dir, OsStr::new("sample")).unwrap();
        let mut stage = create_stage_in_child(&stage_dir, OsStr::new("sample")).unwrap();
        let receipt = copy_verified(&mut source, &mut stage, 100).unwrap();
        assert_eq!(receipt.size(), 14);
        drop(stage);
        drop(source);
        drop(stage_dir);
        drop(source_dir);
        drop(root);
        assert_eq!(
            fs::read(fixture.stage.join("sample")).unwrap(),
            b"nested content"
        );
        fixture.cleanup(&["sample"], &["sample"]);
    }

    #[test]
    fn refuses_new_hardlink_before_copy_when_supported() {
        let fixture = Fixture::new();
        let source_path = fixture.source.join("sample");
        fs::write(&source_path, b"original").unwrap();
        let source_parent = acquire_leaf_directory(&fixture.source).unwrap();
        let stage_parent = acquire_leaf_directory(&fixture.stage).unwrap();
        let mut source = open_source(&source_parent, OsStr::new("sample")).unwrap();
        let mut stage = create_stage(&stage_parent, OsStr::new("staged")).unwrap();
        let alias = fixture.source.join("alias");
        let linked = fs::hard_link(&source_path, &alias).is_ok();
        if linked {
            assert!(matches!(
                copy_verified(&mut source, &mut stage, 100),
                Err(StageError::UnsupportedMetadata)
            ));
        }
        drop(stage);
        drop(source);
        if linked {
            fs::remove_file(alias).unwrap();
        }
        assert_eq!(fs::read(fixture.stage.join("staged")).unwrap(), b"");
        drop(stage_parent);
        drop(source_parent);
        fixture.cleanup(&["sample"], &["staged"]);
    }

    #[test]
    fn single_component_names_reject_traversal_streams_and_devices() {
        for name in [
            "", ".", "..", "a/b", "a\\b", "a:stream", "COM1.txt", "nul", "LPT².x", "bad.", "bad ",
        ] {
            assert!(valid_name(OsStr::new(name)).is_err());
        }
        assert!(valid_name(OsStr::new("目录 和 空格.json")).is_ok());
    }
}
