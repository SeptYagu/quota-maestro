//! Bounded, handle-relative directory inventory for migration experiments.
//!
//! No output authorizes a copy or publication. Enumeration can race changes;
//! callers still need trusted roots, ACLs, a complete writer barrier, file
//! metadata handling and recovery. Names may be private and must not be logged.

use crate::{
    leaf_guard::{LeafDirectoryLease, RelativeDirectoryLease},
    stage_file::{handle_times, valid_name, FileTimes},
};
use std::{collections::BTreeSet, ffi::OsString, os::windows::ffi::OsStringExt};
use windows::{
    core::HRESULT,
    Wdk::Storage::FileSystem::{
        FileDirectoryInformation, FileEaInformation, NtQueryDirectoryFile, NtQueryInformationFile,
        FILE_DIRECTORY_INFORMATION, FILE_EA_INFORMATION,
    },
    Win32::{
        Foundation::{ERROR_HANDLE_EOF, HANDLE, STATUS_NO_MORE_FILES},
        Storage::FileSystem::{
            FileIdInfo, FileStreamInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_SPARSE_FILE, FILE_ID_INFO,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 32;
const MAX_PATH_UNITS: usize = 4_000_000;
const MAX_COMPONENTS: usize = 1_000_000;
const MAX_PAGES_PER_DIRECTORY: usize = 100_000;
const BUFFER_BYTES: usize = 65_536;

#[derive(Clone, Copy)]
pub struct Limits {
    pub entries: usize,
    pub depth: usize,
    pub path_units: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InventoryError {
    InvalidLimits,
    Access,
    Unsupported,
    Malformed,
    Limit,
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

/// Path components are relative to the supplied root; they can contain user
/// information. No Debug implementation is provided to avoid accidental logs.
#[derive(Clone, PartialEq, Eq)]
pub struct TreeEntry {
    components: Vec<OsString>,
    kind: EntryKind,
    size: u64,
    attributes: u32,
    directory_id: Option<DirectoryIdentity>,
    directory_times: Option<FileTimes>,
}
impl TreeEntry {
    pub fn components(&self) -> &[OsString] {
        &self.components
    }
    pub fn kind(&self) -> EntryKind {
        self.kind
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub(crate) fn directory_times(&self) -> Option<FileTimes> {
        self.directory_times
    }
    pub(crate) fn attributes(&self) -> u32 {
        self.attributes
    }
}

#[derive(PartialEq, Eq)]
pub struct TreeInventory {
    entries: Vec<TreeEntry>,
    root_id: DirectoryIdentity,
    root_times: FileTimes,
    root_attributes: u32,
}
impl TreeInventory {
    pub fn entries(&self) -> &[TreeEntry] {
        &self.entries
    }
    pub(crate) fn root_times(&self) -> FileTimes {
        self.root_times
    }
    pub(crate) fn root_attributes(&self) -> u32 {
        self.root_attributes
    }
    pub(crate) fn root_identity(&self) -> crate::journal::StageIdentity {
        self.root_id.as_stage_identity()
    }
    /// Equality compares names, types, attributes, sizes and directory creation
    /// and modification times. It does not hash file content; equal-sized or
    /// reverted writes can go undetected.
    pub fn same_as(&self, other: &Self) -> bool {
        self == other
    }

    pub(crate) fn contains_directory(&self, id: DirectoryIdentity) -> bool {
        self.root_id == id
            || self
                .entries
                .iter()
                .any(|entry| entry.directory_id == Some(id))
    }

    /// Compare names, kinds and lengths only. This does not compare content,
    /// permissions, timestamps, attributes or file identity.
    pub(crate) fn same_layout(&self, other: &Self) -> bool {
        self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .zip(&other.entries)
                .all(|(left, right)| {
                    left.components == right.components
                        && left.kind == right.kind
                        && (left.kind == EntryKind::Directory || left.size == right.size)
                })
    }

    pub(crate) fn same_directory_metadata(&self, other: &Self) -> bool {
        self.root_times == other.root_times
            && self.root_attributes == other.root_attributes
            && self.same_layout(other)
            && self
                .entries
                .iter()
                .zip(&other.entries)
                .all(|(left, right)| {
                    left.kind != EntryKind::Directory
                        || (left.directory_times == right.directory_times
                            && left.attributes == right.attributes)
                })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DirectoryIdentity {
    volume: u64,
    id: [u8; 16],
}

impl DirectoryIdentity {
    pub(crate) fn as_stage_identity(self) -> crate::journal::StageIdentity {
        crate::journal::StageIdentity {
            volume: self.volume,
            id: self.id,
        }
    }
}

pub(crate) fn directory_identity(handle: HANDLE) -> Result<DirectoryIdentity, InventoryError> {
    let mut info = FILE_ID_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .map_err(|_| InventoryError::Unsupported)?;
    if info.FileId.Identifier == [0; 16] {
        return Err(InventoryError::Unsupported);
    }
    Ok(DirectoryIdentity {
        volume: info.VolumeSerialNumber,
        id: info.FileId.Identifier,
    })
}

pub(crate) fn directory_attributes(handle: HANDLE) -> Result<u32, InventoryError> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(|_| InventoryError::Access)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 || forbidden(info.dwFileAttributes) {
        return Err(InventoryError::Unsupported);
    }
    Ok(info.dwFileAttributes)
}

struct Item {
    name: OsString,
    kind: EntryKind,
    size: u64,
    attributes: u32,
}

fn forbidden(attributes: u32) -> bool {
    let bits = FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_ENCRYPTED
        | FILE_ATTRIBUTE_COMPRESSED
        | FILE_ATTRIBUTE_SPARSE_FILE
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    attributes & bits.0 != 0
}

fn check_directory(handle: HANDLE) -> Result<(), InventoryError> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(|_| InventoryError::Access)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 || forbidden(info.dwFileAttributes) {
        return Err(InventoryError::Unsupported);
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
        return Err(InventoryError::Unsupported);
    }
    let mut buffer = vec![0u64; BUFFER_BYTES / 8];
    match unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileStreamInfo,
            buffer.as_mut_ptr().cast(),
            BUFFER_BYTES as u32,
        )
    } {
        Err(error) if error.code() == HRESULT::from_win32(ERROR_HANDLE_EOF.0) => Ok(()),
        _ => Err(InventoryError::Unsupported),
    }
}

fn u32_at(bytes: &[u8], position: usize) -> Result<u32, InventoryError> {
    let end = position.checked_add(4).ok_or(InventoryError::Malformed)?;
    Ok(u32::from_le_bytes(
        bytes
            .get(position..end)
            .ok_or(InventoryError::Malformed)?
            .try_into()
            .map_err(|_| InventoryError::Malformed)?,
    ))
}

fn parse_batch(bytes: &[u8]) -> Result<Vec<Item>, InventoryError> {
    let header = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, FileName);
    let attributes_offset = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, FileAttributes);
    let name_length_offset = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, FileNameLength);
    let size_offset = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, EndOfFile);
    let mut result = Vec::new();
    let mut offset = 0usize;
    loop {
        if offset % 8 != 0 || bytes.len().saturating_sub(offset) < header {
            return Err(InventoryError::Malformed);
        }
        let next = u32_at(bytes, offset)? as usize;
        let name_len = u32_at(bytes, offset + name_length_offset)? as usize;
        let attributes = u32_at(bytes, offset + attributes_offset)?;
        let size_end = offset
            .checked_add(size_offset + 8)
            .ok_or(InventoryError::Malformed)?;
        let size = i64::from_le_bytes(
            bytes
                .get(offset + size_offset..size_end)
                .ok_or(InventoryError::Malformed)?
                .try_into()
                .map_err(|_| InventoryError::Malformed)?,
        );
        let end = if next == 0 {
            bytes.len()
        } else {
            if next % 8 != 0 || next < header {
                return Err(InventoryError::Malformed);
            }
            offset
                .checked_add(next)
                .filter(|end| *end <= bytes.len())
                .ok_or(InventoryError::Malformed)?
        };
        let start = offset
            .checked_add(header)
            .ok_or(InventoryError::Malformed)?;
        let name_end = start
            .checked_add(name_len)
            .filter(|end_name| *end_name <= end)
            .ok_or(InventoryError::Malformed)?;
        if name_len == 0 || name_len % 2 != 0 || size < 0 {
            return Err(InventoryError::Malformed);
        }
        let units: Vec<u16> = bytes[start..name_end]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        if units != [46] && units != [46, 46] {
            if forbidden(attributes) {
                return Err(InventoryError::Unsupported);
            }
            let name = OsString::from_wide(&units);
            valid_name(&name).map_err(|_| InventoryError::Unsupported)?;
            let kind = if attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                EntryKind::Directory
            } else {
                EntryKind::File
            };
            result.push(Item {
                name,
                kind,
                size: size as u64,
                attributes,
            });
        }
        if next == 0 {
            break;
        }
        offset = end;
    }
    Ok(result)
}

