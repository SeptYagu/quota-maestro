import { useCallback, useEffect, useReducer, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Provider } from '../types';
import { useCoalescedRead, useWindowVisible } from './useWindowActivity';

export type WeeklySource = Exclude<Provider, 'claude'>;

export interface WeeklyTarget {
  workspace: string;
  session: string;
  message: string;
  effort: string;
}

export interface WeeklyPreferences {
  enabled: boolean;
  model: string;
  target: WeeklyTarget | null;
}

export interface WeeklyState {
  preferences: WeeklyPreferences;
  retryMatches?: boolean;
  accountTag?: string | null;
  session: string | null;
  last: { status: string; model: string; effort: string; requestId: string; recordedAt: number; detectedAt?: number; targetHint?: string } | null;
  verifiedTarget?: { pool: 'gemini' | 'argon' | '3p'; model: string; effort: string } | null;
}

const errors = new Set(['accountUnavailable', 'catalogUnavailable', 'cliUnavailable', 'invalidTarget',
  'modelUnavailable', 'targetUnavailable', 'sourceChanged', 'storageUnavailable', 'retryChanged']);
export const weeklyError = (failure: unknown) =>
  typeof failure === 'string' && errors.has(failure) ? failure : 'unavailable';

type Write = () => Promise<WeeklyState>;
type Reserve = (provider: WeeklySource, preferences: WeeklyPreferences, modelOnly: boolean,
  supersede: () => void) => Promise<Write>;

/** Keep registrations ordered across tabs, without serializing long Antigravity validation. */
export function useWeeklyActivationReservation(): Reserve {
  const tail = useRef<Promise<unknown>>(Promise.resolve());
  const localEnable = useRef<{ provider: WeeklySource; supersede: () => void } | null>(null);
  return useCallback((provider, preferences, modelOnly, supersede) => {
    // Only one local enable can be intended. Drop its predecessor now, so an
    // exit retry cannot register it again after the newer choice has saved.
    if (provider !== 'antigravity' && !modelOnly && preferences.enabled) {
      if (localEnable.current?.provider !== provider) localEnable.current?.supersede();
      localEnable.current = { provider, supersede };
    }
    const reservation = tail.current.then(async () => {
      if (modelOnly && provider !== 'antigravity') {
        const result = invoke<WeeklyState>('set_local_weekly_model', { provider, model: preferences.model });
        await result.catch(() => {});
        return () => result;
      }
      const intent = await invoke<string>('begin_weekly_activation_edit', { provider, enabled: preferences.enabled });
      const write = () => invoke<WeeklyState>('configure_weekly_activation', { provider, preferences, intent });
      // Local writes only touch disk. Finish them in display order so a switch
      // to the other source also keeps any preceding edits to this source.
      if (provider !== 'antigravity') {
        const result = write();
        await result.catch(() => {});
        return () => result;
      }
      return write;
    });
    tail.current = reservation.catch(() => {});
    return reservation;
  }, []);
}

type Pending = {
  preferences: WeeklyPreferences;
  write: Promise<Write>;
  result?: Promise<boolean>;
  timer?: number;
  modelOnly: boolean;
};

// A local model write preserves the saved switch, so it cannot replace a
// pending or failed switch edit. Antigravity always saves the full draft.
function blocksModelEdit(provider: WeeklySource, pending: Pending | null) {
  return provider !== 'antigravity' && pending?.modelOnly === false;
}

export type WeeklyActivationEditor = ReturnType<typeof useWeeklyActivationEditor>;

/** This hook lives in the settings window, not in the tab that presents its fields. */
export function useWeeklyActivationEditor(provider: WeeklySource, active: boolean, reserve: Reserve) {
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const record = useRef({
    confirmed: null as WeeklyState | null,
    pending: null as Pending | null,
    readError: false,
    writeError: null as string | null,
    readVersion: 0,
  }).current;

  const visible = useWindowVisible();
  const read = useCallback(async () => {
    const version = ++record.readVersion;
    try {
      const view = await invoke<WeeklyState>('weekly_activation_status', { provider });
      if (version !== record.readVersion || !view?.preferences) return;
      record.confirmed = view;
      record.readError = false;
    } catch {
      if (version !== record.readVersion) return;
      record.readError = true;
    }
    redraw();
  }, [provider, record]);
  const refresh = useCoalescedRead('weekly_activation_status:' + provider, read);

  useEffect(() => {
    if (!active || !visible) return;
    void refresh();
    const timer = window.setInterval(() => { void refresh(); }, 4_000);
    return () => { window.clearInterval(timer); };
  }, [active, refresh, visible]);

  const flush = useCallback((): Promise<boolean> => {
    const pending = record.pending;
    if (!pending) return Promise.resolve(true);
    if (pending.result) return pending.result;
    window.clearTimeout(pending.timer);
    pending.result = (async () => {
      try {
        const write = await pending.write;
        if (record.pending !== pending) return false;
        const view = await write();
        if (record.pending !== pending) return false;
        ++record.readVersion;
        record.confirmed = view;
        record.pending = null;
        record.writeError = null;
        return true;
      } catch (failure) {
        if (record.pending === pending) {
          record.writeError = weeklyError(failure);
          void refresh();
        }
        return false;
      } finally {
        redraw();
      }
    })();
    redraw();
    return pending.result;
  }, [record, refresh]);

  const edit = useCallback((change: (value: WeeklyPreferences) => WeeklyPreferences,
    timing: 'now' | 'debounce' | 'compose' = 'now', modelOnly = false) => {
    if (modelOnly && blocksModelEdit(provider, record.pending)) return;
    const current = record.pending?.preferences ?? record.confirmed?.preferences;
    if (!current) return;
    window.clearTimeout(record.pending?.timer);
    const preferences = change(current);
    const write = reserve(provider, preferences, modelOnly, () => {
      if (record.pending !== pending) return;
      window.clearTimeout(pending.timer);
      record.pending = null;
      record.writeError = null;
      redraw();
    });
    // The reservation can fail before the debounce timer flushes it.
    void write.catch(() => {});
    const pending: Pending = { preferences, write, modelOnly };
    record.pending = pending;
    record.writeError = null;
    if (timing === 'now') void flush();
    else if (timing === 'debounce') pending.timer = window.setTimeout(() => { void flush(); }, 300);
    redraw();
  }, [provider, record, reserve, flush]);

  const flushLatest = useCallback(async (): Promise<boolean> => {
    let current: Pending | null;
    do {
      current = record.pending;
      if (await flush() && !record.pending) return true;
    } while (current !== record.pending);
    return false;
  }, [flush, record]);

  const retry = useCallback(() => {
    if (record.writeError && record.pending) edit(value => value, 'now', record.pending.modelOnly);
  }, [edit, record]);
  const hasPending = useCallback(() => record.pending !== null, [record]);

  return {
    status: record.confirmed,
    draft: record.pending?.preferences ?? record.confirmed?.preferences,
    pending: !!record.pending,
    modelDisabled: blocksModelEdit(provider, record.pending),
    readError: record.readError,
    writeError: record.writeError,
    edit,
    flush,
    flushLatest,
    hasPending,
    refresh,
    retry,
    discard: () => {
      if (!record.writeError) return;
      record.pending = null;
      record.writeError = null;
      redraw();
      void refresh();
    },
  };
}
