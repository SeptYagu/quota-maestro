use super::{is_msi_issue, AvailableUpdate, InstallFailure, UpdateProgress};
use std::sync::{Arc, Mutex, MutexGuard};

const INSTALLING: &str = "An update installation has already started. Wait for the application to restart.";
const CHANGED: &str = "The checked update changed. Check again before installing.";

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSnapshot {
    pub(super) revision: u64,
    pub(super) checked: bool,
    pub(super) available: Option<AvailableUpdate>,
    pub(super) ready: bool,
    pub(super) installing: bool,
    pub(super) progress: Option<UpdateProgress>,
    pub(super) error: Option<String>,
}

pub(super) struct Offer<T> {
    pub(super) package: T,
    pub(super) info: AvailableUpdate,
    channel: u64,
}

pub(super) struct Attempt<T> {
    pub(super) offer: Arc<Offer<T>>,
    id: u64,
    cached_at: Option<u64>,
}

struct Installation {
    id: u64,
    exiting: bool,
    committed: bool,
    progress: UpdateProgress,
}

// The checked package owns its architecture, installation kind, URL and
// signature. T is opaque here so tests can supply inert packages.
pub(super) struct UpdateState<T> {
    revision: u64,
    pub(super) channel: u64,
    pub(super) cache_epoch: u64,
    checked: bool,
    pub(super) pending: Option<Arc<Offer<T>>>,
    prepared: Option<Vec<u8>>,
    installation: Option<Installation>,
    pub(super) error: Option<String>,
    pub(super) last_notice: Option<String>,
}

pub(in crate::commands) struct UpdateService<T = tauri_plugin_updater::Update> {
    // Checks and downloads serialize with installs, but never with preference changes.
    pub(super) operation: tokio::sync::Mutex<()>,
    state: Mutex<UpdateState<T>>,
}

impl<T> Default for UpdateService<T> {
    fn default() -> Self {
        Self {
            operation: Default::default(),
            state: Mutex::new(UpdateState {
                revision: 0,
                channel: 0,
                cache_epoch: 0,
                checked: false,
                pending: None,
                prepared: None,
                installation: None,
                error: None,
                last_notice: None,
            }),
        }
    }
}

impl<T> UpdateService<T> {
    pub(super) fn lock(&self) -> MutexGuard<'_, UpdateState<T>> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(super) fn snapshot(&self) -> UpdateSnapshot {
        self.lock().snapshot()
    }

    // Settings already owns its normal serialization gate. Serialize only the
    // preference write and invalidation with the final installer claim.
    pub(in crate::commands) fn save_preferences(
        &self,
        channel_changed: bool,
        auto_disabled: bool,
        save: impl FnOnce() -> Result<(), String>,
    ) -> Result<Option<UpdateSnapshot>, String> {
        if !channel_changed && !auto_disabled {
            save()?;
            return Ok(None);
        }
        let mut state = self.lock();
        if state.installation.as_ref().is_some_and(|i| i.committed && (channel_changed || i.exiting)) {
            return Err(INSTALLING.into());
        }
        save()?;
        state.cache_epoch += 1;
        state.prepared = None;
        if channel_changed {
            state.channel += 1;
            state.checked = false;
            state.pending = None;
            state.last_notice = None;
            if !state.error.as_deref().is_some_and(is_msi_issue) {
                state.error = None;
            }
        }
        if channel_changed || state.installation.as_ref().is_some_and(|i| i.exiting) {
            state.installation = None;
        }
        Ok(Some(state.changed()))
    }

    pub(super) fn handoff<R>(&self, attempt: &Attempt<T>, dispatch: impl FnOnce() -> R) -> Result<R, String> {
        {
            let mut state = self.lock();
            if !state.active(attempt) {
                return Err(CHANGED.into());
            }
            let installation = state.installation.as_mut().ok_or(CHANGED)?;
            if installation.committed {
                return Err(INSTALLING.into());
            }
            installation.committed = true;
        }
        // Keep the claim until this attempt fails or the process exits. No
        // settings or state lock is held while the real installer runs.
        Ok(dispatch())
    }
}

impl<T> UpdateState<T> {
    pub(super) fn snapshot(&self) -> UpdateSnapshot {
        UpdateSnapshot {
            revision: self.revision,
            checked: self.checked,
            available: self.pending.as_ref().map(|offer| offer.info.clone()),
            ready: self.prepared.is_some() && self.pending.is_some() && !self.blocked(),
            installing: self.installation.is_some(),
            progress: self.installation.as_ref().map(|i| i.progress.clone()),
            error: self.error.clone(),
        }
    }