fn list(handle: HANDLE, cap: usize, name_units_cap: usize) -> Result<Vec<Item>, InventoryError> {
    use std::os::windows::ffi::OsStrExt;
    check_directory(handle)?;
    let mut items = Vec::new();
    let mut names = BTreeSet::new();
    let mut name_units = 0usize;
    let mut storage = vec![0u64; BUFFER_BYTES / 8];
    let mut done = false;
    for page in 0..MAX_PAGES_PER_DIRECTORY {
        let mut status = IO_STATUS_BLOCK::default();
        let result = unsafe {
            NtQueryDirectoryFile(
                handle,
                None,
                None,
                None,
                &mut status,
                storage.as_mut_ptr().cast(),
                BUFFER_BYTES as u32,
                FileDirectoryInformation,
                false,
                None,
                page == 0,
            )
        };
        if result == STATUS_NO_MORE_FILES {
            done = true;
            break;
        }
        if result.0 != 0 {
            return Err(InventoryError::Access);
        }
        if status.Information == 0 || status.Information > BUFFER_BYTES {
            return Err(InventoryError::Malformed);
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(storage.as_ptr().cast::<u8>(), status.Information)
        };
        for item in parse_batch(bytes)? {
            name_units = name_units
                .checked_add(item.name.encode_wide().count())
                .ok_or(InventoryError::Limit)?;
            if name_units > name_units_cap {
                return Err(InventoryError::Limit);
            }
            if !names.insert(item.name.clone()) {
                return Err(InventoryError::Changed);
            }
            if items.len() >= cap {
                return Err(InventoryError::Limit);
            }
            items.push(item);
        }
    }
    if !done {
        return Err(InventoryError::Limit);
    }
    check_directory(handle)?;
    items.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(items)
}

