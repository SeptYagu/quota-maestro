import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { useDisplayState } from './useDisplayState';
import { useProviderMonitors } from './useProviderMonitors';

const ipc = vi.hoisted(() => ({ listen: vi.fn(), invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }));

afterEach(() => { cleanup(); vi.useRealTimers(); vi.resetAllMocks(); });

const snapshot = { revision: 1, sourceKey: 'codex', sourceGeneration: 1, provider: 'codex',
  effectiveProvider: 'codex', manualProvider: 'codex', candidates: [], pauseReasons: [] };

it('hydrates even if both event registrations fail and re-reads after reconnecting', async () => {
  vi.useFakeTimers();
  const stop = vi.fn();
  ipc.listen.mockRejectedValueOnce('startup').mockRejectedValueOnce('startup').mockResolvedValue(stop);
  let reading = snapshot;
  ipc.invoke.mockImplementation(async command => command === 'get_display_state' ? reading : [reading]);
  const { result, unmount } = renderHook(() => [useDisplayState()?.revision, useProviderMonitors().codex?.revision]);
  await act(() => vi.advanceTimersByTimeAsync(0));
  expect(result.current).toEqual([1, 1]);
  reading = { ...snapshot, revision: 2 };
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(result.current).toEqual([2, 2]);
  expect(ipc.listen).toHaveBeenCalledTimes(4);
  expect(ipc.invoke).toHaveBeenCalledTimes(4);
  unmount();
  expect(stop).toHaveBeenCalledTimes(2);
});

it('retries a failed first read without duplicating the subscription or replacing newer events', async () => {
  vi.useFakeTimers();
  ipc.listen.mockResolvedValue(vi.fn());
  ipc.invoke.mockRejectedValueOnce('startup').mockResolvedValue(snapshot);
  const { result } = renderHook(() => useDisplayState());
  await act(() => vi.advanceTimersByTimeAsync(0));
  act(() => ipc.listen.mock.calls[0][1]({ payload: { ...snapshot, revision: 7 } }));
  await act(() => vi.advanceTimersByTimeAsync(30_000));
  expect(ipc.invoke).toHaveBeenCalledTimes(2);
  expect(ipc.listen).toHaveBeenCalledTimes(1);
  expect(result.current?.revision).toBe(7);
});

it('stops retries while hidden and releases a registration that completes after teardown', async () => {
  vi.useFakeTimers();
  const stop = vi.fn();
  let registered!: (fn: () => void) => void;
  ipc.listen.mockRejectedValueOnce('startup').mockReturnValueOnce(new Promise(resolve => { registered = resolve; }));
  ipc.invoke.mockResolvedValue([]);
  const { rerender, unmount } = renderHook(visible => useProviderMonitors(visible), { initialProps: true });
  await act(() => vi.advanceTimersByTimeAsync(0));
  rerender(false);
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(ipc.listen).toHaveBeenCalledTimes(1);
  rerender(true);
  unmount();
  await act(async () => registered(stop));
  expect(stop).toHaveBeenCalledTimes(1);
  expect(ipc.invoke).toHaveBeenCalledTimes(1);
});
