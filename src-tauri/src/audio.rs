use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rodio::{Decoder, DeviceSinkBuilder, Player, Source};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::notify::QuotaKind;
use crate::config::Provider;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackContext {
    pub provider: Provider,
    /// Only previews are cancellable and have an ID.
    pub playback_id: Option<String>,
}

type NotificationErrorMap = HashMap<(Provider, QuotaKind), (PathBuf, &'static str)>;

#[derive(Clone, Default)]
struct NotificationErrors(Arc<Mutex<NotificationErrorMap>>);

impl NotificationErrors {
    fn get(&self, provider: Provider, kind: QuotaKind, path: &Path) -> Option<&'static str> {
        let errors = self.0.lock().unwrap_or_else(|e| e.into_inner());
        errors.get(&(provider, kind)).filter(|(file, _)| file == path).map(|(_, key)| *key)
    }

    fn clear_changed_paths(&self, settings: &crate::config::OverlaySettings) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).retain(|(provider, kind), (path, _)| {
            let pref = settings.preference(*provider);
            let saved = match kind {
                QuotaKind::FiveHour => pref.five_hour_sound_path,
                QuotaKind::Week => pref.weekly_sound_path,
            };
            saved.as_deref().map(Path::new) == Some(path.as_path())
        });
    }

    fn record(&self, job: &AudioJob, error: Option<&AudioError>) -> bool {
        if job.preview() { return false; }
        let key = (job.context.provider, job.kind);
        let mut errors = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match error {
            Some(error) => { errors.insert(key, (job.path.clone(), error.key())); true }
            None => errors.remove(&key).is_some(),
        }
    }

    fn publish(&self, app: &AppHandle, job: &AudioJob, error: Option<&AudioError>) {
        if self.record(job, error) {
            // Never broadcast local file names or decoder messages.
            let _ = app.emit("notification_sound_changed", serde_json::json!({
                "provider": job.context.provider, "kind": job.kind
            }));
        }
    }
}


const MAX_PLAYBACK: Duration = Duration::from_secs(10);
const PREVIEW_REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const WORKER_POLL: Duration = Duration::from_millis(25);
const DEVICE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    UnsupportedFormat,
    PathMissing,
    Undecodable(String),
    DeviceUnavailable,
    Busy,
}

impl AudioError {
    pub fn key(&self) -> &'static str {
        match self {
            Self::UnsupportedFormat => "sound_unsupported_format",
            Self::PathMissing => "sound_path_missing",
            Self::Undecodable(_) => "sound_undecodable",
            Self::DeviceUnavailable => "sound_device_unavailable",
            Self::Busy => "sound_audio_busy",
        }
    }
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Undecodable(detail) => write!(f, "{}: {detail}", self.key()),
            _ => f.write_str(self.key()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeInfo {
    pub container: &'static str,
}

pub fn probe_audio(path: &Path) -> Result<ProbeInfo, AudioError> {
    let container = supported_container(path)?;
    if !path.is_file() {
        return Err(AudioError::PathMissing);
    }
    let file = File::open(path).map_err(|_| AudioError::PathMissing)?;
    let mut decoder =
        Decoder::try_from(file).map_err(|error| AudioError::Undecodable(error.to_string()))?;
    let mut decoded = 0usize;
    for sample in decoder
        .by_ref()
        .take_duration(Duration::from_secs(1))
        .take(8_192)
    {
        let _ = sample;
        decoded += 1;
    }
    if decoded == 0 {
        return Err(AudioError::Undecodable("empty audio stream".into()));
    }
    Ok(ProbeInfo { container })
}

fn supported_container(path: &Path) -> Result<&'static str, AudioError> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mp3") => Ok("mp3"),
        Some("aac") => Ok("aac-adts"),
        Some("m4a") => Ok("m4a"),
        Some("wav") => Ok("wav"),
        _ => Err(AudioError::UnsupportedFormat),
    }
}

fn load_limited_source(path: &Path) -> Result<impl Source + Send + 'static, AudioError> {
    if !path.is_file() {
        return Err(AudioError::PathMissing);
    }
    let file = File::open(path).map_err(|_| AudioError::PathMissing)?;
    let source =
        Decoder::try_from(file).map_err(|error| AudioError::Undecodable(error.to_string()))?;
    Ok(source.take_duration(MAX_PLAYBACK))
}

