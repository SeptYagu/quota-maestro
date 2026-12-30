//! Extraction contract for updater-verified portable packages.
//!
//! Signature verification belongs to the caller. This stages under the legacy
//! names expected by the published helper; it does not rename the installed app.

use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

pub const PORTABLE_APP: &str = "CodexUsageOverlay.exe";
pub const PORTABLE_HELPER: &str = "CodexUsageUpdater.exe";
pub const NEW_APP: &str = "QuotaMaestro.exe";
const MAX_APP_BYTES: u64 = 256 * 1024 * 1024;
const MAX_HELPER_BYTES: u64 = 64 * 1024 * 1024;
pub const BRIDGES: [&str; 2] = ["claude-usage-bridge.exe", "antigravity-usage-bridge.exe"];

/// A content comparison for cooperating updaters, not a filesystem barrier.
pub fn executable_digest(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "application is not a file",
        ));
    }
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(digest.finalize().into())
}

pub fn encode_digest(digest: [u8; 32]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(64);
    for byte in digest {
        write!(&mut output, "{byte:02x}").expect("writing to String cannot fail");
    }
    output
}

pub fn decode_digest(value: &str) -> io::Result<[u8; 32]> {
    fn digit(value: u8) -> Option<u8> {
        match value {
            b'0'..=b'9' => Some(value - b'0'),
            b'a'..=b'f' => Some(value - b'a' + 10),
            _ => None,
        }
    }
    let bytes = value.as_bytes();
    if bytes.len() != 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid executable digest",
        ));
    }
    let mut decoded = [0; 32];
    for (index, pair) in bytes.chunks_exact(2).enumerate() {
        let high = digit(pair[0]).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid executable digest")
        })?;
        let low = digit(pair[1]).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid executable digest")
        })?;
        decoded[index] = (high << 4) | low;
    }
    Ok(decoded)
}

/// Extract verified bytes into an already-created, caller-owned staging directory.
/// On error the caller must discard the staging directory, never launch a helper.
pub fn stage(bytes: &[u8], staging: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes))
        .map_err(|error| format!("Invalid portable update archive: {error}"))?;
    let has_old = archive.file_names().any(|name| name == PORTABLE_APP);
    let has_new = archive.file_names().any(|name| name == NEW_APP);
    let selected = if has_old {
        PORTABLE_APP
    } else if has_new {
        NEW_APP
    } else {
        return Err("Portable update is missing the application".into());
    };
    let app_path = staging.join(PORTABLE_APP);
    let entry = archive
        .by_name(selected)
        .map_err(|error| format!("Could not open {selected}: {error}"))?;
    stage_entry(entry, &app_path, MAX_APP_BYTES)
        .map_err(|error| format!("Could not stage {selected}: {error}"))?;
    if has_old && has_new {
        let entry = archive
            .by_name(NEW_APP)
            .map_err(|error| format!("Could not open {NEW_APP}: {error}"))?;
        if !matches_staged(entry, &app_path, MAX_APP_BYTES)
            .map_err(|error| format!("Could not compare application entries: {error}"))?
        {
            return Err("Portable update contains conflicting application entries".into());
        }
    }
    let entry = archive
        .by_name(PORTABLE_HELPER)
        .map_err(|error| format!("Portable update is missing {PORTABLE_HELPER}: {error}"))?;
    stage_entry(entry, &staging.join(PORTABLE_HELPER), MAX_HELPER_BYTES)
        .map_err(|error| format!("Could not stage {PORTABLE_HELPER}: {error}"))?;
    for name in BRIDGES {
        // Old archives may omit a bridge. If present it must stage intact.
        let entry = match archive.by_name(name) {
            Ok(entry) => entry,
            Err(zip::result::ZipError::FileNotFound) => continue,
            Err(error) => return Err(format!("Could not open {name}: {error}")),
        };
        stage_entry(entry, &staging.join(name), MAX_HELPER_BYTES)
            .map_err(|error| format!("Could not stage {name}: {error}"))?;
    }
    Ok(())
}

fn stage_entry<R: Read>(
    entry: zip::read::ZipFile<'_, R>,
    path: &Path,
    limit: u64,
) -> io::Result<()> {
    let expected = entry.size();
    if expected > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "archive entry is too large",
        ));
    }
    let mut file = fs::File::create_new(path)?;
    let result = io::copy(&mut entry.take(limit + 1), &mut file).and_then(|written| {
        if written == expected && written <= limit {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "archive entry length mismatch",
            ))
        }
    });
    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    result
}

