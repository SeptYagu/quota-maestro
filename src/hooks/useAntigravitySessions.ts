import { useCallback, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

export interface AntigravitySession {
  threadId: string;
  title: string | null;
  targetWorkspace: string;
}
type Catalog = {
  groups: Array<{ sessions: Array<Omit<AntigravitySession, 'targetWorkspace'> & { targetWorkspace?: string }> }>;
  notices: string[];
};

const errors = ['workspaceUnavailable', 'acpUnavailable', 'cliUnavailable',
  'listingUnsupported', 'authenticationRequired'] as const;

/** Saved Antigravity CLI sessions whose workspace is known, so a message can be sent to them. */
export function useAntigravitySessions() {
  const [sessions, setSessions] = useState<AntigravitySession[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<typeof errors[number] | null>(null);
  const inFlight = useRef<number | null>(null);
  const revision = useRef(0);
  const refresh = useCallback(async (replace = false) => {
    if (inFlight.current !== null && !replace) return;
    const id = ++revision.current;
    inFlight.current = id;
    if (replace) setSessions(null);
    setBusy(true);
    setError(null);
    try {
      const result = await invoke<Catalog>('list_antigravity_workspaces');
      if (!Array.isArray(result?.groups) || !Array.isArray(result.notices)) throw 'workspaceUnavailable';
      // The desktop projects can still be listed when the CLI sessions cannot.
      const failure = errors.find(reason => result.notices.includes(reason));
      if (failure) throw failure;
      const usable = result.groups.flatMap(group => group.sessions)
        .filter((session): session is AntigravitySession => !!session.targetWorkspace);
      if (inFlight.current === id) setSessions(usable);
    } catch (failure) {
      if (inFlight.current === id) {
        setSessions(null);
        setError(errors.find(reason => reason === failure) ?? 'workspaceUnavailable');
      }
    } finally {
      if (inFlight.current === id) {
        inFlight.current = null;
        setBusy(false);
      }
    }
  }, []);
  return { sessions, busy, error, refresh };
}

export type AntigravitySessions = ReturnType<typeof useAntigravitySessions>;