enum AudioCommand {
    EnqueueNotification {
        path: PathBuf,
        kind: QuotaKind,
        provider: Provider,
    },
    Preview {
        path: PathBuf,
        kind: QuotaKind,
        context: PlaybackContext,
        reply: mpsc::SyncSender<Result<(), AudioError>>,
    },
    StopPreview(Option<String>),
    Shutdown,
}

struct WorkerShared {
    errors: NotificationErrors,
    sender: mpsc::Sender<AudioCommand>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub struct AudioHandle(Arc<WorkerShared>);

impl AudioHandle {
    pub fn notification_error(&self, provider: Provider, kind: QuotaKind, path: &Path) -> Option<&'static str> {
        self.0.errors.get(provider, kind, path)
    }

    pub fn clear_changed_paths(&self, settings: &crate::config::OverlaySettings) {
        self.0.errors.clear_changed_paths(settings);
    }

    pub fn enqueue_notification(&self, path: PathBuf, kind: QuotaKind, provider: Provider) {
        let _ = self
            .0
            .sender
            .send(AudioCommand::EnqueueNotification { path, kind, provider });
    }

    pub fn preview(&self, path: PathBuf, kind: QuotaKind, context: PlaybackContext) -> Result<(), AudioError> {
        // Rendezvous so success cannot be buffered after recv_timeout expires.
        let (reply_tx, reply_rx) = mpsc::sync_channel(0);
        self.0
            .sender
            .send(AudioCommand::Preview {
                path,
                kind,
                context,
                reply: reply_tx,
            })
            .map_err(|_| AudioError::Busy)?;
        reply_rx
            .recv_timeout(PREVIEW_REPLY_TIMEOUT)
            .map_err(|_| AudioError::Busy)?
    }

    pub fn stop_preview(&self, id: Option<String>) {
        let _ = self.0.sender.send(AudioCommand::StopPreview(id));
    }

    pub fn shutdown(&self) {
        let _ = self.0.sender.send(AudioCommand::Shutdown);
        if let Ok(mut worker) = self.0.worker.lock() {
            if let Some(worker) = worker.take() {
                let _ = worker.join();
            }
        }
    }
}

#[derive(Clone)]
struct AudioJob {
    path: PathBuf,
    kind: QuotaKind,
    context: PlaybackContext,
}

impl AudioJob {
    fn preview(&self) -> bool { self.context.playback_id.is_some() }
}

#[derive(Default)]
struct PlaybackQueue {
    notifications: VecDeque<AudioJob>,
    previews: VecDeque<AudioJob>,
}

impl PlaybackQueue {
    fn push_notification(&mut self, path: PathBuf, kind: QuotaKind, provider: Provider) {
        self.notifications.push_back(AudioJob {
            path,
            kind,
            context: PlaybackContext { provider, playback_id: None },
        });
    }

    fn push_preview(&mut self, path: PathBuf, kind: QuotaKind, context: PlaybackContext) {
        self.previews.push_back(AudioJob {
            path,
            kind,
            context,
        });
    }

    fn accept_preview(
        &mut self,
        path: PathBuf,
        kind: QuotaKind,
        context: PlaybackContext,
        reply: mpsc::SyncSender<Result<(), AudioError>>,
        on_stopped: impl FnMut(&PlaybackContext),
    ) -> bool {
        // Probing the file or opening the device may outlast the caller. Leave
        // both queued and playing previews untouched if nobody accepts this one.
        if reply.send(Ok(())).is_err() {
            return false;
        }
        self.stop_previews(None, on_stopped);
        self.push_preview(path, kind, context);
        true
    }

    fn pop_next(&mut self) -> Option<AudioJob> {
        self.notifications
            .pop_front()
            .or_else(|| self.previews.pop_front())
    }

    fn stop_previews(&mut self, id: Option<&str>, mut on_stopped: impl FnMut(&PlaybackContext)) {
        self.previews.retain(|job| {
            let matches = id.is_none_or(|id| {
                job.context.playback_id.as_deref() == Some(id)
            });
            if matches {
                on_stopped(&job.context);
            }
            !matches
        });
    }
}

