import React, { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { AgyDiscovery, AntigravityPool, OverlaySettings, SettingsPatch } from '../types';
import { BridgeConnectionCard } from './BridgeConnectionCard';
import type { AntigravityCliSetup } from '../hooks/useAntigravityCliSetup';

interface AntigravityConnectionViewProps {
  settings: OverlaySettings;
  onPatchSettings: (patch: SettingsPatch, debounce?: boolean) => void;
  setup: AntigravityCliSetup;
  /** The session list needs the CLI's own sign-in, even while readings come from the desktop app. */
  sessionsNeedSignIn: boolean;
}

const POOLS: AntigravityPool[] = ['auto', 'gemini', 'argon', '3p'];

/** A path that overrides the search for the agy CLI. Empty means the newest installed copy. */
export function AgyCliPanel({ cli, setting, onPatchSettings }: {
  cli?: AgyDiscovery;
  setting: string;
  onPatchSettings: (patch: SettingsPatch) => void;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState(setting);
  useEffect(() => { setDraft(setting); }, [setting]);
  const save = () => {
    const next = draft.trim();
    if (next !== setting) onPatchSettings({ antigravityCliPath: next });
  };
  const chosen = cli?.installations.find(install => install.chosen);
  return (
    <div className="space-y-1.5 pt-1" data-agy-cli>
      {cli?.settingMissing && <p role="alert" className="text-xs text-amber-700 dark:text-amber-300">{t('antigravityCliSettingMissing')}</p>}
      <input
        type="text"
        spellCheck={false}
        value={draft}
        aria-label={t('antigravityCliPathLabel')}
        placeholder={(!setting && chosen?.path) || t('antigravityCliPathPlaceholder')}
        onChange={event => setDraft(event.target.value)}
        onBlur={save}
        onKeyDown={event => { if (event.key === 'Enter') save(); }}
        className="w-full bg-white dark:bg-slate-700 border border-slate-300 dark:border-slate-600 text-xs rounded-md px-2 py-1 font-mono focus:outline-none focus:ring-1 focus:ring-cyan-500"
      />
    </div>
  );
}

/**
 * Connects the bundled `antigravity-usage-bridge` helper to Antigravity CLI
 * (statusline + `PreInvocation` guard hook) and selects which quota pool is projected.
 */
export const AntigravityConnectionView: React.FC<AntigravityConnectionViewProps> = ({ settings, onPatchSettings, setup, sessionsNeedSignIn }) => {
  const { t } = useTranslation();
  const pool = settings.antigravityPool ?? 'auto';
  const live = settings.antigravityLivePolling ?? true;

  return (
    <BridgeConnectionCard
      settings={settings}
      provider="antigravity"
      refreshRevision={setup.refreshRevision}
      onStatus={setup.observeStatus}
      liveChecked={live}
      onToggleLive={(checked) => onPatchSettings({ antigravityLivePolling: checked })}
      renderLiveFailure={(status, formatReason) => {
        if (!live) return null;
        if (!status.cliAvailable) {
          // The path field says so itself.
          if (status.cli?.settingMissing) return null;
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
    >
      {(status) => {
        const modelDisplay = status?.activeModelName ?? status?.activeModelId;
        const needsSignIn = status?.compatibleCli && (status.readFailure === 'authentication' || !status.snapshotCapturedAt
          || sessionsNeedSignIn || !!setup.version);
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
            {pool === 'auto' && modelDisplay && status?.effectivePool && (
              <p className="text-xs text-slate-500 dark:text-slate-400">
                {t('antigravityDetectedModel', {
                  model: modelDisplay,
                  pool: t(`antigravityPool_${status.effectivePool}`),
                })}
              </p>
            )}
            {status && !status.compatibleCli && !status.cli?.settingMissing && settings.antigravityCliPath?.trim() &&
              <p className="text-xs">{t('agySetup.directPathHint')}</p>}
            {status && !status.compatibleCli && !settings.antigravityCliPath?.trim() && !setup.version &&
              <button type="button" className="rounded border px-2 py-1 text-xs disabled:opacity-50" disabled={!!setup.stage || !!setup.auth}
                onClick={() => void setup.install()}>{t(setup.stage ? 'agySetup.installing' : setup.error ? 'agySetup.retry' : 'agySetup.install')}</button>}
            {setup.stage && <p role="status" className="text-xs">{t(`agySetup.stage.${setup.stage}`)}</p>}
            {setup.version && <p role="status" className="text-xs">{t('agySetup.installed', { version: setup.version })}</p>}
            {(needsSignIn || setup.auth) && <div className="space-y-1 text-xs">
              <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={!!setup.stage || !!setup.auth}
                onClick={() => void setup.signIn()}>{t('agySetup.signIn')}</button>
              {setup.auth === 'open' && <p role="status">{t('agySetup.signInOpened')}</p>}
            </div>}
            {setup.error && <p role="alert" className="text-xs">{t(`agySetup.error.${setup.error}`)}</p>}
            <details className="settings-disclosure" open={status?.cli?.settingMissing || undefined}>
              <summary>{t('antigravityCliPathLabel')}</summary>
              <AgyCliPanel cli={status?.cli} setting={settings.antigravityCliPath ?? ''} onPatchSettings={onPatchSettings} />
            </details>
          </>
        );
      }}
    </BridgeConnectionCard>
  );
};
