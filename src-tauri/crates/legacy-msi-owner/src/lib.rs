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
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path};
    use windows::{
        core::{PCWSTR, PWSTR},
        Win32::System::ApplicationInstallationAndServicing::{
            MsiCloseHandle, MsiDatabaseOpenViewW, MsiEnumRelatedProductsW, MsiGetComponentPathW,
            MsiGetProductInfoW, MsiOpenDatabaseW, MsiRecordGetStringW, MsiViewExecute,
            MsiViewFetch, INSTALLSTATE_LOCAL, MSIDBOPEN_READONLY, MSIHANDLE,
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

    fn matching_components(product: &[u16], target: &Path) -> Result<usize, Error> {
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
            let resolved = std::fs::canonicalize(&path)
                .map_err(|_| Error::invalid("Could not resolve MSI executable path"))?;
            if resolved
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&target.as_os_str().to_string_lossy())
            {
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
        let target = std::fs::canonicalize(executable)
            .map_err(|_| Error::invalid("Could not resolve executable"))?;
        if !target.is_file() {
            return Err(Error::invalid("Executable is not a file"));
        }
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
