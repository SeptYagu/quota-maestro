import React, { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import type { AntigravityConnectionStatus, ClaudeConnectionStatus, OverlaySettings } from '../types';
import { providerPreference } from '../providerSettings';
import { useProtectionStatus } from '../hooks/useProtectionStatus';
import { useCoalescedRead, useWindowVisible } from '../hooks/useWindowActivity';
import { GuardSyncNotice } from './GuardSyncNotice';

const STATUS_POLL_MS = 10_000;

interface BridgeStatus {
  claude: ClaudeConnectionStatus;
  antigravity: AntigravityConnectionStatus;
}

const BRIDGES = {
  claude: {
    prefix: 'claude', statusCommand: 'claude_connection_status',
    connectCommand: 'claude_connect', disconnectCommand: 'claude_disconnect',
  },
  antigravity: {
    prefix: 'antigravity', statusCommand: 'antigravity_connection_status',
    connectCommand: 'antigravity_connect', disconnectCommand: 'antigravity_disconnect',
  },
} as const satisfies {
  [P in keyof BridgeStatus]: {
    prefix: P;
    statusCommand: `${P}_connection_status`;
    connectCommand: `${P}_connect`;
    disconnectCommand: `${P}_disconnect`;
  };
};

interface BridgeConnectionCardProps<P extends keyof BridgeStatus> {
  settings: OverlaySettings;
  provider: P;
  liveChecked: boolean;
  onToggleLive: (checked: boolean) => void;
  renderConnectHint: (status: BridgeStatus[P]) => React.ReactNode;
  renderLiveFailure: (status: BridgeStatus[P], formatFailure: (reason: string) => string) => string | null;
  renderSnapshotText: (status: BridgeStatus[P], formatTime: (seconds: number) => string) => string;
  refreshRevision?: number;
  onStatus?: (status: BridgeStatus[P]) => void;
  children?: (status: BridgeStatus[P] | null) => React.ReactNode;
}

export function BridgeConnectionCard<P extends keyof BridgeStatus>({
  settings,
  provider,
  liveChecked,
  onToggleLive,
  renderConnectHint,
  renderLiveFailure,
  renderSnapshotText,
  refreshRevision,
  onStatus,
  children,
}: BridgeConnectionCardProps<P>) {
  type S = BridgeStatus[P];
  const { prefix, statusCommand, connectCommand, disconnectCommand } = BRIDGES[provider];
  const { t, i18n } = useTranslation();
  const pref = providerPreference(settings, provider);
  const protectionEnabled = pref.monitorEnabled && pref.protectionEnabled;
  const { summary: guardSummary, pendingGuard, retryGuard } = useProtectionStatus(provider, protectionEnabled);
  const [status, setStatus] = useState<S | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  const request = useRef(0);
  const mounted = useRef(false);
  const activeAction = useRef<number | null>(null);
  const refreshAfterAction = useRef(false);

  const visible = useWindowVisible();
  const read = useCallback(async () => {
    if (!mounted.current || activeAction.current !== null) return;
    const id = ++request.current;
    try {
      const next = await invoke<S>(statusCommand);
      if (!mounted.current || id !== request.current) return;
      setStatus(next);
      setActionError(null);
    } catch (error) {
      if (mounted.current && id === request.current) setActionError(String(error));
    }
  }, [statusCommand]);
  const refresh = useCoalescedRead(statusCommand, read);

  useEffect(() => {
    mounted.current = true;
    setBusy(false);
    return () => {
      mounted.current = false;
      request.current++;
      activeAction.current = null;
      refreshAfterAction.current = false;
    };
  }, [refresh]);
  useEffect(() => {
    if (!visible) return;
    const timer = setInterval(() => { void refresh(); }, STATUS_POLL_MS);
    return () => clearInterval(timer);
  }, [refresh, visible]);

  const cliPath = provider === 'antigravity' ? settings.antigravityCliPath : undefined;
  const pool = provider === 'antigravity' ? settings.antigravityPool : undefined;
  const observeCache = provider === 'claude' ? settings.claudeCacheObservation : undefined;
  useEffect(() => {
    if (!visible) return;
    if (activeAction.current !== null) {
      refreshAfterAction.current = true;
    } else {
      void refresh();
    }
  }, [refresh, cliPath, pool, liveChecked, observeCache, refreshRevision, visible]);

  const run = async (command: string) => {
    if (activeAction.current !== null) return;
    const id = ++request.current;
    activeAction.current = id;
    setBusy(true);
    setActionError(null);
    try {
      const next = await invoke<S>(command);
      if (mounted.current && id === request.current) setStatus(next);
    } catch (error) {
      if (mounted.current && id === request.current) setActionError(String(error));
    } finally {
      if (mounted.current && id === request.current) {
        activeAction.current = null;
        setBusy(false);
        if (refreshAfterAction.current) {
          refreshAfterAction.current = false;
          void refresh();
        }
      }
    }
  };

  useEffect(() => { if (status) onStatus?.(status); }, [status, onStatus]);

  const connected = Boolean(status?.statusLine && status.hooks);
  const partly = Boolean(status && !connected && (status.statusLine || status.hooks));
  const stateLabel = connected ? t(`${prefix}Connected`) : partly ? t(`${prefix}PartlyConnected`) : t(`${prefix}NotConnected`);
  const formatTime = (seconds: number) => new Date(seconds * 1000).toLocaleString(i18n.resolvedLanguage);
  const liveFailure = status
    ? renderLiveFailure(status, (reason) =>
        t(`quotaReadFailures.${reason}`, { defaultValue: t('quotaReadFailures.rpc') }))
    : null;

  const connectButton = (
    <button
      type="button"
      disabled={busy || !status?.bridgeAvailable}
      aria-describedby={`${provider}-connection-effect`}
      onClick={() => { void run(connectCommand); }}
      className="rounded-md bg-cyan-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-cyan-700 disabled:cursor-not-allowed disabled:opacity-50"
    >
      {busy ? t(`${prefix}Working`) : connected ? t('reapplyConnection') : t(`${prefix}Connect`)}
    </button>
  );
  const guardLabel = t(`${prefix}ProtectionSummaries.${guardSummary}`);

  return (
    <div className="space-y-1.5 rounded-lg border border-slate-200 dark:border-slate-700 p-2.5" aria-label={t(`${prefix}Connection`)} role="group">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-semibold">{t(`${prefix}Connection`)}</h3>
        <span role="status" className={`text-xs ${connected ? 'text-emerald-700 dark:text-emerald-300' : 'text-amber-700 dark:text-amber-300'}`}>
          {stateLabel}
        </span>
      </div>
      {status && !status.bridgeAvailable && (
        <p role="alert" className="text-xs text-amber-700 dark:text-amber-300">{t(`${prefix}BridgeMissing`)}</p>
      )}
      <p id={`${provider}-connection-effect`} className="setting-hint">{t('connectionEffect')}</p>
      <div className="flex flex-wrap gap-2">
        {!connected && connectButton}
        {(connected || partly) && (
          <button
            type="button"
            disabled={busy}
            onClick={() => { void run(disconnectCommand); }}
            className="rounded-md border border-slate-300 dark:border-slate-600 px-2.5 py-1 text-xs font-medium hover:bg-slate-200/60 dark:hover:bg-slate-800 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {t(`${prefix}Disconnect`)}
          </button>
        )}
      </div>
      <label className="flex items-center justify-between gap-3 text-sm pt-0.5">
        <span className="font-medium">{t(`${prefix}LivePolling`)}</span>
        <input
          type="checkbox"
          aria-label={t(`${prefix}LivePolling`)}
          checked={liveChecked}
          onChange={(e) => onToggleLive(e.target.checked)}
          className="w-4 h-4 rounded text-cyan-600 accent-cyan-500 cursor-pointer"
        />
      </label>
      <details className="settings-disclosure text-xs">
        <summary>{t('connectionDetails')}</summary>
        {status && renderConnectHint(status)}
        {connected && connectButton}
        {!pendingGuard && guardSummary === 'off' && <p className="setting-hint">{guardLabel}</p>}
        <p className="setting-hint">{t(`${prefix}LivePollingHint`)}</p>
        {!!status?.snapshotCapturedAt && <p className="setting-hint">{renderSnapshotText(status, formatTime)}</p>}
      </details>
      {liveFailure && <p role="alert" className="text-xs text-amber-700 dark:text-amber-300">{liveFailure}</p>}
      {children?.(status)}
      {status && !status.snapshotCapturedAt && !liveFailure && <p className="setting-hint">{t(`${prefix}NoSnapshot`)}</p>}
      {pendingGuard ? <GuardSyncNotice key={provider} sync={pendingGuard} retry={retryGuard} /> : guardSummary !== 'off' && (
        <p className={`text-xs ${guardSummary === 'needsAttention' ? 'text-amber-700 dark:text-amber-300' : 'text-slate-600 dark:text-slate-300'}`}>
          {guardLabel}
        </p>
      )}
      {status && status.blockedCount > 0 && status.lastBlockedAt !== null && (
        <p className="text-xs text-slate-600 dark:text-slate-300">
          {t(`${prefix}Blocked`, { count: status.blockedCount, time: formatTime(status.lastBlockedAt) })}
        </p>
      )}
      {(actionError ?? status?.error) && (
        <p role="alert" className="text-xs text-amber-700 dark:text-amber-300 break-all">{actionError ?? status?.error}</p>
      )}
    </div>
  );
}
