// @vitest-environment jsdom
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { SettingsQueue } from '../settingsQueue';
import { DEFAULT_SETTINGS } from '../types';
import { createTauriEvents } from '../test/tauriEvents';
import { useExitDrain } from './useExitDrain';

const events = createTauriEvents();
const ack = vi.hoisted(() => vi.fn());
const close = vi.hoisted(() => ({ listen: vi.fn(), stop: vi.fn() }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ onCloseRequested: close.listen }),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: ack }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: (name: string, callback: Parameters<typeof events.listen>[1]) => events.listen(name, callback),
}));

afterEach(() => {
  cleanup();
  events.clear();
  ack.mockReset();
  close.listen.mockReset();
  close.stop.mockClear();
});

it.each(['tray-menu', 'history'])('waits for an in-flight %s write without the settings window', async label => {
  const snapshot = { revision: 1, settings: DEFAULT_SETTINGS };
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  const save = vi.fn(async () => { await pending; return snapshot; });
  const autostart = vi.fn(() => pending);
  const queue = new SettingsQueue(save, async () => snapshot, vi.fn(), autostart);
  close.listen.mockResolvedValue(close.stop);
  const hook = renderHook(() => useExitDrain(label, queue));
  await waitFor(() => expect(events.count('settings_exit_requested')).toBe(1));
  if (label === 'tray-menu') queue.setAutostart(true);
  else queue.edit({ historyShowUsed: true });
  await act(async () => events.emit('settings_exit_requested', { requestId: 1, retry: false }));
  expect(ack).not.toHaveBeenCalled();
  await act(async () => finish());
  expect(ack).toHaveBeenCalledWith('settings_exit_ack', { requestId: 1, saved: true });
  expect(autostart).toHaveBeenCalledTimes(label === 'tray-menu' ? 1 : 0);
  expect(save).toHaveBeenCalledTimes(label === 'history' ? 1 : 0);
  expect(queue.hasPending()).toBe(false);
  expect(close.listen).toHaveBeenCalledTimes(label === 'history' ? 1 : 0);
  hook.unmount();
  expect(close.stop).toHaveBeenCalledTimes(label === 'history' ? 1 : 0);
});

it('cancels a pending exit, removes listeners on unmount and does not subscribe on the read-only overlay', async () => {
  const queue = new SettingsQueue(vi.fn(), vi.fn(), vi.fn());
  const main = renderHook(() => useExitDrain('main', queue));
  expect(events.count('settings_exit_cancelled')).toBe(0);
  main.unmount();
  const hook = renderHook(() => useExitDrain('tray-menu', queue));
  await waitFor(() => expect(events.count('settings_exit_requested')).toBe(1));
  await act(async () => {
    events.emit('settings_exit_requested', { requestId: 3, retry: true });
    events.emit('settings_exit_cancelled', 3);
  });
  expect(ack).not.toHaveBeenCalled();
  expect(document.body.inert).toBeFalsy();
  hook.unmount();
  expect(events.count('settings_exit_requested')).toBe(0);
  expect(events.count('settings_exit_cancelled')).toBe(0);
});
