import { useCallback, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { PROVIDER_LABEL_KEY } from '../providers';

type Provider = 'codex' | 'antigravity';
export interface WorkspaceSession {
  threadId: string;
  hostId: string | null;
  title: string | null;
  status: 'active' | 'idle' | null;
  targetWorkspace?: string;
}
interface WorkspaceGroup {
  id: string;
  kind: 'codexProject' | 'desktopProject' | 'cliDirectory' | 'noProject' | 'unresolved';
  label: string | null;
  paths: string[];
  host: string | null;
  sessions: WorkspaceSession[];
}
export interface WorkspaceCatalog {
  groups: WorkspaceGroup[];
  notices: string[];
}

const errors = ['workspaceUnavailable', 'bridgeUnavailable', 'acpUnavailable',
  'cliUnavailable', 'listingUnsupported', 'authenticationRequired'] as const;
const button = 'rounded border border-slate-300 dark:border-slate-600 px-2 py-1 disabled:opacity-50';
const secondary = 'text-slate-600 dark:text-slate-300';
const complete = ['cliKnownSessions', 'cliEmpty', 'desktopHistoryNotVerified'];

export function useWorkspaceCatalog(provider: Provider) {
  const [catalog, setCatalog] = useState<WorkspaceCatalog | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<typeof errors[number] | null>(null);
  const inFlight = useRef<number | null>(null);
  const revision = useRef(0);
  const refresh = useCallback(async (replace = false) => {
    if (inFlight.current !== null && !replace) return;
    const id = ++revision.current;
    inFlight.current = id;
    if (replace) setCatalog(null);
    setBusy(true);
    setError(null);
    try {
      const command = provider === 'codex' ? 'list_codex_workspaces' : 'list_antigravity_workspaces';
      const result = await invoke<WorkspaceCatalog>(command);
      if (!result || !Array.isArray(result.groups) || !Array.isArray(result.notices)) throw 'workspaceUnavailable';
      if (inFlight.current === id) setCatalog(result);
    } catch (failure) {
      if (inFlight.current === id) {
        setCatalog(null);
        setError(errors.find(reason => reason === failure) ?? 'workspaceUnavailable');
      }
    } finally {
      if (inFlight.current === id) {
        inFlight.current = null;
        setBusy(false);
      }
    }
  }, [provider]);
  return { catalog, busy, error, refresh };
}

export type CatalogState = ReturnType<typeof useWorkspaceCatalog>;

function Group({ group, completeForProvider, selectWorkspace, selectedWorkspace }: {
  group: WorkspaceGroup;
  completeForProvider: boolean;
  selectWorkspace?: (path: string) => void;
  selectedWorkspace?: string;
}) {
  const { t } = useTranslation();
  const [visible, setVisible] = useState(40);
  const destinations = selectWorkspace ? [...new Set(group.sessions.flatMap(row => row.targetWorkspace ?? []))] : [];
  return <details className="rounded border border-slate-300/80 dark:border-slate-600 px-2 py-1">
    <summary className="cursor-pointer break-all">
      <bdi>{group.label ?? t(`workspaceSessions.${group.kind}`)}</bdi>
      {group.host && <span className={secondary}> · <bdi>{group.host}</bdi></span>}
      {group.kind === 'desktopProject' && <span className={secondary}> · {t('workspaceSessions.desktopProject')}</span>}
      {group.kind === 'cliDirectory' && <span className={secondary}> · {t('workspaceSessions.cliDirectory')}</span>}
      {group.paths.length > 0 && <span className={`block break-all ${secondary}`} dir="auto">{group.paths.join(' · ')}</span>}
      {group.sessions.length > 0 && <span className={secondary}> · {group.sessions.length}</span>}
    </summary>
    <div className="space-y-1 py-1">
      {destinations.map(path => <button type="button" key={path} className={button}
        disabled={path === selectedWorkspace} onClick={() => selectWorkspace?.(path)}>
        {t('workspaceSessions.useWorkspace')} · <bdi>{path}</bdi>
      </button>)}
      {group.sessions.length === 0
        ? <p>{t(group.kind === 'desktopProject' ? 'workspaceSessions.desktopNoVerifiedSessions'
          : completeForProvider ? 'workspaceSessions.emptyGroup' : 'workspaceSessions.noSessionsInResult')}</p>
        : <ul className="space-y-1">
          {group.sessions.slice(0, visible).map(({ threadId, hostId, title, status, targetWorkspace }) =>
            <li key={JSON.stringify([hostId, threadId])} className="break-all">
              <span dir="auto">{title ?? t('workspaceSessions.untitled')}</span>
              <span className={`block ${secondary}`}>
                {[status && t(`workspaceSessions.${status}`), hostId, threadId.slice(-8)].filter(Boolean).join(' · ')}
                {selectWorkspace && !targetWorkspace && ' · ' + t('workspaceSessions.notRoutable')}
              </span>
            </li>)}
        </ul>}
      {group.sessions.length > visible && <button type="button" className={button}
        onClick={() => setVisible(n => n + 40)}>{t('workspaceSessions.moreSessions')}</button>}
    </div>
  </details>;
}

export function WorkspaceCatalogView({ provider, state, selectWorkspace, selectedWorkspace, autoLoad = false }: {
  provider: Provider;
  state: CatalogState;
  selectWorkspace?: (path: string) => void;
  selectedWorkspace?: string;
  autoLoad?: boolean;
}) {
  const { t } = useTranslation();
  const label = selectWorkspace ? t('weeklyActivation.workspace')
    : t('workspaceSessions.label', { provider: t(PROVIDER_LABEL_KEY[provider]) });
  const { busy, catalog, error, refresh } = state;
  const [opened, setOpened] = useState(false);
  const visible = opened || autoLoad;
  const limited = catalog?.notices.some(notice => !complete.includes(notice));
  return <div className="space-y-2 text-xs" role="group" aria-label={label} aria-busy={visible && busy}>
    <button type="button" className={button} disabled={visible && busy} onClick={() => {
      setOpened(true);
      if (visible || !catalog) void refresh();
    }}>
      {t(visible && busy ? 'workspaceSessions.checking' : visible && catalog ? 'workspaceSessions.refresh' : 'workspaceSessions.check')}
    </button>
    {visible && error && <p role="alert">{t(`workspaceSessions.${error}`)}</p>}
    {visible && catalog && <div className="space-y-1">
      {catalog.notices.map(notice => <p key={notice} className={secondary}>{t(`workspaceSessions.${notice}`)}</p>)}
      {catalog.groups.map(group => <Group key={group.id} group={group} completeForProvider={!limited}
        selectWorkspace={selectWorkspace} selectedWorkspace={selectedWorkspace} />)}
      {catalog.groups.length === 0 && !limited && provider === 'codex' && <p>{t('workspaceSessions.emptyCatalog')}</p>}
      <p className={secondary}>{t('workspaceSessions.readOnly')}</p>
    </div>}
  </div>;
}

export function WorkspaceSessions({ provider }: { provider: Provider }) {
  const state = useWorkspaceCatalog(provider);
  return <WorkspaceCatalogView provider={provider} state={state} />;
}
