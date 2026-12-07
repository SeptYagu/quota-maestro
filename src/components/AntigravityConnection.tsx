import React, { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { AgyDiscovery, AntigravityConnectionStatus, AntigravityPool, OverlaySettings } from '../types';
import { BridgeConnectionCard } from './BridgeConnectionCard';
import type { AntigravityCliSetup } from '../hooks/useAntigravityCliSetup';

interface AntigravityConnectionViewProps {
  settings: OverlaySettings;
  onPatchSettings: (patch: Partial<OverlaySettings>, debounce?: boolean) => void;
  setup: AntigravityCliSetup;
}

const POOLS: AntigravityPool[] = ['auto', 'gemini', 'argon', '3p'];
/** Running several accounts side by side needs agy's per-profile sign-ins. */
export const AGY_PROFILES_MIN_VERSION = '1.5.16';

/**
 * Which agy CLI live reading runs, the other copies found, and a path that
 * overrides the search. Empty means the newest installed copy.
 */
export function AgyCliPanel({ cli, setting, onPatchSettings }: {
  cli?: AgyDiscovery;
  setting: string;
  onPatchSettings: (patch: Partial<OverlaySettings>) => void;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState(setting);
  useEffect(() => { setDraft(setting); }, [setting]);
  const save = () => {
    const next = draft.trim();
    if (next !== setting) onPatchSettings({ antigravityCliPath: next });
  };
  const chosen = cli?.installations.find(install => install.chosen);
  const others = cli?.installations.filter(install => !install.chosen) ?? [];
  const note = 'text-xs text-slate-500 dark:text-slate-400 break-all';
  return (
    <div className="space-y-1.5 pt-1" data-agy-cli>
      {cli?.settingMissing && <p role="alert" className="text-xs text-amber-700 dark:text-amber-300">{t('antigravityCliSettingMissing')}</p>}
      {chosen && (
        <p className={note}>
          {chosen.version
            ? t('antigravityCliUsing', { version: chosen.version, path: chosen.path })
            : t('antigravityCliUsingUnknown', { path: chosen.path })}
          {chosen.origin === 'ide' && ` ${t('antigravityCliIde')}`}
          {chosen.origin === 'managed' && ` ${t('agySetup.managed')}`}
        </p>
      )}
      {chosen && !cli?.supportsProfiles && (
        <p className={note}>{t('antigravityCliProfilesNeeded', { version: AGY_PROFILES_MIN_VERSION })}</p>
      )}
      {others.length > 0 && (
        <div className={note}>
          <span>{t('antigravityCliOthers')}</span>
          <ul className="list-disc pl-4">
            {others.map(install => (
              <li key={install.path}>
                {install.version ? `${install.version} · ` : ''}{install.path}
                {install.incompatible && ` (${t('antigravityCliIncompatible')})`}
                {install.updating && ` (${t('antigravityCliUpdating')})`}
              </li>
            ))}
          </ul>
        </div>
      )}
      <label htmlFor="antigravity-cli-path" className="block text-sm font-medium pt-1">{t('antigravityCliPathLabel')}</label>
      <input
        id="antigravity-cli-path"
        type="text"
        spellCheck={false}
        value={draft}
        placeholder={t('antigravityCliPathPlaceholder')}
        aria-describedby="antigravity-cli-path-hint"
        onChange={event => setDraft(event.target.value)}
        onBlur={save}
        onKeyDown={event => { if (event.key === 'Enter') save(); }}
        className="w-full bg-white dark:bg-slate-700 border border-slate-300 dark:border-slate-600 text-xs rounded-md px-2 py-1 font-mono focus:outline-none focus:ring-1 focus:ring-cyan-500"
      />
      <p id="antigravity-cli-path-hint" className={note}>{t('antigravityCliPathHint')}</p>
    </div>
  );
}

/**
 * Connects the bundled `antigravity-usage-bridge` helper to Antigravity CLI
 * (statusline + `PreInvocation` guard hook) and selects which quota pool is projected.
 */
export const AntigravityConnectionView: React.FC<AntigravityConnectionViewProps> = ({ settings, onPatchSettings, setup }) => {
  const { t } = useTranslation();
  const pool = settings.antigravityPool ?? 'auto';
  const live = settings.antigravityLivePolling ?? true;

  return (
    <BridgeConnectionCard<AntigravityConnectionStatus>
      settings={settings}
      provider="antigravity"
      statusCommand="antigravity_connection_status"
      refreshRevision={setup.refreshRevision}
      onStatus={setup.observeStatus}
      connectCommand="antigravity_connect"
      disconnectCommand="antigravity_disconnect"
      liveChecked={live}
      onToggleLive={(checked) => onPatchSettings({ antigravityLivePolling: checked })}
      titleKey="antigravityConnection"
      connectedKey="antigravityConnected"
      partlyConnectedKey="antigravityPartlyConnected"
      notConnectedKey="antigravityNotConnected"
      bridgeMissingKey="antigravityBridgeMissing"
      workingKey="antigravityWorking"
      connectKey="antigravityConnect"
      disconnectKey="antigravityDisconnect"
      livePollingKey="antigravityLivePolling"
      livePollingHintKey="antigravityLivePollingHint"
      protectionSummariesPrefix="antigravityProtectionSummaries"
      blockedKey="antigravityBlocked"
      renderConnectHint={(status) =>
        status.settingsPath && status.hooksPath ? (
          <p className="text-xs text-slate-500 dark:text-slate-400 leading-relaxed break-all">
            {t('antigravityConnectHint', { settingsPath: status.settingsPath, hooksPath: status.hooksPath })}
          </p>
        ) : null
      }
      renderLiveFailure={(status, formatReason) => {
        if (!live) return null;
        if (!status.cliAvailable) {
          if (status.cli?.installations.some(installation => installation.updating)) return null;
          if (status.cli?.installations.some(installation => installation.incompatible)) {
            return formatReason('incompatibleExecutable');
          }
          return t('antigravityCliMissing');
        }
        if (!status.readFailure || status.readFailure === 'notConnected') return null;
        if (status.readFailure === 'authentication') return t('antigravityLiveSignIn');
        if (status.readFailure === 'missingExecutable') return t('antigravityCliMissing');
        return t('antigravityLiveFailed', { reason: formatReason(status.readFailure) });
      }}
      renderSnapshotText={(status, formatTime) =>
        status.snapshotCapturedAt
          ? status.antigravityVersion
            ? t('antigravitySnapshotVersion', { version: status.antigravityVersion, time: formatTime(status.snapshotCapturedAt) })
            : t('antigravitySnapshot', { time: formatTime(status.snapshotCapturedAt) })
          : t('antigravityNoSnapshot')
      }
      noSnapshotKey="antigravityNoSnapshot"
    >
      {(status) => {
        const modelDisplay = status?.activeModelName ?? status?.activeModelId;
        return (
          <>
            <div className="flex items-center justify-between gap-2 pt-0.5">
              <label htmlFor="antigravity-pool-select" className="text-sm font-medium">{t('antigravityPoolLabel')}</label>
              <select
                id="antigravity-pool-select"
                aria-label={t('antigravityPoolLabel')}
                value={pool}
                onChange={(e) => onPatchSettings({ antigravityPool: e.target.value as AntigravityPool })}
                className="bg-white dark:bg-slate-700 border border-slate-300 dark:border-slate-600 text-xs rounded-md px-2 py-1 focus:outline-none focus:ring-1 focus:ring-cyan-500"
              >
                {POOLS.map((item) => (
                  <option key={item} value={item}>{t(`antigravityPool_${item}`)}</option>
                ))}
              </select>
            </div>
            {modelDisplay && status?.effectivePool && (
              <p className="text-xs text-slate-500 dark:text-slate-400">
                {t('antigravityDetectedModel', {
                  model: modelDisplay,
                  pool: t(`antigravityPool_${status.effectivePool}`),
                })}
              </p>
            )}
            {status && !status.compatibleCli && settings.antigravityCliPath?.trim() &&
              <p className="text-xs">{t('agySetup.directPathHint')}</p>}
            {status && !status.compatibleCli && !settings.antigravityCliPath?.trim() && !setup.version && <div className="space-y-1 text-xs">
              <p>{t('agySetup.hint')}</p>
              <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={!!setup.stage || !!setup.auth}
                onClick={() => void setup.install()}>{t(setup.stage ? 'agySetup.installing' : setup.error ? 'agySetup.retry' : 'agySetup.install')}</button>
            </div>}
            {setup.stage && <p role="status" className="text-xs">{t(`agySetup.stage.${setup.stage}`)}</p>}
            {setup.version && <p role="status" className="text-xs">{t('agySetup.installed', { version: setup.version })}</p>}
            {status?.compatibleCli && <div className="space-y-1 text-xs">
              <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={!!setup.stage || !!setup.auth}
                onClick={() => void setup.signIn()}>{t('agySetup.signIn')}</button>
              {setup.auth === 'open' && <p role="status">{t('agySetup.signInOpened')}</p>}
            </div>}
            {setup.error && <p role="alert" className="text-xs">{t(`agySetup.error.${setup.error}`)}</p>}
            <AgyCliPanel cli={status?.cli} setting={settings.antigravityCliPath ?? ''} onPatchSettings={onPatchSettings} />
          </>
        );
      }}
    </BridgeConnectionCard>
  );
};
