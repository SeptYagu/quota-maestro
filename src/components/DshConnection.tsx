import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { DshConnectionStatus, OverlaySettings, SettingsEnvelope } from '../types';
import { useCoalescedRead, useWindowVisible } from '../hooks/useWindowActivity';

export type DshCatalogBinding = Pick<DshConnectionStatus, 'instanceId' | 'activeAccountId' | 'connectionRevision'>;

interface DshConnectionViewProps {
  settings: OverlaySettings;
  onCatalogBinding?: (binding: DshCatalogBinding | null) => void;
}

type Action = 'retry' | 'setup' | 'manual' | 'disconnect' | 'bind' | 'bridge' | 'refresh';
type Bridge = { id: string; origin: string; label: string };

// Show only a public origin even if a malformed/older backend sends a full URL.
function publicOrigin(value: string): string {
  try {
    const url = new URL(value);
    return ['http:', 'https:'].includes(url.protocol) ? url.origin : '';
  } catch { return ''; }
}

const phaseLabels: Record<string, string> = {
  inactive: 'dshNotConnected',
  discovering: 'dshAutoSearching',
  connecting: 'dshAutoSearching',
  'setting-up': 'dshAutoSettingUp',
  'restart-required': 'dshAutoWaitingReload',
  ambiguous: 'dshAutoAmbiguous',
  suspended: 'dshAutoSuspended',
  error: 'dshAutoFailed',
};