struct Collector {
    entries: Vec<TreeEntry>,
    path_units: usize,
    components: usize,
    limits: Limits,
    directories: BTreeSet<DirectoryIdentity>,
}
impl Collector {
    fn add(&mut self, prefix: &[OsString], item: &Item) -> Result<(), InventoryError> {
        use std::os::windows::ffi::OsStrExt;
        if self.entries.len() >= self.limits.entries || prefix.len() >= self.limits.depth {
            return Err(InventoryError::Limit);
        }
        let component_count = prefix.len().checked_add(1).ok_or(InventoryError::Limit)?;
        self.components = self
            .components
            .checked_add(component_count)
            .ok_or(InventoryError::Limit)?;
        if self.components > MAX_COMPONENTS {
            return Err(InventoryError::Limit);
        }
        let units = prefix
            .iter()
            .map(|part| part.encode_wide().count())
            .sum::<usize>()
            .checked_add(item.name.encode_wide().count())
            .ok_or(InventoryError::Limit)?;
        self.path_units = self
            .path_units
            .checked_add(units)
            .ok_or(InventoryError::Limit)?;
        if self.path_units > self.limits.path_units {
            return Err(InventoryError::Limit);
        }
        let mut components = prefix.to_vec();
        components.push(item.name.clone());
        self.entries.push(TreeEntry {
            components,
            kind: item.kind,
            size: item.size,
            attributes: item.attributes,
            directory_id: None,
            directory_times: None,
        });
        Ok(())
    }
}

fn visit_child(
    parent: &mut RelativeDirectoryLease<'_>,
    prefix: &mut Vec<OsString>,
    collector: &mut Collector,
) -> Result<(), InventoryError> {
    let items = list(
        parent.raw_directory_handle(),
        collector
            .limits
            .entries
            .saturating_sub(collector.entries.len()),
        collector
            .limits
            .path_units
            .saturating_sub(collector.path_units),
    )?;
    for item in items {
        collector.add(prefix, &item)?;
        if item.kind == EntryKind::Directory {
            let mut child = parent
                .open_child(&item.name)
                .map_err(|_| InventoryError::Changed)?;
            let id = directory_identity(child.raw_directory_handle())?;
            if !collector.directories.insert(id) {
                return Err(InventoryError::Changed);
            }
            let entry = collector
                .entries
                .last_mut()
                .ok_or(InventoryError::Malformed)?;
            entry.directory_id = Some(id);
            entry.directory_times = Some(
                handle_times(child.raw_directory_handle()).map_err(|_| InventoryError::Access)?,
            );
            prefix.push(item.name);
            visit_child(&mut child, prefix, collector)?;
            prefix.pop();
        }
    }
    check_directory(parent.raw_directory_handle())
}

