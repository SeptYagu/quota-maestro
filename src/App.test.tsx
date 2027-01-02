import { StrictMode } from 'react';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App';
import { createTauriEvents } from './test/tauriEvents';

import { mergeSettingsPatch } from './providerSettings';
import i18n from './i18n';
import { CodexUsage, DEFAULT_SETTINGS, DockStateInfo, OverlaySettings, SettingsPatch, SettingsEnvelope, DisplayState, MonitorSnapshot, Provider } from './types';

const events = createTauriEvents();
const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  settingsRegistration: null as Promise<void> | null,
  failSubscription: false,
  setTitle: vi.fn(async () => {}),
  setSize: vi.fn(async () => {}),
  onCloseRequested: vi.fn(async (_listener: (event: { preventDefault(): void }) => Promise<void>) => () => {}),
  windowLabel: 'settings',
  visible: true,
  minimized: false,
  monitorRegistration: null as Promise<void> | null,
  dockRegistration: null as Promise<void> | null,
}));

vi.mock('@tauri-apps/api/core', () => ({ invoke: tauri.invoke }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    label: tauri.windowLabel,
    isVisible: async () => tauri.visible,
    isMinimized: async () => tauri.minimized,
    setTitle: tauri.setTitle,
    setSize: tauri.setSize,
    scaleFactor: async () => 1,
    onScaleChanged: async () => () => {},
    onCloseRequested: tauri.onCloseRequested,
  }),
  LogicalSize: class { constructor(public width: number, public height: number) {} },
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: (event: { payload: unknown }) => void) => {
    if (name === 'dock_state_changed' && tauri.dockRegistration) await tauri.dockRegistration;
    if (name === 'settings_updated') {
      if (tauri.settingsRegistration) await tauri.settingsRegistration;
      if (tauri.failSubscription) throw new Error('registration failed');
    }
    const stop = await events.listen(name, callback);
    if (name === 'monitor_updated' && tauri.monitorRegistration) await tauri.monitorRegistration;
    return stop;
  },
}));

const savedSettings: OverlaySettings = {
  ...DEFAULT_SETTINGS,
  scalePercent: 220,
  backgroundTransparencyPercent: 50,
  showCredits: false,
  showBurnRate: true,
  providerPreferences: {
    ...DEFAULT_SETTINGS.providerPreferences,
    codex: {
      ...DEFAULT_SETTINGS.providerPreferences.codex,
      refreshIntervalSeconds: 300,
    },
  },
  language: 'en-US',
  overlayLayout: 'stacks',
  autoStart: false,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((finish) => { resolve = finish; });
  return { promise, resolve };
}

let serverSettings: OverlaySettings;
let serverRevision: number;

