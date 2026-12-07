//! Finds every installed `agy` CLI and picks the one quota probes run.
//!
//! Every copy shares one sign-in and one data folder, and quota is measured on
//! Google's side, so the choice only decides whether a probe works and which
//! CLI features exist. The newest copy that runs the probe wins; a path set in
//! Settings overrides the search. Candidates are listed afresh on each call,
//! which costs a few file checks; versions are cached until the file changes.
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Running accounts side by side needs agy's per-profile token files.
pub const PROFILES_MIN_VERSION: Version = Version(1, 5, 16);
/// The Antigravity IDE keeps this copy current and describes it in a sidecar.
const IDE_SIDECAR: &str = "agy.version.json";
/// Present while the IDE replaces its copy.
const IDE_INSTALL_LOCK: &str = ".agy-install.lock";
const IDE_STAGED_SUFFIX: &str = ".next";
/// The IDE treats a sidecar as current within this much of the file's mtime.
const SIDECAR_MTIME_TOLERANCE_MS: f64 = 2_000.0;
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// Reads `1.5.20` from `agy --version` output or a sidecar; a trailing
    /// label such as `-beta` is ignored.
    pub fn parse(text: &str) -> Option<Self> {
        let first = text.lines().next()?.trim();
        let core = first.trim_start_matches(['v', 'V']).split(|c: char| !(c.is_ascii_digit() || c == '.')).next()?;
        let mut parts = core.split('.').map(|part| part.parse::<u32>().ok());
        let version = Version(parts.next()??, parts.next()??, parts.next().flatten().unwrap_or(0));
        Some(version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Where a copy was found. Earlier variants win a version tie after PATH order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    /// The path set in Settings.
    Setting,
    /// `~/.gemini/bin`, kept current by the Antigravity IDE.
    Ide,
    /// A folder on `PATH`.
    Path,
    /// A known install folder that is not on `PATH`.
    Known,
    /// The overlay's private, explicitly installed and verified copy.
    Managed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installation {
    pub path: String,
    pub origin: Origin,
    pub version: Option<String>,
    /// It rejected the probe's flags, so it is skipped until the file changes.
    pub incompatible: bool,
    /// The IDE is replacing it; another copy is used meanwhile.
    pub updating: bool,
    pub chosen: bool,
}

/// What Settings shows about the installed CLIs.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovery {
    pub installations: Vec<Installation>,
    pub chosen_path: Option<String>,
    pub chosen_version: Option<String>,
    /// The chosen copy can keep per-account sign-ins (1.5.16 or newer).
    pub supports_profiles: bool,
    /// A path is set in Settings but no file is there.
    pub setting_missing: bool,
    /// Copies to try, best first.
    #[serde(skip)]
    pub order: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    path: PathBuf,
    origin: Origin,
    /// Position of its folder on `PATH`.
    path_rank: Option<usize>,
}

/// Every place an `agy` CLI may be installed, best-known first; missing
/// files are dropped later. The winget package folder, the IDE's staged
/// `.next` file and its `.old.*` backups are never candidates.
fn candidates(path_dirs: &[PathBuf], local_app_data: Option<&Path>, home: Option<&Path>) -> Vec<Candidate> {
    let names: &[&str] = if cfg!(windows) { &["agy.exe", "agy.cmd"] } else { &["agy"] };
    let mut found = Vec::new();
    let mut push = |dir: &Path, origin: Origin, path_rank: Option<usize>| {
        for name in names {
            found.push(Candidate { path: dir.join(name), origin, path_rank });
        }
    };
    if let Some(home) = home {
        push(&home.join(".gemini").join("bin"), Origin::Ide, None);
    }
    for (rank, dir) in path_dirs.iter().enumerate() {
        push(dir, Origin::Path, Some(rank));
    }
    if cfg!(windows) {
        if let Some(local) = local_app_data {
            // The official installer's folder, used before a new PATH reaches other processes.
            push(&local.join("agy").join("bin"), Origin::Known, None);
            push(&local.join("Microsoft").join("WinGet").join("Links"), Origin::Known, None);
            push(&local.join("Programs").join("Antigravity").join("bin"), Origin::Known, None);
        }
    }
    if let Some(home) = home {
        push(&home.join(".local").join("bin"), Origin::Known, None);
    }
    #[cfg(windows)]
    if let Some(local) = local_app_data {
        let path = super::cli_setup::managed_path(local);
        found.push(Candidate { path, origin: Origin::Managed, path_rank: None });
    }
    dedupe(found)
}

/// One entry per file: the IDE label beats PATH, and PATH keeps its rank.
fn dedupe(found: Vec<Candidate>) -> Vec<Candidate> {
    let mut merged: Vec<Candidate> = Vec::new();
    for candidate in found {
        let key = path_key(&candidate.path);
        if let Some(existing) = merged.iter_mut().find(|c| path_key(&c.path) == key) {
            existing.origin = existing.origin.min(candidate.origin);
            existing.path_rank = match (existing.path_rank, candidate.path_rank) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        } else {
            merged.push(candidate);
        }
    }
    merged
}

fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let text = text.trim_end_matches('\\');
    if cfg!(windows) { text.to_lowercase() } else { text.to_string() }
}

