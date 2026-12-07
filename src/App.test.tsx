import { StrictMode } from 'react';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App';
import { mergeSettingsPatch } from './providerSettings';
import i18n from './i18n';
import { CodexUsage, DEFAULT_SETTINGS, DockStateInfo, OverlaySettings, SettingsEnvelope, DisplayState, MonitorSnapshot, Provider } from './types';

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
  setTitle: vi.fn(async () => {}),
  setSize: vi.fn(async () => {}),
  windowLabel: 'settings',
  monitorRegistration: null as Promise<void> | null,
  dockRegistration: null as Promise<void> | null,
}));

vi.mock('@tauri-apps/api/core', () => ({ invoke: tauri.invoke }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    label: tauri.windowLabel,
    setTitle: tauri.setTitle,
    setSize: tauri.setSize,
    scaleFactor: async () => 1,
    onScaleChanged: async () => () => {},
    onCloseRequested: async () => () => {},
  }),
  LogicalSize: class { constructor(public width: number, public height: number) {} },
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: (event: { payload: unknown }) => void) => {
    if (name === 'dock_state_changed' && tauri.dockRegistration) await tauri.dockRegistration;
    tauri.listeners.set(name, callback);
    if (name === 'monitor_updated' && tauri.monitorRegistration) await tauri.monitorRegistration;
    return () => { if(tauri.listeners.get(name)===callback)tauri.listeners.delete(name); };
  },
}));