beforeEach(async () => {
  tauri.windowLabel = 'settings';
  tauri.visible = true;
  tauri.minimized = false;
  tauri.monitorRegistration = null;
  tauri.dockRegistration = null;
  tauri.invoke.mockReset();
  tauri.onCloseRequested.mockClear();
  events.clear();
  tauri.settingsRegistration = null;
  tauri.failSubscription = false;
  serverSettings = { ...savedSettings };
  serverRevision = 0;
  tauri.invoke.mockImplementation(async (command: string, args?: { patch?: SettingsPatch }) => {
    if (command === 'get_settings') return { revision: serverRevision, settings: { ...serverSettings } };
    if (command === 'patch_settings') {
      serverSettings = mergeSettingsPatch(serverSettings, args?.patch ?? {});
      return { revision: ++serverRevision, settings: { ...serverSettings } };
    }
    if (command === 'is_installed_version') return true;
    return null;
  });
  await i18n.changeLanguage('en-US');
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** Settings open on General; the overlay controls are on the Overlay page. */
async function openOverlayPage() {
  fireEvent.click(await screen.findByRole('tab', { name: 'Overlay' }));
}

describe('settings synchronization', () => {
  it('stops hidden settings polling, rehydrates once per show and keeps exit and saves alive', async () => {
    vi.useFakeTimers();
    tauri.visible = false;
    const calls = (name: string) => tauri.invoke.mock.calls.filter(([command]) => command === name).length;
    const toggle = (visible: boolean) => act(async () => {
      tauri.visible = visible;
      window.dispatchEvent(new Event('focus'));
    });
    const view = render(<App />);
    await act(async () => {});
    expect(events.count('monitor_updated')).toBe(0);
    expect(events.count('settings_exit_requested')).toBe(1);
    expect(calls('get_monitor_snapshots')).toBe(0);
    await toggle(true);
    expect(events.count('monitor_updated')).toBe(1);
    expect(calls('get_monitor_snapshots')).toBe(1);
    fireEvent.click(screen.getByRole('tab', { name: i18n.t('providerDsh') }));
    await act(async () => {});
    expect(calls('dsh_connection_status')).toBe(1);
    expect(calls('weekly_activation_status')).toBe(1);
    for (let cycle = 0; cycle < 20; cycle++) {
      await toggle(false);
      expect(events.count('monitor_updated')).toBe(0);
      expect(events.count('settings_updated')).toBe(1);
      await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
      expect(calls('weekly_activation_status')).toBe(cycle + 1);
      expect(calls('dsh_connection_status')).toBe(cycle + 1);
      await toggle(true);
      expect(events.count('monitor_updated')).toBe(1);
      expect(calls('get_monitor_snapshots')).toBe(cycle + 2);
      expect(calls('dsh_connection_status')).toBe(cycle + 2);
      expect(calls('weekly_activation_status')).toBe(cycle + 2);
    }
    fireEvent.click(screen.getByRole('tab', { name: 'Overlay' }));
    fireEvent.change(screen.getByRole('slider', { name: 'Overlay Size' }), { target: { value: '145' } });
    await toggle(false);
    await act(async () => { await vi.advanceTimersByTimeAsync(250); });
    expect(serverSettings.scalePercent).toBe(145);
    await act(async () => events.emit('settings_exit_requested', { requestId: 1, retry: false }));
    expect(tauri.invoke).toHaveBeenCalledWith('settings_exit_ack', { requestId: 1, saved: true });
    view.unmount();
    expect(events.count('monitor_updated')).toBe(0);
    expect(events.count('settings_updated')).toBe(0);
  });

  it('coalesces slower bridge and weekly reads, also across tab remounts and minimization', async () => {
    vi.useFakeTimers();
    const first = deferred<void>();
    const original = tauri.invoke.getMockImplementation()!;
    const calls = (name: string) => tauri.invoke.mock.calls.filter(([command]) => command === name).length;
    tauri.invoke.mockImplementation(async (name: string, args) => {
      if (name === 'antigravity_connection_status' || name === 'weekly_activation_status') {
        if (calls(name) === 1) await first.promise;
        return name === 'weekly_activation_status'
          ? { preferences: { enabled: false, model: '', target: null }, last: null }
          : { statusLine: true, hooks: true, bridgeAvailable: true, cliAvailable: true, blockedCount: 0 };
      }
      return original(name, args);
    });
    render(<App />);
    await act(async () => {});
    const open = () => fireEvent.click(screen.getByRole('tab', { name: i18n.t('providerAntigravity') }));
    open();
    await act(async () => { await vi.advanceTimersByTimeAsync(12_000); });
    fireEvent.click(screen.getByRole('tab', { name: 'Overlay' }));
    open();
    expect(calls('antigravity_connection_status')).toBe(1);
    expect(calls('weekly_activation_status')).toBe(1);
    await act(async () => first.resolve());
    expect(calls('antigravity_connection_status')).toBe(2);
    expect(calls('weekly_activation_status')).toBe(2);
    expect(screen.getByText(i18n.t('antigravityConnected'))).toBeTruthy();
    tauri.minimized = true;
    await act(async () => { window.dispatchEvent(new Event('resize')); });
    await act(async () => { await vi.advanceTimersByTimeAsync(600_000); });
    expect(calls('antigravity_connection_status')).toBe(2);
    expect(calls('weekly_activation_status')).toBe(2);
    tauri.minimized = false;
    await act(async () => { window.dispatchEvent(new Event('resize')); });
    expect(calls('antigravity_connection_status')).toBe(3);
    expect(calls('weekly_activation_status')).toBe(3);
  });

  it('uses native show and close signals even without a DOM visibility change', async () => {
    tauri.visible = false;
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
    render(<StrictMode><App /></StrictMode>);
    await act(async () => {});
    expect(events.count('auxiliary_window_shown')).toBe(1);
    expect(events.count('monitor_updated')).toBe(0);
    tauri.visible = true;
    await act(async () => events.emit('auxiliary_window_shown', 'history'));
    expect(events.count('monitor_updated')).toBe(0);
    await act(async () => events.emit('auxiliary_window_shown', 'settings'));
    expect(events.count('monitor_updated')).toBe(1);
    hidden.mockReturnValue(true);
    await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
    expect(events.count('monitor_updated')).toBe(0);
    hidden.mockReturnValue(false);
    await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
    expect(events.count('monitor_updated')).toBe(1);
    tauri.visible = false;
    await act(async () => { window.dispatchEvent(new Event('settings-hidden')); });
    expect(events.count('monitor_updated')).toBe(0);
    expect(events.count('settings_exit_requested')).toBe(1);
  });

  it('uses one history listener without overlay hydration and refreshes only on restore', async () => {
    tauri.windowLabel = 'history';
    const original = tauri.invoke.getMockImplementation()!;
    const calls = (name: string) => tauri.invoke.mock.calls.filter(([command]) => command === name).length;
    tauri.invoke.mockImplementation(async (name: string, args) => {
      if (name === 'get_usage_history_series') return [];
      if (name === 'get_usage_history_revision') return 0;
      return original(name, args);
    });
    const view = render(<App />);
    await act(async () => {});
    expect(events.count('monitor_updated')).toBe(1);
    expect(events.count('display_updated')).toBe(0);
    expect(events.count('dock_state_changed')).toBe(0);
    expect(calls('get_monitor_snapshots')).toBe(0);
    expect(calls('get_usage_history_series')).toBe(1);
    tauri.minimized = true;
    await act(async () => { window.dispatchEvent(new Event('resize')); });
    expect(events.count('monitor_updated')).toBe(0);
    await act(async () => events.emit('monitor_updated', {}));
    expect(calls('get_usage_history_series')).toBe(1);
    tauri.minimized = false;
    await act(async () => events.emit('auxiliary_window_shown', 'history'));
    expect(calls('get_usage_history_series')).toBe(2);
    expect(events.count('monitor_updated')).toBe(1);
    view.unmount();
    await act(async () => {});
    expect(events.count('monitor_updated')).toBe(0);
    expect(events.count('auxiliary_window_shown')).toBe(0);
  });

  it.each(['saved', 'failed', 'quit'])('holds the history window for the last queued edit (%s)', async outcome => {
    tauri.windowLabel = 'history';
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const first = deferred<void>();
    const original = tauri.invoke.getMockImplementation()!;
    const writes: boolean[] = [];
    tauri.invoke.mockImplementation(async (name, args) => {
      if (name === 'get_usage_history_series') return [{ series: 'codex', provider: 'codex', records: 1 }];
      if (name === 'get_usage_history') return { series: 'codex', provider: 'codex', from: 1, to: 2,
        recordingSince: 1, points: [{ t: 1, seg: 0, fiveHour: 30 }], days: [], gaps: [], resets: [], windows: [] };
      if (name === 'patch_settings') {
        writes.push(args.patch.historyShowUsed);
        if (writes.length === 1) await first.promise;
        else if (outcome === 'failed') throw new Error('disk busy');
      }
      return original(name, args);
    });
    render(<App />);
    const mode = await screen.findByRole('combobox', { name: 'Display mode' });
    fireEvent.change(mode, { target: { value: 'used' } });
    fireEvent.change(mode, { target: { value: 'remaining' } });
    await act(async () => { window.dispatchEvent(new Event('pagehide')); });
    expect(writes).toEqual([true]);
    const close = tauri.onCloseRequested.mock.calls.at(-1)?.[0];
    const preventDefault = vi.fn();
    const closing = close?.({ preventDefault });
    void close?.({ preventDefault });
    expect(preventDefault).toHaveBeenCalledTimes(2);
    expect(document.body.inert).toBe(true);
    expect(tauri.invoke).not.toHaveBeenCalledWith('close_saved_history');
    if (outcome === 'quit') await act(async () => events.emit('settings_exit_requested', { requestId: 1, retry: false }));
    await act(async () => { first.resolve(); await closing; });
    expect(writes).toEqual([true, false]);
    expect(tauri.invoke.mock.calls.filter(([name]) => name === 'close_saved_history')).toHaveLength(outcome === 'saved' ? 1 : 0);
    expect(document.body.inert).toBe(outcome === 'quit');
    if (outcome === 'failed') expect(screen.getByText('historyShowUsed')).toBeTruthy();
    if (outcome === 'quit') expect(tauri.invoke).toHaveBeenCalledWith('settings_exit_ack', { requestId: 1, saved: true });
  });

  it('recomputes visible settings after a superseded acknowledgement leaves the queue', async () => {
    const saving = deferred<SettingsEnvelope>();
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'patch_settings') return saving.promise;
      if (command === 'get_settings') return { revision: 0, settings: savedSettings };
      return null;
    });
    render(<App />);
    await openOverlayPage();
    const layout = screen.getByRole('combobox', { name: 'Overlay layout' }) as HTMLSelectElement;
    fireEvent.change(layout, { target: { value: 'grouped' } });
    await act(async () => events.emit('settings_updated', { revision: 2, settings: savedSettings }));
    expect(layout.value).toBe('grouped');
    await act(async () => saving.resolve({ revision: 1, settings: { ...savedSettings, overlayLayout: 'grouped' } }));
    expect(layout.value).toBe('stacks');
  });

  it('never reverts a pending slider during another edit or its acknowledgement', async () => {
    render(<App />);
    await openOverlayPage();
    const slider = screen.getByRole('slider', { name: 'Overlay Size' }) as HTMLInputElement;
    vi.useFakeTimers();
    fireEvent.change(slider, { target: { value: '205' } });
    fireEvent.click(screen.getByRole('checkbox', { name: 'Show Credit Balance' }));
    expect(slider.value).toBe('205');
    await act(async () => { await vi.advanceTimersByTimeAsync(251); });
    expect(slider.value).toBe('205');
    expect(serverSettings.scalePercent).toBe(205);
    expect(serverSettings.showCredits).toBe(true);
  });

  it('keeps a failed field retryable after another field succeeds', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    let fail = true;
    tauri.invoke.mockImplementation(async (command: string, args?: {patch?: Partial<OverlaySettings>}) => {
      if (command === 'get_settings') return { revision: serverRevision, settings: serverSettings };
      if (command !== 'patch_settings') return null;
      if (fail) { fail = false; throw new Error('failed'); }
      serverSettings = { ...serverSettings, ...args?.patch };
      return { revision: ++serverRevision, settings: serverSettings };
    });
    render(<App />);
    await openOverlayPage();
    const checkbox = screen.getByRole('checkbox', { name: 'Show Credit Balance' }) as HTMLInputElement;
    fireEvent.click(checkbox);
    await screen.findByRole('alert');
    expect(checkbox.checked).toBe(false);
    fireEvent.change(screen.getByRole('combobox', { name: 'Overlay layout' }), { target: { value: 'grouped' } });
    await waitFor(() => expect(serverSettings.overlayLayout).toBe('grouped'));
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(serverSettings.showCredits).toBe(true));
    expect(serverSettings.overlayLayout).toBe('grouped');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('shows conflicting values and retries against the displayed snapshot only on explicit choice', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const original = tauri.invoke.getMockImplementation()!;
    let fail = true;
    tauri.invoke.mockImplementation(async (name, args) => {
      if (name === 'patch_settings' && fail) { fail = false; throw new Error('disk busy'); }
      return original(name, args);
    });
    render(<App />);
    await openOverlayPage();
    fireEvent.change(screen.getByRole('slider', { name: 'Overlay Size' }), { target: { value: '205' } });
    const request = (requestId: number, retry: boolean) => events.emit('settings_exit_requested', { requestId, retry });
    await act(async () => request(1, false));
    await act(async () => events.emit('settings_updated', {
      revision: ++serverRevision, settings: serverSettings = { ...savedSettings, scalePercent: 180 },
    }));
    await act(async () => request(2, true));
    expect(tauri.invoke).toHaveBeenCalledWith('settings_exit_ack', { requestId: 2, saved: false });
    expect(serverSettings.scalePercent).toBe(180);
    await act(async () => events.emit('settings_exit_cancelled', 2));
    expect(screen.getByRole('alert').textContent).toContain('Another window saved 180. Retry to replace it with 205.');
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Retry' })); });
    expect(tauri.invoke).toHaveBeenCalledWith('patch_settings', {
      patch: { scalePercent: 205 }, retryBase: { scalePercent: 180 },
    });
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('subscribes before the initial read and offers a subscription retry after failure', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const registration = deferred<void>();
    tauri.settingsRegistration = registration.promise;
    render(<App />);
    expect(tauri.invoke).not.toHaveBeenCalledWith('get_settings');
    tauri.failSubscription = true;
    await act(async () => registration.resolve());
    await openOverlayPage();
    expect(screen.getByRole('alert')).toBeTruthy();
    tauri.failSubscription = false;
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(events.count('settings_updated')).toBe(1));
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('offers recovery when the tray hides the overlay during dock listener registration', async () => {
    const registration = deferred<void>();
    tauri.dockRegistration = registration.promise;
    let dockState: DockStateInfo = { docked: false, edge: null, expanded: true, hidden: false };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings: savedSettings };
      if (command === 'get_dock_state') return dockState;
      if (command === 'show_overlay_window') {
        dockState = { ...dockState, hidden: false };
        events.emit('dock_state_changed', dockState);
      }
      return null;
    });

    render(<App />);
    await openOverlayPage();
    expect(tauri.invoke).not.toHaveBeenCalledWith('get_dock_state');
    // The tray updates native state before this window can receive its event.
    dockState = { ...dockState, hidden: true };
    await act(async () => registration.resolve());

    fireEvent.click(await screen.findByRole('button', { name: 'Show overlay' }));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Show overlay' })).toBeNull());
    expect(screen.getByText('Overlay is shown.')).toBeTruthy();
  });

  it('loads preferences and saves only the changed field', async () => {
    render(<App />);
    await openOverlayPage();
    const layout = await screen.findByRole('combobox', { name: 'Overlay layout' }) as HTMLSelectElement;
    expect(layout.value).toBe('stacks');
    fireEvent.change(layout, { target: { value: 'grouped' } });
    expect(layout.value).toBe('grouped');
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('patch_settings', { patch: { overlayLayout: 'grouped' } }));
    expect(serverSettings.scalePercent).toBe(220);
    expect(serverSettings.providerPreferences.codex.weeklyResetNotification).toBe(true);
  });

  it('keeps a newer broadcast when the initial read completes late', async () => {
    const initial = deferred<SettingsEnvelope>();
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return initial.promise;
      return null;
    });
    render(<App />);
    await waitFor(() => expect((events.count('settings_updated') > 0)).toBe(true));
    await act(async () => {
      events.emit('settings_updated', { revision: 2, settings: { ...savedSettings, scalePercent: 150 } });
    });
    await openOverlayPage();
    expect((screen.getByRole('slider', { name: 'Overlay Size' }) as HTMLInputElement).value).toBe('150');
    await act(async () => initial.resolve({ revision: 1, settings: savedSettings }));
    expect((screen.getByRole('slider', { name: 'Overlay Size' }) as HTMLInputElement).value).toBe('150');
  });

  it('preserves the latest local edit through an older broadcast and serializes patches', async () => {
    const firstSave = deferred<SettingsEnvelope>();
    let calls = 0;
    tauri.invoke.mockImplementation(async (command: string, args?: { patch?: Partial<OverlaySettings> }) => {
      if (command === 'get_settings') return { revision: 0, settings: savedSettings };
      if (command === 'patch_settings') {
        calls++;
        if (calls === 1) return firstSave.promise;
        return { revision: 2, settings: { ...savedSettings, overlayLayout: 'grouped', showCredits: true, ...args?.patch } };
      }
      if (command === 'is_installed_version') return true;
      return null;
    });
    render(<App />);
    await openOverlayPage();
    const layout = await screen.findByRole('combobox', { name: 'Overlay layout' });
    fireEvent.change(layout, { target: { value: 'grouped' } });
    fireEvent.click(screen.getByRole('checkbox', { name: 'Show Credit Balance' }));
    await waitFor(() => expect(calls).toBe(1));
    await act(async () => {
      events.emit('settings_updated', { revision: 1, settings: savedSettings });
    });
    expect((screen.getByRole('checkbox', { name: 'Show Credit Balance' }) as HTMLInputElement).checked).toBe(true);
    await act(async () => firstSave.resolve({ revision: 1, settings: { ...savedSettings, overlayLayout: 'grouped' } }));
    await waitFor(() => expect(calls).toBe(2));
    expect((screen.getByRole('combobox', { name: 'Overlay layout' }) as HTMLSelectElement).value).toBe('grouped');
    expect((screen.getByRole('checkbox', { name: 'Show Credit Balance' }) as HTMLInputElement).checked).toBe(true);
  });

  it('waits for the last slider draft only once and cancels a stale exit before a later retry', async () => {
    const saving = deferred<SettingsEnvelope>();
    const original = tauri.invoke.getMockImplementation()!;
    tauri.invoke.mockImplementation((name, args) => name === 'patch_settings' ? saving.promise : original(name, args));
    render(<StrictMode><App /></StrictMode>);
    await openOverlayPage();
    const slider = screen.getByRole('slider', { name: 'Overlay Size' });
    fireEvent.change(slider, { target: { value: '185' } });
    const request = (requestId: number) => events.emit('settings_exit_requested', { requestId, retry: false });
    const acks = () => tauri.invoke.mock.calls.filter(([name]) => name === 'settings_exit_ack');
    await act(async () => { request(1); request(1); });
    expect(tauri.invoke).toHaveBeenCalledWith('patch_settings', { patch: { scalePercent: 185 } });
    expect(acks()).toHaveLength(0);
    expect(document.body.inert).toBe(true);
    await act(async () => events.emit('settings_exit_cancelled', 1));
    expect(document.body.inert).toBeFalsy();
    await act(async () => { request(2); events.emit('settings_exit_cancelled', 1); });
    await act(async () => saving.resolve({ revision: 1, settings: { ...savedSettings, scalePercent: 185 } }));
    expect(acks()).toEqual([['settings_exit_ack', { requestId: 2, saved: true }]]);
    expect(document.body.inert).toBe(true);
    expect(tauri.invoke.mock.calls.filter(([name]) => name === 'patch_settings')).toHaveLength(1);
  });

  it('reports an ordinary failure and retries it only after the explicit exit choice', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const original = tauri.invoke.getMockImplementation()!;
    let attempts = 0;
    tauri.invoke.mockImplementation(async (name, args) => {
      if (name === 'patch_settings' && ++attempts === 1) throw new Error('disk busy');
      return original(name, args);
    });
    render(<App />);
    await openOverlayPage();
    fireEvent.change(screen.getByRole('slider', { name: 'Overlay Size' }), { target: { value: '205' } });
    await act(async () => events.emit('settings_exit_requested', { requestId: 11, retry: false }));
    expect(tauri.invoke).toHaveBeenCalledWith('settings_exit_ack', { requestId: 11, saved: false });
    expect(attempts).toBe(1);
    await act(async () => events.emit('settings_exit_requested', { requestId: 12, retry: true }));
    expect(tauri.invoke).toHaveBeenCalledWith('settings_exit_ack', { requestId: 12, saved: true });
    expect(serverSettings.scalePercent).toBe(205);
    expect(attempts).toBe(2);
  });

  it('queues a retention extension before exit even when the disk preview is still pending', async () => {
    serverSettings.historyRetention = '3m';
    const original = tauri.invoke.getMockImplementation()!;
    const preview = deferred<unknown>();
    tauri.invoke.mockImplementation((name, args) => name === 'preview_usage_history_retention'
      ? preview.promise : original(name, args));
    render(<App />);
    fireEvent.click(await screen.findByRole('tab', { name: 'Usage history' }));
    expect(screen.getByText('Loading usage history…')).toBeTruthy();
    fireEvent.change(screen.getByRole('combobox', { name: 'Keep history' }), { target: { value: 'all' } });
    await act(async () => events.emit('settings_exit_requested', { requestId: 1, retry: false }));
    expect(serverSettings.historyRetention).toBe('all');
    expect(tauri.invoke).toHaveBeenCalledWith('settings_exit_ack', { requestId: 1, saved: true });
    await act(async () => preview.resolve(null));
    expect(screen.queryByText('Loading usage history…')).toBeNull();
  });

  it('keeps the saved retention and retries cleanup alone, even after an unrelated settings broadcast', async () => {
    const original = tauri.invoke.getMockImplementation()!;
    tauri.invoke.mockImplementation(async (name, args) => {
      if (name === 'preview_usage_history_retention') return {
        deleteBefore: null, totalBytes: 1, asOf: 1000, deleteBytesEstimate: 0, deleteRecords: 0,
      };
      return original(name, args);
    });
    render(<App />);
    fireEvent.click(await screen.findByRole('tab', { name: 'Usage history' }));
    const settings = { ...savedSettings, historyRetention: '3m' };
    await act(async () => events.emit('settings_updated', {
      revision: 1, settings, effects: { historyCleanupIncomplete: true },
    }));
    await act(async () => events.emit('settings_updated', { revision: 2, settings: { ...settings, theme: 'dark' } }));
    expect((screen.getByRole('combobox', { name: 'Keep history' }) as HTMLSelectElement).value).toBe('3m');
    expect(screen.getByRole('alert').textContent).toContain('Retention was saved');
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Retry cleanup' })); });
    expect(tauri.invoke).toHaveBeenCalledWith('retry_history_cleanup');
    expect(tauri.invoke.mock.calls.some(([name]) => name === 'patch_settings')).toBe(false);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('coalesces fast slider edits and flushes on pagehide', async () => {
    render(<App />);
    await openOverlayPage();
    const slider = await screen.findByRole('slider', { name: 'Overlay Size' });
    vi.useFakeTimers();
    fireEvent.change(slider, { target: { value: '200' } });
    fireEvent.change(slider, { target: { value: '205' } });
    expect(tauri.invoke).not.toHaveBeenCalledWith('patch_settings', expect.anything());
    await act(async () => window.dispatchEvent(new Event('pagehide')));
    expect(tauri.invoke).toHaveBeenCalledWith('patch_settings', { patch: { scalePercent: 205 } });
  });

  it('recovers an existing tray from a failed initial settings read when reopened', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    tauri.windowLabel = 'tray-menu';
    let attempts = 0;
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') {
        if (++attempts === 1) throw new Error('Read failed');
        return { revision: 0, settings: savedSettings };
      }
      return null;
    });
    render(<App />);
    expect((await screen.findByRole('alert')).textContent).toContain('Unable to load settings');
    expect(screen.getByRole('menuitem', { name: 'Retry' })).toBeTruthy();
    await act(async () => events.emit('tray_menu_opened', 2));
    expect(await screen.findByRole('menuitem', { name: 'Show / Hide Overlay' })).toBeTruthy();
    expect(attempts).toBe(2);
  });

  it('keeps controls unavailable after a failed read and supports retry', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const retry = deferred<SettingsEnvelope>();
    let attempts = 0;
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') {
        if (++attempts === 1) throw new Error('Read failed');
        return retry.promise;
      }
      return null;
    });
    render(<App />);
    expect((await screen.findByRole('alert')).textContent).toBe('Unable to load settings. Please try again.');
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await act(async () => retry.resolve({ revision: 0, settings: savedSettings }));
    await openOverlayPage();
    expect((screen.getByRole('slider', { name: 'Overlay Size' }) as HTMLInputElement).value).toBe('220');
  });
});

