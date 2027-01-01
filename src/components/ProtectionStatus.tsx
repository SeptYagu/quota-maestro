import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { OverlaySettings, Provider } from '../types';
import { providerPreference } from '../providerSettings';
import { formatReadingTime } from '../i18n';
import { useProtectionStatus } from '../hooks/useProtectionStatus';
import { useWindowVisible } from '../hooks/useWindowActivity';
import { GuardSyncNotice } from './GuardSyncNotice';

function ProtectionTimes({ retryAt, sampleAt, interval }: {
  retryAt?: number | null;
  sampleAt?: number | null;
  interval?: number;
}) {
  const { t } = useTranslation();
  const visible = useWindowVisible();
  const [, tick] = useState(0);
  useEffect(() => {
    if (!visible) return;
    const timer = window.setInterval(() => tick(n => n + 1), 1000);
    return () => window.clearInterval(timer);
  }, [visible]);
  const now = Math.floor(Date.now() / 1000);
  return <>
    {retryAt != null && <p>
      {t('quotaReadRetryCountdown', { seconds: Math.max(0, retryAt - now) })}
    </p>}
    {sampleAt != null && <p className="text-[11px] text-slate-500 dark:text-slate-400">
      {t('protectionSampleAge', { seconds: Math.max(0, now - sampleAt), interval })}
    </p>}
  </>;
}

export function ProtectionStatusView({ settings, provider, compact = false }: {
  settings: OverlaySettings;
  provider?: Provider;
  compact?: boolean;
}) {
  const { t } = useTranslation();
  const targetProvider = provider ?? settings.provider;
  const pref = providerPreference(settings, targetProvider);
  const protectionEnabled = pref.monitorEnabled && pref.protectionEnabled;
  const { status, unavailable, summary, pendingGuard, retryGuard } = useProtectionStatus(targetProvider, protectionEnabled);
  const dsh = targetProvider === 'dsh';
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
  const label = t(`protectionSummaries.${summary}`);
  if (compact) {
    return <div role="status" aria-label={t('protectionStatus')} className="tray-menu-item text-xs opacity-80">{label}</div>;
  }
  const reason = unavailable ? 'statusUnavailable' : status?.reason;
  const reader = status?.reader;
  const reading = reader && ['initializing', 'reading'].includes(reader.phase);
  const retrying = reader && (reader.phase === 'retrying' || (reading && reader.attempt > 1));
  const lastFailure = reader?.lastFailure;
  const retryAt = reader?.phase === 'error' ? status?.nextPollAt : null;
  const sampleAt = protectionEnabled ? status?.lastSuccessfulSampleAt : null;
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
    <div role="status" aria-label={t('protectionStatus')}
      className={summary === 'needsAttention' ? 'text-amber-700 dark:text-amber-300' : 'text-slate-600 dark:text-slate-300'}>
      {label}
      {reason && <span className="block text-[11px]">{t(reason.startsWith('minimax') ? `minimax.${reason}` : `protectionReasons.${reason}`, { defaultValue: t('protectionReasons.statusUnavailable') })}</span>}
    </div>
    {retrying ? <p>{t('quotaReadRetrying')}</p> : reading && <p>{t('quotaReadReading')}</p>}
    {retryAt != null && <ProtectionTimes retryAt={retryAt} sampleAt={sampleAt} interval={status?.effectiveIntervalSeconds} />}
    {!protectionEnabled && pending.length > 0 && <p role="status">
      {t('pendingManualChats', { count: pending.length })}
    </p>}
    <details className="text-slate-500 dark:text-slate-400">
      <summary className="cursor-pointer">{t('protectionDetails')}</summary>
      <div className="space-y-1 pt-1 break-words">
        {retryAt == null && sampleAt != null && (
          <ProtectionTimes retryAt={retryAt} sampleAt={sampleAt} interval={status?.effectiveIntervalSeconds} />
        )}
        {lastFailure?.failure && <p data-quota-last-failure>{t('quotaReadLastFailure', {
          reason: t(`quotaReadFailures.${lastFailure.failure.kind}`, { defaultValue: t('quotaReadFailures.rpc') }),
          stage: t(`quotaReadStages.${lastFailure.failure.stage}`, { defaultValue: t('quotaReadStages.refresh') }),
          time: formatReadingTime(lastFailure.startedAt),
        })}</p>}
        {reader?.lastSuccess && <p>{t('quotaReadTiming', { milliseconds: reader.lastSuccess.elapsedMs, attempt: reader.lastSuccess.attempt })}</p>}
        <p>{t('protectionCooperative')}</p>
        {dsh && <p>{t('dshResumeUnavailable')}</p>}
        {status && <p>{t('protectionCounts', { accepted: status.acceptedRequestCount, stopped: dsh ? 0 : status.confirmedInterruptionCount })}</p>}
        {status?.targets.map(target => <p key={target.periodId} title={target.threadId}>
          {t('protectionChat', { id: target.threadId.slice(0, 12) })}: {t(`protectionPhases.${dsh && target.phase === 'interrupted' ? 'accepted' : target.phase}`, { defaultValue: target.phase })}
          {!target.active && <> · {t('protectionHistorical')}</>}
        </p>)}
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
        {pending.length > 0
          && <button type="button" onClick={cancel} className="underline">{t('cancelResumePlans')}</button>}
        {resumeError && <p role="alert" className="text-amber-700 dark:text-amber-300">
          {t(resumeError)}
        </p>}
      </div>
    </details>
  </div>;
}