export function DshConnectionView({ settings, onCatalogBinding }: DshConnectionViewProps) {
  const { t } = useTranslation();
  const [connectionUrl, setConnectionUrl] = useState('');
  const [advanced, setAdvanced] = useState(false);
  const [status, setStatus] = useState<DshConnectionStatus | null>(null);
  const [busy, setBusy] = useState<Action | null>(null);
  const [failed, setFailed] = useState<'connection' | 'binding' | null>(null);
  const [bridges, setBridges] = useState<Bridge[] | null>(null);
  const [discovering, setDiscovering] = useState(false);
  const [discoveryFailed, setDiscoveryFailed] = useState(false);
  const liveStatus = useRef<DshConnectionStatus | null>(null);
  const lifecycle = useRef(0);
  const operation = useRef(0);
  const request = useRef(0);
  const accepted = useRef({ revision: -1, request: -1 });
  const actionInFlight = useRef(false);

  const acceptStatus = useCallback((next: DshConnectionStatus, epoch: number, action: number, token: number) => {
    if (epoch !== lifecycle.current || action !== operation.current) return;
    // Status is a cache projection. Never resurrect an earlier source/phase from
    // a slow response, including a newer request carrying an older revision.
    if (!next || !Number.isSafeInteger(next.autoRevision)
      || next.autoRevision < accepted.current.revision
      || (next.autoRevision === accepted.current.revision && token < accepted.current.request)) return;
    accepted.current = { revision: next.autoRevision, request: token };
    liveStatus.current = next;
    setStatus(next);
    setFailed(current => current === 'binding' ? current : null);
  }, []);

  const visible = useWindowVisible();
  const read = useCallback(async () => {
    const epoch = lifecycle.current;
    const action = operation.current;
    const token = ++request.current;
    try {
      const next = await invoke<DshConnectionStatus>('dsh_connection_status');
      acceptStatus(next, epoch, action, token);
    } catch {
      if (epoch === lifecycle.current && action === operation.current
        && token === request.current && token >= accepted.current.request) {
        liveStatus.current = null;
        setStatus(null);
        setFailed('connection');
      }
    }
  }, [acceptStatus]);
  const refresh = useCoalescedRead('dsh_connection_status', read);

  useEffect(() => {
    lifecycle.current++;
    return () => {
      lifecycle.current++;
      operation.current++;
      actionInFlight.current = false;
    };
  }, []);
  useEffect(() => {
    if (!visible) return;
    // The Rust singleton owns discovery, setup and reconnecting. This only
    // reads its cache and never starts a second worker.
    void refresh();
    const timer = setInterval(() => { void refresh(); }, 3_000);
    return () => clearInterval(timer);
  }, [refresh, visible]);

  const finishAction = (recheck: boolean) => {
    // A read started during the operation may still carry the previous
    // binding. Only a fresh post-operation status can unlock the catalog.
    operation.current++;
    liveStatus.current = null;
    setStatus(null);
    actionInFlight.current = false;
    setBusy(null);
    // Slow polling can keep a follow-up queued indefinitely. The command
    // has already completed, so do not keep the retry button locked.
    if (recheck) void refresh();
  };

  const run = async (mode: Exclude<Action, 'bind'>, bridge?: Bridge) => {
    if (actionInFlight.current || (mode === 'manual' && !connectionUrl.trim())) return;
    actionInFlight.current = true;
    const epoch = lifecycle.current;
    const action = ++operation.current;
    const token = ++request.current;
    liveStatus.current = null;
    setStatus(null);
    setBusy(mode);
    setFailed(null);
    setBridges(null);
    setDiscovering(false);
    let completed = false;
    try {
      if (mode === 'refresh') {
        const next = await invoke<DshConnectionStatus>('dsh_connection_status', { refresh: true });
        acceptStatus(next, epoch, action, token);
      } else if (mode === 'retry' || mode === 'setup') {
        // No arguments: these commands idempotently wake the native worker.
        await invoke<void>(mode === 'retry' ? 'dsh_auto_retry' : 'dsh_auto_setup');
      } else {
        // Pairing links remain ephemeral, never settings, logs or storage.
        const next = await invoke<DshConnectionStatus>(mode === 'disconnect' ? 'dsh_disconnect' : 'dsh_connect',
          bridge ? { bridgeId: bridge.id, expectedOrigin: bridge.origin }
            : mode === 'manual' ? { connectionUrl: connectionUrl.trim() } : undefined);
        acceptStatus(next, epoch, action, token);
      }
      if (epoch !== lifecycle.current || action !== operation.current) return;
      setConnectionUrl('');
      completed = true;
    } catch {
      // Even native error messages can contain the submitted link. Do not show
      // raw error/autoMessage text, tokens, paths or backend diagnostics.
      if (epoch === lifecycle.current && action === operation.current) {
        setFailed('connection');
      }
    } finally {
      if (epoch === lifecycle.current && action === operation.current) {
        finishAction(completed);
      }
    }
  };

  const discover = async () => {
    if (actionInFlight.current || discovering) return;
    const epoch = lifecycle.current, action = operation.current;
    setDiscovering(true);
    setDiscoveryFailed(false);
    setBridges(null);
    try {
      const list = await invoke<Bridge[]>('dsh_discover');
      if (epoch === lifecycle.current && action === operation.current) setBridges(list);
    } catch {
      if (epoch === lifecycle.current && action === operation.current) setDiscoveryFailed(true);
    } finally {
      if (epoch === lifecycle.current && action === operation.current) setDiscovering(false);
    }
  };

  const connected = !!status?.connected;
  const { instanceId, activeAccountId, connectionRevision } = status ?? {};
  const verifiedConnection = connected && !!status?.instanceId && Number.isSafeInteger(status.connectionRevision)
    && status.connectionRevision >= 0 && ['ready', 'connected-unbound'].includes(status.autoPhase)
    && !status.error && !busy && failed !== 'connection';
  useEffect(() => {
    onCatalogBinding?.(verifiedConnection && instanceId && activeAccountId && connectionRevision !== undefined
      ? { instanceId, activeAccountId, connectionRevision } : null);
  }, [verifiedConnection, instanceId, activeAccountId, connectionRevision, onCatalogBinding]);
  const bindingMatches = connected && !!status?.instanceId && settings.dshInstanceId === status.instanceId;
  const accountId = bindingMatches ? settings.dshAccountId : '';
  const accounts = status?.accounts ?? [];
  const origin = publicOrigin(status?.origin ?? '');
  const canBind = verifiedConnection;

  const bind = async (nextAccount: string) => {
    const snapshot = status;
    if (!canBind || !snapshot || liveStatus.current !== snapshot || actionInFlight.current) return;
    actionInFlight.current = true;
    const epoch = lifecycle.current;
    const action = ++operation.current;
    setBusy('bind');
    setDiscovering(false);
    setFailed(null);
    try {
      // Never replay IDs through patch_settings: only this command atomically
      // checks the displayed connection epoch. App consumes settings_updated.
      await invoke<SettingsEnvelope>('dsh_bind_targets', {
        accountId: nextAccount,
        sessionIds: [],
        expectedInstanceId: snapshot.instanceId,
        expectedConnectionRevision: snapshot.connectionRevision,
      });
    } catch {
      if (epoch === lifecycle.current && action === operation.current) setFailed('binding');
    } finally {
      if (epoch === lifecycle.current && action === operation.current) {
        // Refresh even on rejection: the source/account may have changed.
        finishAction(true);
      }
    }
  };

  const connectionFailed = failed === 'connection' || !!status?.error || status?.autoPhase === 'error';
  const ambiguous = status?.autoPhase === 'ambiguous';
  const upgradeFailed = status?.autoPhase === 'upgrade-failed';
  const label = ambiguous ? 'dshAutoAmbiguous' : connectionFailed ? 'dshAutoFailed' : connected
    ? 'dshConnected' : phaseLabels[status?.autoPhase ?? ''] ?? 'dshAutoSearching';
  const picker = <>
    <button type="button" disabled={!!busy || discovering} onClick={() => { void discover(); }}
      className="text-xs underline">{t(discovering ? 'dshWorking' : 'dshDetect')}</button>
    {discoveryFailed && <p role="alert">{t('dshDiscoveryFailed')}</p>}
    {bridges?.length === 0 && <p>{t('dshNoBridges')}</p>}
    {!!bridges?.length && <fieldset className="space-y-1 text-xs" disabled={!!busy}>
      <legend>{t('dshChooseInstance')}</legend>
      {bridges.map(bridge => <button key={bridge.id} type="button" onClick={() => { void run('bridge', bridge); }}
        className="block w-full break-all rounded border p-1.5 text-left">
        {bridge.label} · {publicOrigin(bridge.origin)} · {bridge.id.slice(0, 8)}
      </button>)}
    </fieldset>}
  </>;

  return <section role="group" aria-label={t('dshConnection')} className="space-y-2 rounded-lg border border-slate-200 dark:border-slate-700 p-2.5">
    <div className="flex items-center justify-between gap-2">
      <h3 className="text-sm font-semibold">{t('dshConnection')}</h3>
      <span role="status" className={`text-xs ${connected && !connectionFailed ? 'text-emerald-700 dark:text-emerald-300' : 'text-amber-700 dark:text-amber-300'}`}>
        {t(label)}
      </span>
    </div>
    {ambiguous && picker}
    {upgradeFailed && <p role="alert" className="text-xs text-amber-700 dark:text-amber-300">{t('protectionReasons.dshUpgradeFailed')}</p>}
    {status?.autoPhase === 'restart-required' && <p className="text-xs text-amber-700 dark:text-amber-300">{t('dshRestartHint')}</p>}
    {(!connected || connectionFailed || upgradeFailed) && <div className="flex flex-wrap gap-2">
      <button type="button" disabled={!!busy} onClick={() => { void run('retry'); }} className="rounded-md border border-slate-300 dark:border-slate-600 px-2 py-1 text-xs disabled:opacity-50">{t(busy === 'retry' ? 'dshWorking' : 'dshRetry')}</button>
      <button type="button" disabled={!!busy} onClick={() => { void run('setup'); }} className="rounded-md bg-cyan-600 px-2 py-1 text-xs text-white disabled:opacity-50">{t(busy === 'setup' ? 'dshWorking' : 'dshAutoSetup')}</button>
    </div>}
    {connected && status?.sessionsError && <p role="alert" className="text-xs text-amber-700 dark:text-amber-300">{t('protectionReasons.dshSessionsUnavailable')}</p>}
    {failed === 'binding' && <p role="alert" className="text-xs text-amber-700 dark:text-amber-300">{t('dshBindingFailed')}</p>}
    <label htmlFor="dsh-account" className="block text-xs font-medium">{t('dshAccount')}</label>
    <select id="dsh-account" value={accountId} disabled={!canBind}
      onChange={event => { void bind(event.target.value); }}
      className="w-full rounded-md border border-slate-300 dark:border-slate-600 bg-white dark:bg-slate-800 px-2 py-1 text-xs disabled:opacity-50">
      <option value="">{t('dshChooseAccount')}</option>
      {accountId && !accounts.some(account => account.id === accountId)
        && <option value={accountId}>{t('dshUnavailableAccount')}</option>}
      {accounts.map(account => <option key={account.id} value={account.id} disabled={!account.active}>
        {account.label || account.id}{account.active ? ` · ${t('dshAccountActive')}` : ''}
      </option>)}
    </select>
    <details onToggle={event => {
      setAdvanced(event.currentTarget.open);
      if (!event.currentTarget.open) setConnectionUrl('');
    }} className="space-y-1.5 text-xs">
      <summary className="cursor-pointer">{t('dshManualConnection')}</summary>
      {advanced && <>
        {origin && <p className="break-all text-slate-500 dark:text-slate-400">{origin}</p>}
        {!ambiguous && picker}
        <form onSubmit={event => { event.preventDefault(); void run('manual'); }} className="space-y-1.5">
          <label htmlFor="dsh-connection-url" className="block text-xs font-medium">{t('dshConnectionUrl')}</label>
          <input id="dsh-connection-url" type="password" value={connectionUrl} autoComplete="off" spellCheck={false}
            autoCapitalize="none" disabled={!!busy} onChange={event => setConnectionUrl(event.target.value)}
            className="w-full rounded-md border border-slate-300 dark:border-slate-600 bg-white dark:bg-slate-800 px-2 py-1 text-xs select-text" />
          <p className="text-xs text-slate-500 dark:text-slate-400">{t('dshConnectionHint')}</p>
          <button type="submit" disabled={!!busy || !connectionUrl.trim()}
            className="rounded-md bg-cyan-600 px-2.5 py-1 text-xs text-white disabled:opacity-50">{t(busy === 'manual' ? 'dshWorking' : 'dshConnectManual')}</button>
        </form>
        <div className="flex gap-2">
          {connected && <button type="button" disabled={!!busy} onClick={() => { void run('disconnect'); }} className="px-1 text-xs underline">{t('dshDisconnect')}</button>}
          <button type="button" disabled={!!busy} onClick={() => { void run('refresh'); }} className="px-1 text-xs underline">{t('dshRefresh')}</button>
        </div>
      </>}
    </details>
  </section>;
}