describe('main usage startup', () => {
  const cached: CodexUsage = {
    fiveHourRemainingPercent: 69, fiveHourBurnRatePerHour: 16.8,
    weekRemainingPercent: 62, weekBurnRatePerHour: 0.6,
    creditsDisplay: '12.5', creditsBalance: '12.5', hasCredits: true,
    fiveHourResetsAt: 1_900_000_000, weekResetsAt: 1_900_500_000,
    fetchedAt: 1_800_000_000,
  };

  beforeEach(() => {
    tauri.windowLabel = 'main';
    vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  });

  const makeSnapshot = (
    provider: Provider,
    usage: CodexUsage | null,
    revision: number,
    sourceKey: string = provider,
    sourceGeneration = 0,
  ): MonitorSnapshot => ({
    provider,
    sourceKey,
    sourceGeneration,
    revision,
    monitorEnabled: true,
    available: Boolean(usage),
    health: usage ? 'current' : 'checking',
    error: null,
    usage,
  });

  function mockSnapshots(response: MonitorSnapshot[] | Promise<MonitorSnapshot[]>) {
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings: DEFAULT_SETTINGS };
      if (command === 'get_dock_state') {
        return { docked: false, edge: null, expanded: true, hidden: false };
      }
      if (command === 'get_monitor_snapshots') {
        expect((events.count('monitor_updated') > 0)).toBe(true);
        return response;
      }
      if (command === 'fetch_usage') throw new Error('startup must not fetch');
      return null;
    });
  }

  it('skips overlay formatting for repeated snapshots while retaining the latest revision and provider hints', async () => {
    mockSnapshots([makeSnapshot('codex', cached, 1), makeSnapshot('claude', cached, 2)]);
    render(<App />);
    await screen.findByText('69%');
    const clock = vi.spyOn(Date.prototype, 'toLocaleTimeString');
    expect(screen.getByRole('button', { name: /Click to show Claude/ })).toBeTruthy();
    const emit = (sample: MonitorSnapshot) => act(() => events.emit('monitor_updated', sample));
    for (let i = 0; i < 60; i++) {
      emit(makeSnapshot('codex', { ...cached }, 3 + i * 2));
      emit(makeSnapshot('claude', { ...cached, fetchedAt: cached.fetchedAt + i }, 4 + i * 2));
    }
    emit(makeSnapshot('codex', { ...cached, fiveHourRemainingPercent: 15 }, 100));
    expect(screen.getByText('69%')).toBeTruthy();
    expect(clock).not.toHaveBeenCalled();
    emit(makeSnapshot('codex', { ...cached, fiveHourRemainingPercent: 54 }, 123));
    expect(screen.getByText('54%')).toBeTruthy();
    expect(clock).toHaveBeenCalled();
    emit(makeSnapshot('claude', null, 124));
    expect(screen.queryByRole('button', { name: /Click to show Claude/ })).toBeNull();
  });

  it('acknowledges the page once after the overlay is rendered, even in Strict Mode', async () => {
    const dock = deferred<void>();
    tauri.dockRegistration = dock.promise;
    mockSnapshots([makeSnapshot('codex', cached, 1)]);
    const reports = () => tauri.invoke.mock.calls.filter(([cmd]) => cmd === 'webview_ready');
    const { container } = render(<StrictMode><App /></StrictMode>);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('get_settings'));
    expect(container.childElementCount).toBe(0);
    expect(reports()).toHaveLength(0);
    await act(async () => dock.resolve());
    await waitFor(() => expect(reports()).toHaveLength(1));
    expect(container.childElementCount).toBeGreaterThan(0);
    act(() => events.emit('dock_state_changed', { docked: false, expanded: true, hidden: false }));
    expect(reports()).toHaveLength(1);
  });

  it('rotates a click-through pill in place and expands on the same provider', async () => {
    const dock: DockStateInfo = { docked: true, edge: 'top', expanded: false, hidden: false };
    const settings = {
      ...DEFAULT_SETTINGS, autoEdgeHide: true, mousePassthrough: true,
      quotaCarouselEnabled: true, quotaCarouselIntervalSeconds: 4, showProviderLogo: true,
    };
    const candidates = (['codex', 'claude'] as const).map(provider => ({ provider, sourceKey: provider, sourceGeneration: 0 }));
    const selected: DisplayState = {
      revision: 1, settingsRevision: 0, effectiveProvider: 'codex', manualProvider: 'codex',
      sourceKey: 'codex', sourceGeneration: 0, carouselEnabled: true, intervalSeconds: 4,
      candidates, pauseReasons: [], status: 'rotating',
    };
    tauri.setSize.mockClear();
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings };
      if (command === 'get_dock_state') return { ...dock, docked: false, expanded: true, edge: null };
      if (command === 'get_display_state') return selected;
      if (command === 'get_monitor_snapshots') return [
        makeSnapshot('codex', cached, 1),
        makeSnapshot('claude', { ...cached, fiveHourRemainingPercent: 41 }, 2),
      ];
      return null;
    });
    const { container } = render(<App />);
    await screen.findByText('69%');
    act(() => events.emit('dock_state_changed', dock));
    const pill = screen.getByRole('group', { name: /Local Codex/ });
    const reading = () => screen.getAllByRole('progressbar')[0].getAttribute('aria-valuenow');
    expect(reading()).toBe('69');
    expect(pill.querySelector('svg')?.getAttribute('data-provider')).toBe('codex');
    const sizes = tauri.setSize.mock.calls.length;
    act(() => events.emit('display_updated', {
      ...selected, revision: 2, effectiveProvider: 'claude', sourceKey: 'claude',
    }));
    expect(screen.getByRole('group', { name: /Claude/ })).toBe(pill);
    expect(reading()).toBe('41');
    expect(pill.querySelector('svg')?.getAttribute('data-provider')).toBe('claude');
    act(() => events.emit('monitor_updated', makeSnapshot('codex', { ...cached, fiveHourRemainingPercent: 1 }, 3)));
    expect(reading()).toBe('41');
    expect(tauri.setSize.mock.calls).toHaveLength(sizes);
    expect(tauri.invoke).not.toHaveBeenCalledWith('fetch_usage');
    act(() => events.emit('dock_state_changed', { ...dock, expanded: true }));
    expect(await screen.findByText('41%')).toBeTruthy();
    expect(container.querySelector('.overlay-provider svg')?.getAttribute('data-provider')).toBe('claude');
  });

  it('switches to cached background readings immediately and never displays another provider’s late update', async () => {
    const codex = { ...cached, sourceKey: 'codex', sourceGeneration: 0 };
    const claude = { ...cached, fiveHourRemainingPercent: 41, sourceKey: 'claude', sourceGeneration: 0 };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings: DEFAULT_SETTINGS, sourceKey: 'codex', sourceGeneration: 0 };
      if (command === 'get_dock_state') return { docked: false, edge: null, expanded: true, hidden: false };
      if (command === 'get_monitor_snapshots') return [makeSnapshot('codex', codex, 1), makeSnapshot('claude', claude, 2)];
      if (command === 'cycle_display_provider') return { revision: 1, settings: { ...DEFAULT_SETTINGS, provider: 'claude' }, sourceKey: 'claude', sourceGeneration: 0 };
      if (command === 'fetch_usage') throw new Error('Switching must use cache');
      return null;
    });
    render(<App />);
    await screen.findByText('69%');
    const logo = await screen.findByRole('button', { name: 'Showing Local Codex. Click to show Claude.' });
    fireEvent.click(logo);
    await screen.findByText('41%');
    act(() => events.emit('monitor_updated', makeSnapshot('codex', { ...codex, fiveHourRemainingPercent: 12 }, 3)));
    expect(screen.queryByText('12%')).toBeNull();
    expect(screen.getByText('41%')).toBeTruthy();
    act(() => events.emit('monitor_updated', makeSnapshot('claude', { ...claude, fiveHourRemainingPercent: 40 }, 4)));
    expect(screen.getByText('40%')).toBeTruthy();
    expect(tauri.invoke).not.toHaveBeenCalledWith('fetch_usage');
  });

  it('orders display events, rejects mismatched source generations and keeps auto pages through ordinary settings saves', async () => {
    const hydration = deferred<DisplayState>();
    const codex = { ...cached, sourceKey: 'codex', sourceGeneration: 0 };
    const claude = { ...cached, fiveHourRemainingPercent: 41, sourceKey: 'claude', sourceGeneration: 1 };
    const selected: DisplayState = { revision: 2, settingsRevision: 0, effectiveProvider: 'claude', manualProvider: 'codex', sourceKey: 'claude', sourceGeneration: 1, carouselEnabled: false, intervalSeconds: 8, candidates: [], pauseReasons: [], status: 'off' };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings: DEFAULT_SETTINGS, sourceKey: 'codex', sourceGeneration: 0 };
      if (command === 'get_display_state') return hydration.promise;
      if (command === 'get_dock_state') return { docked: false, edge: null, expanded: true, hidden: false };
      if (command === 'get_monitor_snapshots') return [makeSnapshot('codex', codex, 1), makeSnapshot('claude', { ...claude, sourceGeneration: 0 }, 2, 'claude', 0)];
      return null;
    });
    const view = render(<App />);
    await screen.findByText('69%');
    act(() => events.emit('display_updated', selected));
    expect(screen.queryByText('69%')).toBeNull();
    expect(screen.queryByText('41%')).toBeNull();
    act(() => events.emit('monitor_updated', makeSnapshot('claude', claude, 3, 'claude', 1)));
    expect(screen.getByText('41%')).toBeTruthy();
    act(() => events.emit('settings_updated', { revision: 1, settings: { ...DEFAULT_SETTINGS, language: 'en-US' }, sourceKey: 'codex', sourceGeneration: 0 }));
    expect(screen.getByText('41%')).toBeTruthy();
    await act(async () => hydration.resolve({ ...selected, revision: 1, effectiveProvider: 'codex', sourceKey: 'codex', sourceGeneration: 0 }));
    expect(screen.getByText('41%')).toBeTruthy();
    act(() => events.emit('monitor_updated', makeSnapshot('codex', { ...codex, fetchedAt: 9999999999, fiveHourRemainingPercent: 12 }, 4)));
    expect(screen.queryByText('12%')).toBeNull();
    expect(view.container.querySelector('.overlay-provider svg')?.getAttribute('data-provider')).toBe('claude');
    expect(tauri.invoke).not.toHaveBeenCalledWith('fetch_usage');
  });

  it.each([false, true])('keeps early readings in separate provider snapshot slots across higher foreign generations (StrictMode=%s)', async (strict) => {
    const selected: DisplayState = { revision: 1, settingsRevision: 0, effectiveProvider: 'codex', manualProvider: 'codex', sourceKey: 'codex', sourceGeneration: 0, carouselEnabled: false, intervalSeconds: 8, candidates: [], pauseReasons: [], status: 'off' };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings: DEFAULT_SETTINGS, sourceKey: 'codex', sourceGeneration: 0 };
      if (command === 'get_display_state') return selected;
      if (command === 'get_dock_state') return { docked: false, edge: null, expanded: true, hidden: false };
      if (command === 'get_monitor_snapshots') return [makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0 }, 1)];
      return null;
    });
    render(strict ? <StrictMode><App /></StrictMode> : <App />);
    await screen.findByText('69%');
    act(() => {
      events.emit('monitor_updated', makeSnapshot('dsh', { ...cached, fiveHourRemainingPercent: 22, sourceKey: 'dsh-old', sourceGeneration: 8 }, 2, 'dsh-old', 8));
      events.emit('monitor_updated', makeSnapshot('claude', { ...cached, fiveHourRemainingPercent: 41, sourceKey: 'claude', sourceGeneration: 1 }, 3, 'claude', 1));
      events.emit('display_updated', { ...selected, revision: 2, effectiveProvider: 'claude', sourceKey: 'claude', sourceGeneration: 1 });
    });
    expect(await screen.findByText('41%')).toBeTruthy();
    expect(screen.queryByText('22%')).toBeNull();
    expect(screen.queryByText('69%')).toBeNull();
  });

  it('registers the monitor listener before reading cached snapshots', async () => {
    mockSnapshots([makeSnapshot('codex', cached, 1)]);
    render(<App />);
    expect(await screen.findByText('69%')).toBeTruthy();
    expect(tauri.invoke).toHaveBeenCalledWith('get_monitor_snapshots');
    expect(tauri.invoke).not.toHaveBeenCalledWith('fetch_usage');
  });

  it('keeps a live snapshot revision over delayed hydration snapshots', async () => {
    const hydration = deferred<MonitorSnapshot[]>();
    mockSnapshots(hydration.promise);
    render(<App />);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('get_monitor_snapshots'));
    act(() => events.emit('monitor_updated', makeSnapshot('codex', { ...cached, fiveHourRemainingPercent: 68 }, 2)));
    expect(await screen.findByText('68%')).toBeTruthy();
    await act(async () => hydration.resolve([makeSnapshot('codex', cached, 1)]));
    expect(screen.getByText('68%')).toBeTruthy();
    expect(screen.queryByText('69%')).toBeNull();
  });

  it('accepts successive live monitor snapshots in the same second and rejects older samples', async () => {
    mockSnapshots([makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0, presentationRevision: 1 }, 1)]);
    render(<App />);
    await screen.findByText('69%');
    act(() => events.emit('monitor_updated', makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0, presentationRevision: 2, fiveHourRemainingPercent: 68 }, 2)));
    expect(screen.getByText('68%')).toBeTruthy();
    act(() => events.emit('monitor_updated', makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0, presentationRevision: 3, fiveHourRemainingPercent: 67 }, 3)));
    expect(screen.getByText('67%')).toBeTruthy();
    act(() => events.emit('monitor_updated', makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0, presentationRevision: 1, fiveHourRemainingPercent: 69 }, 4)));
    expect(screen.getByText('67%')).toBeTruthy();
    expect(screen.queryByText('69%')).toBeNull();
  });

  it.each([
    ['source key', 'new-source', 1],
    ['source generation', 'old-source', 2],
  ] as const)('clears readings after a %s change and ignores late snapshots', async (_, sourceKey, sourceGeneration) => {
    const settings: OverlaySettings = { ...DEFAULT_SETTINGS, provider: 'dsh' };
    const oldUsage = { ...cached, sourceKey: 'old-source', sourceGeneration: 1 };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings, sourceKey: 'old-source', sourceGeneration: 1 };
      if (command === 'get_dock_state') return { docked: false, edge: null, expanded: true, hidden: false };
      if (command === 'get_monitor_snapshots') return [makeSnapshot('dsh', oldUsage, 1, 'old-source', 1)];
      return null;
    });
    render(<App />);
    await screen.findByText('69%');

    act(() => events.emit('settings_updated', { revision: 1, settings, sourceKey, sourceGeneration }));
    expect(screen.queryByText('69%')).toBeNull();
    act(() => events.emit('monitor_updated', makeSnapshot('dsh', { ...oldUsage, fetchedAt: oldUsage.fetchedAt + 99_999 }, 2, 'old-source', 1)));
    expect(screen.queryByText('69%')).toBeNull();
    act(() => events.emit('monitor_updated', makeSnapshot('dsh', { ...cached, fiveHourRemainingPercent: 68, fetchedAt: cached.fetchedAt - 100, sourceKey, sourceGeneration }, 3, sourceKey, sourceGeneration)));
    expect(screen.getByText('68%')).toBeTruthy();
  });

  it('shows the DSH account whose turn it is and never puts a name on another account', async () => {
    const settings: OverlaySettings = { ...DEFAULT_SETTINGS, provider: 'dsh', quotaCarouselEnabled: true };
    const accounts = [
      { id: 'a', label: 'Account 1', active: true, usage: null },
      { id: 'b', label: 'Account 2', active: false, usage: { ...cached, fiveHourRemainingPercent: 41 } },
    ];
    const selected: DisplayState = {
      revision: 1, settingsRevision: 0, effectiveProvider: 'dsh', manualProvider: 'dsh', account: { id: 'a', number: 1 },
      sourceKey: 'source', sourceGeneration: 1, carouselEnabled: true, intervalSeconds: 8,
      candidates: [], pauseReasons: [], status: 'rotating',
    };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings, sourceKey: 'source', sourceGeneration: 1 };
      if (command === 'get_dock_state') return { docked: false, edge: null, expanded: true, hidden: false };
      if (command === 'get_display_state') return selected;
      if (command === 'get_monitor_snapshots') {
        return [{ ...makeSnapshot('dsh', { ...cached, sourceKey: 'source', sourceGeneration: 1 }, 1, 'source', 1), accounts }];
      }
      return null;
    });
    const { container } = render(<App />);
    await screen.findByText('69%');
    const shown = () => [container.querySelector('.overlay-account-tag')?.textContent, container.querySelector('.overlay-value')?.textContent];
    const turn = (revision: number, next: Partial<DisplayState>) =>
      act(() => events.emit('display_updated', { ...selected, ...next, revision }));
    expect(shown()).toEqual(['A1', '69%']);
    turn(2, { account: { id: 'b', number: 2 } });
    expect(shown()).toEqual(['A2', '41%']);
    // The list may already be without an account that is still on display.
    turn(3, { account: { id: 'removed', number: 3 } });
    expect(shown()).toEqual([undefined, '69%']);
    turn(4, { account: undefined });
    expect(shown()).toEqual([undefined, '69%']);
    // Nothing of a source that has been replaced is shown.
    turn(5, { account: { id: 'b', number: 2 }, sourceGeneration: 2 });
    expect(shown()).toEqual([undefined, '--%']);
  });

  it('holds early identified monitor snapshot until matching settings arrive', async () => {
    const initial = deferred<SettingsEnvelope>();
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return initial.promise;
      if (command === 'get_dock_state') return { docked: false, edge: null, expanded: true, hidden: false };
      return null;
    });
    render(<App />);
    await waitFor(() => expect((events.count('monitor_updated') > 0)).toBe(true));
    act(() => events.emit('monitor_updated', makeSnapshot('dsh', { ...cached, sourceKey: 'dsh-now', sourceGeneration: 4 }, 2, 'dsh-now', 4)));
    expect(screen.queryByText('69%')).toBeNull();
    await act(async () => initial.resolve({ revision: 3, settings: { ...DEFAULT_SETTINGS, provider: 'dsh' }, sourceKey: 'dsh-now', sourceGeneration: 4 }));
    expect(screen.getByText('69%')).toBeTruthy();
  });

  it('does not start snapshot hydration after cleanup while registration is pending', async () => {
    const registration = deferred<void>();
    tauri.monitorRegistration = registration.promise;
    mockSnapshots([makeSnapshot('codex', cached, 1)]);
    const view = render(<App />);
    view.unmount();
    await act(async () => registration.resolve());
    expect(tauri.invoke).not.toHaveBeenCalledWith('get_monitor_snapshots');
    expect((events.count('monitor_updated') > 0)).toBe(false);
  });

  it('allows a pending snapshot response to finish safely after cleanup', async () => {
    const hydration = deferred<MonitorSnapshot[]>();
    mockSnapshots(hydration.promise);
    const view = render(<App />);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('get_monitor_snapshots'));
    view.unmount();
    await act(async () => hydration.resolve([makeSnapshot('codex', cached, 1)]));
    expect((events.count('monitor_updated') > 0)).toBe(false);
    expect(view.container.childElementCount).toBe(0);
    expect(tauri.invoke.mock.calls.filter(([command]) => command === 'get_monitor_snapshots')).toHaveLength(1);
  });
});

