import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { OverlaySettings, Provider } from '../types';
import { providerPreference } from '../providerSettings';
import { protectionMessage } from '../protectionMessage';
import { PROVIDER_LABEL_KEY } from '../providers';
import { useProtectionStatus } from '../hooks/useProtectionStatus';
import { GuardSyncNotice } from './GuardSyncNotice';

/** Silent while protection works. Codex chats it paused stay listed until resumed or cleared. */
export function ProtectionStatusView({ settings, provider, compact = false }: {
  settings: OverlaySettings;
  provider?: Provider;
  compact?: boolean;
}) {
  const { t } = useTranslation();
  const targetProvider = provider ?? settings.provider;
  const pref = providerPreference(settings, targetProvider);
  const protectionEnabled = pref.monitorEnabled && pref.protectionEnabled;
  const protection = useProtectionStatus(targetProvider, protectionEnabled);
  const { status, summary, pendingGuard, retryGuard } = protection;
  const pending = targetProvider === 'codex' ? status?.pausedThreads ?? [] : [];
  const [resumingThreadIds, setResumingThreadIds] = useState<Set<string>>(() => new Set());
  const generation = useRef(0);
  const [resumeError, setResumeError] = useState<
    'quotaStillLow' | 'protectionReasons.quotaStale' | 'resumeDeliveryUncertain' |
    'noResumePlanAvailable' | 'resumeInProgress' | 'resumeFailed' | null
  >(null);
  useEffect(() => {
    setResumingThreadIds(new Set());
    setResumeError(null);
    return () => { generation.current++; };
  }, [targetProvider]);
  if (pendingGuard) {
    return <GuardSyncNotice key={targetProvider} sync={pendingGuard} retry={retryGuard} compact={compact} />;
  }
  const message = protectionMessage(t, targetProvider, protection);
  if (compact) {
    return message ? <div role="status" aria-label={t('protectionStatus')} className="tray-menu-item text-xs opacity-80">
      {`${t(PROVIDER_LABEL_KEY[targetProvider])} · ${message}`}
    </div> : null;
  }
  if (!message && pending.length === 0 && !resumeError) return null;
  const cancel = async () => {
    const requestGeneration = generation.current;
    setResumeError(null);
    try { await invoke('cancel_resume_plans', { provider: targetProvider }); }
    catch { if (requestGeneration === generation.current) setResumeError('resumeFailed'); }
  };
  const resume = async (threadId: string) => {
    const requestGeneration = generation.current;
    setResumingThreadIds(current => new Set(current).add(threadId));
    setResumeError(null);
    try {
      await invoke('resume_chat', { threadId, provider: targetProvider });
    } catch (err: unknown) {
      if (requestGeneration !== generation.current) return;
      const errMsg = typeof err === 'string' ? err : err instanceof Error ? err.message : '';
      if (errMsg.includes('quotaStillLow')) setResumeError('quotaStillLow');
      else if (errMsg.includes('quotaStale')) setResumeError('protectionReasons.quotaStale');
      else if (errMsg === 'noResumePlanAvailable' || errMsg === 'resumeInProgress') setResumeError(errMsg);
      else setResumeError(errMsg.includes('resumeDeliveryUncertain') ? 'resumeDeliveryUncertain' : 'resumeFailed');
    } finally {
      if (requestGeneration === generation.current) {
        setResumingThreadIds(current => {
          const next = new Set(current);
          next.delete(threadId);
          return next;
        });
      }
    }
  };
  return <div className="space-y-1 text-xs" data-protection-status>
    {message && <p role="status" aria-label={t('protectionStatus')}
      className={summary === 'needsAttention' ? 'text-amber-700 dark:text-amber-300' : 'text-slate-600 dark:text-slate-300'}>
      {message}
    </p>}
    {pending.length > 0 && <>
      <p role="status">{t('pendingManualChats', { count: pending.length })}</p>
      {!pref.monitorEnabled && <p>{t('resumeNeedsMonitoring')}</p>}
      {pending.map(threadId => <div key={threadId} className="flex items-center justify-between gap-2 py-0.5">
        <span title={threadId}>{t('protectionChat', { id: threadId.slice(0, 12) })}</span>
        <button
          type="button"
          onClick={() => resume(threadId)}
          disabled={!pref.monitorEnabled || resumingThreadIds.has(threadId)}
          className="px-2 py-0.5 text-[11px] font-medium bg-cyan-600 hover:bg-cyan-500 disabled:opacity-50 text-white rounded cursor-pointer transition-colors"
        >
          {resumingThreadIds.has(threadId) ? t('resumingChat') : t('resumeChat')}
        </button>
      </div>)}
      <button type="button" onClick={cancel} className="underline">{t('cancelResumePlans')}</button>
    </>}
    {resumeError && <p role="alert" className="text-amber-700 dark:text-amber-300">{t(resumeError)}</p>}
  </div>;
}
