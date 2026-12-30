//! History files: `<series>-YYYY-MM.jsonl` in the runtime directory's
//! `history` folder, one JSON [`Record`] per line, months in UTC.
//!
//! Normal recording appends lines. Retention cleanup atomically rewrites months
//! with remaining records or damaged lines, recovering legacy backups first.
//! The in-memory query cache stays at 90 days.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{atomic::{AtomicU64, Ordering}, Mutex};

use chrono::{DateTime, Datelike, Months, NaiveDate};
use serde::Serialize;

use super::{should_record, valid_series, Record, FUTURE_SKEW_SECS, RETENTION_SECS};
use crate::config::HistoryRetention;

struct Preview {
    files: Vec<(PathBuf, u64)>,
    revision: u64,
    info: StorageInfo,
}

/// Files are pruned at most this often while the app runs.
const PRUNE_INTERVAL_SECS: i64 = 24 * 60 * 60;
const PRUNE_RETRY_SECS: i64 = 60;

pub struct Store {
    dir: PathBuf,
    inner: Mutex<Inner>,
    revision: AtomicU64,
    #[cfg(all(test, windows))]
    pub(crate) timing: std::sync::OnceLock<StoreTiming>,
}

// Per-store so an offline benchmark cannot intercept unrelated tests.
#[cfg(all(test, windows))]
#[derive(Debug)]
pub(crate) struct StoreTiming {
    pub preview_started: std::sync::mpsc::Sender<()>,
    pub append_wait_us: AtomicU64,
}

#[derive(Default)]
struct Inner {
    series: HashMap<String, CachedSeries>,
    last_prune: Option<i64>,
    retention: HistoryRetention,
    cleanup_error: Option<String>,
}

#[derive(Default)]
struct CachedSeries {
    rows: Vec<Record>,
    loaded_from: Option<i64>,
    retry_months: BTreeSet<NaiveDate>,
    // Complete malformed lines need user repair, not a full rescan every poll.
    damaged_months: BTreeSet<NaiveDate>,
}

#[derive(Default)]
pub struct SeriesRead {
    pub rows: Vec<Record>,
    pub partial: bool,
}

fn view_cutoff(retention: HistoryRetention, now: i64) -> i64 {
    now.saturating_sub(RETENTION_SECS).max(retention.cutoff(now).unwrap_or(i64::MIN))
}

/// A complete malformed line is retained byte-for-byte. Ignore a torn final
/// write, but accept a complete JSON record even without its final newline.
fn scan_lines(
    input: &mut impl BufRead,
    mut visit: impl FnMut(&[u8], Option<Record>),
) -> std::io::Result<u64> {
    const MAX_LINE_BYTES: u64 = 1024 * 1024;
    let mut damaged = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let len = input.by_ref().take(MAX_LINE_BYTES + 1).read_until(b'\n', &mut line)?;
        if len == 0 { return Ok(damaged); }
        if len as u64 > MAX_LINE_BYTES {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "History line too large"));
        }
        match serde_json::from_slice::<Record>(&line) {
            Ok(record) if valid_record(&record) => visit(&line, Some(record)),
            Err(_) if !line.ends_with(b"\n") => return Ok(damaged),
            _ => {
                damaged += 1;
                visit(&line, None);
            }
        }
    }
}

// Reject impossible times before calendar conversion, reset subtraction or
// rendering. Unusable but syntactically valid lines receive the same protection.
fn valid_record(record: &Record) -> bool {
    let valid_time = |t| DateTime::from_timestamp(t, 0).is_some();
    record.t > 0 && valid_time(record.t)
        && [record.fh, record.wk, record.ar].into_iter().flatten().all(|w| {
            (0.0..=100.0).contains(&w.u) && w.r.is_none_or(valid_time)
        })
}

fn read_month(path: &Path, cutoff: i64, rows: &mut Vec<Record>) -> std::io::Result<u64> {
    scan_lines(&mut BufReader::new(fs::File::open(path)?), |_, record| {
        if let Some(record) = record.filter(|record| record.t >= cutoff) { rows.push(record); }
    })
}

fn cleanup_reason(error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::InvalidData => "invalidData",
        ErrorKind::StorageFull => "storageFull",
        ErrorKind::PermissionDenied | ErrorKind::ResourceBusy => "locked",
        _ if cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)) => "locked",
        _ => "io",
    }.into()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageInfo {
    pub as_of: i64,
    pub total_bytes: u64,
    pub first_at: Option<i64>,
    pub last_at: Option<i64>,
    pub delete_bytes_estimate: u64,
    pub delete_records: u64,
    pub damaged_lines: u64,
    pub delete_before: Option<i64>,
    pub cleanup_error: Option<String>,
}

impl HistoryRetention {
    pub fn cutoff(self, now: i64) -> Option<i64> {
        let months = match self {
            Self::ThreeMonths => 3,
            Self::SixMonths => 6,
            Self::OneYear => 12,
            Self::All => return None,
        };
        DateTime::from_timestamp(now, 0)?.checked_sub_months(Months::new(months)).map(|date| date.timestamp())
    }
}

/// A history file's series key and month, from its name.
fn parse_file_name(name: &str) -> Option<(&str, NaiveDate)> {
    let stem = name.strip_suffix(".jsonl")?;
    if stem.len() < 9 || !stem.is_char_boundary(stem.len() - 8) {
        return None;
    }
    let (series, month) = stem.split_at(stem.len() - 8);
    let month = month.strip_prefix('-')?;
    let (year, month) = month.split_once('-')?;
    if year.len() != 4 || month.len() != 2 {
        return None;
    }
    let first = NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, 1)?;
    valid_series(series).then_some((series, first))
}

fn month_label(t: i64) -> String {
    DateTime::from_timestamp(t, 0).unwrap_or_default().format("%Y-%m").to_string()
}

/// The first second after the month that starts on `first`.
fn month_end(first: NaiveDate) -> i64 {
    let next = if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)
    };
    next.and_then(|d| d.and_hms_opt(0, 0, 0)).map_or(i64::MAX, |d| d.and_utc().timestamp())
}