fn matches_staged<R: Read>(
    mut entry: zip::read::ZipFile<'_, R>,
    path: &Path,
    limit: u64,
) -> io::Result<bool> {
    let mut staged = fs::File::open(path)?;
    if entry.size() > limit || entry.size() != staged.metadata()?.len() {
        return Ok(false);
    }
    let mut left = [0u8; 8192];
    let mut right = [0u8; 8192];
    loop {
        let count = staged.read(&mut left)?;
        if count == 0 {
            return Ok(entry.read(&mut right[..1])? == 0);
        }
        entry.read_exact(&mut right[..count])?;
        if left[..count] != right[..count] {
            return Ok(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    fn package(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, data) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn executable_fingerprint_round_trips_and_rejects_invalid_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("program.exe");
        fs::write(&file, b"first executable").unwrap();
        let digest = executable_digest(&file).unwrap();
        assert_eq!(decode_digest(&encode_digest(digest)).unwrap(), digest);
        fs::write(&file, b"another executable").unwrap();
        assert_ne!(executable_digest(&file).unwrap(), digest);
        assert!(decode_digest("aabb").is_err());
        assert!(decode_digest(&"g".repeat(64)).is_err());
        assert!(executable_digest(dir.path()).is_err());
    }

    #[test]
    fn both_application_names_stage_at_the_legacy_helper_path() {
        for name in [PORTABLE_APP, NEW_APP] {
            let dir = tempfile::tempdir().unwrap();
            stage(
                &package(&[(name, b"application"), (PORTABLE_HELPER, b"helper")]),
                dir.path(),
            )
            .unwrap();
            assert_eq!(
                fs::read(dir.path().join(PORTABLE_APP)).unwrap(),
                b"application"
            );
            assert_eq!(
                fs::read(dir.path().join(PORTABLE_HELPER)).unwrap(),
                b"helper"
            );
        }
    }

    #[test]
    fn both_names_must_have_identical_contents() {
        for (new, accepted) in [(b"same".as_slice(), true), (b"diff".as_slice(), false)] {
            let dir = tempfile::tempdir().unwrap();
            let result = stage(
                &package(&[
                    (PORTABLE_APP, b"same"),
                    (NEW_APP, new),
                    (PORTABLE_HELPER, b"helper"),
                ]),
                dir.path(),
            );
            assert_eq!(result.is_ok(), accepted);
        }
    }

    #[test]
    fn required_entries_and_optional_bridge_contract_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        assert!(stage(&package(&[(NEW_APP, b"app")]), dir.path()).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(stage(&package(&[(PORTABLE_HELPER, b"helper")]), dir.path()).is_err());
        let dir = tempfile::tempdir().unwrap();
        stage(
            &package(&[
                (NEW_APP, b"app"),
                (PORTABLE_HELPER, b"helper"),
                (BRIDGES[0], b"bridge"),
            ]),
            dir.path(),
        )
        .unwrap();
        assert_eq!(fs::read(dir.path().join(BRIDGES[0])).unwrap(), b"bridge");
        assert!(!dir.path().join(BRIDGES[1]).exists());
    }

    #[test]
    fn failed_bridge_creation_rejects_the_whole_update_and_preserves_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join(BRIDGES[1]);
        fs::write(&blocked, b"preexisting").unwrap();
        let bytes = package(&[
            (NEW_APP, b"new main"),
            (PORTABLE_HELPER, b"helper"),
            (BRIDGES[0], b"first"),
            (BRIDGES[1], b"second"),
        ]);
        let error = stage(&bytes, dir.path()).unwrap_err();
        assert!(error.contains(BRIDGES[1]));
        assert_eq!(fs::read(blocked).unwrap(), b"preexisting");
    }

    #[test]
    fn unreadable_bridge_is_not_treated_as_an_omitted_optional_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = package(&[
            (NEW_APP, b"new main"),
            (PORTABLE_HELPER, b"helper"),
            (BRIDGES[0], b"first"),
            (BRIDGES[1], b"second"),
        ]);
        let mut archive = zip::ZipArchive::new(io::Cursor::new(&bytes)).unwrap();
        let start = archive.by_name(BRIDGES[1]).unwrap().data_start();
        drop(archive);
        bytes[start as usize] ^= 0xff;
        let error = stage(&bytes, dir.path()).unwrap_err();
        assert!(error.contains(BRIDGES[1]));
        assert!(!dir.path().join(BRIDGES[1]).exists());
    }

    #[test]
    fn invalid_archives_oversized_entries_and_existing_staged_files_fail() {
        let dir = tempfile::tempdir().unwrap();
        assert!(stage(b"not a zip", dir.path()).is_err());

        let bytes = package(&[(PORTABLE_APP, b"long")]);
        let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes)).unwrap();
        let entry = archive.by_name(PORTABLE_APP).unwrap();
        assert!(stage_entry(entry, &dir.path().join(PORTABLE_APP), 3).is_err());
        assert!(!dir.path().join(PORTABLE_APP).exists());

        fs::write(dir.path().join(PORTABLE_APP), b"existing").unwrap();
        assert!(stage(
            &package(&[(PORTABLE_APP, b"new"), (PORTABLE_HELPER, b"helper")]),
            dir.path()
        )
        .is_err());
        assert_eq!(
            fs::read(dir.path().join(PORTABLE_APP)).unwrap(),
            b"existing"
        );
    }
}
