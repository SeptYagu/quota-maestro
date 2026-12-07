//! User-requested Windows CLI installation. Discovery never calls this network path.
use std::path::{Path, PathBuf};

pub(crate) fn managed_path(local: &Path) -> PathBuf {
    local
        .join("QuotaMaestro")
        .join("tools")
        .join("antigravity")
        .join("agy.exe")
}

#[cfg(windows)]
mod windows_setup {
    use super::*;
    use serde::Deserialize;
    use sha2::{Digest, Sha512};
    use std::fs::{self, File, OpenOptions};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::time::Duration;
    use tauri::ipc::Channel;
    use url::Url;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Security::Cryptography::{
        CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE,
    };
    use windows::Win32::Security::WinTrust::*;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    use windows::Win32::System::SystemInformation::{
        IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};

    const MANIFEST_ROOT: &str =
        "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/";
    const ARTIFACT_ROOT: &str =
        "https://storage.googleapis.com/antigravity-public/antigravity-cli/";
    const MAX_ARTIFACT: usize = 512 * 1024 * 1024;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[derive(Clone, Copy)]
    enum Architecture {
        X64,
        Arm64,
    }

    impl Architecture {
        fn native() -> Result<Self, &'static str> {
            let mut process = IMAGE_FILE_MACHINE::default();
            let mut native = IMAGE_FILE_MACHINE::default();
            // The buffers are valid for the call; the current-process pseudo-handle needs no close.
            unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, Some(&mut native)) }
                .map_err(|_| "platform")?;
            match native {
                IMAGE_FILE_MACHINE_AMD64 => Ok(Self::X64),
                IMAGE_FILE_MACHINE_ARM64 => Ok(Self::Arm64),
                _ => Err("platform"),
            }
        }

        fn filenames(self) -> (&'static str, &'static str) {
            match self {
                Self::X64 => ("windows_amd64.json", "windows-x64/cli_windows_x64.exe"),
                Self::Arm64 => ("windows_arm64.json", "windows-arm/cli_windows_arm64.exe"),
            }
        }
    }

    #[derive(Deserialize)]
    struct Manifest {
        version: String,
        url: String,
        sha512: String,
    }

    impl Manifest {
        fn validate(&self, arch: Architecture) -> Result<Url, &'static str> {
            let version = semver::Version::parse(&self.version).map_err(|_| "manifest")?;
            if !version.pre.is_empty()
                || !version.build.is_empty()
                || self.sha512.len() != 128
                || !self.sha512.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("manifest");
            }
            let rest = self.url.strip_prefix(ARTIFACT_ROOT).ok_or("manifest")?;
            let (build, file) = rest.split_once('/').ok_or("manifest")?;
            let build = build
                .strip_prefix(&format!("{}-", self.version))
                .ok_or("manifest")?;
            if build.is_empty()
                || !build.bytes().all(|b| b.is_ascii_digit())
                || file != arch.filenames().1
            {
                return Err("manifest");
            }
            Url::parse(&self.url).map_err(|_| "manifest")
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub(crate) fn plain_file(path: &Path) -> bool {
        fs::symlink_metadata(path)
            .is_ok_and(|m| m.is_file() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
    }

    pub(crate) fn google_signed(path: &Path) -> bool {
        if !plain_file(path) {
            return false;
        }
        let path = wide(path);
        let mut file = WINTRUST_FILE_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
            pcwszFilePath: PCWSTR(path.as_ptr()),
            ..Default::default()
        };
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let mut trust = WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
            dwStateAction: WTD_STATEACTION_VERIFY,
            dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
            ..Default::default()
        };
        // WinTrust owns signer/certificate pointers until STATEACTION_CLOSE; the path and
        // input structures remain alive throughout verification and cleanup.
        unsafe {
            let result = WinVerifyTrust(
                HWND::default(),
                &mut action,
                (&mut trust as *mut WINTRUST_DATA).cast(),
            );
            let google = if result == 0 && !trust.hWVTStateData.is_invalid() {
                let data = WTHelperProvDataFromStateData(trust.hWVTStateData);
                let signer =
                    (!data.is_null()).then(|| WTHelperGetProvSignerFromChain(data, 0, false, 0));
                let cert = signer
                    .filter(|p| !p.is_null())
                    .map(|p| WTHelperGetProvCertFromChain(p, 0));
                cert.filter(|p| !p.is_null()).is_some_and(|p| {
                    let cert = (*p).pCert;
                    let mut name = [0u16; 128];
                    let n = if cert.is_null() {
                        0
                    } else {
                        CertGetNameStringW(
                            cert,
                            CERT_NAME_SIMPLE_DISPLAY_TYPE,
                            0,
                            None,
                            Some(&mut name),
                        ) as usize
                    };
                    (1..=name.len()).contains(&n)
                        && String::from_utf16_lossy(&name[..n - 1]) == "Google LLC"
                })
            } else {
                false
            };
            trust.dwStateAction = WTD_STATEACTION_CLOSE;
            WinVerifyTrust(
                HWND::default(),
                &mut action,
                (&mut trust as *mut WINTRUST_DATA).cast(),
            );
            google
        }
    }

    fn safe_destination(local: &Path) -> Result<PathBuf, &'static str> {
        if !local.is_absolute() || !local.is_dir() {
            return Err("storage");
        }
        let mut dir = local.to_owned();
        for part in ["QuotaMaestro", "tools", "antigravity"] {
            dir.push(part);
            match fs::create_dir(&dir) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err("storage"),
            }
            let meta = fs::symlink_metadata(&dir).map_err(|_| "storage")?;
            if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err("storage");
            }
        }
        Ok(dir.join("agy.exe"))
    }

    struct Staged(PathBuf);
    impl Drop for Staged {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn open_stage(dest: &Path) -> Result<(Staged, File), &'static str> {
        let path = dest.with_file_name(format!(".agy-{}.exe", uuid::Uuid::new_v4()));
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(|_| "storage")?;
        Ok((Staged(path), file))
    }

    fn checked_replace(
        stage: &Staged,
        dest: &Path,
        hash: &[u8],
        expected: &str,
        verify: impl FnOnce(&Path) -> bool,
    ) -> Result<(), &'static str> {
        let actual: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        if !actual.eq_ignore_ascii_case(expected) {
            return Err("checksum");
        }
        if !verify(&stage.0) {
            return Err("signature");
        }
        if fs::symlink_metadata(dest).is_ok() && !plain_file(dest) {
            return Err("storage");
        }
        let from = wide(&stage.0);
        let to = wide(dest);
        // Same directory/volume, no copy fallback. The old binary survives an unsuccessful replacement.
        unsafe {
            MoveFileExW(
                PCWSTR(from.as_ptr()),
                PCWSTR(to.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(|_| "storage")
    }

    async fn download(
        local: &Path,
        arch: Architecture,
        stage_event: impl Fn(&str),
    ) -> Result<String, &'static str> {
        stage_event("manifest");
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(240))
            .build()
            .map_err(|_| "network")?;
        let mut response = client
            .get(format!("{MANIFEST_ROOT}{}", arch.filenames().0))
            .send()
            .await
            .map_err(|_| "network")?;
        if !response.status().is_success() {
            return Err("network");
        }
        let mut raw = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "network")? {
            if raw.len() + chunk.len() > 16 * 1024 {
                return Err("manifest");
            }
            raw.extend_from_slice(&chunk);
        }
        let manifest: Manifest = serde_json::from_slice(&raw).map_err(|_| "manifest")?;
        let url = manifest.validate(arch)?;
        let dest = safe_destination(local)?;
        let (stage, file) = open_stage(&dest)?;
        stage_event("download");
        let mut response = client.get(url).send().await.map_err(|_| "network")?;
        if !response.status().is_success() {
            return Err("network");
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_ARTIFACT as u64)
        {
            return Err("size");
        }
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::File::from_std(file);
        let mut size = 0usize;
        let mut hash = Sha512::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "network")? {
            size = size.saturating_add(chunk.len());
            if size > MAX_ARTIFACT {
                return Err("size");
            }
            hash.update(&chunk);
            file.write_all(&chunk).await.map_err(|_| "storage")?;
        }
        file.flush().await.map_err(|_| "storage")?;
        file.sync_all().await.map_err(|_| "storage")?;
        drop(file);
        stage_event("verify");
        tokio::task::spawn_blocking(move || {
            checked_replace(
                &stage,
                &dest,
                &hash.finalize(),
                &manifest.sha512,
                google_signed,
            )?;
            Ok(manifest.version)
        })
        .await
        .map_err(|_| "storage")?
    }

    pub(crate) async fn install(progress: Channel<String>) -> Result<String, &'static str> {
        let lease = INSTALL.try_lock().map_err(|_| "busy")?;
        let local = dirs::data_local_dir().ok_or("storage")?;
        let arch = Architecture::native()?;
        tokio::spawn(async move {
            let _lease = lease;
            download(&local, arch, |step| {
                let _ = progress.send(step.into());
            })
            .await
        })
        .await
        .map_err(|_| "storage")?
    }

    pub(crate) fn sign_in(cli: &Path) -> Result<tokio::process::Child, &'static str> {
        if !cli.is_absolute() || !google_signed(cli) {
            return Err("signature");
        }
        let mut cmd = tokio::process::Command::new(cli);
        if let Some(home) = dirs::home_dir() {
            cmd.current_dir(home);
        }
        cmd.creation_flags(0x10) // CREATE_NEW_CONSOLE
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .spawn()
            .map_err(|_| "launch")
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::Write;

        #[test]
        fn matches_only_official_architecture_artifact() {
            for arch in [Architecture::X64, Architecture::Arm64] {
                let mut manifest = Manifest {
                    version: "1.5.25".into(),
                    url: format!("{ARTIFACT_ROOT}1.5.25-123/{}", arch.filenames().1),
                    sha512: "a".repeat(128),
                };
                assert!(manifest.validate(arch).is_ok());
                let other = match arch {
                    Architecture::X64 => Architecture::Arm64,
                    Architecture::Arm64 => Architecture::X64,
                };
                assert!(manifest.validate(other).is_err());
                for bad in ["?download=1", "/..", "#fragment"] {
                    manifest.url.push_str(bad);
                    assert!(manifest.validate(arch).is_err());
                    manifest.url.truncate(manifest.url.len() - bad.len());
                }
                manifest.url = manifest
                    .url
                    .replace("storage.googleapis.com", "example.invalid");
                assert!(manifest.validate(arch).is_err());
            }
        }

        #[test]
        fn failed_validation_leaves_the_previous_install_untouched() {
            let root = std::env::temp_dir().join(format!("qm-agy-stage-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            let dest = safe_destination(&root).unwrap();
            fs::write(&dest, b"original").unwrap();
            let (stage, mut file) = open_stage(&dest).unwrap();
            file.write_all(b"replacement").unwrap();
            drop(file);
            let hash = Sha512::digest(b"replacement");
            let expected: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
            assert_eq!(
                checked_replace(&stage, &dest, &hash, "wrong", |_| panic!(
                    "bad checksum must stop validation"
                )),
                Err("checksum")
            );
            assert_eq!(
                checked_replace(&stage, &dest, &hash, &expected, google_signed),
                Err("signature")
            );
            assert_eq!(fs::read(&dest).unwrap(), b"original");
            checked_replace(&stage, &dest, &hash, &expected, |_| true).unwrap();
            assert_eq!(fs::read(&dest).unwrap(), b"replacement");
            assert!(!stage.0.exists());
            drop(stage);
            fs::remove_dir_all(root).unwrap();
        }

        #[test]
        #[ignore = "requires a locally verified official Windows CLI"]
        fn live_google_authenticode() {
            let path = PathBuf::from(std::env::var_os("QUOTA_MAESTRO_TEST_AGY").unwrap());
            assert!(
                google_signed(&path),
                "WinTrust did not accept the known official CLI"
            );
        }
    }
}

#[cfg(windows)]
pub(crate) use windows_setup::{google_signed, install, sign_in};
