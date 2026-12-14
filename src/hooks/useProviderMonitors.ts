import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { CodexUsage, MonitorSnapshot, Provider } from '../types';
import { isProvider } from '../providers';

export function usageIsOlder(next: CodexUsage, current: CodexUsage): boolean {
  if (
    next.sourceKey === current.sourceKey
    && next.sourceGeneration === current.sourceGeneration
    && next.presentationRevision !== undefined
    && current.presentationRevision !== undefined
    && next.presentationRevision !== current.presentationRevision
  ) {
    return next.presentationRevision < current.presentationRevision;
  }
  return next.fetchedAt < current.fetchedAt;
}

// IPC reconstructs the flat reading on every heartbeat. Compare all fields
// so same-timestamp corrections and new projections still reach the UI.
function sameUsage(a: CodexUsage, b: CodexUsage) {
  if (a === b) return true;
  if (a.fetchedAt !== b.fetchedAt || a.presentationRevision !== b.presentationRevision) return false;
  const keys = Object.keys(a) as (keyof CodexUsage)[];
  return keys.length === Object.keys(b).length
    && keys.every(key => Object.prototype.hasOwnProperty.call(b, key) && Object.is(a[key], b[key]));
}

export function mergeMonitorSnapshot(current: Partial<Record<Provider, MonitorSnapshot>>, next: MonitorSnapshot) {
  if (!next || !isProvider(next.provider) || !Number.isSafeInteger(next.revision)
    || !Number.isSafeInteger(next.sourceGeneration)) return current;
  const old = current[next.provider];
  if (old && (next.sourceGeneration < old.sourceGeneration || next.revision <= old.revision)) return current;
  const safe = old?.usage && next.usage && next.sourceKey === old.sourceKey
    && next.sourceGeneration === old.sourceGeneration
    && (usageIsOlder(next.usage, old.usage) || sameUsage(next.usage, old.usage))
    ? { ...next, usage: old.usage } : next;
  return { ...current, [next.provider]: safe };
}

export function useProviderMonitors(enabled = true) {
  const [monitors, setMonitors] = useState<Partial<Record<Provider, MonitorSnapshot>>>({});
  useEffect(() => {
    if (!enabled) return;
    let active = true;
    let unlisten: (() => void) | undefined;
    const apply = (next: MonitorSnapshot) => { if (active) setMonitors(current => mergeMonitorSnapshot(current, next)); };
    void listen<MonitorSnapshot>('monitor_updated', event => apply(event.payload)).then(async fn => {
      if (!active) { fn(); return; }
      unlisten = fn;
      try {
        const snapshots = await invoke<MonitorSnapshot[]>('get_monitor_snapshots');
        if (Array.isArray(snapshots)) snapshots.forEach(apply);
      } catch { /* Existing usage delivery remains available during startup. */ }
    }).catch(() => {});
    return () => { active = false; unlisten?.(); };
  }, [enabled]);
  return monitors;
}