/// What the order needs to know about one copy.
#[derive(Debug, Clone, PartialEq)]
struct Ranked {
    origin: Origin,
    path_rank: Option<usize>,
    version: Option<Version>,
    incompatible: bool,
    updating: bool,
}

/// Indices of the copies to try, best first: newest version, then PATH order,
/// then where it was found. Skip copies that are incompatible or being updated.
fn order(ranked: &[Ranked]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..ranked.len()).filter(|&i| !ranked[i].incompatible && !ranked[i].updating).collect();
    indices.sort_by(|&a, &b| {
        let (a, b) = (&ranked[a], &ranked[b]);
        b.version.cmp(&a.version)
            .then(a.path_rank.unwrap_or(usize::MAX).cmp(&b.path_rank.unwrap_or(usize::MAX)))
            .then(a.origin.cmp(&b.origin))
    });
    indices
}

/// What is known about one file while it stays unchanged.
#[derive(Debug, Clone)]
struct Facts {
    len: u64,
    modified: Option<SystemTime>,
    version: Option<Version>,
    incompatible: bool,
}

static FACTS: LazyLock<Mutex<HashMap<String, Facts>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn facts(path: &Path, updating: bool) -> Option<Facts> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let (len, modified) = (meta.len(), meta.modified().ok());
    let key = path_key(path);
    if let Some(known) = FACTS.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
        if known.len == len && known.modified == modified {
            return Some(known.clone());
        }
    }
    #[cfg(windows)]
    let managed = dirs::data_local_dir().is_some_and(|local| {
        path_key(path) == path_key(&super::cli_setup::managed_path(&local))
    });
    #[cfg(not(windows))]
    let managed = false;
    #[cfg(windows)]
    if managed && !super::cli_setup::google_signed(path) { return None; }
    let sidecar = (!managed).then(|| sidecar_version(path, len, modified)).flatten();
    if updating {
        return Some(Facts { len, modified, version: sidecar, incompatible: false });
    }
    let version = sidecar.or_else(|| command_version(path));
    let fresh = Facts { len, modified, version, incompatible: false };
    FACTS.lock().unwrap_or_else(|p| p.into_inner()).insert(key, fresh.clone());
    Some(fresh)
}

/// Remembers that this copy rejected the probe's flags, until it changes.
pub fn mark_incompatible(path: &Path) {
    if let Some(known) = FACTS.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&path_key(path)) {
        known.incompatible = true;
    }
}

pub fn is_incompatible(path: &Path) -> bool {
    FACTS.lock().unwrap_or_else(|p| p.into_inner()).get(&path_key(path)).is_some_and(|f| f.incompatible)
}

/// The IDE's `agy.version.json`, trusted only while it still describes the
/// file next to it, as the IDE itself checks.
fn sidecar_version(path: &Path, len: u64, modified: Option<SystemTime>) -> Option<Version> {
    let raw = std::fs::read_to_string(path.with_file_name(IDE_SIDECAR)).ok()?;
    let sidecar: serde_json::Value = serde_json::from_str(&raw).ok()?;
    sidecar_matches(&sidecar, len, modified)
}

fn sidecar_matches(sidecar: &serde_json::Value, len: u64, modified: Option<SystemTime>) -> Option<Version> {
    if sidecar.get("schemaVersion")?.as_u64()? != 1 || sidecar.get("size")?.as_u64()? != len {
        return None;
    }
    let modified_ms = modified?.duration_since(UNIX_EPOCH).ok()?.as_secs_f64() * 1000.0;
    if (sidecar.get("mtimeMs")?.as_f64()? - modified_ms).abs() > SIDECAR_MTIME_TOLERANCE_MS {
        return None;
    }
    Version::parse(sidecar.get("version")?.as_str()?)
}