/// Recursively enumerate a held root, preserving unknown file names and empty
/// directories. Unsupported metadata, access errors, and limits fail closed.
pub fn inventory_tree(
    root: &mut LeafDirectoryLease,
    limits: Limits,
) -> Result<TreeInventory, InventoryError> {
    if limits.entries == 0
        || limits.entries > MAX_ENTRIES
        || limits.depth == 0
        || limits.depth > MAX_DEPTH
        || limits.path_units == 0
        || limits.path_units > MAX_PATH_UNITS
    {
        return Err(InventoryError::InvalidLimits);
    }
    let root_id = directory_identity(root.raw_directory_handle())?;
    let root_times =
        handle_times(root.raw_directory_handle()).map_err(|_| InventoryError::Access)?;
    let root_attributes = directory_attributes(root.raw_directory_handle())?;
    let mut directories = BTreeSet::new();
    directories.insert(root_id);
    let mut collector = Collector {
        entries: Vec::new(),
        path_units: 0,
        components: 0,
        limits,
        directories,
    };
    let items = list(
        root.raw_directory_handle(),
        limits.entries,
        limits.path_units,
    )?;
    let mut prefix = Vec::new();
    for item in items {
        collector.add(&prefix, &item)?;
        if item.kind == EntryKind::Directory {
            let mut child = root
                .open_child(&item.name)
                .map_err(|_| InventoryError::Changed)?;
            let id = directory_identity(child.raw_directory_handle())?;
            if !collector.directories.insert(id) {
                return Err(InventoryError::Changed);
            }
            let entry = collector
                .entries
                .last_mut()
                .ok_or(InventoryError::Malformed)?;
            entry.directory_id = Some(id);
            entry.directory_times = Some(
                handle_times(child.raw_directory_handle()).map_err(|_| InventoryError::Access)?,
            );
            prefix.push(item.name);
            visit_child(&mut child, &mut prefix, &mut collector)?;
            prefix.pop();
        }
    }
    check_directory(root.raw_directory_handle())?;
    Ok(TreeInventory {
        entries: collector.entries,
        root_id,
        root_times,
        root_attributes,
    })
}

