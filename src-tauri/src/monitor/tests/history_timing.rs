//! Offline Windows timings. One test process per scale keeps peak working
//! sets independent. "Cold" means a new Store, not a flushed OS file cache.
use super::*;
use crate::{
    codex::reader::unix_now,
    config::HistoryRetention,
    history::{query, store::StoreTiming, Record, Store, WindowReading, RETENTION_SECS},
};
use std::{
    fs,
    io::{BufWriter, Write},
    os::windows::process::CommandExt,
    path::Path,
    sync::{atomic::AtomicU64, mpsc},
    time::{Duration, Instant},
};

const SERIES: [&str; 4] = ["codex", "claude", "antigravity", "dsh-synthetic"];
const MINUTES: i64 = 24 * 60;

// Generate just one copy of each UTC month, outside measured sections. The
// series is encoded in the file name. Each reading consumes exactly 0.25%.
fn seed(dir: &Path, days: i64, now: i64) {
    fs::create_dir(dir).unwrap();
    let start = now - days * MINUTES * 60;
    let mut month = String::new();
    let mut writer = None::<BufWriter<fs::File>>;
    for i in 0..days * MINUTES {
        let t = start + i * 60;
        if i == 0 || t % 86_400 == 0 {
            let label = chrono::DateTime::from_timestamp(t, 0)
                .unwrap().format("%Y-%m").to_string();
            if label != month {
                if let Some(file) = &mut writer { file.flush().unwrap(); }
                month = label;
                let path = dir.join(format!("codex-{month}.jsonl"));
                writer = Some(BufWriter::new(fs::File::create_new(path).unwrap()));
            }
        }
        let row = Record {
            t, acct: None, pool: None, wk: None, ar: None,
            fh: Some(WindowReading {
                u: (i % 300 + 1) as f64 / 4.0,
                r: Some(t + (300 - i % 300) * 60),
            }),
        };
        let file = writer.as_mut().unwrap();
        serde_json::to_writer(&mut *file, &row).unwrap();
        file.write_all(b"\n").unwrap();
    }
    writer.unwrap().flush().unwrap();
    let files: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    for file in files {
        let name = file.file_name().unwrap().to_str().unwrap();
        for series in &SERIES[1..] {
            fs::copy(&file, dir.join(name.replace("codex", series))).unwrap();
        }
    }
}

fn elapsed_us(start: Instant) -> u64 {
    start.elapsed().as_micros() as u64
}

struct TimedSource {
    fetched_at: i64,
    start: StdMutex<Option<Instant>>,
    published_us: AtomicU64,
}

impl UsageSource for TimedSource {
    async fn read_usage(&self, state: &ProviderRuntime) -> Result<RawCodexUsage, String> {
        let mut raw = sample(state.provider);
        raw.fetched_at = self.fetched_at;
        raw.five_hour.used_percent = Some((self.fetched_at % 100) as f64);
        *self.start.lock().unwrap() = Some(Instant::now());
        Ok(raw)
    }
}

impl TrayPresentationSink for TimedSource {
    fn present(&self, _: TrayPresentation) {}
    fn app_handle(&self) -> Option<&AppHandle> { None }
    fn publish_snapshot(&self, _: &crate::monitor::Snapshot) {
        if let Some(start) = self.start.lock().unwrap().take() {
            self.published_us.store(elapsed_us(start), Ordering::Relaxed);
        }
    }
}

async fn measure_refresh(owner: &AppState, fetched_at: i64) -> (u64, u64) {
    let source = TimedSource {
        fetched_at,
        start: StdMutex::new(None),
        published_us: AtomicU64::new(u64::MAX),
    };
    let probe = owner.history.timing.get().unwrap();
    probe.append_wait_us.store(u64::MAX, Ordering::Relaxed);
    refresh_usage(&source, &owner.monitors.get(Provider::Codex)).await.unwrap();
    let wait = probe.append_wait_us.load(Ordering::Relaxed);
    let published = source.published_us.load(Ordering::Relaxed);
    assert_ne!(wait, u64::MAX, "append was not reached");
    assert_ne!(published, u64::MAX, "snapshot was not published");
    (wait, published)
}

fn report(days: i64, metric: &str, samples: &[u64]) {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    println!("history_timing {}", serde_json::json!({
        "days": days, "metric": metric, "unit": "us", "count": n,
        "median": sorted[(n - 1) / 2], "p95": sorted[(95 * n).div_ceil(100) - 1],
        "samples": samples
    }));
}