/// `agy --version`, bounded and without a console window or self-update.
fn command_version(path: &Path) -> Option<Version> {
    let mut command = std::process::Command::new(std::path::absolute(path).ok()?);
    command
        .arg("--version")
        .current_dir(std::env::temp_dir())
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().ok()?;
    let started = Instant::now();
    #[cfg(windows)]
    let mut tree = {
        use std::os::windows::io::AsRawHandle;
        super::live::ProcessTreeGuard::attach_handle(child.as_raw_handle())
    };
    let mut stdout = child.stdout.take()?;
    let (sender, output) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        use std::io::Read;
        let mut bytes = Vec::new();
        let result = (&mut stdout).take(64 * 1024).read_to_end(&mut bytes)
            .and_then(|_| std::io::copy(&mut stdout, &mut std::io::sink()))
            .map(|_| bytes);
        let _ = sender.send(result);
    });
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if started.elapsed() < VERSION_TIMEOUT => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let bytes = output.recv_timeout(VERSION_TIMEOUT.saturating_sub(started.elapsed())).ok()?.ok()?;
    #[cfg(windows)]
    if let Some(tree) = tree.as_mut() {
        tree.disarm();
    }
    Version::parse(&String::from_utf8_lossy(&bytes))
}

fn updating(path: &Path) -> bool {
    let mut staged = path.as_os_str().to_os_string();
    staged.push(IDE_STAGED_SUFFIX);
    path.with_file_name(IDE_INSTALL_LOCK).exists() || Path::new(&staged).exists()
}

/// Lists the installed copies and picks the one to run. A path set in
/// Settings is the only candidate while it is set.
pub fn discover(setting: &str) -> Discovery {
    let setting = setting.trim();
    if !setting.is_empty() {
        let path = PathBuf::from(setting);
        let updating = updating(&path);
        let Some(facts) = facts(&path, updating) else {
            return Discovery { setting_missing: true, ..Default::default() };
        };
        let chosen = !facts.incompatible && !updating;
        let version = facts.version.map(|v| v.to_string());
        return Discovery {
            installations: vec![Installation {
                path: setting.to_string(),
                origin: Origin::Setting,
                version: version.clone(),
                incompatible: facts.incompatible,
                updating,
                chosen,
            }],
            chosen_path: chosen.then(|| setting.to_string()),
            supports_profiles: chosen && facts.version.is_some_and(|v| v >= PROFILES_MIN_VERSION),
            chosen_version: if chosen { version } else { None },
            setting_missing: false,
            order: if chosen { vec![path] } else { Vec::new() },
        };
    }

    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let home = dirs::home_dir();
    let present: Vec<_> = candidates(&path_dirs, local.as_deref(), home.as_deref())
        .into_iter()
        .filter_map(|candidate| {
            let updating = updating(&candidate.path);
            facts(&candidate.path, updating).map(|facts| (candidate, facts, updating))
        })
        .collect();
    let ranked: Vec<Ranked> = present
        .iter()
        .map(|(candidate, facts, updating)| Ranked {
            origin: candidate.origin,
            path_rank: candidate.path_rank,
            version: facts.version,
            incompatible: facts.incompatible,
            updating: *updating,
        })
        .collect();
    let best_first = order(&ranked);
    let chosen = best_first.first().copied();
    Discovery {
        installations: present
            .iter()
            .zip(&ranked)
            .enumerate()
            .map(|(i, ((candidate, _, _), ranked))| Installation {
                path: candidate.path.display().to_string(),
                origin: candidate.origin,
                version: ranked.version.map(|v| v.to_string()),
                incompatible: ranked.incompatible,
                updating: ranked.updating,
                chosen: chosen == Some(i),
            })
            .collect(),
        chosen_path: chosen.map(|i| present[i].0.path.display().to_string()),
        chosen_version: chosen.and_then(|i| ranked[i].version).map(|v| v.to_string()),
        supports_profiles: chosen.and_then(|i| ranked[i].version).is_some_and(|v| v >= PROFILES_MIN_VERSION),
        setting_missing: false,
        order: best_first.iter().map(|&i| present[i].0.path.clone()).collect(),
    }
}

impl Discovery {
    /// These commands take a session ID or free-form arguments. On Windows
    /// they need a direct executable; polling can still use legacy shims.
    pub fn direct_path(&self) -> Option<&Path> {
        self.order.iter().map(PathBuf::as_path).find(|path| {
            !cfg!(windows) || path.extension().and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        })
    }
}