pub(crate) fn inventory_child_tree(
    root: &mut RelativeDirectoryLease<'_>,
    limits: Limits,
) -> Result<TreeInventory, InventoryError> {
    if limits.entries == 0
        || limits.entries > MAX_ENTRIES
        || limits.depth == 0
        || limits.depth > MAX_DEPTH
        || limits.path_units == 0
        || limits.path_units > MAX_PATH_UNITS
    {
        return Err(InventoryError::InvalidLimits);
    }
    let root_id = directory_identity(root.raw_directory_handle())?;
    let root_times =
        handle_times(root.raw_directory_handle()).map_err(|_| InventoryError::Access)?;
    let root_attributes = directory_attributes(root.raw_directory_handle())?;
    let mut directories = BTreeSet::new();
    directories.insert(root_id);
    let mut collector = Collector {
        entries: Vec::new(),
        path_units: 0,
        components: 0,
        limits,
        directories,
    };
    visit_child(root, &mut Vec::new(), &mut collector)?;
    Ok(TreeInventory {
        entries: collector.entries,
        root_id,
        root_times,
        root_attributes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leaf_guard::acquire_leaf_directory;
    use std::{ffi::OsStr, fs, path::PathBuf};

    fn root() -> PathBuf {
        let path = std::env::temp_dir().join(format!("quota-inventory-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        path
    }
    fn limits() -> Limits {
        Limits {
            entries: 1000,
            depth: 8,
            path_units: 100_000,
        }
    }

    #[test]
    fn detects_directory_time_changes_even_when_layout_is_unchanged() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::{Duration, UNIX_EPOCH};
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
        };

        let path = root();
        let nested = path.join("nested");
        fs::create_dir(&nested).unwrap();
        let mut lease = acquire_leaf_directory(&path).unwrap();
        let first = inventory_tree(&mut lease, limits()).unwrap();
        let handle = fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(&nested)
            .unwrap();
        handle
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000)),
            )
            .unwrap();
        drop(handle);
        let second = inventory_tree(&mut lease, limits()).unwrap();
        assert!(first.same_layout(&second));
        assert!(!first.same_as(&second));
        assert!(!first.same_directory_metadata(&second));
        drop(lease);
        fs::remove_dir(nested).unwrap();
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn includes_unknown_files_unicode_names_and_empty_directories() {
        let path = root();
        let nested = path.join("历史 空格");
        let empty = nested.join("empty");
        fs::create_dir(&nested).unwrap();
        fs::create_dir(&empty).unwrap();
        fs::write(path.join("unknown.bin"), b"abc").unwrap();
        fs::write(nested.join("opaque"), b"more").unwrap();
        let mut lease = acquire_leaf_directory(&path).unwrap();
        let inventory = inventory_tree(&mut lease, limits()).unwrap();
        assert_eq!(inventory.entries().len(), 4);
        assert!(inventory.entries().iter().any(|entry| entry.components()
            == [OsString::from("历史 空格"), OsString::from("empty")]
            && entry.kind() == EntryKind::Directory));
        assert!(inventory.entries().iter().any(|entry| entry.components()
            == [OsString::from("unknown.bin")]
            && entry.kind() == EntryKind::File
            && entry.size() == 3));
        assert!(inventory.same_as(&inventory_tree(&mut lease, limits()).unwrap()));
        fs::write(path.join("unknown.bin"), b"xyz").unwrap();
        assert!(inventory.same_as(&inventory_tree(&mut lease, limits()).unwrap()));
        fs::write(nested.join("new"), b"changed").unwrap();
        assert!(!inventory.same_as(&inventory_tree(&mut lease, limits()).unwrap()));
        assert!(matches!(
            inventory_tree(
                &mut lease,
                Limits {
                    entries: 2,
                    ..limits()
                }
            ),
            Err(InventoryError::Limit)
        ));
        assert!(matches!(
            inventory_tree(
                &mut lease,
                Limits {
                    depth: 1,
                    ..limits()
                }
            ),
            Err(InventoryError::Limit)
        ));
        assert!(matches!(
            inventory_tree(
                &mut lease,
                Limits {
                    path_units: 1,
                    ..limits()
                }
            ),
            Err(InventoryError::Limit)
        ));
        drop(lease);
        fs::remove_file(nested.join("new")).unwrap();
        fs::remove_file(nested.join("opaque")).unwrap();
        fs::remove_dir(empty).unwrap();
        fs::remove_dir(nested).unwrap();
        fs::remove_file(path.join("unknown.bin")).unwrap();
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn lists_all_pages_and_rejects_a_too_small_limit() {
        let path = root();
        let names: Vec<String> = (0..360)
            .map(|index| format!("{}-{index:03}", "a".repeat(180)))
            .collect();
        for name in &names {
            fs::write(path.join(name), b"x").unwrap();
        }
        let mut lease = acquire_leaf_directory(&path).unwrap();
        let snapshot = inventory_tree(&mut lease, limits()).unwrap();
        assert_eq!(snapshot.entries().len(), names.len());
        assert!(matches!(
            inventory_tree(
                &mut lease,
                Limits {
                    entries: 359,
                    ..limits()
                }
            ),
            Err(InventoryError::Limit)
        ));
        drop(lease);
        for name in &names {
            fs::remove_file(path.join(name)).unwrap();
        }
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn refuses_directory_stream_and_link_when_supported() {
        let path = root();
        let stream = PathBuf::from(format!("{}:extra", path.display()));
        if fs::write(&stream, b"private stream").is_ok() {
            let mut lease = acquire_leaf_directory(&path).unwrap();
            assert!(matches!(
                inventory_tree(&mut lease, limits()),
                Err(InventoryError::Unsupported)
            ));
            drop(lease);
            assert_eq!(fs::read(&stream).unwrap(), b"private stream");
            // Delete only the named stream created in this temporary fixture.
            fs::remove_file(&stream).unwrap();
        }
        let target = path.join("target");
        let link = path.join("link");
        fs::create_dir(&target).unwrap();
        if std::os::windows::fs::symlink_dir(&target, &link).is_ok() {
            let mut lease = acquire_leaf_directory(&path).unwrap();
            assert!(matches!(
                inventory_tree(&mut lease, limits()),
                Err(InventoryError::Unsupported)
            ));
            drop(lease);
            fs::remove_dir(link).unwrap();
        }
        fs::remove_dir(target).unwrap();
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn parser_rejects_truncated_records_and_unusable_names() {
        let header = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, FileName);
        assert!(parse_batch(&[]).is_err());
        let mut bytes = vec![0u8; header + 2];
        let length = std::mem::offset_of!(FILE_DIRECTORY_INFORMATION, FileNameLength);
        bytes[length..length + 4].copy_from_slice(&4u32.to_le_bytes());
        assert!(parse_batch(&bytes).is_err());
        bytes[length..length + 4].copy_from_slice(&2u32.to_le_bytes());
        bytes[header..header + 2].copy_from_slice(&u16::from(b':').to_le_bytes());
        assert!(parse_batch(&bytes).is_err());
        bytes[header..header + 2].copy_from_slice(&u16::from(b'x').to_le_bytes());
        assert_eq!(parse_batch(&bytes).unwrap().len(), 1);
        bytes[0..4].copy_from_slice(&7u32.to_le_bytes());
        assert!(parse_batch(&bytes).is_err());
        assert!(valid_name(OsStr::new("..")).is_err());
    }
}