const savedSettings: OverlaySettings = {
  ...DEFAULT_SETTINGS,
  scalePercent: 220,
  backgroundTransparencyPercent: 50,
  showCredits: false,
  showFiveHourQuota: true,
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
  tauri.monitorRegistration = null;
  tauri.dockRegistration = null;
  tauri.invoke.mockReset();
  tauri.listeners.clear();
  serverSettings = { ...savedSettings };
  serverRevision = 0;
  tauri.invoke.mockImplementation(async (command: string, args?: { patch?: Partial<OverlaySettings> }) => {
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
  it('offers recovery when the tray hides the overlay during dock listener registration', async () => {
    const registration = deferred<void>();
    tauri.dockRegistration = registration.promise;
    let dockState: DockStateInfo = { docked: false, edge: null, expanded: true, hidden: false };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return { revision: 0, settings: savedSettings };
      if (command === 'get_dock_state') return dockState;
      if (command === 'show_overlay_window') {
        dockState = { ...dockState, hidden: false };
        tauri.listeners.get('dock_state_changed')?.({ payload: dockState });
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
    await waitFor(() => expect(tauri.listeners.has('settings_updated')).toBe(true));
    await act(async () => {
      tauri.listeners.get('settings_updated')!({ payload: { revision: 2, settings: { ...savedSettings, scalePercent: 150 } } });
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
      tauri.listeners.get('settings_updated')!({ payload: { revision: 1, settings: savedSettings } });
    });
    expect((screen.getByRole('checkbox', { name: 'Show Credit Balance' }) as HTMLInputElement).checked).toBe(true);
    await act(async () => firstSave.resolve({ revision: 1, settings: { ...savedSettings, overlayLayout: 'grouped' } }));
    await waitFor(() => expect(calls).toBe(2));
    expect((screen.getByRole('combobox', { name: 'Overlay layout' }) as HTMLSelectElement).value).toBe('grouped');
    expect((screen.getByRole('checkbox', { name: 'Show Credit Balance' }) as HTMLInputElement).checked).toBe(true);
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
        expect(tauri.listeners.has('monitor_updated')).toBe(true);
        return response;
      }
      if (command === 'fetch_usage') throw new Error('startup must not fetch');
      return null;
    });
  }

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
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('codex', { ...codex, fiveHourRemainingPercent: 12 }, 3) }));
    expect(screen.queryByText('12%')).toBeNull();
    expect(screen.getByText('41%')).toBeTruthy();
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('claude', { ...claude, fiveHourRemainingPercent: 40 }, 4) }));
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
    act(() => tauri.listeners.get('display_updated')!({ payload: selected }));
    expect(screen.queryByText('69%')).toBeNull();
    expect(screen.queryByText('41%')).toBeNull();
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('claude', claude, 3, 'claude', 1) }));
    expect(screen.getByText('41%')).toBeTruthy();
    act(() => tauri.listeners.get('settings_updated')!({ payload: { revision: 1, settings: { ...DEFAULT_SETTINGS, language: 'en-US' }, sourceKey: 'codex', sourceGeneration: 0 } }));
    expect(screen.getByText('41%')).toBeTruthy();
    await act(async () => hydration.resolve({ ...selected, revision: 1, effectiveProvider: 'codex', sourceKey: 'codex', sourceGeneration: 0 }));
    expect(screen.getByText('41%')).toBeTruthy();
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('codex', { ...codex, fetchedAt: 9999999999, fiveHourRemainingPercent: 12 }, 4) }));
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
      tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('dsh', { ...cached, fiveHourRemainingPercent: 22, sourceKey: 'dsh-old', sourceGeneration: 8 }, 2, 'dsh-old', 8) });
      tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('claude', { ...cached, fiveHourRemainingPercent: 41, sourceKey: 'claude', sourceGeneration: 1 }, 3, 'claude', 1) });
      tauri.listeners.get('display_updated')!({ payload: { ...selected, revision: 2, effectiveProvider: 'claude', sourceKey: 'claude', sourceGeneration: 1 } });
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
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('codex', { ...cached, fiveHourRemainingPercent: 68 }, 2) }));
    expect(await screen.findByText('68%')).toBeTruthy();
    await act(async () => hydration.resolve([makeSnapshot('codex', cached, 1)]));
    expect(screen.getByText('68%')).toBeTruthy();
    expect(screen.queryByText('69%')).toBeNull();
  });

  it('accepts successive live monitor snapshots in the same second and rejects older samples', async () => {
    mockSnapshots([makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0, presentationRevision: 1 }, 1)]);
    render(<App />);
    await screen.findByText('69%');
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0, presentationRevision: 2, fiveHourRemainingPercent: 68 }, 2) }));
    expect(screen.getByText('68%')).toBeTruthy();
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0, presentationRevision: 3, fiveHourRemainingPercent: 67 }, 3) }));
    expect(screen.getByText('67%')).toBeTruthy();
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('codex', { ...cached, sourceKey: 'codex', sourceGeneration: 0, presentationRevision: 1, fiveHourRemainingPercent: 69 }, 4) }));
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

    act(() => tauri.listeners.get('settings_updated')!({ payload: { revision: 1, settings, sourceKey, sourceGeneration } }));
    expect(screen.queryByText('69%')).toBeNull();
    act(() => tauri.listeners.get('monitor_updated')!({
      payload: makeSnapshot('dsh', { ...oldUsage, fetchedAt: oldUsage.fetchedAt + 99_999 }, 2, 'old-source', 1),
    }));
    expect(screen.queryByText('69%')).toBeNull();
    act(() => tauri.listeners.get('monitor_updated')!({
      payload: makeSnapshot('dsh', { ...cached, fiveHourRemainingPercent: 68, fetchedAt: cached.fetchedAt - 100, sourceKey, sourceGeneration }, 3, sourceKey, sourceGeneration),
    }));
    expect(screen.getByText('68%')).toBeTruthy();
  });

  it('holds early identified monitor snapshot until matching settings arrive', async () => {
    const initial = deferred<SettingsEnvelope>();
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_settings') return initial.promise;
      if (command === 'get_dock_state') return { docked: false, edge: null, expanded: true, hidden: false };
      return null;
    });
    render(<App />);
    await waitFor(() => expect(tauri.listeners.has('monitor_updated')).toBe(true));
    act(() => tauri.listeners.get('monitor_updated')!({ payload: makeSnapshot('dsh', { ...cached, sourceKey: 'dsh-now', sourceGeneration: 4 }, 2, 'dsh-now', 4) }));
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
    expect(tauri.listeners.has('monitor_updated')).toBe(false);
  });

  it('allows a pending snapshot response to finish safely after cleanup', async () => {
    const hydration = deferred<MonitorSnapshot[]>();
    mockSnapshots(hydration.promise);
    const view = render(<App />);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('get_monitor_snapshots'));
    view.unmount();
    await act(async () => hydration.resolve([makeSnapshot('codex', cached, 1)]));
    expect(tauri.listeners.has('monitor_updated')).toBe(false);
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
