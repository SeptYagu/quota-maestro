import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { ProtectionStatus, Provider } from '../types';
import { useWindowVisible } from './useWindowActivity';

export function useProtectionStatus(provider: Provider, protectionEnabled: boolean) {
  const visible = useWindowVisible();
  const [status, setStatus] = useState<ProtectionStatus | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const revision = useRef(-1);
  const accept = useRef<(next: ProtectionStatus) => void>(() => {});
  useEffect(() => {
    if (!visible) return;
    revision.current = -1;
    setStatus(null);
    setUnavailable(false);
    let active = true;
    let subscribed = false;
    let unlisten: (() => void) | undefined;
    const apply = (next: ProtectionStatus | null) => {
      if (!active || !next || next.provider !== provider || !Number.isSafeInteger(next.revision) || next.revision < revision.current) return;
      revision.current = next.revision;
      setStatus(next);
      setUnavailable(!subscribed);
    };
    accept.current = apply;
    const hydrate = async () => {
      const before = revision.current;
      try { apply(await invoke<ProtectionStatus>('get_auto_pause_status', { provider })); }
      catch { if (active && before === revision.current) setUnavailable(true); }
    };
    // Subscribe first. Revision ordering also covers live events during hydration.
    void listen<ProtectionStatus>('auto_pause_status_changed', event => apply(event.payload))
      .then(fn => {
        if (!active) { fn(); return; }
        unlisten = fn;
        subscribed = true;
        void hydrate();
      })
      .catch(() => { if (active) { setUnavailable(true); void hydrate(); } });
    const onVisible = () => { if (document.visibilityState === 'visible') void hydrate(); };
    window.addEventListener('focus', hydrate);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      active = false;
      unlisten?.();
      window.removeEventListener('focus', hydrate);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [provider, visible]);
  const retryGuard = async () => {
    // Capture this subscription. A late reply must use the same provider,
    // lifetime and revision checks as hydration and live events.
    const apply = accept.current;
    apply(await invoke<ProtectionStatus>('retry_guard_config', { provider }));
  };
  // A local toggle can arrive before the corresponding hook file result.
  // Keep both the tray and Settings in "checking" until they agree.
  const current = status?.provider === provider ? status : null;
  const bridge = provider === 'claude' || provider === 'antigravity';
  const sync = bridge ? current?.guardSync : null;
  const pendingGuard = sync && (sync.error !== null || sync.appliedRevision !== sync.desiredRevision) ? sync : null;
  let summary: ProtectionStatus['summary'] = current?.summary ?? 'checking';
  if (unavailable && (bridge || protectionEnabled)) summary = 'needsAttention';
  else if (bridge && current?.enabled !== protectionEnabled) summary = 'checking';
  else if (!protectionEnabled) summary = 'off';
  return { status: current, unavailable, summary, pendingGuard, retryGuard };
}
