//! Read-only proof of ownership by a legacy Windows Installer product.
//!
//! A negative result is deliberately `Unknown`: it does not prove that a
//! program is portable, nor does it cover products registered by another user.

use std::{
    fmt,
    path::Path,
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, OnceLock},
    time::Duration,
};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortableUpdateRisk {
    DetectedMsi,
    Unavailable,
    Busy,
    Timeout,
}

impl fmt::Display for PortableUpdateRisk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DetectedMsi => "This program is registered as an MSI installation; the portable update was stopped. Keep the installation and seek recovery help.",
            Self::Unavailable => "Could not check MSI ownership; the portable update was stopped.",
            Self::Busy => "An MSI ownership check is still running; the portable update was stopped.",
            Self::Timeout => "The MSI ownership check timed out; the portable update was stopped.",
        })
    }
}
impl std::error::Error for PortableUpdateRisk {}

struct ProbeLease(Arc<AtomicBool>);
impl Drop for ProbeLease {
    fn drop(&mut self) { self.0.store(false, Ordering::Release); }
}

fn bounded_probe(
    busy: Arc<AtomicBool>, timeout: Duration,
    probe: impl FnOnce() -> Result<Ownership, ()> + Send + 'static,
) -> Result<Ownership, PortableUpdateRisk> {
    if busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return Err(PortableUpdateRisk::Busy);
    }
    let lease = ProbeLease(busy);
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new().name("msi-ownership-check".into()).spawn(move || {
        let _lease = lease;
        let _ = send.send(probe());
    }).map_err(|_| PortableUpdateRisk::Unavailable)?;
    match receive.recv_timeout(timeout) {
        Ok(Ok(owner)) => Ok(owner),
        Ok(Err(())) | Err(mpsc::RecvTimeoutError::Disconnected) => Err(PortableUpdateRisk::Unavailable),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(PortableUpdateRisk::Timeout),
    }
}

/// Detect and stop the known MSI-as-portable case. `Unknown` is deliberately
/// not evidence that a program is portable; older update heuristics remain
/// unsafe until a complete installation identity contract is available.
pub fn reject_detected_msi_for_portable_update(executable: &Path) -> Result<(), PortableUpdateRisk> {
    static BUSY: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    let path = executable.to_path_buf();
    let owner = bounded_probe(BUSY.get_or_init(|| Arc::new(AtomicBool::new(false))).clone(),
        Duration::from_secs(5), move || find_legacy_msi_owner(&path).map_err(|_| ()))?;
    reject_known_msi(owner)
}

fn reject_known_msi(owner: Ownership) -> Result<(), PortableUpdateRisk> {
    match owner {
        Ownership::Msi => Err(PortableUpdateRisk::DetectedMsi),
        Ownership::Unknown => Ok(()),
    }
}

