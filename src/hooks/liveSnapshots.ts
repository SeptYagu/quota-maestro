import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

// Subscribe before the read to close the startup gap. Failed registration
// must not suppress the snapshot. The caller merges revisions on both paths.
export function liveSnapshots<T>(event: string, command: string, apply: (snapshot: T) => void) {
  let active = true;
  let stop: (() => void) | undefined;
  let timer: number | undefined;
  let delay = 1000;
  const connect = async () => {
    if (!stop) {
      try {
        const unsubscribe = await listen<T>(event, ({ payload }) => { if (active) apply(payload); });
        if (!active) return unsubscribe();
        stop = unsubscribe;
      } catch { /* Read once even while the event service is unavailable. */ }
    }
    if (!active) return;
    try {
      const result = await invoke<T | T[]>(command);
      if (!active) return;
      if (Array.isArray(result)) result.forEach(apply);
      else if (result) apply(result);
      if (stop) return;
    } catch { /* Retry just the read if the subscription is already active. */ }
    if (active) {
      timer = window.setTimeout(connect, delay);
      delay = Math.min(delay * 2, 30_000);
    }
  };
  void connect();
  return () => { active = false; window.clearTimeout(timer); stop?.(); };
}
