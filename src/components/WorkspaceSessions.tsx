import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';

interface WorkspaceReport {
  workspace: string;
  sessions: Array<{
    threadId: string;
    hostId: string | null;
    title: string | null;
    status: 'active' | 'idle' | null;
  }>;
}

const errors = ['workspaceUnavailable', 'bridgeUnavailable', 'acpUnavailable',
  'cliUnavailable', 'listingUnsupported', 'authenticationRequired'] as const;

export function WorkspaceSessions({ provider }: { provider: 'codex' | 'antigravity' }) {
  const { t } = useTranslation();
  const [report, setReport] = useState<WorkspaceReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<typeof errors[number] | null>(null);
  const codex = provider === 'codex';
  const label = t('workspaceSessions.label', { provider: t(codex ? 'providerCodex' : 'providerAntigravity') });

  const inspect = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await invoke<WorkspaceReport | null>(
        codex ? 'inspect_codex_workspace' : 'inspect_antigravity_workspace',
      );
      if (result) setReport(result);
    } catch (failure) {
      setReport(null);
      setError(errors.find(reason => reason === failure) ?? 'workspaceUnavailable');
    } finally {
      setBusy(false);
    }
  };

  return <div className="space-y-2 text-xs" role="group" aria-label={label}>
    <button type="button" disabled={busy} onClick={() => void inspect()}
      className="rounded border border-slate-300 dark:border-slate-600 px-2 py-1 disabled:opacity-50">
      {t(busy ? 'workspaceSessions.checking' : 'workspaceSessions.check')}
    </button>
    {error && <p role="alert">{t(`workspaceSessions.${error}`)}</p>}
    {report && <div className="space-y-1">
      <p className="break-all font-mono" dir="auto">{report.workspace}</p>
      {report.sessions.length === 0
        ? <p>{t(codex ? 'workspaceSessions.emptyCodex' : 'workspaceSessions.emptyAntigravity')}</p>
        : <ul className="space-y-1">
          {report.sessions.map(({ threadId, hostId, title, status }) =>
            <li key={JSON.stringify([hostId, threadId])} className="break-all">
              <span dir="auto">{title ?? t('workspaceSessions.untitled')}</span>
              <span className="block text-slate-600 dark:text-slate-300">
                {[status && t(`workspaceSessions.${status}`), hostId, threadId.slice(-8)].filter(Boolean).join(' · ')}
              </span>
            </li>
          )}
        </ul>
      }
      <p className="text-slate-600 dark:text-slate-300">{t('workspaceSessions.readOnly')}</p>
    </div>}
  </div>;
}
