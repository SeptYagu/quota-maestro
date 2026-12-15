import React from 'react';
import { useTranslation } from 'react-i18next';
import { ClaudeConnectionStatus, OverlaySettings, SettingsPatch } from '../types';
import type { ClaudeLogin } from '../hooks/useClaudeLogin';
import { BridgeConnectionCard } from './BridgeConnectionCard';

interface ClaudeConnectionViewProps {
  settings: OverlaySettings;
  onPatchSettings: (patch: SettingsPatch, debounce?: boolean) => void;
  login: ClaudeLogin;
}

/**
 * Connects the bundled `claude-usage-bridge` helper to Claude Code (statusline +
 * guard hooks) and shows what it last reported.
 */
export const ClaudeConnectionView: React.FC<ClaudeConnectionViewProps> = ({ settings, onPatchSettings, login }) => {
  const { t, i18n } = useTranslation();
  const live = settings.claudeLivePolling;
  const observe = settings.claudeCacheObservation;
  const locale = i18n.resolvedLanguage;
  const formatTime = (seconds: number) => new Date(seconds * 1000).toLocaleString(locale);
  const formatTokens = (tokens: number) => tokens.toLocaleString(locale);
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
      renderConnectHint={(status) =>
        status.settingsPath ? (
          <p className="text-xs text-slate-500 dark:text-slate-400 leading-relaxed break-all">
            {t('claudeConnectHint', { path: status.settingsPath })}
          </p>
        ) : null
      }
      renderLiveFailure={(status, formatReason) => {
        if (!live) return null;
        const signIn = status.signIn;
        const at = (seconds: number) => new Date(seconds * 1000).toLocaleString(i18n.resolvedLanguage);
        // A stored login that can no longer renew needs /login, not setup.
        if (signIn?.kind === 'expired') {
          return signIn.expiresAt ? t('claudeSignInExpired', { time: at(signIn.expiresAt) }) : t('claudeSignInRefused');
        }
        if (status.readFailure && status.readFailure !== 'notConnected') {
          return status.readFailure === 'authentication'
            ? t('claudeLiveSignIn')
            : status.readHttpStatus
              ? t('claudeLiveHttp', { status: status.readHttpStatus })
              : t('claudeLiveFailed', { reason: formatReason(status.readFailure) });
        }
        return signIn?.kind === 'expiring' && signIn.expiresAt ? t('claudeSignInExpiring', { time: at(signIn.expiresAt) }) : null;
      }}
      renderSnapshotText={(status, formatTime) =>
        status.snapshotCapturedAt
          ? status.claudeVersion
            ? t('claudeSnapshotVersion', { version: status.claudeVersion, time: formatTime(status.snapshotCapturedAt) })
            : t('claudeSnapshot', { time: formatTime(status.snapshotCapturedAt) })
          : t('claudeNoSnapshot')
      }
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
          {observe && (
            <div className="space-y-1.5 text-xs text-slate-600 dark:text-slate-300">
              <p>{t('claudeCacheObserveHint')}</p>
              {status?.cacheObservations?.length ? (
                <ul aria-label={t('claudeCacheObserve')} className="space-y-1">
                  {status.cacheObservations.map(sample => (
                    <li key={sample.sessionId} className="rounded border border-slate-200 dark:border-slate-700 px-2 py-1">
                      <p className="font-medium">
                        {t('claudeCacheSession', { id: sample.sessionId.slice(-8) })} · {t(`claudeCacheState.${sample.state}`)}
                      </p>
                      <p>
                        {t('claudeCacheObservedAt', { time: formatTime(sample.capturedAt) })}
                        {sample.expiresAt !== null && sample.ttl && (
                          <> · {t('claudeCacheExpiresAt', {
                            time: formatTime(sample.expiresAt), ttl: t(`claudeCacheTtl.${sample.ttl}`),
                          })}</>
                        )}
                      </p>
                      {(sample.cacheReadTokens !== null || sample.cacheWriteTokens !== null) && (
                        <p>{t('claudeCacheTokens', {
                          read: sample.cacheReadTokens === null ? '—' : formatTokens(sample.cacheReadTokens),
                          write: sample.cacheWriteTokens === null ? '—' : formatTokens(sample.cacheWriteTokens),
                        })}</p>
                      )}
                    </li>
                  ))}
                </ul>
              ) : <p>{t('claudeCacheNoObservation')}</p>}
            </div>
          )}
        </div>
      </>)}
    </BridgeConnectionCard>
  );
};
