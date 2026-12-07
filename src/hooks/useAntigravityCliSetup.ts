import { useCallback, useRef, useState } from 'react';
import type { AntigravityConnectionStatus } from '../types';
import { Channel, invoke } from '@tauri-apps/api/core';

const stages = ['manifest', 'download', 'verify'] as const;
const errors = ['busy', 'platform', 'network', 'manifest', 'size', 'storage', 'checksum', 'signature', 'launch'] as const;
type Stage = typeof stages[number];
type SetupError = typeof errors[number] | 'unknown';
const errorKey = (failure: unknown): SetupError => errors.find(key => failure === key) ?? 'unknown';

/** Settings-window lifetime; no download or auth IPC runs unless its button is clicked. */
export function useAntigravityCliSetup(refreshWorkspaces: (replace?: boolean) => Promise<void>) {
  const [stage, setStage] = useState<Stage | null>(null);
  const [error, setError] = useState<SetupError | null>(null);
  const [version, setVersion] = useState<string | null>(null);
  const [auth, setAuth] = useState<'launching' | 'open' | null>(null);
  const [refreshRevision, setRefreshRevision] = useState(0);
  const [dataRevision, setDataRevision] = useState(0);
  const running = useRef<'install' | 'auth' | null>(null);
  const refreshPending = useRef(false);
  const observed = useRef<{ cli: string | null; auth: boolean; pool: unknown } | null>(null);
  const observeStatus = useCallback((status: AntigravityConnectionStatus) => {
    const cli = status.cliAvailable ? JSON.stringify([status.cli?.chosenPath, status.cli?.chosenVersion]) : null;
    const auth = status.readFailure === 'authentication';
    const pool = status.cliAvailable ? status.effectivePool ?? null : null;
    const previous = observed.current;
    observed.current = { cli, auth, pool };
    const changed = cli !== (previous?.cli ?? null);
    const resumed = !!previous?.auth && !auth;
    if (refreshPending.current || changed || resumed) void refreshWorkspaces(true);
    if (refreshPending.current || changed || resumed || pool !== (previous?.pool ?? null)) {
      setDataRevision(value => value + 1);
    }
    refreshPending.current = false;
  }, [refreshWorkspaces]);
  const refresh = () => {
    refreshPending.current = true;
    setRefreshRevision(value => value + 1);
  };

  const install = async () => {
    if (running.current) return;
    running.current = 'install';
    setStage('manifest');
    setError(null);
    setVersion(null);
    const progress = new Channel<string>();
    progress.onmessage = message => {
      const next = stages.find(key => key === message);
      if (next && running.current === 'install') setStage(next);
    };
    try {
      setVersion(await invoke<string>('install_antigravity_cli', { progress }));
      refresh();
    } catch (failure) {
      setError(errorKey(failure));
    } finally {
      progress.onmessage = () => {};
      running.current = null;
      setStage(null);
    }
  };

  const signIn = async () => {
    if (running.current) return;
    running.current = 'auth';
    setAuth('launching');
    setError(null);
    const finished = new Channel<null>();
    finished.onmessage = () => {
      running.current = null;
      setAuth(null);
      refresh();
    };
    try {
      await invoke('sign_in_antigravity_cli', { finished });
      if (running.current === 'auth') setAuth('open');
    } catch (failure) {
      running.current = null;
      setAuth(null);
      setError(errorKey(failure));
    }
  };

  return { stage, error, version, auth, install, signIn, refreshRevision, dataRevision, observeStatus };
}

export type AntigravityCliSetup = ReturnType<typeof useAntigravityCliSetup>;