pub fn direct_cli_path(setting: &str) -> Option<PathBuf> {
    discover(setting).direct_path().map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(windows)]
    #[test]
    fn direct_use_skips_legacy_shims_without_removing_them_from_polling() {
        let shim = PathBuf::from(r"D:\fixture\agy.cmd");
        let native = PathBuf::from(r"D:\other\agy.EXE");
        let automatic = Discovery { order: vec![shim.clone(), native.clone()], ..Default::default() };
        assert_eq!(automatic.order.first(), Some(&shim));
        assert_eq!(automatic.direct_path(), Some(native.as_path()));
        let explicit_shim = Discovery { order: vec![shim], ..Default::default() };
        assert_eq!(explicit_shim.direct_path(), None);
    }

    #[test]
    fn versions_parse_from_cli_output_and_sidecars() {
        assert_eq!(Version::parse("1.5.20\n"), Some(Version(1, 5, 20)));
        assert_eq!(Version::parse("v1.0.7"), Some(Version(1, 0, 7)));
        assert_eq!(Version::parse("1.6.0-beta.2"), Some(Version(1, 6, 0)));
        assert_eq!(Version::parse("1.6"), Some(Version(1, 6, 0)));
        assert_eq!(Version::parse("agy"), None);
        assert_eq!(Version::parse(""), None);
        assert!(Version(1, 5, 20) > Version(1, 5, 9));
        assert!(Version(1, 5, 16) >= PROFILES_MIN_VERSION && Version(1, 5, 15) < PROFILES_MIN_VERSION);
        assert_eq!(Version(1, 5, 20).to_string(), "1.5.20");
    }

    #[test]
    fn a_sidecar_counts_only_while_it_describes_the_file() {
        let modified = UNIX_EPOCH + Duration::from_millis(1_796_097_503_322);
        let sidecar = json!({ "schemaVersion": 1, "version": "1.5.20", "size": 246_657_264u64, "mtimeMs": 1_796_097_503_322.651 });
        assert_eq!(sidecar_matches(&sidecar, 246_657_264, Some(modified)), Some(Version(1, 5, 20)));
        // Within the IDE's two-second tolerance.
        assert!(sidecar_matches(&sidecar, 246_657_264, Some(modified + Duration::from_millis(1_900))).is_some());
        // A replaced file (other size or time) or an unknown schema needs `--version`.
        assert_eq!(sidecar_matches(&sidecar, 1, Some(modified)), None);
        assert_eq!(sidecar_matches(&sidecar, 246_657_264, Some(modified + Duration::from_secs(5))), None);
        assert_eq!(sidecar_matches(&json!({ "schemaVersion": 2, "version": "1.5.20", "size": 1, "mtimeMs": 0 }), 1, Some(UNIX_EPOCH)), None);
        assert_eq!(sidecar_matches(&sidecar, 246_657_264, None), None);
    }

    #[cfg(windows)]
    #[test]
    fn candidates_cover_the_ide_path_and_known_folders_once_each() {
        let local = Path::new(r"C:\profile\AppData\Local");
        let home = Path::new(r"C:\profile");
        let path_dirs = [PathBuf::from(r"D:\tools"), PathBuf::from(r"C:\profile\.gemini\bin\")];
        let found = candidates(&path_dirs, Some(local), Some(home));
        let paths: Vec<String> = found.iter().map(|c| c.path.display().to_string()).collect();
        assert_eq!(paths[..2], [r"C:\profile\.gemini\bin\agy.exe", r"C:\profile\.gemini\bin\agy.cmd"]);
        // The IDE folder also on PATH stays one entry, labelled IDE, with its PATH rank.
        assert_eq!(found.iter().filter(|c| path_key(&c.path) == path_key(Path::new(r"C:\profile\.gemini\bin\agy.exe"))).count(), 1);
        assert_eq!(found[0].origin, Origin::Ide);
        assert_eq!(found[0].path_rank, Some(1));
        assert!(paths.contains(&r"D:\tools\agy.exe".to_string()));
        for known in [r"AppData\Local\agy\bin\agy.exe", r"AppData\Local\Microsoft\WinGet\Links\agy.exe", r"AppData\Local\Programs\Antigravity\bin\agy.cmd", r".local\bin\agy.exe"] {
            assert!(paths.iter().any(|p| p.ends_with(known)), "{known}");
        }
        assert!(!paths.iter().any(|p| p.contains("WinGet\\Packages") || p.ends_with(".next") || p.contains(".old.")));
    }

    fn ranked(version: Option<Version>, path_rank: Option<usize>, origin: Origin) -> Ranked {
        Ranked { origin, path_rank, version, incompatible: false, updating: false }
    }

    #[test]
    fn the_newest_usable_copy_runs_first() {
        // This machine before cleanup: winget 1.5.9 first on PATH, the IDE's 1.5.20,
        // and the old installer's 1.0.7 second on PATH.
        let copies = [
            ranked(Some(Version(1, 5, 9)), Some(0), Origin::Path),
            ranked(Some(Version(1, 5, 20)), None, Origin::Ide),
            ranked(Some(Version(1, 0, 7)), Some(1), Origin::Path),
        ];
        assert_eq!(order(&copies), [1, 0, 2]);

        // A tie goes to the copy first on PATH, then to the IDE label.
        let tie = [
            ranked(Some(Version(1, 5, 20)), None, Origin::Known),
            ranked(Some(Version(1, 5, 20)), Some(3), Origin::Path),
            ranked(Some(Version(1, 5, 20)), None, Origin::Ide),
        ];
        assert_eq!(order(&tie), [1, 2, 0]);

        // An unknown version ranks below any known one.
        assert_eq!(order(&[ranked(None, Some(0), Origin::Path), ranked(Some(Version(1, 0, 0)), None, Origin::Known)]), [1, 0]);

        // A copy that rejected the probe is skipped; one being updated is also skipped.
        let mut skipped = copies.clone();
        skipped[1].incompatible = true;
        assert_eq!(order(&skipped), [0, 2]);
        let mut busy = copies.clone();
        busy[1].updating = true;
        assert_eq!(order(&busy), [0, 2]);
    }

    #[cfg(windows)]
    #[test]
    fn version_probe_drains_stdout_and_requires_success() {
        let dir = std::env::temp_dir().join(format!("agy-version-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("agy.cmd");
        std::fs::write(&file, "@echo off\r\necho 1.5.20\r\nfor /L %%i in (1,1,800) do @echo 0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789\r\n").unwrap();
        assert_eq!(command_version(&file), Some(Version(1, 5, 20)));

        let lock = dir.join(IDE_INSTALL_LOCK);
        std::fs::write(&lock, b"updating").unwrap();
        let discovery = discover(file.to_str().unwrap());
        assert!(discovery.order.is_empty());
        assert_eq!(discovery.installations[0].version, None);
        std::fs::remove_file(lock).unwrap();

        std::fs::write(&file, "@echo off\r\necho 1.5.20\r\nexit /b 1\r\n").unwrap();
        assert_eq!(command_version(&file), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_setting_is_reported_instead_of_searching() {
        let discovery = discover(r"Z:\definitely\missing\agy.exe");
        assert!(discovery.setting_missing);
        assert!(discovery.order.is_empty() && discovery.chosen_path.is_none());
    }

    /// Lists this machine's installed copies and the one probes would run.
    /// Run explicitly: `cargo test real_discovery -- --ignored --nocapture`.
    #[test]
    #[ignore = "inspects this machine's installed agy CLIs"]
    fn real_discovery() {
        let discovery = discover("");
        for install in &discovery.installations {
            println!("{:?} {} {:?} chosen={} updating={} incompatible={}", install.origin, install.path, install.version, install.chosen, install.updating, install.incompatible);
        }
        println!("chosen {:?} {:?}; profiles {}", discovery.chosen_path, discovery.chosen_version, discovery.supports_profiles);
    }

    #[test]
    fn an_incompatible_mark_lasts_until_the_file_changes() {
        let dir = std::env::temp_dir().join(format!("agy-discovery-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(if cfg!(windows) { "agy.exe" } else { "agy" });
        std::fs::write(&file, b"not a program").unwrap();
        std::fs::write(dir.join(IDE_SIDECAR), "{}").unwrap();
        assert!(facts(&file, false).is_some());
        mark_incompatible(&file);
        assert!(is_incompatible(&file));
        // A replaced file is judged afresh.
        std::fs::write(&file, b"a different program").unwrap();
        assert!(facts(&file, false).is_some_and(|f| !f.incompatible));
        assert!(!is_incompatible(&file));
        let _ = std::fs::remove_dir_all(dir);
    }
}
