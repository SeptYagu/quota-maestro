//! Read-only proof of ownership by a legacy Windows Installer product.
//!
//! A negative result is deliberately `Unknown`: it does not prove that a
//! program is portable, nor does it cover products registered by another user.

use std::{fmt, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership {
    Msi,
    Unknown,
}

#[derive(Debug)]
pub struct Error {
    stage: &'static str,
    code: Option<u32>,
}

impl Error {
    fn at(stage: &'static str, code: u32) -> Self {
        Self {
            stage,
            code: Some(code),
        }
    }

    fn invalid(stage: &'static str) -> Self {
        Self { stage, code: None }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(f, "{} (Windows Installer error {code})", self.stage),
            None => f.write_str(self.stage),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(any(windows, test))]
fn legacy_file_name(name: &str) -> bool {
    name.rsplit('|')
        .next()
        .unwrap_or("")
        .eq_ignore_ascii_case("codex-usage-overlay.exe")
}

#[cfg(any(windows, test))]
fn ownership_from_matches(matches: usize) -> Result<Ownership, Error> {
    match matches {
        0 => Ok(Ownership::Unknown),
        1 => Ok(Ownership::Msi),
        _ => Err(Error::invalid(
            "Multiple MSI products claim this executable",
        )),
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::{legacy_file_name, ownership_from_matches, Error, Ownership};
    use std::{
        ffi::OsStr,
        fs::File,
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        path::{Path, PathBuf},
    };
    use windows::{
        core::{PCWSTR, PWSTR},
        Win32::{
            Foundation::HANDLE,
            Globalization::{CompareStringOrdinal, CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN},
            Storage::FileSystem::{FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO},
            System::ApplicationInstallationAndServicing::{
                MsiCloseHandle, MsiDatabaseOpenViewW, MsiEnumRelatedProductsW, MsiGetComponentPathW,
                MsiGetProductInfoW, MsiOpenDatabaseW, MsiRecordGetStringW, MsiViewExecute,
                MsiViewFetch, INSTALLSTATE_LOCAL, MSIDBOPEN_READONLY, MSIHANDLE,
            },
        },
    };

    const SUCCESS: u32 = 0;
    const NO_MORE_ITEMS: u32 = 259;
    const BUFFER_SIZE: usize = 32_768;
    const MAX_PRODUCTS: u32 = 4096;
    const UPGRADE_CODE: &str = "{11409595-8169-536D-B99D-59B7831A5755}";
    const QUERY: &str = "SELECT `File`.`FileName`, `Component`.`ComponentId` FROM `File`, `Component` WHERE `File`.`Component_` = `Component`.`Component`";

    struct Handle(MSIHANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            if self.0 .0 != 0 {
                unsafe {
                    MsiCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(Some(0)).collect()
    }

    // Both the path and the live object must match. A hard link with a
    // different installation path is not itself the registered component.
    // This is evidence only: paths and registrations can change afterwards.
    struct FileEvidence {
        path: PathBuf,
        _handle: File,
        volume: u64,
        id: [u8; 16],
    }

    impl FileEvidence {
        fn open(path: &Path) -> Result<Self, Error> {
            let path = std::fs::canonicalize(path)
                .map_err(|_| Error::invalid("Could not resolve executable path"))?;
            let handle = File::open(&path)
                .map_err(|_| Error::invalid("Could not open executable"))?;
            if !handle.metadata().map_err(|_| Error::invalid("Could not inspect executable"))?.is_file() {
                return Err(Error::invalid("Executable is not a file"));
            }
            let mut info = FILE_ID_INFO::default();
            unsafe {
                GetFileInformationByHandleEx(
                    HANDLE(handle.as_raw_handle()), FileIdInfo,
                    (&mut info as *mut FILE_ID_INFO).cast(),
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                )
            }.map_err(|_| Error::invalid("Could not verify executable file identity"))?;
            if info.FileId.Identifier == [0; 16] {
                return Err(Error::invalid("Executable file identity is unavailable"));
            }
            Ok(Self { path, _handle: handle, volume: info.VolumeSerialNumber, id: info.FileId.Identifier })
        }

        fn same_component(&self, other: &Self) -> Result<bool, Error> {
            let a: Vec<u16> = self.path.as_os_str().encode_wide().collect();
            let b: Vec<u16> = other.path.as_os_str().encode_wide().collect();
            if a.len() > i32::MAX as usize || b.len() > i32::MAX as usize {
                return Err(Error::invalid("Executable path is too long"));
            }
            let comparison = unsafe { CompareStringOrdinal(&a, &b, true) };
            if comparison == CSTR_LESS_THAN || comparison == CSTR_GREATER_THAN {
                return Ok(false);
            }
            if comparison != CSTR_EQUAL {
                return Err(Error::invalid("Could not compare executable paths"));
            }
            if self.volume != other.volume || self.id != other.id {
                return Err(Error::invalid("Executable changed during MSI inspection"));
            }
            Ok(true)
        }
    }

    fn text(buffer: &[u16], length: u32) -> Result<String, Error> {
        let units = buffer
            .get(..length as usize)
            .ok_or_else(|| Error::invalid("Invalid Installer string length"))?;
        String::from_utf16(units).map_err(|_| Error::invalid("Invalid Installer string"))
    }

    fn record_string(record: MSIHANDLE, field: u32) -> Result<String, Error> {
        let mut buffer = vec![0u16; BUFFER_SIZE];
        let mut length = (BUFFER_SIZE - 1) as u32;
        let code = unsafe {
            MsiRecordGetStringW(
                record,
                field,
                Some(PWSTR(buffer.as_mut_ptr())),
                Some(&mut length),
            )
        };
        if code != SUCCESS {
            return Err(Error::at("Could not read MSI record", code));
        }
        text(&buffer, length)
    }

    fn local_package(product: &[u16]) -> Result<String, Error> {
        let attribute = wide(OsStr::new("LocalPackage"));
        let mut buffer = vec![0u16; BUFFER_SIZE];
        let mut length = (BUFFER_SIZE - 1) as u32;
        let code = unsafe {
            MsiGetProductInfoW(
                PCWSTR(product.as_ptr()),
                PCWSTR(attribute.as_ptr()),
                Some(PWSTR(buffer.as_mut_ptr())),
                Some(&mut length),
            )
        };
        if code != SUCCESS {
            return Err(Error::at("Could not inspect installed MSI", code));
        }
        let value = text(&buffer, length)?;
        if value.is_empty() {
            return Err(Error::invalid("Installed MSI cache path is empty"));
        }
        Ok(value)
    }

    fn component_path(product: &[u16], component: &str) -> Result<String, Error> {
        let component = wide(OsStr::new(component));
        let mut buffer = vec![0u16; BUFFER_SIZE];
        let mut length = (BUFFER_SIZE - 1) as u32;
        let state = unsafe {
            MsiGetComponentPathW(
                PCWSTR(product.as_ptr()),
                PCWSTR(component.as_ptr()),
                Some(PWSTR(buffer.as_mut_ptr())),
                Some(&mut length),
            )
        };
        if state != INSTALLSTATE_LOCAL {
            return Err(Error::invalid(
                "MSI executable component is not locally resolvable",
            ));
        }
        text(&buffer, length)
    }

    fn matching_components(product: &[u16], target: &FileEvidence) -> Result<usize, Error> {
        let cache = local_package(product)?;
        let cache = wide(OsStr::new(&cache));
        let mut raw = MSIHANDLE(0);
        let code =
            unsafe { MsiOpenDatabaseW(PCWSTR(cache.as_ptr()), MSIDBOPEN_READONLY, &mut raw) };
        if code != SUCCESS {
            return Err(Error::at("Could not open cached MSI", code));
        }
        let database = Handle(raw);
        let query = wide(OsStr::new(QUERY));
        let mut raw_view = MSIHANDLE(0);
        let code =
            unsafe { MsiDatabaseOpenViewW(database.0, PCWSTR(query.as_ptr()), &mut raw_view) };
        if code != SUCCESS {
            return Err(Error::at("Could not inspect MSI components", code));
        }
        let view = Handle(raw_view);
        let code = unsafe { MsiViewExecute(view.0, MSIHANDLE(0)) };
        if code != SUCCESS {
            return Err(Error::at("Could not query MSI components", code));
        }
        let mut seen = 0usize;
        let mut matches = 0usize;
        loop {
            let mut raw_record = MSIHANDLE(0);
            let code = unsafe { MsiViewFetch(view.0, &mut raw_record) };
            if code == NO_MORE_ITEMS {
                break;
            }
            if code != SUCCESS {
                return Err(Error::at("Could not enumerate MSI components", code));
            }
            let record = Handle(raw_record);
            let name = record_string(record.0, 1)?;
            if !legacy_file_name(&name) {
                continue;
            }
            seen += 1;
            let component = record_string(record.0, 2)?;
            if component.is_empty() {
                return Err(Error::invalid("MSI executable component has no GUID"));
            }
            let path = component_path(product, &component)?;
            let component = FileEvidence::open(Path::new(&path))?;
            if target.same_component(&component)? {
                matches += 1;
            }
        }
        if seen == 0 {
            return Err(Error::invalid(
                "Installed MSI has no recognizable executable",
            ));
        }
        Ok(matches)
    }

    pub fn find(executable: &Path) -> Result<Ownership, Error> {
        let target = FileEvidence::open(executable)?;
        let upgrade = wide(OsStr::new(UPGRADE_CODE));
        let mut matches = 0usize;
        for index in 0..MAX_PRODUCTS {
            let mut product = [0u16; 39];
            let code = unsafe {
                MsiEnumRelatedProductsW(
                    PCWSTR(upgrade.as_ptr()),
                    None,
                    index,
                    PWSTR(product.as_mut_ptr()),
                )
            };
            if code == NO_MORE_ITEMS {
                return ownership_from_matches(matches);
            }
            if code != SUCCESS {
                return Err(Error::at(
                    "Could not enumerate installed MSI products",
                    code,
                ));
            }
            matches += matching_components(&product, &target)?;
        }
        Err(Error::invalid("Too many related MSI products"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{ffi::OsString, os::windows::ffi::OsStringExt, time::{SystemTime, UNIX_EPOCH}};

        #[test]
        fn component_matching_uses_exact_utf16_paths_and_live_file_identity() {
            let base = std::env::temp_dir().join(format!("msi-owner-evidence-{}-{}", std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
            std::fs::create_dir(&base).unwrap();
            let first = base.join("first.exe");
            let second = base.join("second.exe");
            let hardlink = base.join("hardlink.exe");
            std::fs::write(&first, b"first").unwrap();
            std::fs::write(&second, b"second").unwrap();
            std::fs::hard_link(&first, &hardlink).unwrap();
            let a = FileEvidence::open(&first).unwrap();
            let same = FileEvidence::open(&first).unwrap();
            let different = FileEvidence::open(&second).unwrap();
            let alias = FileEvidence::open(&hardlink).unwrap();
            assert!(a.same_component(&same).unwrap());
            assert!(!a.same_component(&different).unwrap());
            assert!(!a.same_component(&alias).unwrap());
            let changed = FileEvidence { path: a.path.clone(), _handle: different._handle.try_clone().unwrap(),
                volume: different.volume, id: different.id };
            assert!(a.same_component(&changed).is_err());
            let invalid_a = OsString::from_wide(&[0xd800]);
            let invalid_b = OsString::from_wide(&[0xd801]);
            assert_eq!(invalid_a.to_string_lossy(), invalid_b.to_string_lossy());
            let malformed_a = FileEvidence { path: invalid_a.into(), _handle: a._handle.try_clone().unwrap(), volume: a.volume, id: a.id };
            let malformed_b = FileEvidence { path: invalid_b.into(), _handle: a._handle.try_clone().unwrap(), volume: a.volume, id: a.id };
            assert!(!malformed_a.same_component(&malformed_b).unwrap());
            drop((a, same, different, alias, changed, malformed_a, malformed_b));
            std::fs::remove_file(hardlink).unwrap();
            std::fs::remove_file(second).unwrap();
            std::fs::remove_file(first).unwrap();
            std::fs::remove_dir(base).unwrap();
        }
    }
}

#[cfg(windows)]
pub fn find_legacy_msi_owner(executable: &Path) -> Result<Ownership, Error> {
    windows_impl::find(executable)
}

#[cfg(not(windows))]
pub fn find_legacy_msi_owner(_executable: &Path) -> Result<Ownership, Error> {
    Err(Error::invalid("Windows Installer is unavailable"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_legacy_executable_is_considered() {
        assert!(legacy_file_name("codex-usage-overlay.exe"));
        assert!(legacy_file_name("SHORT~1.EXE|Codex-Usage-Overlay.exe"));
        assert!(!legacy_file_name("codex-usage-overlay.exe.backup"));
        assert!(!legacy_file_name("codex-usage-updater.exe"));
    }

    #[test]
    fn absent_or_ambiguous_ownership_never_becomes_portable() {
        assert_eq!(ownership_from_matches(0).unwrap(), Ownership::Unknown);
        assert_eq!(ownership_from_matches(1).unwrap(), Ownership::Msi);
        assert!(ownership_from_matches(2).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn nonexistent_path_is_an_error() {
        let path = std::env::temp_dir().join(format!("missing-msi-owner-{}", std::process::id()));
        assert!(find_legacy_msi_owner(&path).is_err());
    }
}