#[tokio::test]
#[ignore = "synthetic history timing on Windows x64"]
async fn offline_history_timings() {
    let days: i64 = std::env::var("QUOTA_HISTORY_DAYS").unwrap().parse().unwrap();
    assert!(matches!(days, 7 | 90 | 365));
    let dir = std::env::temp_dir().join(format!("quota-history-timing-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let history = dir.join("history");
    // Keep live appends outside the fixed measurement range in every round.
    let now = unix_now().div_euclid(60) * 60 - 180;
    let range = (days * MINUTES * 60).min(RETENTION_SECS);
    seed(&history, days, now);
    let mut cold = Vec::new();
    let mut hot = Vec::new();
    let mut detail = Vec::new();
    let mut preview = Vec::new();
    let mut baseline = Vec::new();
    let mut concurrent = Vec::new();
    let mut locked_samples = Vec::new();
    let mut locked_preview = Vec::new();
    for round in 0..3 {
        let mut settings = OverlaySettings::default();
        settings.migrate();
        settings.record_usage_history = true;
        settings.history_retention = HistoryRetention::All;
        let config = ConfigManager::with_runtime_dir(dir.clone());
        config.save_settings_checked(&settings).unwrap();
        let owner = Arc::new(AppState::new(config, settings));
        let store = &owner.history;
        assert_eq!(store.series().unwrap().len(), SERIES.len());
        for series in SERIES {
            for timings in [&mut cold, &mut hot] {
                let start = Instant::now();
                let read = store.read(series, now);
                timings.push(elapsed_us(start));
                assert!(!read.partial);
                assert_eq!(read.rows.len() as i64, range / 60);
                assert_eq!(read.rows.first().unwrap().t, now - range);
                assert_eq!(read.rows.last().unwrap().t, now - 60);
            }
            // Mirror get_usage_history, including JSON serialization but no IPC.
            let start = Instant::now();
            let read = store.read(series, now);
            let view = query::view(series, &read.rows, now - range, now, now, &chrono::Local).unwrap();
            let encoded = serde_json::to_vec(&view).unwrap();
            detail.push(elapsed_us(start));
            assert!(!encoded.is_empty() && !read.partial);
            let used: f64 = view.days.iter().map(|d| d.five_hour).sum();
            assert_eq!(used, (read.rows.len() - 1) as f64 / 4.0);
            assert_eq!(view.windows.len(), view.resets.len() + 1);
            assert_eq!(view.windows[0].last_seen, now - 60);
            assert_eq!(view.windows.last().unwrap().first_seen, now - range);
        }

        let (preview_started, rx) = mpsc::channel();
        store.timing.set(StoreTiming { preview_started, append_wait_us: AtomicU64::new(0) }).unwrap();
        let fetched_at = unix_now() - 15 + round * 4;
        baseline.push(measure_refresh(&owner, fetched_at).await);
        // Alternate the order within each scale and use the exact same scanner
        // for both modes. Only the duration of the write lock differs.
        for i in 0..2 {
            let locked = (round + i) % 2 == 0;
            let other = owner.clone();
            let worker = std::thread::spawn(move || {
                let start = Instant::now();
                let result = if locked {
                    other.history.locked_preview_for_timing(HistoryRetention::ThreeMonths, now)
                } else {
                    other.history.storage_info(HistoryRetention::ThreeMonths, now)
                }.unwrap();
                (elapsed_us(start), result)
            });
            rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let after = fetched_at + i + 1;
            let sample = measure_refresh(&owner, after).await;
            let (duration, info) = worker.join().unwrap();
            assert_eq!(info.first_at, Some(now - days * MINUTES * 60));
            assert_eq!(info.last_at, Some(after - 1));
            assert_eq!(store.read("codex", unix_now()).rows.last().unwrap().t, after);
            if locked {
                locked_preview.push(duration);
                locked_samples.push(sample);
            } else {
                preview.push(duration);
                concurrent.push(sample);
            }
        }
        if round == 2 {
            assert!(store.clear().unwrap() > 0);
            assert!(store.series().unwrap().is_empty());
            assert!(Store::new(history.clone()).series().unwrap().is_empty());
        }
    }
    report(days, "cold_store_read", &cold);
    report(days, "hot_store_read", &hot);
    report(days, "detail_including_json", &detail);
    report(days, "retention_preview", &preview);
    report(days, "locked_preview", &locked_preview);
    for (suffix, rows) in [("alone", baseline), ("under_lock", locked_samples), ("during_preview", concurrent)] {
        let (wait, publish): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        report(days, &format!("append_wait_{suffix}"), &wait);
        report(days, &format!("sample_to_publish_{suffix}"), &publish);
    }
    // Outside timed sections. This Windows process ran just this scale.
    let peak = std::process::Command::new("powershell.exe")
        .creation_flags(0x08000000)
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!("(Get-Process -Id {}).PeakWorkingSet64", std::process::id()))
        .output().unwrap();
    assert!(peak.status.success());
    let bytes: u64 = std::str::from_utf8(&peak.stdout).unwrap().trim().parse().unwrap();
    println!("history_timing {}", serde_json::json!({
        "days": days, "peakWorkingSetBytes": bytes, "series": SERIES.len(),
        "rowsPerSeries": days * MINUTES, "rounds": 3
    }));
    assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
    fs::remove_dir_all(dir).unwrap();
}