it('rolls back failed optimistic edits even when reloading settings also fails',async()=>{
  vi.spyOn(console, 'error').mockImplementation(() => {});
  let reads=0;tauri.invoke.mockImplementation(async(command:string)=>{
    if(command==='get_settings'){if(reads++>0)throw new Error('reload failed');return {revision:0,settings:serverSettings};}
    if(command==='patch_settings')throw new Error('disk failed');
    return null;
  });
  render(<App/>);await openOverlayPage();const checkbox=await screen.findByRole('checkbox',{name:'Show Credit Balance'}) as HTMLInputElement;
  expect(checkbox.checked).toBe(false);fireEvent.click(checkbox);
  await waitFor(()=>expect(checkbox.checked).toBe(false));
  expect(await screen.findByRole('alert')).toBeTruthy();
});

it('offers to save recovered display values only after a user action', async () => {
  const getSettings = tauri.invoke.getMockImplementation()!;
  tauri.invoke.mockImplementation(async (command: string, args?: { patch?: SettingsPatch }) => {
    if (command === 'get_settings' && serverRevision === 0) return {
      settings: { ...savedSettings, scalePercent: 175, backgroundTransparencyPercent: 23 },
      revision: 0, effects: { displayRecovered: true },
    };
    return getSettings(command, args);
  });
  render(<App />);
  const accept = await screen.findByRole('button', { name: 'Save these values' });
  expect(screen.getByRole('alert').textContent).toContain('175% scale and 23% transparency');
  expect(serverRevision).toBe(0);
  fireEvent.click(accept);
  await waitFor(() => expect(screen.queryByText('Save these values')).toBeNull());
  expect(serverSettings).toEqual({ ...savedSettings, scalePercent: 175, backgroundTransparencyPercent: 23 });
});
