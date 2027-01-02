import React from 'react';
import { useTranslation } from 'react-i18next';
import { ClaudeConnectionStatus, OverlaySettings, SettingsPatch } from '../types';
import { formatDateTime } from '../i18n';
import type { ClaudeLogin } from '../hooks/useClaudeLogin';
import { BridgeConnectionCard } from './BridgeConnectionCard';

interface ClaudeConnectionViewProps {
  settings: OverlaySettings;
  onPatchSettings: (patch: SettingsPatch, debounce?: boolean) => void;
  login: ClaudeLogin;
}

/**
 * Connects the bundled `claude-usage-bridge` helper to Claude Code (statusline +
 * guard hooks) and offers a new terminal sign-in when live reading needs one.
 */
export const ClaudeConnectionView: React.FC<ClaudeConnectionViewProps> = ({ settings, onPatchSettings, login }) => {
  const { t } = useTranslation();
  const live = settings.claudeLivePolling;
  const observe = settings.claudeCacheObservation;
  // Only live reading uses the terminal login, so only it asks for one.
  const needsLogin = (status: ClaudeConnectionStatus | null) =>
    live && !!status && (!!status.signIn || status.readFailure === 'authentication');
  const windowOpen = login.phase === 'launching' || login.phase === 'opened';

  return (
    <BridgeConnectionCard
      settings={settings}
      provider="claude"
      liveChecked={live}
      refreshRevision={login.revision}
      onToggleLive={(checked) => onPatchSettings({ claudeLivePolling: checked })}
      renderLiveFailure={(status, formatReason) => {
        if (!live) return null;
        const signIn = status.signIn;
        // A stored login that can no longer renew needs /login, not setup.
        if (signIn?.kind === 'expired') {
          return signIn.expiresAt ? t('claudeSignInExpired', { time: formatDateTime(signIn.expiresAt) }) : t('claudeSignInRefused');
        }
        if (status.readFailure && status.readFailure !== 'notConnected') {
          return status.readFailure === 'authentication'
            ? t('claudeLiveSignIn')
            : status.readHttpStatus
              ? t('claudeLiveHttp', { status: status.readHttpStatus })
              : t('claudeLiveFailed', { reason: formatReason(status.readFailure) });
        }
        return signIn?.kind === 'expiring' && signIn.expiresAt ? t('claudeSignInExpiring', { time: formatDateTime(signIn.expiresAt) }) : null;
      }}
    >
      {(status) => (<>
        {(needsLogin(status) || login.phase || login.error) && (
          <div className="space-y-1 text-xs">
            {(needsLogin(status) || windowOpen) && (
              <button type="button" className="rounded border px-2 py-1 disabled:opacity-50" disabled={windowOpen}
                onClick={() => void login.open()}>{t('claudeLogin.open')}</button>
            )}
            {login.phase && login.phase !== 'launching' && <p role="status">{t(`claudeLogin.${login.phase}`)}</p>}
            {login.error && <p role="alert">{t(`claudeLogin.error.${login.error}`)}</p>}
          </div>
        )}
        <div className="space-y-1.5 border-t border-slate-200 dark:border-slate-700 pt-2">
          <label className="flex items-center justify-between gap-3 text-sm font-medium">
            {t('claudeCacheObserve')}
            <input
              type="checkbox"
              checked={observe}
              onChange={(e) => onPatchSettings({ claudeCacheObservation: e.target.checked }, false)}
              className="w-4 h-4 rounded accent-cyan-500 cursor-pointer"
            />
          </label>
          {observe && (status?.cacheObservations?.length ? (
            <ul aria-label={t('claudeCacheObserve')} className="space-y-1 text-xs text-slate-600 dark:text-slate-300">
              {status.cacheObservations.map(sample => (
                <li key={sample.sessionId}>
                  {t('claudeCacheSession', { id: sample.sessionId.slice(-8) })} · {t(`claudeCacheState.${sample.state}`)}
                  {sample.state === 'warm' && sample.expiresAt !== null && ` · ${t('claudeCacheExpiresAt', { time: formatDateTime(sample.expiresAt) })}`}
                </li>
              ))}
            </ul>
          ) : <p className="text-xs text-slate-600 dark:text-slate-300">{t('claudeCacheNoObservation')}</p>)}
        </div>
      </>)}
    </BridgeConnectionCard>
  );
};