struct CurrentPlayback {
    player: Player,
    job: AudioJob,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlaybackErrorEvent {
    kind: QuotaKind,
    error: String,
    #[serde(flatten)]
    context: PlaybackContext,
}

pub fn spawn_worker(app: AppHandle) -> Result<AudioHandle, String> {
    let (sender, receiver) = mpsc::channel();
    let errors = NotificationErrors::default();
    let worker_errors = errors.clone();
    let worker = thread::Builder::new()
        .name("codex-usage-audio".into())
        .spawn(move || run_worker(app, receiver, worker_errors))
        .map_err(|error| error.to_string())?;
    Ok(AudioHandle(Arc::new(WorkerShared {
        sender,
        errors,
        worker: Mutex::new(Some(worker)),
    })))
}

fn open_device() -> Result<rodio::MixerDeviceSink, AudioError> {
    let mut device = DeviceSinkBuilder::open_default_sink()
        .map_err(|_| AudioError::DeviceUnavailable)?;
    // Idle stream disposal is expected, not a playback failure.
    device.log_on_drop(false);
    Ok(device)
}

// Called only after draining the queue. Keep the device warm for nearby
// alerts, then release the output stream and sleep until the next command.
fn wait_idle<T>(
    receiver: &mpsc::Receiver<AudioCommand>,
    sink: &mut Option<T>,
    keep_alive: Duration,
) -> Result<AudioCommand, mpsc::RecvTimeoutError> {
    if sink.is_some() {
        match receiver.recv_timeout(keep_alive) {
            Err(mpsc::RecvTimeoutError::Timeout) => *sink = None,
            result => return result,
        }
    }
    receiver.recv().map_err(Into::into)
}

fn run_worker(app: AppHandle, receiver: mpsc::Receiver<AudioCommand>, errors: NotificationErrors) {
    let mut queue = PlaybackQueue::default();
    let mut sink = None;
    let mut current: Option<CurrentPlayback> = None;
    let mut shutdown = false;

    while !shutdown {
        if current
            .as_ref()
            .is_some_and(|playing| playing.player.empty())
        {
            let ended = current.take().expect("current playback was checked above");
            if ended.job.preview() {
                let _ = app.emit("sound_preview_finished", &ended.job.context);
            } else {
                errors.publish(&app, &ended.job, None);
            }
        }

        if current.is_none() {
            if let Some(job) = queue.pop_next() {
                let source = match load_limited_source(&job.path) {
                    Ok(source) => source,
                    Err(error) => {
                        report_playback_error(&app, &errors, &job, error);
                        continue;
                    }
                };
                if sink.is_none() {
                    match open_device() {
                        Ok(device) => sink = Some(device),
                        Err(error) => {
                            report_playback_error(&app, &errors, &job, error);
                            continue;
                        }
                    }
                }
                let player =
                    Player::connect_new(sink.as_ref().expect("audio device was opened").mixer());
                player.append(source);
                current = Some(CurrentPlayback { player, job });
                continue;
            }
        }

        let command = if current.is_some() {
            receiver.recv_timeout(WORKER_POLL)
        } else {
            wait_idle(&receiver, &mut sink, DEVICE_IDLE_TIMEOUT)
        };
        match command {
            Ok(AudioCommand::EnqueueNotification { path, kind, provider }) => {
                queue.push_notification(path, kind, provider);
            }
            Ok(AudioCommand::Preview { path, kind, context, reply }) => {
                let validation = probe_audio(&path).and_then(|_| {
                    if sink.is_none() {
                        sink = Some(open_device()?);
                    }
                    Ok(())
                });
                match validation {
                    Ok(()) => {
                        if !queue.accept_preview(path, kind, context, reply, |context| {
                            let _ = app.emit("sound_preview_finished", context);
                        }) {
                            continue;
                        }
                        if current.as_ref().is_some_and(|p| p.job.preview()) {
                            if let Some(old) = current.take() { old.player.stop(); let _ = app.emit("sound_preview_finished", &old.job.context); }
                        }
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            Ok(AudioCommand::StopPreview(id)) => {
                queue.stop_previews(id.as_deref(), |context| {
                    let _ = app.emit("sound_preview_finished", context);
                });
                if current.as_ref().is_some_and(|p| p.job.preview() && id.as_ref().is_none_or(|id| p.job.context.playback_id.as_ref() == Some(id))) {
                    if let Some(old) = current.take() { old.player.stop(); let _ = app.emit("sound_preview_finished", &old.job.context); }
                }
            }
            Ok(AudioCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                shutdown = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    queue.notifications.clear();
    queue.previews.clear();
    if let Some(playing) = current.take() {
        playing.player.stop();
    }
    drop(sink);
}

fn report_playback_error(app: &AppHandle, errors: &NotificationErrors, job: &AudioJob, error: AudioError) {
    if !job.preview() {
        errors.publish(app, job, Some(&error));
        return;
    }
    let _ = app.emit(
        "sound_playback_error",
        PlaybackErrorEvent {
            kind: job.kind,
            error: error.to_string(),
            context: job.context.clone(),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_worker_reuses_a_warm_device_and_wakes_for_shutdown_or_disconnect() {
        let (tx, rx) = mpsc::channel();
        let mut sink = Some(());
        tx.send(AudioCommand::StopPreview(None)).unwrap();
        assert!(matches!(
            wait_idle(&rx, &mut sink, DEVICE_IDLE_TIMEOUT),
            Ok(AudioCommand::StopPreview(None))
        ));
        assert!(sink.is_some());
        sink = None;
        tx.send(AudioCommand::Shutdown).unwrap();
        assert!(matches!(
            wait_idle(&rx, &mut sink, DEVICE_IDLE_TIMEOUT),
            Ok(AudioCommand::Shutdown)
        ));
        drop(tx);
        assert!(matches!(
            wait_idle(&rx, &mut sink, DEVICE_IDLE_TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn idle_timeout_releases_device_before_waiting_for_more_work() {
        let (tx, rx) = mpsc::channel();
        let (device, released) = mpsc::channel::<()>();
        let worker = thread::spawn(move || {
            let mut sink = Some(device);
            let command = wait_idle(&rx, &mut sink, Duration::ZERO);
            assert!(sink.is_none());
            assert!(matches!(command, Ok(AudioCommand::Preview { .. })));
        });
        assert_eq!(
            released.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let (reply, _response) = mpsc::sync_channel(0);
        tx.send(AudioCommand::Preview {
            path: "sample.wav".into(),
            kind: QuotaKind::Week,
            context: PlaybackContext { provider: Provider::Codex, playback_id: Some("test".into()) },
            reply,
        }).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn format_filter_is_case_insensitive_and_distinguishes_aac_containers() {
        assert_eq!(supported_container(Path::new("tone.MP3")).unwrap(), "mp3");
        assert_eq!(
            supported_container(Path::new("tone.AAC")).unwrap(),
            "aac-adts"
        );
        assert_eq!(supported_container(Path::new("tone.M4A")).unwrap(), "m4a");
        assert_eq!(supported_container(Path::new("tone.WAV")).unwrap(), "wav");
        assert_eq!(
            supported_container(Path::new("tone.ogg")),
            Err(AudioError::UnsupportedFormat)
        );
    }

    #[test]
    fn notification_errors_are_scoped_by_provider_kind_and_file() {
        let errors = NotificationErrors::default();
        let mut queue = PlaybackQueue::default();
        queue.push_notification("missing.wav".into(), QuotaKind::Week, Provider::Codex);
        let mut job = queue.pop_next().unwrap();
        assert!(errors.record(&job, Some(&AudioError::PathMissing)));
        let get = || errors.get(Provider::Codex, QuotaKind::Week, Path::new("missing.wav"));
        assert_eq!(get(), Some("sound_path_missing"));
        assert_eq!(errors.get(Provider::Dsh, job.kind, &job.path), None);
        assert_eq!(errors.get(Provider::Codex, QuotaKind::FiveHour, &job.path), None);
        assert_eq!(errors.get(Provider::Codex, job.kind, Path::new("other.wav")), None);
        job.context.playback_id = Some("preview".into());
        assert!(!errors.record(&job, None));
        assert_eq!(get(), Some("sound_path_missing"));
        job.context.playback_id = None;
        assert!(errors.record(&job, None));
        assert_eq!(get(), None);
    }

    #[test]
    fn notification_jobs_run_before_previews() {
        let mut queue = PlaybackQueue::default();
        queue.push_preview("preview.wav".into(), QuotaKind::FiveHour, PlaybackContext { provider: Provider::Codex, playback_id: Some("test".into()) });
        queue.push_notification("first.wav".into(), QuotaKind::FiveHour, Provider::Codex);
        queue.push_notification("second.wav".into(), QuotaKind::Week, Provider::Codex);
        assert_eq!(queue.pop_next().unwrap().path, PathBuf::from("first.wav"));
        assert_eq!(queue.pop_next().unwrap().path, PathBuf::from("second.wav"));
        assert!(queue.pop_next().unwrap().preview());
    }

    #[test]
    fn stopping_previews_does_not_remove_notification_jobs() {
        for id in [Some("first"), None] {
            let mut queue = PlaybackQueue::default();
            queue.push_notification("alert.wav".into(), QuotaKind::Week, Provider::Codex);
            for (id, file) in [("first", "first.wav"), ("second", "second.wav")] {
                queue.push_preview(file.into(), QuotaKind::FiveHour, PlaybackContext {
                    provider: Provider::Codex,
                    playback_id: Some(id.into()),
                });
            }

            let mut stopped = Vec::new();
            queue.stop_previews(id, |context| {
                stopped.push(context.playback_id.clone().unwrap());
            });
            assert_eq!(queue.pop_next().unwrap().path, PathBuf::from("alert.wav"));
            if id.is_some() {
                assert_eq!(stopped, ["first"]);
                assert_eq!(queue.pop_next().unwrap().path, PathBuf::from("second.wav"));
            } else {
                assert_eq!(stopped, ["first", "second"]);
            }
            assert!(queue.pop_next().is_none());
        }
    }

    #[test]
    fn expired_preview_cannot_replace_an_accepted_preview_or_interrupt_notifications() {
        let mut queue = PlaybackQueue::default();
        let context = |id: &str| PlaybackContext { provider: Provider::Codex, playback_id: Some(id.into()) };
        queue.push_notification("alert.wav".into(), QuotaKind::Week, Provider::Codex);
        queue.push_preview("accepted.wav".into(), QuotaKind::Week, context("accepted"));
        let (tx, rx) = mpsc::sync_channel(0);
        assert_eq!(rx.recv_timeout(Duration::ZERO), Err(mpsc::RecvTimeoutError::Timeout));
        drop(rx);
        let mut stopped = false;
        let accepted = queue.accept_preview(
            "expired.wav".into(), QuotaKind::Week, context("expired"), tx, |_| stopped = true,
        );
        assert!(!accepted);
        assert!(!stopped);
        assert_eq!(queue.pop_next().unwrap().path, PathBuf::from("alert.wav"));
        assert_eq!(queue.pop_next().unwrap().path, PathBuf::from("accepted.wav"));
        assert!(queue.pop_next().is_none());
    }

    #[test]
    fn acknowledged_preview_replaces_only_the_previous_preview() {
        let mut queue = PlaybackQueue::default();
        let context = |id: &str| PlaybackContext { provider: Provider::Codex, playback_id: Some(id.into()) };
        queue.push_notification("alert.wav".into(), QuotaKind::Week, Provider::Codex);
        queue.push_preview("old.wav".into(), QuotaKind::Week, context("old"));
        let (tx, rx) = mpsc::sync_channel(0);
        let caller = std::thread::spawn(move || rx.recv());
        let mut stopped = Vec::new();
        assert!(queue.accept_preview(
            "new.wav".into(), QuotaKind::Week, context("new"), tx,
            |old| stopped.push(old.playback_id.clone().unwrap()),
        ));
        assert_eq!(caller.join().unwrap().unwrap(), Ok(()));
        assert_eq!(stopped, ["old"]);
        assert_eq!(queue.pop_next().unwrap().path, PathBuf::from("alert.wav"));
        assert_eq!(queue.pop_next().unwrap().context.playback_id.as_deref(), Some("new"));
        assert!(queue.pop_next().is_none());
    }
}

#[cfg(test)]
mod event_contract_tests {
    use super::*;
    #[test]
    fn error_wire_contains_one_kind_and_scoped_playback_identity() {
        let event=PlaybackErrorEvent{kind:QuotaKind::Week,error:"error".into(),context:PlaybackContext{provider:Provider::Claude,playback_id:Some("request-one".into())}};
        let encoded=serde_json::to_string(&event).unwrap();assert_eq!(encoded.matches("\"kind\"").count(),1);
        let wire:serde_json::Value=serde_json::from_str(&encoded).unwrap();
        assert_eq!(wire["provider"],"claude");assert_eq!(wire["playbackId"],"request-one");
    }
}