#[cfg(any(windows, test))]
fn legacy_file_name(name: &str) -> bool {
    let name = name.rsplit('|').next().unwrap_or("");
    name.eq_ignore_ascii_case("codex-usage-overlay.exe")
        || name.eq_ignore_ascii_case("QuotaMaestro.exe")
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
        core::{PCSTR, PCWSTR, PWSTR},
        Win32::{
            Foundation::{FreeLibrary, HANDLE, HMODULE},
            Globalization::{CompareStringOrdinal, CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN},
            Storage::FileSystem::{FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO},
            System::{
                ApplicationInstallationAndServicing::{INSTALLSTATE, INSTALLSTATE_LOCAL, MSIDBOPEN_READONLY, MSIHANDLE},
                LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
            },
        },
    };

    const SUCCESS: u32 = 0;
    const NO_MORE_ITEMS: u32 = 259;
    const BUFFER_SIZE: usize = 32_768;
    const MAX_PRODUCTS: u32 = 4096;
    const UPGRADE_CODE: &str = "{11409595-8169-536D-B99D-59B7831A5755}";
    const QUERY: &str = "SELECT `File`.`FileName`, `Component`.`ComponentId` FROM `File`, `Component` WHERE `File`.`Component_` = `Component`.`Component`";

    struct Module(HMODULE);
    impl Drop for Module {
        fn drop(&mut self) { let _ = unsafe { FreeLibrary(self.0) }; }
    }

    // Avoid forcing MSI into process startup. Resolve only the system copy
    // and hold it until every MSI handle has closed.
    struct MsiApi {
        _module: Module,
        close: unsafe extern "system" fn(MSIHANDLE) -> u32,
        database_open_view: unsafe extern "system" fn(MSIHANDLE, PCWSTR, *mut MSIHANDLE) -> u32,
        enum_related: unsafe extern "system" fn(PCWSTR, u32, u32, PWSTR) -> u32,
        component_path: unsafe extern "system" fn(PCWSTR, PCWSTR, PWSTR, *mut u32) -> INSTALLSTATE,
        product_info: unsafe extern "system" fn(PCWSTR, PCWSTR, PWSTR, *mut u32) -> u32,
        open_database: unsafe extern "system" fn(PCWSTR, PCWSTR, *mut MSIHANDLE) -> u32,
        record_string: unsafe extern "system" fn(MSIHANDLE, u32, PWSTR, *mut u32) -> u32,
        view_close: unsafe extern "system" fn(MSIHANDLE) -> u32,
        view_execute: unsafe extern "system" fn(MSIHANDLE, MSIHANDLE) -> u32,
        view_fetch: unsafe extern "system" fn(MSIHANDLE, *mut MSIHANDLE) -> u32,
    }
    impl MsiApi {
        fn load() -> Result<Self, Error> {
            let module = Module(unsafe { LoadLibraryExW(windows::core::w!("msi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .map_err(|_| Error::invalid("Could not load system Windows Installer"))?);
            macro_rules! resolve {
                ($name:literal, $kind:ty) => {{
                    let address = unsafe { GetProcAddress(module.0, PCSTR(concat!($name, "\0").as_ptr())) }
                        .ok_or_else(|| Error::invalid("Windows Installer entry point is unavailable"))?;
                    unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $kind>(address) }
                }};
            }
            Ok(Self {
                close: resolve!("MsiCloseHandle", unsafe extern "system" fn(MSIHANDLE) -> u32),
                database_open_view: resolve!("MsiDatabaseOpenViewW", unsafe extern "system" fn(MSIHANDLE, PCWSTR, *mut MSIHANDLE) -> u32),
                enum_related: resolve!("MsiEnumRelatedProductsW", unsafe extern "system" fn(PCWSTR, u32, u32, PWSTR) -> u32),
                component_path: resolve!("MsiGetComponentPathW", unsafe extern "system" fn(PCWSTR, PCWSTR, PWSTR, *mut u32) -> INSTALLSTATE),
                product_info: resolve!("MsiGetProductInfoW", unsafe extern "system" fn(PCWSTR, PCWSTR, PWSTR, *mut u32) -> u32),
                open_database: resolve!("MsiOpenDatabaseW", unsafe extern "system" fn(PCWSTR, PCWSTR, *mut MSIHANDLE) -> u32),
                record_string: resolve!("MsiRecordGetStringW", unsafe extern "system" fn(MSIHANDLE, u32, PWSTR, *mut u32) -> u32),
                view_close: resolve!("MsiViewClose", unsafe extern "system" fn(MSIHANDLE) -> u32),
                view_execute: resolve!("MsiViewExecute", unsafe extern "system" fn(MSIHANDLE, MSIHANDLE) -> u32),
                view_fetch: resolve!("MsiViewFetch", unsafe extern "system" fn(MSIHANDLE, *mut MSIHANDLE) -> u32),
                _module: module,
            })
        }
    }

    struct Handle<'a>(MSIHANDLE, &'a MsiApi);

    impl Drop for Handle<'_> {
        fn drop(&mut self) {
            if self.0 .0 != 0 {
                unsafe {
                    (self.1.close)(self.0);
                }
            }
        }
    }

    struct ViewHandle<'a>(Handle<'a>);

    impl Drop for ViewHandle<'_> {
        fn drop(&mut self) {
            let Handle(view, api) = &self.0;
            unsafe { (api.view_close)(*view); }
            // Handle closes the MSI handle after the view is closed.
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

    fn record_string(api: &MsiApi, record: MSIHANDLE, field: u32) -> Result<String, Error> {
        let mut buffer = vec![0u16; BUFFER_SIZE];
        let mut length = (BUFFER_SIZE - 1) as u32;
        let code = unsafe {
            (api.record_string)(
                record,
                field,
                PWSTR(buffer.as_mut_ptr()),
                &mut length,
            )
        };
        if code != SUCCESS {
            return Err(Error::at("Could not read MSI record", code));
        }
        text(&buffer, length)
    }

    fn local_package(api: &MsiApi, product: &[u16]) -> Result<String, Error> {
        let attribute = wide(OsStr::new("LocalPackage"));
        let mut buffer = vec![0u16; BUFFER_SIZE];
        let mut length = (BUFFER_SIZE - 1) as u32;
        let code = unsafe {
            (api.product_info)(
                PCWSTR(product.as_ptr()),
                PCWSTR(attribute.as_ptr()),
                PWSTR(buffer.as_mut_ptr()),
                &mut length,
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

    fn component_path(api: &MsiApi, product: &[u16], component: &str) -> Result<String, Error> {
        let component = wide(OsStr::new(component));
        let mut buffer = vec![0u16; BUFFER_SIZE];
        let mut length = (BUFFER_SIZE - 1) as u32;
        let state = unsafe {
            (api.component_path)(
                PCWSTR(product.as_ptr()),
                PCWSTR(component.as_ptr()),
                PWSTR(buffer.as_mut_ptr()),
                &mut length,
            )
        };
        if state != INSTALLSTATE_LOCAL {
            return Err(Error::invalid(
                "MSI executable component is not locally resolvable",
            ));
        }
        text(&buffer, length)
    }

    fn matching_components(api: &MsiApi, product: &[u16], target: &FileEvidence) -> Result<usize, Error> {
        let cache = local_package(api, product)?;
        let cache = wide(OsStr::new(&cache));
        let mut raw = MSIHANDLE(0);
        let code =
            unsafe { (api.open_database)(PCWSTR(cache.as_ptr()), MSIDBOPEN_READONLY, &mut raw) };
        if code != SUCCESS {
            return Err(Error::at("Could not open cached MSI", code));
        }
        let database = Handle(raw, api);
        let query = wide(OsStr::new(QUERY));
        let mut raw_view = MSIHANDLE(0);
        let code =
            unsafe { (api.database_open_view)(database.0, PCWSTR(query.as_ptr()), &mut raw_view) };
        if code != SUCCESS {
            return Err(Error::at("Could not inspect MSI components", code));
        }
        let handle = Handle(raw_view, api);
        let code = unsafe { (api.view_execute)(raw_view, MSIHANDLE(0)) };
        if code != SUCCESS {
            return Err(Error::at("Could not query MSI components", code));
        }
        let _view = ViewHandle(handle);
        let mut seen = 0usize;
        let mut matches = 0usize;
        loop {
            let mut raw_record = MSIHANDLE(0);
            let code = unsafe { (api.view_fetch)(raw_view, &mut raw_record) };
            if code == NO_MORE_ITEMS {
                break;
            }
            if code != SUCCESS {
                return Err(Error::at("Could not enumerate MSI components", code));
            }
            let record = Handle(raw_record, api);
            let name = record_string(api, record.0, 1)?;
            if !legacy_file_name(&name) {
                continue;
            }
            seen += 1;
            let component = record_string(api, record.0, 2)?;
            if component.is_empty() {
                return Err(Error::invalid("MSI executable component has no GUID"));
            }
            let path = component_path(api, product, &component)?;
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
        let api = MsiApi::load()?;
        let upgrade = wide(OsStr::new(UPGRADE_CODE));
        find_products(
            executable,
            |index, product| unsafe {
                (api.enum_related)(PCWSTR(upgrade.as_ptr()), 0, index, PWSTR(product.as_mut_ptr()))
            },
            |product, target| matching_components(&api, product, target),
        )
    }

    fn find_products(
        executable: &Path,
        enumerate: impl Fn(u32, &mut [u16; 39]) -> u32,
        matching: impl Fn(&[u16], &FileEvidence) -> Result<usize, Error>,
    ) -> Result<Ownership, Error> {
        let mut target = None;
        let mut matches = 0usize;
        for index in 0..MAX_PRODUCTS {
            let mut product = [0u16; 39];
            let code = enumerate(index, &mut product);
            if code == NO_MORE_ITEMS {
                return ownership_from_matches(matches);
            }
            if code != SUCCESS {
                return Err(Error::at(
                    "Could not enumerate installed MSI products",
                    code,
                ));
            }
            if product[38] != 0 {
                return Err(Error::invalid("MSI product code is not null-terminated"));
            }
            if target.is_none() {
                target = Some(FileEvidence::open(executable)?);
            }
            matches += matching(&product, target.as_ref().expect("file evidence was initialized"))?;
        }
        Err(Error::invalid("Too many related MSI products"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{ffi::OsString, os::windows::ffi::OsStringExt, time::{SystemTime, UNIX_EPOCH}};

        #[test]
        fn no_related_products_does_not_open_the_executable() {
            let missing = Path::new("missing-portable-executable");
            let owner = find_products(missing, |index, _| {
                assert_eq!(index, 0);
                NO_MORE_ITEMS
            }, |_, _| panic!("there is no MSI product to inspect")).unwrap();
            assert_eq!(owner, Ownership::Unknown);

            assert!(find_products(missing, |_, _| SUCCESS, |_, _| {
                panic!("the related product should first require live file evidence")
            }).is_err());
        }

        #[test]
        fn system_installer_entry_points_can_be_loaded_and_released() {
            let _api = MsiApi::load().unwrap();
        }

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
    fn known_msi_executables_are_matched() {
        assert!(legacy_file_name("codex-usage-overlay.exe"));
        assert!(legacy_file_name("SHORT~1.EXE|Codex-Usage-Overlay.exe"));
        assert!(legacy_file_name("QuotaMaestro.exe"));
        assert!(legacy_file_name("SHORT~1.EXE|QuotaMaestro.exe"));
        assert!(!legacy_file_name("codex-usage-overlay.exe.backup"));
        assert!(!legacy_file_name("codex-usage-updater.exe"));
    }

    #[test]
    fn absent_or_ambiguous_ownership_never_becomes_portable() {
        assert_eq!(ownership_from_matches(0).unwrap(), Ownership::Unknown);
        assert_eq!(ownership_from_matches(1).unwrap(), Ownership::Msi);
        assert!(ownership_from_matches(2).is_err());
    }

    #[test]
    fn portable_guard_stops_known_msi_but_unknown_is_not_a_portability_proof() {
        assert_eq!(reject_known_msi(Ownership::Msi), Err(PortableUpdateRisk::DetectedMsi));
        assert!(reject_known_msi(Ownership::Unknown).is_ok());
        assert_eq!(bounded_probe(Arc::new(AtomicBool::new(false)), Duration::from_secs(1), || Err(())),
            Err(PortableUpdateRisk::Unavailable));
    }

    #[test]
    fn timeout_does_not_start_duplicate_stuck_probes() {
        let busy = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let result = bounded_probe(busy.clone(), Duration::from_millis(200), move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(Ownership::Unknown)
        });
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(result, Err(PortableUpdateRisk::Timeout));
        assert_eq!(bounded_probe(busy.clone(), Duration::from_secs(1), || Ok(Ownership::Unknown)),
            Err(PortableUpdateRisk::Busy));
        release_tx.send(()).unwrap();
        let started = std::time::Instant::now();
        while busy.load(Ordering::Acquire) && started.elapsed() < Duration::from_secs(2) {
            std::thread::yield_now();
        }
        assert!(!busy.load(Ordering::Acquire));
        assert_eq!(bounded_probe(busy, Duration::from_secs(1), || Ok(Ownership::Unknown)), Ok(Ownership::Unknown));
    }

}
