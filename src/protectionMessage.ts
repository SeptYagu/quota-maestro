import type { TFunction } from 'i18next';
import type { ProtectionStatus, Provider } from './types';

/** What the person has to know about protection, or null while it just works. */
export function protectionMessage(t: TFunction, provider: Provider, { summary, status, unavailable }: {
  summary: ProtectionStatus['summary']; status: ProtectionStatus | null; unavailable: boolean;
}): string | null {
  if (summary === 'pauseRequested') return t('protectionSummaries.pauseRequested');
  if (summary === 'quotaLow') {
    // Claude and Antigravity refuse requests themselves, without a chat to pause.
    return t(`protectionSummaries.${provider === 'claude' || provider === 'antigravity' ? 'blocking' : 'quotaLow'}`);
  }
  if (summary !== 'needsAttention') return null;
  const reason = (!unavailable && status?.reason) || 'statusUnavailable';
  return t(reason.startsWith('minimax') ? `minimax.${reason}` : `protectionReasons.${reason}`,
    { defaultValue: t('protectionReasons.statusUnavailable') });
}