fn ends_mid_line(file: &mut fs::File) -> std::io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn recover_month(path: &Path) -> std::io::Result<()> {
    let backup = path.with_extension("jsonl.backup");
    match (fs::symlink_metadata(path), fs::symlink_metadata(&backup)) {
        (_, Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        (Err(error), Ok(metadata)) if error.kind() == std::io::ErrorKind::NotFound && metadata.is_file() => {
            move_without_replace(&backup, path)?;
        }
        (Ok(metadata), Ok(backup_metadata)) if metadata.is_file() && backup_metadata.is_file() => {
            remove_if_present(&backup)?;
        }
        (Err(error), _) | (_, Err(error)) => return Err(error),
        _ => return Err(std::io::Error::other("History backup or destination is not a file")),
    }
    remove_if_present(&path.with_extension("jsonl.rewrite"))
}

#[cfg(windows)]
fn move_without_replace(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{core::PCWSTR, Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS}};
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    if from[..from.len() - 1].contains(&0) || to[..to.len() - 1].contains(&0) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains NUL"));
    }
    unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVE_FILE_FLAGS(0)) }
        .map_err(std::io::Error::other)
}

#[cfg(not(windows))]
fn move_without_replace(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

impl Store {
    #[cfg(test)]
    pub fn new(dir: PathBuf) -> Self {
        Self::with_retention(dir, HistoryRetention::All)
    }

    pub fn with_retention(dir: PathBuf, retention: HistoryRetention) -> Self {
        Self {
            dir, inner: Mutex::new(Inner { retention, ..Inner::default() }), revision: AtomicU64::new(0),
            #[cfg(all(test, windows))]
            timing: Default::default(),
        }
    }

    /// Process-local invalidations only. Ordinary appends use monitor_updated.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    fn entries(&self) -> std::io::Result<Vec<fs::DirEntry>> {
        match fs::read_dir(&self.dir) {
            Ok(entries) => entries.collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !self.dir.try_exists()? => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    fn recover_interrupted_rewrites(&self) -> std::io::Result<()> {
        let mut months = BTreeSet::new();
        for entry in self.entries()? {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(original) = name.strip_suffix(".backup").or_else(|| name.strip_suffix(".rewrite")) else { continue };
            if parse_file_name(original).is_some() {
                months.insert(self.dir.join(original));
            }
        }
        for path in months {
            recover_month(&path)?;
        }
        Ok(())
    }

    fn files(&self) -> std::io::Result<Vec<(String, NaiveDate, PathBuf)>> {
        Ok(self.entries()?.into_iter().filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let original_name = if let Some(original) = name.strip_suffix(".backup") {
                // If restoring a lone backup is temporarily blocked, it is
                // still the best available source for reads and storage info.
                match fs::symlink_metadata(self.dir.join(original)) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => original,
                    _ => return None,
                }
            } else {
                &name
            };
            let (series, month) = parse_file_name(original_name)?;
            Some((series.to_string(), month, entry.path()))
        }).collect())
    }

    fn series_mut<'a>(&self, inner: &'a mut Inner, series: &str, now: i64) -> &'a mut CachedSeries {
        let cutoff = view_cutoff(inner.retention, now);
        let cache = inner.series.entry(series.to_owned()).or_default();
        // A failed directory scan leaves the covered range unknown. A clock
        // rollback can also extend the requested range before the cached start.
        let scan_all = cache.loaded_from.is_none_or(|start| cutoff < start);
        if !scan_all && cache.retry_months.is_empty() { return cache; }
        let files = match self.files() {
            Ok(files) => files,
            Err(error) => {
                eprintln!("Could not enumerate usage history: {error}");
                cache.loaded_from = None;
                return cache;
            }
        };
        if scan_all {
            cache.loaded_from = Some(cutoff);
            cache.damaged_months.clear();
        }
        // Only a successful directory scan can retire a missing month. Carry
        // forward failures for files that are still present and unreadable.
        let retry_months = std::mem::take(&mut cache.retry_months);
        let previous_len = cache.rows.len();
        for (name, month, path) in files {
            if name != series || month_end(month) <= cutoff { continue; }
            if !scan_all && !retry_months.contains(&month) { continue; }
            match read_month(&path, cutoff, &mut cache.rows) {
                Ok(0) => {}
                Ok(_) => { cache.damaged_months.insert(month); }
                Err(error) => {
                    eprintln!("Could not read history file {}: {error}", path.display());
                    cache.retry_months.insert(month);
                }
            }
        }
        if cache.rows.len() != previous_len {
            // Preserve both readable prefixes and successful interim appends.
            cache.rows.sort_by_key(|record| record.t);
            cache.rows.dedup_by_key(|record| record.t);
        }
        cache
    }

    fn prune_due(inner: &Inner, now: i64) -> bool {
        let interval = if inner.cleanup_error.is_some() { PRUNE_RETRY_SECS } else { PRUNE_INTERVAL_SECS };
        inner.last_prune.is_none_or(|last| now < last || now.saturating_sub(last) >= interval)
    }

    /// The existing status loop checks this even when all monitors are off.
    /// A busy store can wait until the next tick. Never block the status task.
    pub fn maintenance_due(&self, now: i64) -> bool {
        self.inner.try_lock().is_ok_and(|inner| {
            (inner.retention != HistoryRetention::All || inner.cleanup_error.is_some())
                && Self::prune_due(&inner, now)
        })
    }

    pub fn maintain(&self, now: i64) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.prune_if_due(&mut inner, now);
    }

    fn prune_if_due(&self, inner: &mut Inner, now: i64) {
        if !Self::prune_due(inner, now) { return; }
        inner.last_prune = Some(now);
        let mut changed = false;
        let result = self.prune(inner.retention, now, &mut changed);
        // Deletions before the first error have already taken effect.
        if changed { self.revision.fetch_add(1, Ordering::Release); }
        match result {
            Ok(()) => {
                inner.cleanup_error = None;
                let cutoff = view_cutoff(inner.retention, now);
                for cache in inner.series.values_mut() {
                    cache.rows.retain(|record| record.t >= cutoff);
                    cache.damaged_months.retain(|month| month_end(*month) > cutoff);
                    cache.loaded_from = cache.loaded_from.map(|start| start.max(cutoff));
                }
            }
            Err(error) => {
                eprintln!("Could not clean usage history: {error}");
                inner.cleanup_error = Some(cleanup_reason(&error));
            }
        }
    }

    fn prune(&self, retention: HistoryRetention, now: i64, changed: &mut bool) -> std::io::Result<()> {
        self.recover_interrupted_rewrites()?;
        let Some(cutoff) = retention.cutoff(now) else { return Ok(()) };
        for (_, month, path) in self.files()? {
            if month.and_hms_opt(0, 0, 0).is_some_and(|start| start.and_utc().timestamp() < cutoff) {
                *changed |= self.prune_month(&path, cutoff, month_end(month) <= cutoff)?;
            }
        }
        Ok(())
    }

    fn prune_month(&self, path: &Path, cutoff: i64, expired_month: bool) -> std::io::Result<bool> {
        let source = fs::File::open(path)?;
        let len = source.metadata()?.len();
        let mut retained = Vec::new();
        // The month name alone cannot establish the age of a malformed line.
        scan_lines(&mut BufReader::new(source), |line, record| {
            if record.is_none_or(|record| record.t >= cutoff) {
                retained.extend_from_slice(line);
            }
        })?;
        if expired_month && retained.is_empty() {
            fs::remove_file(path)?;
            return Ok(true);
        }
        if retained.len() as u64 == len { return Ok(false); }
        let temporary = path.with_extension("jsonl.rewrite");
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        let written = file.write_all(&retained).and_then(|()| file.sync_all());
        drop(file);
        written.and_then(|()| agent_bridge::rename_with_retry(&temporary, path)).inspect_err(|_| {
            let _ = fs::remove_file(&temporary);
        })?;
        Ok(true)
    }

    pub fn set_retention(&self, retention: HistoryRetention, now: i64) -> std::io::Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let changed = inner.retention != retention;
        let before = self.revision();
        inner.retention = retention;
        inner.last_prune = None;
        inner.series.clear();
        self.prune_if_due(&mut inner, now);
        if changed && self.revision() == before {
            self.revision.fetch_add(1, Ordering::Release);
        }
        inner.cleanup_error.as_ref().map_or(Ok(()), |error| Err(std::io::Error::other(error.clone())))
    }

    fn preview_snapshot(&self, inner: &mut Inner, target: HistoryRetention, now: i64) -> std::io::Result<Preview> {
        if inner.cleanup_error.is_some() {
            self.prune_if_due(inner, now);
        }
        // Appends do not change the history revision. Bound every read by the
        // original file length so a preview describes one point in time.
        let mut files = Vec::new();
        for (_, _, path) in self.files()? {
            let len = fs::metadata(&path)?.len();
            files.push((path, len));
        }
        Ok(Preview {
            files, revision: self.revision(),
            info: StorageInfo {
                as_of: now, total_bytes: 0, first_at: None, last_at: None,
                delete_bytes_estimate: 0, delete_records: 0, damaged_lines: 0, delete_before: target.cutoff(now),
                cleanup_error: inner.cleanup_error.clone(),
            },
        })
    }

    fn scan_preview(&self, preview: Preview) -> std::io::Result<StorageInfo> {
        #[cfg(all(test, windows))]
        if let Some(probe) = self.timing.get() { let _ = probe.preview_started.send(()); }
        let mut info = preview.info;
        for (path, len) in preview.files {
            let file = fs::File::open(&path)?;
            info.total_bytes += len;
            let mut input = BufReader::new(file.take(len));
            info.damaged_lines += scan_lines(&mut input, |line, record| {
                let Some(record) = record else { return };
                info.first_at = Some(info.first_at.map_or(record.t, |first| first.min(record.t)));
                info.last_at = Some(info.last_at.map_or(record.t, |last| last.max(record.t)));
                if info.delete_before.is_some_and(|cutoff| record.t < cutoff) {
                    info.delete_records += 1;
                    info.delete_bytes_estimate += line.len() as u64;
                }
            })?;
            if input.get_ref().limit() > 0 {
                return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "History file was truncated"));
            }
        }
        Ok(info)
    }

    fn inspect_if_current(&self, snapshot: Preview) -> Option<std::io::Result<StorageInfo>> {
        let revision = snapshot.revision;
        let result = self.scan_preview(snapshot);
        // Pruning and clearing can also make open/read fail. Wait for any
        // mutation to finish before deciding whether the result is current.
        let _guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        (self.revision() == revision).then_some(result)
    }

    pub fn storage_info(&self, target: HistoryRetention, now: i64) -> std::io::Result<StorageInfo> {
        for _ in 0..2 {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let snapshot = self.preview_snapshot(&mut inner, target, now)?;
            drop(inner);
            if let Some(result) = self.inspect_if_current(snapshot) { return result; }
        }
        Err(std::io::Error::other("Usage history changed during inspection"))
    }

    #[cfg(all(test, windows))]
    pub(crate) fn locked_preview_for_timing(&self, target: HistoryRetention, now: i64) -> std::io::Result<StorageInfo> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.scan_preview(self.preview_snapshot(&mut inner, target, now)?)
    }

    /// Appends `record` to `series` when it is new information. Returns whether
    /// a line was written.
    pub fn append(&self, series: &str, record: Record, now: i64) -> std::io::Result<bool> {
        if !valid_series(series) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid history series"));
        }
        let latest = now.saturating_add(FUTURE_SKEW_SECS);
        if record.t > latest { return Ok(false); }
        #[cfg(all(test, windows))]
        let waiting = self.timing.get().map(|probe| (probe, std::time::Instant::now()));
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        #[cfg(all(test, windows))]
        if let Some((probe, start)) = waiting {
            probe.append_wait_us.store(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        self.prune_if_due(&mut inner, now);
        let path = self.dir.join(format!("{series}-{}.jsonl", month_label(record.t)));
        if let Err(error) = recover_month(&path) {
            inner.cleanup_error = Some(cleanup_reason(&error));
            return Err(error);
        }
        let records = &mut self.series_mut(&mut inner, series, now).rows;
        // Keep rows from a faster clock on disk and in sorted order. They
        // must not set the high-water mark until the clock catches up.
        let position = records.partition_point(|row| row.t <= latest);
        if !should_record(records[..position].last(), &record) {
            return Ok(false);
        }
        fs::create_dir_all(&self.dir)?;
        let mut line = serde_json::to_string(&record).map_err(std::io::Error::other)?;
        line.push('\n');
        let mut file = OpenOptions::new().create(true).read(true).append(true).open(path)?;
        if ends_mid_line(&mut file)? {
            // A crash cut the last line short; start this one on its own line.
            line.insert(0, '\n');
        }
        file.write_all(line.as_bytes())?;
        records.insert(position, record);
        Ok(true)
    }

    // Keep the cutoff and partial-read rules identical for tabs and charts.
    // This callback runs under the store lock. Only take a summary or an
    // owned snapshot here, never run the chart calculations under the lock.
    fn with_visible_rows<T: Default>(
        &self,
        series: &str,
        now: i64,
        project: impl FnOnce(&[Record], bool) -> T,
    ) -> T {
        if !valid_series(series) {
            return T::default();
        }
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        self.prune_if_due(&mut inner, now);
        let cutoff = view_cutoff(inner.retention, now);
        let cache = self.series_mut(&mut inner, series, now);
        let start = cache.rows.partition_point(|row| row.t < cutoff);
        let end = cache.rows.partition_point(|row| row.t <= now);
        let partial = cache.loaded_from.is_none() || !cache.retry_months.is_empty() || !cache.damaged_months.is_empty();
        project(&cache.rows[start..end], partial)
    }

    pub fn series_info(&self, series: &str, now: i64) -> Option<super::query::SeriesInfo> {
        self.with_visible_rows(series, now, |rows, partial| {
            let mut info = super::query::series_info(series, rows)?;
            info.partial = partial;
            Some(info)
        })
    }

    /// The series' records from the last 90 days, oldest first.
    pub fn read(&self, series: &str, now: i64) -> SeriesRead {
        self.with_visible_rows(series, now, |rows, partial| SeriesRead {
            rows: rows.to_vec(),
            partial,
        })
    }

    #[cfg(test)]
    fn records(&self, series: &str, now: i64) -> Vec<Record> {
        self.read(series, now).rows
    }

    /// Every series that has history files or was recorded this session.
    pub fn series(&self) -> std::io::Result<Vec<String>> {
        let mut names = self.cached_series();
        names.extend(self.files()?.into_iter().map(|(series, _, _)| series));
        Ok(names.into_iter().collect())
    }

    pub fn cached_series(&self) -> BTreeSet<String> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.series.iter().filter(|(_, cache)| !cache.rows.is_empty()).map(|(s, _)| s.clone()).collect()
    }

    /// A manual retry re-reads damaged files after repair. Emit one revision
    /// so a concurrent detail request cannot keep showing the old snapshot.
    pub fn retry_damaged(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let count = inner.series.len();
        inner.series.retain(|_, cache| cache.damaged_months.is_empty());
        if inner.series.len() != count { self.revision.fetch_add(1, Ordering::Release); }
    }

    /// Deletes every history file and forgets the cached records.
    pub fn clear(&self) -> std::io::Result<usize> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut removed = 0;
        let mut first_error = None;
        // Clear the remnants too, including a backup without its primary file.
        for entry in self.entries()? {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
            let original = name.strip_suffix(".backup").or_else(|| name.strip_suffix(".rewrite")).unwrap_or(name);
            if parse_file_name(original).is_some() {
                match fs::remove_file(&path) {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => { first_error.get_or_insert(error); }
                }
            }
        }
        if removed > 0 || first_error.is_none() {
            let changed = removed > 0 || inner.series.values().any(|cache| !cache.rows.is_empty());
            inner.series.clear();
            if changed { self.revision.fetch_add(1, Ordering::Release); }
        }
        // A failed manual clear requires another confirmation. Retention
        // retries must never repeat it or present it as a policy failure.
        if first_error.is_none() { inner.cleanup_error = None; }
        first_error.map_or(Ok(removed), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{WindowReading, HEARTBEAT_SECS};

    // 2026-11-15T00:00:00Z
    const NOW: i64 = 1_794_700_800;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cuo-history-{name}-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    fn cleanup_fixture(dir: PathBuf) {
        let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = fs::canonicalize(&dir).unwrap();
        assert_eq!(resolved.parent(), Some(parent.as_path()));
        assert!(resolved.file_name().unwrap().to_string_lossy().starts_with("cuo-history-"));
        fs::remove_dir_all(resolved).unwrap();
    }

    fn record(t: i64, five: f64) -> Record {
        Record {
            t,
            acct: Some("a".into()),
            pool: None,
            fh: Some(WindowReading { u: five, r: Some(NOW + 3_600) }),
            wk: None,
            ar: None,
        }
    }

    #[test]
    fn tab_summary_matches_detail_across_cutoff_rollback_and_clear() {
        let dir = temp_dir("tab-summary");
        let store = Store::new(dir.clone());
        let check = |now| {
            let info = store.series_info("codex", now).unwrap();
            let read = store.read("codex", now);
            assert_eq!(info.partial, read.partial);
            assert_eq!(info.first_at, read.rows.first().map(|r| r.t));
            assert_eq!(info.last_at, read.rows.last().map(|r| r.t));
            assert_eq!(info.records, read.rows.len());
            info.records
        };
        for (t, u) in [(NOW - RETENTION_SECS, 1.0), (NOW, 2.0), (NOW + 1, 3.0)] {
            assert!(store.append("codex", record(t, u), t).unwrap());
        }
        assert_eq!(check(NOW), 2);
        assert_eq!(check(NOW + 1), 2);
        assert_eq!(check(NOW - 1), 1);
        store.clear().unwrap();
        assert_eq!(check(NOW), 0);
        assert!(store.series_info("../invalid", NOW).is_none());
        cleanup_fixture(dir);
    }

    #[test]
    fn previews_ignore_later_appends_and_invalidate_on_clear_or_retention_change() {
        let dir = temp_dir("preview-snapshot");
        let store = Store::new(dir.clone());
        let snapshot = || store.preview_snapshot(&mut store.inner.lock().unwrap(), HistoryRetention::All, NOW).unwrap();
        store.append("codex", record(NOW - 1, 3.0), NOW).unwrap();
        let before = snapshot();
        let size = before.files[0].1;
        store.append("codex", record(NOW, 4.0), NOW).unwrap();
        let info = store.inspect_if_current(before).unwrap().unwrap();
        assert_eq!(info.total_bytes, size);
        assert_eq!(info.last_at, Some(NOW - 1));
        let older = snapshot();
        store.set_retention(HistoryRetention::ThreeMonths, NOW).unwrap();
        assert!(store.inspect_if_current(older).is_none());
        let pending = snapshot();
        assert_eq!(store.clear().unwrap(), 1);
        assert!(store.inspect_if_current(pending).is_none());
        assert_eq!(store.storage_info(HistoryRetention::All, NOW).unwrap().last_at, None);
        assert_eq!(store.read("codex", NOW).rows.len(), 0);
        cleanup_fixture(dir);
    }

    #[test]
    fn file_names_parse_only_history_files() {
        let (series, month) = parse_file_name("dsh-burn-0123456789abcdef-2026-11.jsonl").unwrap();
        assert_eq!(series, "dsh-burn-0123456789abcdef");
        assert_eq!(month, NaiveDate::from_ymd_opt(2026, 11, 1).unwrap());
        assert_eq!(parse_file_name("codex-2026-01.jsonl").unwrap().0, "codex");
        for bad in ["codex-2026-13.jsonl", "codex-2026-1.jsonl", "codex.jsonl", "notes-2026-11.jsonl", "codex-2026-11.json", "-2026-11.jsonl"] {
            assert!(parse_file_name(bad).is_none(), "{bad}");
        }
        assert_eq!(month_end(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()), 1_798_761_600);
    }

    #[test]
    fn appends_survive_a_reload_and_skip_a_broken_last_line() {
        let dir = temp_dir("reload");
        let store = Store::new(dir.clone());
        assert!(store.append("codex", record(NOW, 1.0), NOW).unwrap());
        assert!(!store.append("codex", record(NOW + 60, 1.0), NOW + 60).unwrap(), "unchanged reading");
        assert!(store.append("codex", record(NOW + 120, 2.0), NOW + 120).unwrap());
        assert!(store.append("codex", record(NOW + 120 + HEARTBEAT_SECS, 2.0), NOW + 120 + HEARTBEAT_SECS).unwrap());
        let path = dir.join("codex-2026-11.jsonl");
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{\"t\":17950").unwrap();

        let reloaded = Store::new(dir.clone());
        let records = reloaded.records("codex", NOW + 7_200);
        assert_eq!(records.iter().map(|r| r.t).collect::<Vec<_>>(), vec![NOW, NOW + 120, NOW + 120 + HEARTBEAT_SECS]);
        assert_eq!(reloaded.series().unwrap(), vec!["codex".to_string()]);
        // The next line after a cut-off one is still readable.
        let next = NOW + 120 + 2 * HEARTBEAT_SECS;
        assert!(reloaded.append("codex", record(next, 3.0), next).unwrap());
        assert_eq!(Store::new(dir.clone()).records("codex", next).last().map(|r| r.t), Some(next));
        cleanup_fixture(dir);
    }

    #[test]
    fn missing_and_unreadable_directories_are_distinct_and_recover_without_restart() {
        let root = temp_dir("directory-retry");
        let dir = root.join("history");
        let store = Store::new(dir.clone());
        assert!(store.series().unwrap().is_empty());
        assert!(!dir.exists());
        fs::write(&dir, "not a directory").unwrap();
        assert!(store.series().is_err());
        assert!(store.read("codex", NOW).partial);
        fs::remove_file(&dir).unwrap();
        Store::new(dir.clone()).append("codex", record(NOW, 1.0), NOW).unwrap();
        assert_eq!(store.series().unwrap(), ["codex"]);
        let recovered = store.read("codex", NOW);
        assert!(!recovered.partial);
        assert_eq!(recovered.rows, [record(NOW, 1.0)]);
        cleanup_fixture(root);
    }

    #[test]
    fn missing_month_is_retired_only_after_a_successful_directory_scan() {
        let root = temp_dir("retire-missing");
        let dir = root.join("history");
        let hidden = root.join("hidden");
        fs::create_dir(&dir).unwrap();
        let blocked = dir.join("codex-2026-10.jsonl");
        fs::create_dir(&blocked).unwrap();
        let good = record(NOW, 1.0);
        fs::write(dir.join("codex-2026-11.jsonl"), serde_json::to_string(&good).unwrap()).unwrap();
        // A different series' file in the same month cannot keep this retry alive.
        fs::write(dir.join("claude-2026-10.jsonl"), "").unwrap();
        let store = Store::new(dir.clone());
        assert!(store.read("codex", NOW).partial);
        fs::remove_dir(&blocked).unwrap();
        fs::rename(&dir, &hidden).unwrap();
        fs::write(&dir, "blocked").unwrap();
        let failed = store.read("codex", NOW);
        assert!(failed.partial);
        assert_eq!(failed.rows, [good.clone()]);
        assert_eq!(store.inner.lock().unwrap().series["codex"].retry_months.len(), 1);
        fs::remove_file(&dir).unwrap();
        fs::rename(&hidden, &dir).unwrap();
        let recovered = store.read("codex", NOW);
        assert!(!recovered.partial);
        assert_eq!(recovered.rows, [good]);
        cleanup_fixture(root);
    }

    #[test]
    fn partial_month_is_retried_and_merged_with_later_appends_without_duplicates() {
        let dir = temp_dir("retry-month");
        let october = NOW - 30 * 86_400;
        let blocked = dir.join("codex-2026-10.jsonl");
        // A directory at the monthly path fails on open or read across platforms.
        fs::create_dir(&blocked).unwrap();
        let november = dir.join("codex-2026-11.jsonl");
        fs::write(&november, format!("{}\n{{truncated", serde_json::to_string(&record(NOW, 2.0)).unwrap())).unwrap();
        let store = Store::new(dir.clone());
        let first = store.read("codex", NOW);
        assert!(first.partial);
        assert_eq!(first.rows, [record(NOW, 2.0)]);
        assert!(store.append("codex", record(NOW + 60, 3.0), NOW + 60).unwrap());
        fs::remove_dir(&blocked).unwrap();
        fs::write(&blocked, serde_json::to_string(&record(october, 1.0)).unwrap()).unwrap();
        let recovered = store.read("codex", NOW + 60);
        assert!(!recovered.partial);
        assert_eq!(recovered.rows, [record(october, 1.0), record(NOW, 2.0), record(NOW + 60, 3.0)]);
        assert_eq!(Store::new(dir.clone()).records("codex", NOW + 60), recovered.rows);
        cleanup_fixture(dir);
    }

    #[cfg(windows)]
    #[test]
    fn locked_month_recovers_after_file_is_released() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = temp_dir("locked-month");
        let path = dir.join("codex-2026-11.jsonl");
        fs::write(&path, serde_json::to_string(&record(NOW, 1.0)).unwrap()).unwrap();
        let lock = OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let store = Store::new(dir.clone());
        let inaccessible = store.read("codex", NOW);
        assert!(inaccessible.partial && inaccessible.rows.is_empty());
        drop(lock);
        let complete = store.read("codex", NOW);
        assert!(!complete.partial);
        assert_eq!(complete.rows, [record(NOW, 1.0)]);
        cleanup_fixture(dir);
    }

    #[test]
    fn rollback_reloads_the_part_of_the_query_range_that_was_outside_the_cache() {
        let dir = temp_dir("rollback-range");
        let store = Store::new(dir.clone());
        assert!(store.append("codex", record(NOW, 1.0), NOW).unwrap());
        let fast_clock = NOW + RETENTION_SECS + 1;
        assert!(store.records("codex", fast_clock).is_empty());
        assert!(!store.append("codex", record(NOW, 1.0), NOW).unwrap());
        assert_eq!(store.records("codex", NOW), [record(NOW, 1.0)]);
        cleanup_fixture(dir);
    }

    #[test]
    fn clock_rollback_isolates_future_rows_without_losing_them_or_replaying_snapshots() {
        for skew in [300, 86_400, 31 * 86_400] {
            let dir = temp_dir("rollback");
            let store = Store::new(dir.clone());
            let future = NOW + skew;
            assert!(store.append("codex", record(NOW - 60, 1.0), NOW - 60).unwrap());
            assert!(store.append("codex", record(future, 2.0), future).unwrap());
            assert_eq!(store.records("codex", NOW), [record(NOW - 60, 1.0)]);
            assert!(!store.append("codex", record(NOW, 1.0), NOW).unwrap());
            assert!(store.append("codex", record(NOW, 3.0), NOW).unwrap());
            assert!(!store.append("codex", record(NOW, 3.0), NOW).unwrap());

            let restarted = Store::new(dir.clone());
            assert_eq!(restarted.records("codex", NOW), [record(NOW - 60, 1.0), record(NOW, 3.0)]);
            assert!(restarted.append("codex", record(NOW + 60, 4.0), NOW + 60).unwrap());
            assert!(!restarted.append("codex", record(future, 2.0), future).unwrap());
            assert_eq!(restarted.records("codex", future), [
                record(NOW - 60, 1.0), record(NOW, 3.0), record(NOW + 60, 4.0), record(future, 2.0)
            ]);
            let lines: usize = restarted.files().unwrap().iter()
                .map(|(_, _, path)| fs::read_to_string(path).unwrap().lines().count()).sum();
            assert_eq!(lines, 4);
            cleanup_fixture(dir);
        }
    }

    #[test]
    fn records_roll_into_monthly_files_and_old_months_are_pruned() {
        let dir = temp_dir("prune");
        let store = Store::new(dir.clone());
        let july = 1_783_382_400; // 2026-07-07
        let october = 1_791_331_200; // 2026-10-07
        store.append("claude", record(july, 1.0), july).unwrap();
        store.append("claude", record(october, 2.0), october).unwrap();
        assert!(dir.join("claude-2026-07.jsonl").is_file());
        assert!(dir.join("claude-2026-10.jsonl").is_file());

        // 2026-11-15 is more than 90 days after July ended, but not October.
        let later = Store::with_retention(dir.clone(), HistoryRetention::ThreeMonths);
        let records = later.records("claude", NOW);
        assert_eq!(records.iter().map(|r| r.t).collect::<Vec<_>>(), vec![october]);
        assert!(!dir.join("claude-2026-07.jsonl").exists());
        assert!(dir.join("claude-2026-10.jsonl").is_file());
        cleanup_fixture(dir);
    }

    #[test]
    fn all_retention_preserves_old_files_while_queries_stay_at_ninety_days() {
        let dir = temp_dir("all-retention");
        let july = 1_783_382_400;
        let october = 1_791_331_200;
        let store = Store::new(dir.clone());
        store.append("codex", record(july, 1.0), july).unwrap();
        store.append("codex", record(october, 2.0), october).unwrap();
        let upgraded = Store::with_retention(dir.clone(), HistoryRetention::All);
        upgraded.set_retention(HistoryRetention::All, NOW).unwrap();
        assert!(dir.join("codex-2026-07.jsonl").exists());
        assert_eq!(upgraded.records("codex", NOW).iter().map(|r| r.t).collect::<Vec<_>>(), vec![october]);
        cleanup_fixture(dir);
    }

    #[test]
    fn shorter_retention_rewrites_only_the_expired_boundary_lines() {
        let dir = temp_dir("boundary-retention");
        let store = Store::new(dir.clone());
        let cutoff = HistoryRetention::ThreeMonths.cutoff(NOW).unwrap();
        let month = month_label(cutoff);
        let path = dir.join(format!("codex-{month}.jsonl"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, format!("{}\n{}\n",
            serde_json::to_string(&record(cutoff - 60, 1.0)).unwrap(),
            serde_json::to_string(&record(cutoff + 60, 2.0)).unwrap())).unwrap();
        let before = store.storage_info(HistoryRetention::ThreeMonths, NOW).unwrap();
        assert_eq!(before.delete_records, 1);
        store.set_retention(HistoryRetention::ThreeMonths, NOW).unwrap();
        let lines = fs::read_to_string(&path).unwrap();
        assert_eq!(lines.lines().count(), 1);
        assert!(lines.contains(&(cutoff + 60).to_string()));
        assert!(!path.with_extension("jsonl.backup").exists());
        cleanup_fixture(dir);
    }

    #[test]
    fn calendar_month_cutoffs_clamp_at_the_end_of_short_months() {
        let date = chrono::NaiveDate::from_ymd_opt(2027, 5, 31).unwrap().and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp();
        let cutoff = HistoryRetention::ThreeMonths.cutoff(date).unwrap();
        let expected = chrono::NaiveDate::from_ymd_opt(2027, 2, 28).unwrap().and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp();
        assert_eq!(cutoff, expected);
    }

    #[test]
    fn truncated_boundary_line_does_not_block_storage_info_or_pruning() {
        let dir = temp_dir("broken-boundary");
        let cutoff = HistoryRetention::ThreeMonths.cutoff(NOW).unwrap();
        let path = dir.join(format!("codex-{}.jsonl", month_label(cutoff)));
        let old = serde_json::to_string(&record(cutoff - 60, 1.0)).unwrap();
        let keep = serde_json::to_string(&record(cutoff + 60, 2.0)).unwrap();
        fs::write(&path, format!("{old}\n{keep}\n{{broken")).unwrap();
        let store = Store::new(dir.clone());
        let before = store.storage_info(HistoryRetention::ThreeMonths, NOW).unwrap();
        assert_eq!(before.delete_records, 1);
        assert_eq!(before.last_at, Some(cutoff + 60));
        store.set_retention(HistoryRetention::ThreeMonths, NOW).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{keep}\n"));
        assert!(!path.with_extension("jsonl.rewrite").exists());
        assert!(store.storage_info(HistoryRetention::All, NOW).unwrap().cleanup_error.is_none());
        cleanup_fixture(dir);
    }

    #[test]
    fn lone_backup_can_be_read_and_recovered_before_appending() {
        let dir = temp_dir("restore-boundary");
        let original = dir.join(format!("codex-{}.jsonl", month_label(NOW)));
        let backup = original.with_extension("jsonl.backup");
        let rewrite = original.with_extension("jsonl.rewrite");
        let saved = format!("{}\n", serde_json::to_string(&record(NOW, 1.0)).unwrap());
        fs::write(&backup, &saved).unwrap();
        fs::write(&rewrite, b"incomplete").unwrap();
        let store = Store::new(dir.clone());
        let info = store.storage_info(HistoryRetention::All, NOW).unwrap();
        assert_eq!(info.total_bytes, saved.len() as u64);
        assert_eq!(info.first_at, Some(NOW));
        assert_eq!(store.records("codex", NOW).len(), 1);
        assert!(store.append("codex", record(NOW + 60, 2.0), NOW + 60).unwrap());
        assert_eq!(fs::read_to_string(&original).unwrap().lines().count(), 2);
        assert!(!backup.exists() && !rewrite.exists());
        cleanup_fixture(dir);
    }

    #[test]
    fn storage_info_clears_cleanup_error_after_retry_succeeds() {
        let dir = temp_dir("retry-cleanup");
        let rewrite = dir.join(format!("codex-{}.jsonl.rewrite", month_label(NOW)));
        fs::create_dir(&rewrite).unwrap();
        let store = Store::new(dir.clone());
        assert!(store.set_retention(HistoryRetention::All, NOW).is_err());
        fs::remove_dir(&rewrite).unwrap();
        assert!(store.storage_info(HistoryRetention::All, NOW).unwrap().cleanup_error.is_some());
        assert!(store.storage_info(HistoryRetention::All, NOW + PRUNE_RETRY_SECS).unwrap().cleanup_error.is_none());
        cleanup_fixture(dir);
    }

    #[test]
    fn existing_move_destination_is_never_replaced() {
        let dir = temp_dir("move-conflict");
        let source = dir.join("source");
        let target = dir.join("target");
        fs::write(&source, b"new source").unwrap();
        fs::write(&target, b"existing target").unwrap();
        assert!(move_without_replace(&source, &target).is_err());
        assert_eq!(fs::read(&source).unwrap(), b"new source");
        assert_eq!(fs::read(&target).unwrap(), b"existing target");
        cleanup_fixture(dir);
    }

    #[test]
    fn clear_invalidates_partial_removal_and_restarts_recording_without_tombstones() {
        let dir = temp_dir("clear-partial");
        let store = Store::new(dir.clone());
        assert_eq!(store.clear().unwrap(), 0);
        assert_eq!(store.revision(), 0);
        store.append("codex", record(NOW, 1.0), NOW).unwrap();
        assert_eq!(store.revision(), 0);
        let blocked = dir.join("claude-2026-11.jsonl");
        fs::create_dir(&blocked).unwrap();
        assert!(store.clear().is_err());
        assert!(store.inner.lock().unwrap().cleanup_error.is_none());
        assert_eq!(store.revision(), 1);
        assert!(store.records("codex", NOW).is_empty());
        fs::remove_dir(&blocked).unwrap();
        assert!(store.append("codex", record(NOW + 60, 1.0), NOW + 60).unwrap());
        assert_eq!(store.clear().unwrap(), 1);
        assert_eq!(store.revision(), 2);
        cleanup_fixture(dir);
    }

    #[test]
    fn retention_changes_and_later_automatic_pruning_advance_the_revision() {
        let dir = temp_dir("prune-revision");
        let store = Store::new(dir.clone());
        let cutoff = HistoryRetention::ThreeMonths.cutoff(NOW).unwrap();
        let file = dir.join(format!("codex-{}.jsonl", month_label(cutoff)));
        store.append("codex", record(cutoff + 60, 1.0), cutoff + 60).unwrap();
        store.set_retention(HistoryRetention::ThreeMonths, NOW).unwrap();
        assert_eq!(store.revision(), 1);
        assert!(!fs::read_to_string(&file).unwrap().is_empty());
        store.read("codex", NOW + PRUNE_INTERVAL_SECS);
        assert!(fs::read_to_string(file).unwrap().is_empty());
        assert_eq!(store.revision(), 2);
        cleanup_fixture(dir);
    }

    #[test]
    fn clear_removes_files_and_cached_records() {
        let dir = temp_dir("clear");
        let store = Store::new(dir.clone());
        store.append("antigravity", record(NOW, 1.0), NOW).unwrap();
        fs::write(dir.join("unrelated.txt"), "keep").unwrap();
        for name in ["codex-2025-08.jsonl.backup", "codex-2025-08.jsonl.rewrite"] {
            fs::write(dir.join(name), "interrupted").unwrap();
        }
        store.clear().unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert!(store.records("antigravity", NOW).is_empty());
        assert!(store.series().unwrap().is_empty());
        assert!(dir.join("unrelated.txt").is_file());
        assert!(Store::new(dir.clone()).series().unwrap().is_empty());
        // Recording starts again from scratch after a clear.
        assert!(store.append("antigravity", record(NOW + 60, 1.0), NOW + 60).unwrap());
        cleanup_fixture(dir);
    }

    #[test]
    fn an_invalid_series_is_refused() {
        let dir = temp_dir("invalid");
        let store = Store::new(dir.clone());
        assert!(store.append("../codex", record(NOW, 1.0), NOW).is_err());
        assert!(store.records("../codex", NOW).is_empty());
        cleanup_fixture(dir);
    }

    #[test]
    fn damaged_lines_are_reported_and_survive_retention() {
        let dir = temp_dir("damage");
        let cutoff = HistoryRetention::ThreeMonths.cutoff(NOW).unwrap();
        let path = dir.join(format!("codex-{}.jsonl", month_label(cutoff)));
        let old = serde_json::to_string(&record(cutoff - 60, 1.0)).unwrap();
        let keep = serde_json::to_string(&record(cutoff + 60, 2.0)).unwrap();
        fs::write(&path, format!("{old}\ninvalid\n{keep}\n")).unwrap();
        let broken = dir.join(format!("claude-{}.jsonl", month_label(NOW)));
        let invalid = record(NOW, 101.0);
        let mut overflow = record(NOW, 60.0);
        overflow.fh.as_mut().unwrap().r = Some(i64::MAX);
        fs::write(&broken, format!("damaged\n{}\n{}", serde_json::to_string(&invalid).unwrap(),
            serde_json::to_string(&overflow).unwrap())).unwrap();
        let store = Store::new(dir.clone());
        // Read the boundary month while it is still in the 90 day range.
        let read = store.read("codex", NOW - 5 * 86400);
        assert!(read.partial && read.rows.len() == 2);
        let info = store.series_info("claude", NOW).unwrap();
        assert!(info.partial && info.records == 0);
        let preview = store.storage_info(HistoryRetention::ThreeMonths, NOW).unwrap();
        assert_eq!(preview.delete_records, 1);
        assert_eq!(preview.damaged_lines, 4);
        fs::write(&broken, serde_json::to_vec(&record(NOW, 5.0)).unwrap()).unwrap();
        store.retry_damaged();
        assert!(!store.read("claude", NOW).partial);
        assert_eq!(store.records("claude", NOW), [record(NOW, 5.0)]);
        store.set_retention(HistoryRetention::ThreeMonths, NOW).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("invalid\n{keep}\n"));
        store.set_retention(HistoryRetention::ThreeMonths, NOW + 40 * 86400).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"invalid\n");
        cleanup_fixture(dir);
    }

    #[test]
    fn maintenance_prunes_while_recording_is_off_and_retries_after_failure() {
        let dir = temp_dir("maintenance");
        let store = Store::new(dir.clone());
        let cutoff = HistoryRetention::ThreeMonths.cutoff(NOW).unwrap();
        let file = dir.join(format!("codex-{}.jsonl", month_label(cutoff)));
        store.append("codex", record(cutoff + 60, 1.0), cutoff + 60).unwrap();
        assert!(!store.maintenance_due(NOW));
        store.set_retention(HistoryRetention::ThreeMonths, NOW).unwrap();
        let due = NOW + PRUNE_INTERVAL_SECS;
        assert!(!store.maintenance_due(due - 1));
        assert!(store.maintenance_due(due));
        let blocked = file.with_extension("jsonl.rewrite");
        fs::create_dir(&blocked).unwrap();
        store.maintain(due);
        assert!(!store.maintenance_due(due + PRUNE_RETRY_SECS - 1));
        fs::remove_dir(blocked).unwrap();
        assert!(store.maintenance_due(due + PRUNE_RETRY_SECS));
        store.maintain(due + PRUNE_RETRY_SECS);
        assert!(fs::read(&file).unwrap().is_empty());
        assert_eq!(store.revision(), 2);
        store.maintain(due + 40 * 86400);
        assert!(!file.exists());
        cleanup_fixture(dir);
    }

    #[test]
    fn oversized_line_stops_cleanup_before_replacing_the_source() {
        let dir = temp_dir("oversize");
        let store = Store::new(dir.clone());
        let path = dir.join("codex-2026-11.jsonl");
        let large = vec![b'x'; 1024 * 1024 + 1];
        fs::write(&path, &large).unwrap();
        assert!(store.read("codex", NOW).partial);
        assert!(store.storage_info(HistoryRetention::All, NOW).is_err());
        assert!(store.set_retention(HistoryRetention::ThreeMonths, NOW + 150 * 86400).is_err());
        assert_eq!(store.inner.lock().unwrap().cleanup_error.as_deref(), Some("invalidData"));
        assert_eq!(fs::read(path).unwrap(), large);
        cleanup_fixture(dir);
    }
}