    fn changed(&mut self) -> UpdateSnapshot {
        self.revision += 1;
        self.snapshot()
    }

    fn blocked(&self) -> bool {
        self.error.as_deref().is_some_and(is_msi_issue)
    }

    pub(super) fn block(&mut self, code: &str) -> UpdateSnapshot {
        self.pending = None;
        self.prepared = None;
        self.checked = false;
        self.error = Some(code.into());
        self.changed()
    }

    pub(super) fn check_epoch(&self) -> Result<u64, String> {
        if self.installation.is_some() {
            return Err(INSTALLING.into());
        }
        Ok(self.channel)
    }

    pub(super) fn check_failed(&mut self, channel: u64, error: &str) -> Option<UpdateSnapshot> {
        if self.channel != channel || self.installation.is_some() || self.blocked() {
            return None;
        }
        self.checked = false;
        self.error = Some(error.into());
        Some(self.changed())
    }

    pub(super) fn checked(
        &mut self,
        channel: u64,
        result: Option<(T, AvailableUpdate)>,
        same_package: bool,
    ) -> Result<UpdateSnapshot, String> {
        if self.check_epoch()? != channel {
            return Err("The update channel changed during checking. Check again.".into());
        }
        self.checked = true;
        if !same_package || result.is_none() {
            self.prepared = None;
        }
        self.pending = result.map(|(package, info)| Arc::new(Offer { package, info, channel }));
        self.error = None;
        Ok(self.changed())
    }

    pub(super) fn current(&self, offer: &Arc<Offer<T>>) -> bool {
        offer.channel == self.channel
            && self.pending.as_ref().is_some_and(|current| Arc::ptr_eq(current, offer))
            && !self.blocked()
    }

    pub(super) fn prepared(
        &mut self,
        offer: &Arc<Offer<T>>,
        cache_epoch: u64,
        result: Result<Vec<u8>, String>,
    ) -> Option<UpdateSnapshot> {
        if !self.current(offer) || self.cache_epoch != cache_epoch || self.installation.is_some() {
            return None;
        }
        match result {
            Ok(bytes) => {
                self.prepared = Some(bytes);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        Some(self.changed())
    }

    pub(super) fn begin(
        &mut self,
        expected_revision: Option<u64>,
        exiting: bool,
    ) -> Result<(Attempt<T>, Option<Vec<u8>>, UpdateSnapshot), String> {
        if let Some(issue) = self.error.as_ref().filter(|code| is_msi_issue(code)) {
            return Err(issue.clone());
        }
        self.check_epoch()?;
        if expected_revision.is_some_and(|r| r != self.revision) || (exiting && self.prepared.is_none()) {
            return Err(CHANGED.into());
        }
        let offer = self.pending.clone().ok_or("No checked update is available")?;
        let bytes = self.prepared.take();
        let id = self.revision + 1;
        let attempt = Attempt { offer, id, cached_at: bytes.is_some().then_some(self.cache_epoch) };
        self.installation = Some(Installation { id, exiting, committed: false, progress: Default::default() });
        self.error = None;
        Ok((attempt, bytes, self.changed()))
    }

    fn active(&self, attempt: &Attempt<T>) -> bool {
        self.current(&attempt.offer) && self.installation.as_ref().is_some_and(|i| i.id == attempt.id)
    }

    pub(super) fn progress(&mut self, attempt: &Attempt<T>, progress: UpdateProgress) -> Option<UpdateSnapshot> {
        if !self.active(attempt) {
            return None;
        }
        let previous = &mut self.installation.as_mut()?.progress;
        // Bound IPC traffic when the download yields many tiny chunks.
        if progress.downloaded.saturating_sub(previous.downloaded) < 256 * 1024
            && progress.total == previous.total && progress.total != Some(progress.downloaded)
        {
            return None;
        }
        *previous = progress;
        Some(self.changed())
    }

    pub(super) fn failed(
        &mut self,
        attempt: &Attempt<T>,
        bytes: Option<Vec<u8>>,
        failure: InstallFailure,
    ) -> Option<UpdateSnapshot> {
        if !self.active(attempt) {
            return None;
        }
        self.installation = None;
        if !failure.retryable {
            self.pending = None;
            self.prepared = None;
        } else if attempt.cached_at == Some(self.cache_epoch) {
            self.prepared = bytes;
        }
        self.error = Some(failure.message);
        Some(self.changed())
    }
}
