import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';

interface WorkspaceReport {
  workspace: string;
  sessions: Array<{
    threadId: string;
    hostId: string;
    title: string | null;
    status: 'active' | 'idle';
  }>;
}

export function CodexWorkspaceSessions() {
  const { t } = useTranslation();
  const [report, setReport] = useState<WorkspaceReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<'workspaceUnavailable' | 'bridgeUnavailable' | null>(null);

  const inspect = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await invoke<WorkspaceReport | null>('inspect_codex_workspace');
      if (result) setReport(result);
    } catch (failure) {
      setReport(null);
      setError(failure === 'bridgeUnavailable' ? failure : 'workspaceUnavailable');
    } finally {
      setBusy(false);
    }
  };

  return <div className="space-y-2 text-xs" role="group" aria-label={t('codexWorkspaceSessions.label')}>
    <button type="button" disabled={busy} onClick={() => void inspect()}
      className="rounded border px-2 py-1 disabled:opacity-50">
      {t(busy ? 'codexWorkspaceSessions.checking' : 'codexWorkspaceSessions.check')}
    </button>
    {error && <p role="alert">{t(`codexWorkspaceSessions.${error}`)}</p>}
    {report && <div className="space-y-1">
      <p className="break-all font-mono" dir="auto">{report.workspace}</p>
      {report.sessions.length === 0
        ? <p>{t('codexWorkspaceSessions.empty')}</p>
        : <ul className="space-y-1" aria-label={t('codexWorkspaceSessions.label')}>
          {report.sessions.map(({ threadId, hostId, title, status }) =>
            <li key={JSON.stringify([hostId, threadId])} className="break-all">
              <span dir="auto">{title ?? t('codexWorkspaceSessions.untitled')}</span>
              <span className="block text-slate-600 dark:text-slate-300">
                {t(`codexWorkspaceSessions.${status}`)} · {hostId} · {threadId.slice(-8)}
              </span>
            </li>
          )}
        </ul>
      }
      <p className="text-slate-600 dark:text-slate-300">{t('codexWorkspaceSessions.readOnly')}</p>
    </div>}
  </div>;
}
