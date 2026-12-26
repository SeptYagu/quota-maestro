import { useId, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { ProtectionStatus } from '../types';

export function GuardSyncNotice({ sync, retry, compact = false }: {
  sync: NonNullable<ProtectionStatus['guardSync']>;
  retry: () => Promise<void>;
  compact?: boolean;
}) {
  const { t } = useTranslation();
  const noticeId = useId();
  const [busy, setBusy] = useState(false);
  const [failedRevision, setFailedRevision] = useState<number | null>(null);
  const run = async () => {
    if (busy) return;
    setBusy(true);
    setFailedRevision(null);
    try { await retry(); }
    catch { setFailedRevision(sync.desiredRevision); }
    finally { setBusy(false); }
  };
  const label = t('guardSyncWarning', {
    applied: sync.appliedRevision ?? t('guardSyncUnknown'),
    desired: sync.desiredRevision,
  });
  return <div className="space-y-1 text-xs text-amber-700 dark:text-amber-300">
    <div id={noticeId} role={compact ? 'status' : 'alert'} aria-label={t('protectionStatus')}
      className={compact ? 'px-2.5 py-1' : undefined} title={compact ? sync.error ?? undefined : undefined}>
      <p>{label}</p>
      {!compact && <p>{t('guardSyncHint')}</p>}
      {!compact && sync.error && <p className="break-all">{sync.error}</p>}
      {failedRevision === sync.desiredRevision && <p>{t('guardSyncRetryFailed')}</p>}
    </div>
    <button type="button" role={compact ? 'menuitem' : undefined} aria-describedby={noticeId} disabled={busy}
      className={compact ? 'tray-menu-item' : 'rounded border border-current px-2 py-1 disabled:opacity-50'}
      onClick={() => void run()}>{t(busy ? 'guardSyncRetrying' : 'retry')}</button>
  </div>;
}
