import { act, cleanup, fireEvent, render, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SettingsView } from './SettingsView';
import { DEFAULT_SETTINGS, DisplayState, OverlaySettings } from '../types';
import { APP_VERSION } from '../version';
import i18n from '../i18n';

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  setTitle: vi.fn(async () => {}),
  hide: vi.fn(async () => {}),
  onCloseRequested: vi.fn(async (_handler: (event: { preventDefault(): void }) => Promise<void>) => () => {}),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: tauri.invoke,
  Channel: class { onmessage = (_message: unknown) => {}; },
}));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ setTitle: tauri.setTitle, hide: tauri.hide, onCloseRequested: tauri.onCloseRequested }),
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: (event: { payload: unknown }) => void) => {
    tauri.listeners.set(name, callback);
    return () => { tauri.listeners.delete(name); };
  },
}));

beforeEach(async () => {
  tauri.invoke.mockReset();
  tauri.hide.mockClear();
  tauri.onCloseRequested.mockClear();
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'is_installed_version') return true;
    if (command === 'get_notification_status') return 'enabled';
    return null;
  });
  tauri.listeners.clear();
  await i18n.changeLanguage('en-US');
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

async function mount(overrides: Partial<OverlaySettings> = {}) {
  const onPatchSettings = vi.fn();
  const view = render(<SettingsView settings={{ ...DEFAULT_SETTINGS, ...overrides }} onPatchSettings={onPatchSettings} />);
  await act(async () => {});
  const panel = (provider: string) => {
    fireEvent.click(view.getByRole('tab', { name: i18n.t(
      provider === 'codex' ? 'providerCodex'
        : provider === 'claude' ? 'providerClaude'
          : provider === 'minimax' ? 'minimax.name'
          : provider === 'antigravity' ? 'providerAntigravity'
            : 'providerDsh',
    ) }));
    return within(view.container.querySelector(`[data-provider-settings="${provider}"]`)! as HTMLElement);
  };
  const page = (label: string) => fireEvent.click(view.getByRole('tab', { name: i18n.t(label) }));
  return { ...view, panel, page, onPatchSettings };
}

it('shares a single page between compact selection and keyboard tabs', async () => {
  const view = await mount();
  const picker = view.getByRole('combobox', { name: i18n.t('windowSettings') }) as HTMLSelectElement;
  expect(picker.options).toHaveLength(9);
  fireEvent.change(picker, { target: { value: 'overlay' } });
  expect(view.getByRole('tab', { name: 'Overlay' }).getAttribute('aria-selected')).toBe('true');
  expect(view.container.querySelectorAll('#app-theme')).toHaveLength(1);
  fireEvent.keyDown(view.getByRole('tab', { name: 'Overlay' }), { key: 'Home' });
  expect(picker.value).toBe('general');
  expect(view.container.querySelector('#app-theme')).toBeNull();
  expect(view.onPatchSettings).not.toHaveBeenCalled();
});

it('asks the user to enable MiniMax desktop reads separately', async () => {
  const view = await mount();
  const panel = view.panel('minimax');
  const toggle = panel.getByRole('checkbox', { name: i18n.t('monitorProvider') }) as HTMLInputElement;
  expect(toggle.checked).toBe(false);
  fireEvent.click(toggle);
  expect(view.onPatchSettings).toHaveBeenCalledWith({ providerPreferences: { minimax: { monitorEnabled: true } } }, false);
});

it('allows MiniMax thresholds and messages to be set before opting into pause', async () => {
  const view = await mount({ providerPreferences: {
    ...DEFAULT_SETTINGS.providerPreferences,
    minimax: { ...DEFAULT_SETTINGS.providerPreferences.minimax, monitorEnabled: true, protectionEnabled: false },
  } });
  const panel = view.panel('minimax');
  expect(panel.getByText(i18n.t('minimax.sidecar'))).toBeTruthy();
  const box = panel.getByLabelText(i18n.t('minimax.message')) as HTMLTextAreaElement;
  expect(box.disabled).toBe(false);
  expect((panel.getByRole('checkbox', { name: i18n.t('minimax.pause') }) as HTMLInputElement).checked).toBe(false);
  const slider = panel.getByRole('slider', { name: i18n.t('autoPauseFiveHourThreshold') }) as HTMLInputElement;
  expect(slider.disabled).toBe(false);
  fireEvent.change(slider, { target: { value: '8' } });
  expect(view.onPatchSettings).toHaveBeenLastCalledWith({ providerPreferences: { minimax: { fiveHourThresholdPercent: 8 } } }, true);
  expect(box.value).toContain('{resumeAt}');
  fireEvent.change(box, { target: { value: 'Pause until {resumeAt}' } });
  fireEvent.blur(box);
  expect(view.onPatchSettings).toHaveBeenLastCalledWith({ minimaxPauseMessage: 'Pause until {resumeAt}' }, false);
  expect(panel.queryByText(i18n.t('weeklyActivation.title'))).toBeNull();
});

it('confirms disabling active protection and does not write on cancellation', async () => {
  const { panel, onPatchSettings } = await mount({ providerPreferences: {
    ...DEFAULT_SETTINGS.providerPreferences, codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, protectionEnabled: true },
  } });
  const source = panel('codex');
  const monitor = source.getByRole('checkbox', { name: 'Monitor this provider' });
  fireEvent.click(monitor);
  fireEvent.click(source.getByRole('button', { name: 'Cancel' }));
  expect(onPatchSettings).not.toHaveBeenCalled();
  fireEvent.click(monitor);
  fireEvent.click(source.getByRole('button', { name: 'Turn off both' }));
  expect(onPatchSettings).toHaveBeenCalledExactlyOnceWith({
    providerPreferences: { codex: { monitorEnabled: false, protectionEnabled: false } },
  }, false);
});

it('restores the exact opacity default and keeps retention distinct from the chart range', async () => {
  const view = await mount({ backgroundTransparencyPercent: 32 });
  view.page('settingsPageOverlay');
  const input = view.getByRole('slider', { name: i18n.t('transparency') }) as HTMLInputElement;
  expect(input.step).toBe('1');
  fireEvent.click(view.getByRole('button', { name: /Reset.*23%/ }));
  expect(view.onPatchSettings).toHaveBeenCalledWith({ backgroundTransparencyPercent: 23 }, true);
  view.page('settingsPageHistory');
  expect(view.getByText(i18n.t('recordUsageHistoryHint')).textContent).not.toContain('90');
});

it('jumps to notifications without unmounting the monitoring controls', async () => {
  const source = (await mount()).panel('codex');
  const monitor = source.getByRole('checkbox', { name: 'Monitor this provider' });
  fireEvent.click(source.getByRole('button', { name: i18n.t('notificationSection') }));
  expect(document.activeElement?.id).toBe('codex-reset-notifications-title');
  expect(monitor.isConnected).toBe(true);
});

it('opens the project repository from both the GitHub icon and version number', async () => {
  const view = await mount();
  const button = view.getByRole('button', { name: `v${APP_VERSION} · Open the project repository on GitHub` });
  expect(tauri.invoke).not.toHaveBeenCalledWith('open_project_repository');

  fireEvent.click(button.querySelector('svg')!);
  expect(tauri.invoke).toHaveBeenLastCalledWith('open_project_repository');

  tauri.invoke.mockClear();
  fireEvent.click(within(button).getByText(`v${APP_VERSION}`));
  expect(tauri.invoke).toHaveBeenCalledExactlyOnceWith('open_project_repository');
});

describe('Antigravity CLI setup', () => {
  it('offers explicit setup when only a legacy polling shim is present', async () => {
    tauri.invoke.mockImplementation(async (command: string) => command === 'antigravity_connection_status' ? {
      cliAvailable: true, compatibleCli: null, statusLine: false, hooks: false,
    } : null);
    const view = await mount();
    const panel = view.panel('antigravity');
    await act(async () => {});
    expect(panel.getByRole('button', { name: 'Download and install Antigravity CLI' })).toBeTruthy();
    expect(panel.queryByRole('button', { name: 'Open official CLI sign-in' })).toBeNull();
    expect(tauri.invoke).not.toHaveBeenCalledWith('install_antigravity_cli', expect.anything());
  });

  it('never downloads on opening or switching; retries explicitly and refreshes after installation and sign-in', async () => {
    let available = false;
    let finishInstall: (version: string) => void = () => {};
    let finishAuth: (_: null) => void = () => {};
    const install = vi.fn().mockRejectedValueOnce('checksum').mockImplementationOnce(() => new Promise(resolve => { finishInstall = resolve; }));
    const workspace = vi.fn(async () => ({ groups: [], notices: ['cliEmpty'] }));
    const models = vi.fn(async () => []);
    const readStatus = vi.fn(async () => ({ cliAvailable: available, statusLine: false, hooks: false,
      compatibleCli: available ? { path: 'D:/fixture/agy.exe', version: '1.5.25' } : null }));
    tauri.invoke.mockImplementation(async (command: string, args) => {
      if (command === 'antigravity_connection_status') return readStatus();
      if (command === 'list_antigravity_workspaces') return workspace();
      if (command === 'weekly_activation_models') return models();
      if (command === 'install_antigravity_cli') {
        args.progress.onmessage('download');
        return install();
      }
      if (command === 'sign_in_antigravity_cli') finishAuth = args.finished.onmessage;
      return null;
    });
    const view = await mount();
    let panel = view.panel('antigravity');
    await act(async () => {});
    expect(install).not.toHaveBeenCalled();
    expect(workspace).not.toHaveBeenCalled();
    await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Download and install Antigravity CLI' })); });
    expect(panel.getByText(/did not match its SHA-512/)).toBeTruthy();
    expect(workspace).not.toHaveBeenCalled();
    await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Retry Antigravity CLI installation' })); });
    expect(panel.getByText('Downloading from Google…')).toBeTruthy();
    view.panel('codex');
    panel = view.panel('antigravity');
    await act(async () => {});
    expect(panel.getByText('Downloading from Google…')).toBeTruthy();
    await act(async () => { available = true; finishInstall('1.5.25'); });
    expect(panel.getByText('Antigravity CLI 1.5.25 installed and verified.')).toBeTruthy();
    expect(workspace).toHaveBeenCalledTimes(1);
    expect(models).toHaveBeenCalledTimes(1);
    await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Open official CLI sign-in' })); });
    expect(panel.getByText(/Complete sign-in in the Google CLI window/)).toBeTruthy();
    await act(async () => { finishAuth(null); });
    expect(workspace).toHaveBeenCalledTimes(2);
    expect(models).toHaveBeenCalledTimes(2);
    expect(readStatus.mock.calls.length).toBeGreaterThanOrEqual(4);
    expect(install).toHaveBeenCalledTimes(2);
    expect(view.onPatchSettings).not.toHaveBeenCalled();
  });
});

describe('Antigravity weekly model catalog', () => {
  it('distinguishes empty, same-pool, other-pool, fixed and stale results', async () => {
    const model = (id: string, label: string, availability: string, fixedEffort = false) => ({ id, label, availability, efforts: fixedEffort ? [] : ['low'], fixedEffort });
    const rows = [model('gemini', 'Gemini', 'available'), model('fixed', 'Fixed model', 'available', true),
      model('claude', 'Claude', 'otherPool'), model('unknown', 'Unknown model', 'unverified')];
    const read = vi.fn().mockResolvedValueOnce([]).mockResolvedValueOnce(rows).mockRejectedValueOnce('catalogUnavailable').mockResolvedValueOnce(rows);
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'weekly_activation_status') return { preferences: { enabled: false, model: '', target: null }, last: null };
      if (command === 'weekly_activation_models') return read();
      return null;
    });
    const view = await mount();
    const panel = view.panel('antigravity');
    await act(async () => {});
    const load = () => act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Load available models' })); });
    await load();
    expect(panel.getByText(/no supported models or reasoning efforts/)).toBeTruthy();
    await load();
    const option = (name: string) => panel.getByRole('option', { name }) as HTMLOptionElement;
    expect(option('Gemini · Current pool').disabled).toBe(false);
    expect(option('Fixed model · Current pool · Fixed effort').disabled).toBe(false);
    expect(option('Claude · Other pool').disabled).toBe(true);
    expect(option('Unknown model · Pool unverified').disabled).toBe(true);
    await load();
    expect(panel.getByRole('alert').textContent).toContain('The previous list is stale');
    expect(option('Gemini · Current pool').disabled).toBe(true);
    await load();
    expect(panel.queryByRole('alert')).toBeNull();
    expect(option('Gemini · Current pool').disabled).toBe(false);
  });
});

const verifiedDsh = {
  connected: true, autoPhase: 'ready', autoRevision: 1, connectionRevision: 1,
  instanceId: 'one', activeAccountId: 'a', sessions: [],
  accounts: [{ id: 'a', label: 'First', active: true }, { id: 'b', label: 'Second', active: false }],
};

describe('weekly activation scope', () => {
  it.each([
    ['unverified', null],
    ['disconnected', { ...verifiedDsh, connected: false }],
    ['failed', { ...verifiedDsh, error: 'unavailable' }],
    ['different instance', { ...verifiedDsh, instanceId: 'other' }],
    ['different active account', { ...verifiedDsh, activeAccountId: 'b' }],
  ] as const)('blocks manual DSH catalog requests while the binding is %s', async (_, connection) => {
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'weekly_activation_status') return { preferences: { enabled: true, model: 'saved' } };
      if (command === 'dsh_connection_status') return connection;
      if (command === 'weekly_activation_models') return [{ id: 'old', label: 'Old model', efforts: ['low'] }];
      return null;
    });
    const view = await mount({ dshInstanceId: 'one', dshAccountId: 'a' });
    const panel = view.panel('dsh');
    await act(async () => {});
    const load = panel.getByRole('button', { name: 'Load available models' }) as HTMLButtonElement;
    await act(async () => { fireEvent.click(load); });
    expect(tauri.invoke.mock.calls.some(([name]) => name === 'weekly_activation_models')).toBe(false);
    expect(load.disabled).toBe(true);
    expect(panel.queryByRole('option', { name: 'Old model' })).toBeNull();
    expect((panel.getByRole('option', { name: 'saved' }) as HTMLOptionElement).disabled).toBe(true);
  });

  it('withholds the DSH catalog through a rebind and permits verified manual loading with monitoring off', async () => {
    const settings = { ...DEFAULT_SETTINGS, dshInstanceId: 'one', dshAccountId: 'a', providerPreferences: {
      ...DEFAULT_SETTINGS.providerPreferences, dsh: { ...DEFAULT_SETTINGS.providerPreferences.dsh, monitorEnabled: false },
    } };
    let finishBind!: () => void;
    let finishStatus!: () => void;
    const binding = new Promise<void>(resolve => { finishBind = resolve; });
    const refreshed = new Promise<void>(resolve => { finishStatus = resolve; });
    const read = vi.fn().mockResolvedValueOnce(verifiedDsh).mockImplementation(async () => {
      await refreshed;
      return { ...verifiedDsh, autoRevision: 2, activeAccountId: 'b' };
    });
    const models = vi.fn().mockResolvedValueOnce([{ id: 'old', label: 'Old model', efforts: ['low'] }])
      .mockResolvedValueOnce([{ id: 'current', label: 'Current model', efforts: ['low'] }]);
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'weekly_activation_status') return { preferences: { enabled: true, model: '' } };
      if (command === 'dsh_connection_status') return read();
      if (command === 'weekly_activation_models') return models();
      if (command === 'dsh_bind_targets') return binding;
      return null;
    });
    const view = await mount(settings);
    const panel = view.panel('dsh');
    await act(async () => {});
    const load = () => panel.getByRole('button', { name: 'Load available models' }) as HTMLButtonElement;
    const click = () => act(async () => { fireEvent.click(load()); });
    await click();
    expect(panel.getByRole('option', { name: 'Old model' })).toBeTruthy();
    await act(async () => { fireEvent.change(panel.getByLabelText('DSH subscription account'), { target: { value: 'b' } }); });
    expect(load().disabled).toBe(true);
    expect(panel.queryByRole('option', { name: 'Old model' })).toBeNull();
    await click();
    await act(async () => { finishBind(); });
    expect(load().disabled).toBe(true);
    await click();
    view.rerender(<SettingsView settings={{ ...settings, dshAccountId: 'b' }} onPatchSettings={view.onPatchSettings} />);
    expect(load().disabled).toBe(true);
    await act(async () => { finishStatus(); });
    expect(models).toHaveBeenCalledTimes(1);
    expect(load().disabled).toBe(false);
    await click();
    expect(panel.getByRole('option', { name: 'Current model' })).toBeTruthy();
    expect(models).toHaveBeenCalledTimes(2);
  });

  it('reloads the DSH catalog after rebinding and ignores a late response from the old instance', async () => {
    vi.useFakeTimers();
    try {
      let connectionRevision = 1;
      const settings = { ...DEFAULT_SETTINGS, dshInstanceId: 'one', dshAccountId: 'account-a' };
      let finish!: (models: unknown) => void;
      const first = new Promise(resolve => { finish = resolve; });
      const models = vi.fn().mockImplementationOnce(() => first).mockImplementation(async () => [
        { id: 'current', label: `Current ${connectionRevision}`, efforts: ['low'] },
      ]);
      tauri.invoke.mockImplementation(async (command: string) => {
        if (command === 'weekly_activation_status') return { preferences: { enabled: true, model: '', target: null }, last: null };
        if (command === 'dsh_connection_status') return {
          connected: true, autoRevision: connectionRevision, connectionRevision, autoPhase: 'ready',
          instanceId: settings.dshInstanceId, activeAccountId: settings.dshAccountId, accounts: [], sessions: [],
        };
        if (command === 'weekly_activation_models') return models();
        return null;
      });
      const view = await mount(settings);
      const panel = view.panel('dsh');
      await act(async () => {});
      expect(models).not.toHaveBeenCalled();
      await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Load available models' })); });
      expect(models).toHaveBeenCalledTimes(1);
      settings.dshInstanceId = 'two';
      settings.dshAccountId = 'account-b';
      connectionRevision++;
      view.rerender(<SettingsView settings={{ ...settings }} onPatchSettings={view.onPatchSettings} />);
      await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
      expect(panel.getByRole('option', { name: 'Current 2' })).toBeTruthy();
      await act(async () => { finish([{ id: 'old', label: 'Old model', efforts: ['low'] }]); });
      expect(panel.queryByRole('option', { name: 'Old model' })).toBeNull();
      connectionRevision++;
      await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
      expect(panel.queryByRole('option', { name: 'Current 2' })).toBeNull();
      expect(panel.getByRole('option', { name: 'Current 3' })).toBeTruthy();
      const calls = models.mock.calls.length;
      await act(async () => {
        tauri.listeners.get('monitor_updated')?.({ payload: { provider: 'dsh', sourceGeneration: 5,
          sourceKey: 'dsh-new', revision: 7, monitorEnabled: true, usage: null, health: 'checking' } });
      });
      expect(models).toHaveBeenCalledTimes(calls + 1);
      await act(async () => {
        tauri.listeners.get('monitor_updated')?.({ payload: { provider: 'dsh', sourceGeneration: 5,
          sourceKey: 'dsh-new', revision: 8, monitorEnabled: true, usage: null, health: 'checking' } });
      });
      expect(models).toHaveBeenCalledTimes(calls + 1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('keeps the saved rule while monitoring or live reading is off and shows when evidence is missing', async () => {
    tauri.invoke.mockImplementation(async (command: string) => command === 'weekly_activation_status'
      ? { preferences: { enabled: true, model: '', target: null }, last: null } : null);
    const view = await mount({ antigravityLivePolling: false });
    const panel = view.panel('antigravity');
    await act(async () => {});
    const change = (monitorEnabled: boolean) => view.rerender(<SettingsView settings={{
      ...DEFAULT_SETTINGS, antigravityLivePolling: true, providerPreferences: {
        ...DEFAULT_SETTINGS.providerPreferences,
        antigravity: { ...DEFAULT_SETTINGS.providerPreferences.antigravity, monitorEnabled },
      },
    }} onPatchSettings={view.onPatchSettings} />);
    expect(panel.getByText(i18n.t('weeklyActivation.liveOff'))).toBeTruthy();
    change(false);
    expect(panel.getByText(i18n.t('weeklyActivation.monitorOff'))).toBeTruthy();
    change(true);
    expect(panel.getByText(i18n.t('weeklyActivation.waitingReading'))).toBeTruthy();
    await act(async () => {
      tauri.listeners.get('monitor_updated')?.({ payload: { provider: 'antigravity', sourceGeneration: 1,
        sourceKey: 'antigravity-auto', revision: 4, monitorEnabled: true, health: 'current',
        usage: { weekRemainingPercent: 0, weekResetsAt: Math.floor(Date.now() / 1000) + 3600 } } });
    });
    expect(panel.getByText(i18n.t('weeklyActivation.saved'))).toBeTruthy();
    expect(tauri.invoke.mock.calls.some(([name]) => name === 'configure_weekly_activation')).toBe(false);
  });
});

describe('settings tabs', () => {
  it.each([
    ['en-US', 'QuotaMaestro Settings'],
    ['zh-CN', 'QuotaMaestro · 额度指挥家设置'],
    ['zh-Hant', 'QuotaMaestro · 額度指揮家設定'],
    ['ru-RU', 'Настройки QuotaMaestro'],
  ])('uses the localized QuotaMaestro title for %s', async (language, title) => {
    await i18n.changeLanguage(language);
    const view = await mount({ language });
    expect(view.getByRole('heading', { name: title })).toBeTruthy();
    expect(tauri.setTitle).toHaveBeenLastCalledWith(title);
  });

  it('offers Russian in settings and presents the localized settings after selection', async () => {
    const view = await mount();
    fireEvent.change(view.getByRole('combobox', { name: 'Language' }), { target: { value: 'ru-RU' } });
    expect(view.onPatchSettings).toHaveBeenCalledWith({ language: 'ru-RU' }, false);
    await act(async () => {
      await i18n.changeLanguage('ru-RU');
      view.rerender(<SettingsView settings={{ ...DEFAULT_SETTINGS, language: 'ru-RU' }} onPatchSettings={view.onPatchSettings} />);
    });
    expect((view.getByRole('combobox', { name: 'Язык' }) as HTMLSelectElement).value).toBe('ru-RU');
    expect(view.getByRole('option', { name: 'Русский' })).toBeTruthy();
    expect(view.getByRole('tab', { name: 'Общие' })).toBeTruthy();
  });
  it('shows one settings page at a time with unique control ids', async () => {
    const view = await mount();
    const tabs = view.getAllByRole('tab');
    expect(tabs.map(tab => tab.textContent)).toEqual(['General', 'Overlay', 'Quota rotation', 'Usage history', 'Local Codex', 'Claude', 'DSH Codex subscription', 'Antigravity', 'MiniMax Code']);
    expect(view.getByRole('tablist').getAttribute('aria-orientation')).toBe('vertical');
    expect(view.container.querySelectorAll('[data-provider-settings]')).toHaveLength(0);
    expect(view.container.querySelectorAll('[data-app-settings="general"]')).toHaveLength(1);
    for (const label of ['settingsPageGeneral', 'settingsPageOverlay', 'settingsPageRotation', 'settingsPageHistory']) {
      view.page(label);
      const ids = [...view.container.querySelectorAll('[id]')].map(el => el.id);
      expect(new Set(ids).size).toBe(ids.length);
    }
    view.panel('dsh');
    expect(view.container.querySelectorAll('[data-app-settings]')).toHaveLength(0);
    expect(view.container.querySelectorAll('[data-provider-settings]')).toHaveLength(1);
    const ids = [...view.container.querySelectorAll('[id]')].map(el => el.id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it('shows the manual hide state and offers a recovery action only while hidden', async () => {
    const props = { settings: DEFAULT_SETTINGS, onPatchSettings: vi.fn() };
    const view = render(<SettingsView {...props} overlayHidden />);
    await act(async () => {});
    fireEvent.click(view.getByRole('tab', { name: 'Overlay' }));
    expect(view.getByRole('status').textContent).toBe('Overlay is hidden by the tray toggle.');
    await act(async () => fireEvent.click(view.getByRole('button', { name: 'Show overlay' })));
    expect(tauri.invoke).toHaveBeenCalledWith('show_overlay_window');
    view.rerender(<SettingsView {...props} overlayHidden={false} />);
    expect(view.getByRole('status').textContent).toBe('Overlay is shown.');
    expect(view.queryByRole('button', { name: 'Show overlay' })).toBeNull();
  });

  it('moves between pages with the arrow keys and groups each page into headed sections', async () => {
    const view = await mount();
    const general = view.getByRole('tab', { name: 'General' });
    general.focus();
    fireEvent.keyDown(general, { key: 'ArrowDown' });
    expect(view.getByRole('tab', { name: 'Overlay' }).getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(view.getByRole('tab', { name: 'Overlay' }));
    for (const name of ['Appearance', 'Show on overlay', 'Behavior']) expect(view.getByRole('heading', { name })).toBeTruthy();
    fireEvent.keyDown(document.activeElement!, { key: 'End' });
    expect(view.getByRole('tab', { name: 'MiniMax Code' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(document.activeElement!, { key: 'ArrowUp' });
    expect(view.getByRole('tab', { name: 'Antigravity' }).getAttribute('aria-selected')).toBe('true');
    for (const name of ['Monitoring', 'Protection', 'Display', 'Notifications']) expect(view.getByRole('heading', { name })).toBeTruthy();
    fireEvent.keyDown(document.activeElement!, { key: 'End' });
    fireEvent.keyDown(document.activeElement!, { key: 'ArrowDown' });
    expect(view.getByRole('tab', { name: 'General' }).getAttribute('aria-selected')).toBe('true');
  });

  it('marks the provider the overlay shows in the sidebar', async () => {
    const view = await mount({ provider: 'claude' });
    expect(view.getByRole('tab', { name: 'Claude' }).querySelector('[title="Showing"]')).not.toBeNull();
    expect(view.getByRole('tab', { name: 'Local Codex' }).querySelector('[title="Showing"]')).toBeNull();
  });
  it('edits only the provider whose quota display dropdown changed', async () => {
    const { panel, onPatchSettings } = await mount({ provider: 'dsh' });
    for (const provider of ['codex', 'claude', 'dsh', 'antigravity', 'minimax'] as const) {
      const control = panel(provider).getByRole('combobox', { name: 'Quota display' }) as HTMLSelectElement;
      expect(control.value).toBe('auto');
      expect(Array.from(control.options, o => o.value)).toEqual(['auto', 'both', 'fiveHourOnly', 'weeklyOnly']);
      fireEvent.change(control, { target: { value: 'weeklyOnly' } });
      expect(onPatchSettings).toHaveBeenLastCalledWith({ providerPreferences: {
        [provider]: { quotaDisplayMode: 'weeklyOnly' },
      } }, false);
    }
  });

  it('writes refresh only to the initiating provider even when the overlay shows another', async () => {
    const { panel, onPatchSettings } = await mount({provider: 'dsh'});
    fireEvent.change(panel('claude').getByRole('combobox', {name: 'Refresh Interval'}), {target:{value:'120'}});
    expect(onPatchSettings).toHaveBeenCalledWith({providerPreferences:{claude:{refreshIntervalSeconds:120}}}, false);
    expect(onPatchSettings.mock.calls[0][0].provider).toBeUndefined();
  });
  it('keeps notification reminder preferences independent', async () => {
    const { panel, onPatchSettings } = await mount();
    fireEvent.click(panel('dsh').getByRole('checkbox', {name:'Weekly quota reset notification Enable notification'}));
    expect(onPatchSettings).toHaveBeenCalledWith({providerPreferences:{dsh:{weeklyResetNotification:false}}}, false);
  });
  it('patches each Codex notification field independently and clears a custom path explicitly', async () => {
    const path = 'C:\\sounds\\alert.wav';
    const view = await mount();
    const codex = view.panel('codex');
    fireEvent.click(codex.getByRole('checkbox', { name: '5-hour quota reset notification Enable notification' }));
    expect(view.onPatchSettings).toHaveBeenLastCalledWith({ providerPreferences: { codex: { fiveHourResetNotification: false } } }, false);
    expect((codex.getByRole('checkbox', { name: 'Weekly quota reset notification Enable notification' }) as HTMLInputElement).checked).toBe(true);

    fireEvent.change(codex.getByRole('combobox', { name: 'Weekly quota reset notification Alert sound' }), { target: { value: 'custom' } });
    expect(view.onPatchSettings).toHaveBeenLastCalledWith({ providerPreferences: { codex: { weeklySoundMode: 'custom' } } }, false);
    view.rerender(<SettingsView settings={{
      ...DEFAULT_SETTINGS,
      providerPreferences: {
        ...DEFAULT_SETTINGS.providerPreferences,
        codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, fiveHourResetNotification: false, weeklySoundMode: 'custom', weeklySoundPath: path },
      },
    }} onPatchSettings={view.onPatchSettings} />);
    expect(codex.getByText(path)).toBeTruthy();
    fireEvent.click(codex.getByRole('button', { name: 'Clear' }));
    expect(view.onPatchSettings).toHaveBeenLastCalledWith({ providerPreferences: { codex: { weeklySoundPath: null } } }, false);
  });

  it('keeps protection thresholds and zero-capable DSH ranges independent', async () => {
    const { panel, onPatchSettings } = await mount({ providerPreferences: { ...DEFAULT_SETTINGS.providerPreferences, codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, protectionEnabled: true } } });
    const threshold = panel('codex').getByRole('slider', {name:'5-hour quota threshold'}) as HTMLInputElement;
    expect(threshold.min).toBe('1');
    fireEvent.change(threshold, {target:{value:'9'}});
    expect(onPatchSettings).toHaveBeenCalledWith({providerPreferences:{codex:{fiveHourThresholdPercent:9}}}, true);
    expect((panel('dsh').getByRole('slider', {name:'5-hour quota threshold'}) as HTMLInputElement).min).toBe('0');
  });
  it('disables protection controls for a disabled source without hiding other tabs', async () => {
    const {panel} = await mount({ providerPreferences: { ...DEFAULT_SETTINGS.providerPreferences, codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, monitorEnabled: false, protectionEnabled: false } } });
    expect((panel('codex').getByRole('checkbox',{name:i18n.t('autoPauseOnLowQuota')}) as HTMLInputElement).disabled).toBe(true);
    expect(panel('claude').getByRole('checkbox',{name:'Monitor this provider'})).toBeTruthy();
  });
  it('preserves a legal nonstandard refresh value instead of selecting a different default', async () => {
    const {panel} = await mount({ providerPreferences: { ...DEFAULT_SETTINGS.providerPreferences, codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, refreshIntervalSeconds: 47 } } });
    expect((panel('codex').getByRole('combobox',{name:'Refresh Interval'}) as HTMLSelectElement).value).toBe('47');
  });
  it('queries global installation and permission status only once', async () => {
    await mount();
    expect(tauri.invoke.mock.calls.filter(([name])=>name==='get_notification_status')).toHaveLength(1);
    expect(tauri.invoke.mock.calls.filter(([name])=>name==='is_installed_version')).toHaveLength(1);
  });
  it('patches auto-hide and click-through independently', async () => {
    const view = await mount();
    view.page('settingsPageOverlay');
    fireEvent.click(view.getByRole('checkbox', { name: 'Auto hide at screen edge' }));
    expect(view.onPatchSettings).toHaveBeenLastCalledWith({ autoEdgeHide: true }, false);
    fireEvent.click(view.getByRole('checkbox', { name: 'Mouse click-through' }));
    expect(view.onPatchSettings).toHaveBeenLastCalledWith({ mousePassthrough: true }, false);
  });

  it('enables automatic checks when enabling automatic installation', async () => {
    const view = await mount({ autoCheckUpdates: false, autoInstallUpdates: false });
    fireEvent.click(view.getByRole('checkbox', { name: 'Allow automatic update installation' }));
    expect(view.onPatchSettings).toHaveBeenCalledWith({ autoInstallUpdates: true, autoCheckUpdates: true }, false);
  });

  it('hides autostart in portable builds', async () => {
    tauri.invoke.mockImplementation(async (command: string) => command === 'is_installed_version' ? false : null);
    const view = await mount();
    expect(tauri.invoke).toHaveBeenCalledWith('is_installed_version');
    expect(view.queryByRole('checkbox', { name: 'Start automatically on boot' })).toBeNull();
  });

  it('updates Antigravity quota pool selection and live polling from the Antigravity settings tab', async () => {
    const { panel, onPatchSettings } = await mount({ antigravityPool: 'auto', antigravityLivePolling: true });
    const antigravity = panel('antigravity');
    fireEvent.change(antigravity.getByRole('combobox', { name: 'Quota pool' }), { target: { value: 'argon' } });
    expect(onPatchSettings).toHaveBeenCalledWith({ antigravityPool: 'argon' }, false);
    fireEvent.click(antigravity.getByRole('checkbox', { name: 'Read limits live via Antigravity CLI (agy /usage)' }));
    expect(onPatchSettings).toHaveBeenCalledWith({ antigravityLivePolling: false }, false);
  });
});

it('explains a hidden overlay on the rotation page and clears the reason on resume', async () => {
  await i18n.changeLanguage('zh-CN');
  const props = { settings: { ...DEFAULT_SETTINGS, quotaCarouselEnabled: true }, onPatchSettings: vi.fn() };
  const display: DisplayState = {
    revision: 1, settingsRevision: 1, effectiveProvider: 'codex', manualProvider: 'codex',
    sourceKey: 'codex', sourceGeneration: 1, carouselEnabled: true, intervalSeconds: 4,
    candidates: [
      { provider: 'codex', sourceKey: 'codex', sourceGeneration: 1 },
      { provider: 'claude', sourceKey: 'claude', sourceGeneration: 1 },
    ],
    status: 'paused', pauseReasons: ['focus', 'hidden'],
  };
  const view = render(<SettingsView {...props} display={display} />);
  await act(async () => {});
  fireEvent.click(view.getByRole('tab', { name: '额度轮播' }));
  expect(view.getByRole('status').textContent).toBe('轮播已暂停（浮窗已隐藏） · 2 个合格来源');
  view.rerender(<SettingsView {...props} display={{ ...display, revision: 2, status: 'rotating', pauseReasons: [] }} />);
  expect(view.getByRole('status').textContent).toBe('自动轮播中 · 2 个合格来源');
  // Accounts of one source take turns, but are not sources of their own.
  const accounts = [1, 2].map(number => ({ provider: 'dsh' as const, account: { id: `${number}`, number }, sourceKey: 'dsh', sourceGeneration: 1 }));
  view.rerender(<SettingsView {...props} display={{ ...display, revision: 3, status: 'rotating', pauseReasons: [], candidates: [...display.candidates, ...accounts] }} />);
  expect(view.getByRole('status').textContent).toBe('自动轮播中 · 3 个合格来源');
  expect(props.onPatchSettings).not.toHaveBeenCalled();
});

it('keeps carousel participation separate and saves every slider second through debounce',async()=>{
  const {page,getByRole,onPatchSettings}=await mount({quotaCarouselEnabled:true,quotaCarouselIntervalSeconds:9});
  page('settingsPageRotation');
  const slider=getByRole('slider',{name:'Rotation interval'}) as HTMLInputElement;
  expect([slider.min,slider.max,slider.step,slider.value]).toEqual(['3','30','1','9']);
  fireEvent.change(slider,{target:{value:'11'}});expect(onPatchSettings).toHaveBeenLastCalledWith({quotaCarouselIntervalSeconds:11},true);
  fireEvent.click(getByRole('checkbox',{name:'Automatically rotate quotas'}));expect(onPatchSettings).toHaveBeenLastCalledWith({quotaCarouselEnabled:false});
  const included=within(getByRole('region',{name:'Included providers'}));
  fireEvent.click(included.getByRole('checkbox',{name:'Claude'}));
  expect(onPatchSettings).toHaveBeenLastCalledWith({providerPreferences:{claude:{carouselIncluded:false}}});
});

describe('usage history settings', () => {
  const storage = { asOf: 1_800_000_100, totalBytes: 5000, firstAt: 1_700_000_000, lastAt: 1_800_000_000,
    deleteBytesEstimate: 1250, deleteRecords: 12, deleteBefore: 1_790_000_000, cleanupError: null };

  it('keeps shortening, clearing and retrying cleanup mutually exclusive, including across tab changes', async () => {
    let finishPreview!: () => void;
    let finishClear!: () => void;
    let finishRetry!: () => void;
    const preview = new Promise<void>(resolve => { finishPreview = resolve; });
    const clear = new Promise<void>(resolve => { finishClear = resolve; });
    const retry = new Promise<void>(resolve => { finishRetry = resolve; });
    const reads = vi.fn();
    tauri.invoke.mockImplementation(async (command: string, args?: { retention: string }) => {
      if (command === 'preview_usage_history_retention') {
        if (args?.retention === 'all') return { ...storage, cleanupError: 'locked' };
        reads();
        await preview;
        return storage;
      }
      if (command === 'clear_usage_history') return clear;
      if (command === 'retry_history_cleanup') return retry;
      return null;
    });
    const view = await mount();
    await act(async () => { view.page('settingsPageHistory'); });
    expect(view.getByText(/Check file access/)).toBeTruthy();
    const pick = () => view.getByRole('combobox', { name: 'Keep history' }) as HTMLSelectElement;
    const button = (name: string) => view.getByRole('button', { name }) as HTMLButtonElement;
    const locked = () => {
      expect(pick().disabled).toBe(true);
      expect(button('Clear history').disabled).toBe(true);
      expect(button('Retry cleanup').disabled).toBe(true);
    };
    fireEvent.change(pick(), { target: { value: '3m' } });
    locked();
    await act(async () => { finishPreview(); });
    expect(view.getByRole('group', { name: 'Confirm history retention' })).toBeTruthy();
    locked();
    fireEvent.click(button('Cancel'));
    fireEvent.click(button('Clear history'));
    expect(pick().disabled).toBe(true);
    expect(button('Retry cleanup').disabled).toBe(true);
    fireEvent.change(pick(), { target: { value: '6m' } });
    expect(reads).toHaveBeenCalledTimes(1);
    fireEvent.click(button('Delete'));
    expect(pick().disabled).toBe(true);
    expect(button('Clear history').disabled).toBe(true);
    view.page('settingsPageGeneral');
    view.page('settingsPageHistory');
    expect(pick().disabled).toBe(true);
    expect(button('Clear history').disabled).toBe(true);
    await act(async () => { finishClear(); });
    expect(pick().disabled).toBe(false);
    expect(button('Clear history').disabled).toBe(false);
    fireEvent.click(button('Retry cleanup'));
    locked();
    await act(async () => { finishRetry(); });
    expect(pick().disabled).toBe(false);
    expect(button('Clear history').disabled).toBe(false);
    expect(view.queryByRole('group', { name: 'Confirm history retention' })).toBeNull();
    expect(view.onPatchSettings).not.toHaveBeenCalled();
  });

  it('waits for the saved retention before inspecting or deleting history again', async () => {
    const view = await mount();
    await act(async () => { view.page('settingsPageHistory'); });
    const pending = { ...DEFAULT_SETTINGS, historyRetention: '6m' as const };
    const render = (savedSettings: OverlaySettings) => view.rerender(
      <SettingsView settings={pending} savedSettings={savedSettings} onPatchSettings={view.onPatchSettings} />,
    );
    const clear = () => view.getByRole('button', { name: 'Clear history' }) as HTMLButtonElement;
    const reads = () => tauri.invoke.mock.calls.filter(([name]) => name === 'preview_usage_history_retention');
    await act(async () => { render(DEFAULT_SETTINGS); });
    expect(clear().disabled).toBe(true);
    expect(reads()).toHaveLength(1);
    await act(async () => { render(pending); });
    expect(clear().disabled).toBe(false);
    expect(reads()).toHaveLength(2);
  });

  it('invalidates both destructive confirmations when another window changes retention', async () => {
    tauri.invoke.mockImplementation(async name => name === 'preview_usage_history_retention' ? storage : null);
    const view = await mount();
    await act(async () => { view.page('settingsPageHistory'); });
    const change = (historyRetention: OverlaySettings['historyRetention']) =>
      view.rerender(<SettingsView settings={{ ...DEFAULT_SETTINGS, historyRetention }} onPatchSettings={view.onPatchSettings} />);
    const confirmation = () => view.queryByRole('group', { name: 'Confirm history retention' });
    const pick = view.getByRole('combobox', { name: 'Keep history' });
    await act(async () => { fireEvent.change(pick, { target: { value: '3m' } }); });
    expect(confirmation()?.textContent).toContain('12 readings');
    await act(async () => { change('1y'); });
    expect(confirmation()).toBeNull();
    fireEvent.click(view.getByRole('button', { name: 'Clear history' }));
    await act(async () => { change('all'); });
    expect(view.queryByRole('button', { name: 'Delete' })).toBeNull();
    expect(confirmation()).toBeNull();
    expect(view.onPatchSettings).not.toHaveBeenCalled();
    expect(tauri.invoke).not.toHaveBeenCalledWith('clear_usage_history');
  });

  it('ignores a late retention result even when the original setting is restored', async () => {
    let finish!: () => void;
    const old = new Promise<void>(resolve => { finish = resolve; });
    tauri.invoke.mockImplementation(async (name, args) => {
      if (name !== 'preview_usage_history_retention') return null;
      if (args.retention === '3m') await old;
      return { ...storage, deleteRecords: args.retention === '6m' ? 8 : 12 };
    });
    const view = await mount();
    await act(async () => { view.page('settingsPageHistory'); });
    const choose = (value: string) => fireEvent.change(view.getByRole('combobox', { name: 'Keep history' }), { target: { value } });
    choose('3m');
    for (const historyRetention of ['1y', 'all'] as const) {
      await act(async () => {
        view.rerender(<SettingsView settings={{ ...DEFAULT_SETTINGS, historyRetention }} onPatchSettings={view.onPatchSettings} />);
      });
    }
    await act(async () => { choose('6m'); });
    await act(async () => { finish(); });
    const confirmation = view.getByRole('group', { name: 'Confirm history retention' });
    expect(confirmation.textContent).toContain('8 readings');
    fireEvent.click(within(confirmation).getByRole('button', { name: 'Delete older history' }));
    expect(view.onPatchSettings.mock.calls).toEqual([[{ historyRetention: '6m' }]]);
  });

  it('only rechecks disk usage for a retention change or a completed clear', async () => {
    const view = await mount();
    view.page('settingsPageHistory');
    const previews = () => tauri.invoke.mock.calls.filter(([name]) => name === 'preview_usage_history_retention').length;
    expect(previews()).toBe(1);
    view.rerender(<SettingsView settings={{ ...DEFAULT_SETTINGS, historyShowUsed: true }} onPatchSettings={view.onPatchSettings} />);
    expect(previews()).toBe(1);
    view.rerender(<SettingsView settings={{ ...DEFAULT_SETTINGS, historyRetention: '3m' }} onPatchSettings={view.onPatchSettings} />);
    expect(previews()).toBe(2);
    const block = within(view.container.querySelector('[data-usage-history-settings]') as HTMLElement);
    for (const count of [2, 3]) {
      fireEvent.click(block.getByRole('button', { name: 'Clear history' }));
      expect(previews()).toBe(count);
      await act(async () => { fireEvent.click(block.getByRole('button', { name: 'Delete' })); });
      expect(previews()).toBe(count + 1);
    }
  });

  it('reports preserved damaged lines and keeps partial clear failures separate from cleanup retries', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    tauri.invoke.mockImplementation(async command => {
      if (command === 'preview_usage_history_retention') return { ...storage, damagedLines: 2 };
      if (command === 'clear_usage_history') throw new Error('locked');
      return null;
    });
    const view = await mount();
    await act(async () => { view.page('settingsPageHistory'); });
    expect(view.getByText(/Unreadable lines preserved/).textContent).toContain('2');
    fireEvent.click(view.getByRole('button', { name: 'Clear history' }));
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Delete' })); });
    expect(view.getByText(/Some files may have been deleted/)).toBeTruthy();
    expect(view.queryByRole('button', { name: 'Retry cleanup' })).toBeNull();
    fireEvent.click(view.getByRole('button', { name: 'Clear history' }));
    fireEvent.click(view.getByRole('button', { name: 'Cancel' }));
    expect(tauri.invoke.mock.calls.filter(([command]) => command === 'clear_usage_history')).toHaveLength(1);
  });

  it('toggles recording, opens the history window and clears only after confirmation', async () => {
    const view = await mount();
    view.page('settingsPageHistory');
    const block = within(view.container.querySelector('[data-usage-history-settings]') as HTMLElement);
    const toggle = block.getByRole('checkbox', { name: 'Record usage history' }) as HTMLInputElement;
    expect(toggle.checked).toBe(true);
    fireEvent.click(toggle);
    expect(view.onPatchSettings).toHaveBeenCalledWith({ recordUsageHistory: false });

    fireEvent.click(block.getByRole('button', { name: 'Open usage history' }));
    expect(tauri.invoke).toHaveBeenCalledWith('open_history_window');

    fireEvent.click(block.getByRole('button', { name: 'Clear history' }));
    expect(tauri.invoke).not.toHaveBeenCalledWith('clear_usage_history');
    fireEvent.click(block.getByRole('button', { name: 'Cancel' }));
    expect(tauri.invoke).not.toHaveBeenCalledWith('clear_usage_history');

    fireEvent.click(block.getByRole('button', { name: 'Clear history' }));
    await act(async () => { fireEvent.click(block.getByRole('button', { name: 'Delete' })); });
    expect(tauri.invoke).toHaveBeenCalledWith('clear_usage_history');
    expect(block.getByRole('status').textContent).toBe('Usage history cleared.');
  });

  it('chooses what the history timeline shows', async () => {
    const view = await mount();
    view.page('settingsPageHistory');
    const shows = view.getByRole('combobox', { name: 'Display mode' }) as HTMLSelectElement;
    expect(shows.value).toBe('remaining');
    expect(view.getByRole('button', { name: 'Open usage history' })).toBeTruthy();
    expect(view.queryByRole('heading', { name: 'Timeline' })).toBeNull();
    fireEvent.change(shows, { target: { value: 'used' } });
    expect(view.onPatchSettings).toHaveBeenCalledWith({ historyShowUsed: true });
  });

  it('previews a shorter retention period before deleting old readings', async () => {
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'preview_usage_history_retention') return {
        asOf: 1_800_000_100, totalBytes: 5000, firstAt: 1_700_000_000, lastAt: 1_800_000_000,
        deleteBytesEstimate: 1250, deleteRecords: 12, deleteBefore: 1_790_000_000, cleanupError: null,
      };
      return null;
    });
    const view = await mount();
    view.page('settingsPageHistory');
    const retention = view.getByRole('combobox', { name: 'Keep history' }) as HTMLSelectElement;
    expect(retention.value).toBe('all');
    await act(async () => { fireEvent.change(retention, { target: { value: '3m' } }); });
    const confirm = view.getByRole('group', { name: 'Confirm history retention' });
    expect(confirm.textContent).toContain('12 readings');
    expect(view.onPatchSettings).not.toHaveBeenCalledWith({ historyRetention: '3m' });
    fireEvent.click(within(confirm).getByRole('button', { name: 'Cancel' }));
    expect(view.onPatchSettings).not.toHaveBeenCalledWith({ historyRetention: '3m' });
    await act(async () => { fireEvent.change(retention, { target: { value: '3m' } }); });
    fireEvent.click(within(view.getByRole('group', { name: 'Confirm history retention' })).getByRole('button', { name: 'Delete older history' }));
    expect(view.onPatchSettings).toHaveBeenCalledWith({ historyRetention: '3m' });
  });
});

describe('Claude Code sign-in', () => {
  const claudeStatus = (signIn: { kind: 'expired' | 'expiring'; expiresAt: number | null } | null, readFailure: string | null) => ({
    statusLine: true, hooks: true, bridgeAvailable: true, settingsPath: 'C:/Users/me/.claude/settings.json',
    snapshotCapturedAt: 1_800_000_000, claudeVersion: '2.1.316', blockedCount: 0, lastBlockedAt: null, error: null,
    readFailure, readHttpStatus: null, signIn,
  });
  const mountWith = async (signIn: { kind: 'expired' | 'expiring'; expiresAt: number | null } | null, readFailure: string | null) => {
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_notification_status') return 'enabled';
      if (command === 'claude_connection_status') return claudeStatus(signIn, readFailure);
      if (command === 'get_monitor_snapshots') return [{ provider: 'claude', sourceKey: 'claude', sourceGeneration: 0, revision: 1,
        monitorEnabled: true, available: true, health: signIn?.kind === 'expired' ? 'signInExpired' : 'current', error: null, usage: null, signIn }];
      return null;
    });
    const view = await mount({ claudeLivePolling: true });
    const panel = view.panel('claude');
    await act(async () => {});
    return panel;
  };

  it('says the login expired and to run /login, with its end date when recorded', async () => {
    const at = 1_800_000_000;
    const panel = await mountWith({ kind: 'expired', expiresAt: at }, 'authentication');
    expect(panel.getByText('Claude Code sign-in expired; run /login in a terminal. The last reading is retained')).toBeTruthy();
    expect(panel.getByRole('alert').textContent).toBe(`Claude Code's terminal sign-in expired at ${new Date(at * 1000).toLocaleString('en-US')} and can no longer renew. Run claude in a terminal and type /login. Until then the overlay keeps the last stored reading.`);
  });

  it('names a refused login without a date', async () => {
    const panel = await mountWith({ kind: 'expired', expiresAt: null }, 'authentication');
    expect(panel.getByRole('alert').textContent).toContain("Claude Code's terminal sign-in can no longer renew.");
  });

  it('warns ahead of the end date while reads still succeed', async () => {
    const at = 1_800_100_000;
    const panel = await mountWith({ kind: 'expiring', expiresAt: at }, null);
    expect(panel.getByText('Quota is up to date')).toBeTruthy();
    expect(panel.getByRole('alert').textContent).toBe(`Claude Code's terminal sign-in stops renewing at ${new Date(at * 1000).toLocaleString('en-US')}. Run /login in a terminal before then to keep live readings.`);
  });

  it('keeps the setup message when no login is stored', async () => {
    const panel = await mountWith(null, 'authentication');
    expect(panel.getByRole('alert').textContent).toContain('No usable terminal login.');
  });

  const mountLogin = async (signInResult: (args: { finished: { onmessage: (signedIn: boolean) => void } }) => unknown) => {
    const state = { signIn: { kind: 'expired', expiresAt: null } as { kind: 'expired' | 'expiring'; expiresAt: number | null } | null };
    const readStatus = vi.fn(async () => claudeStatus(state.signIn, state.signIn ? 'authentication' : null));
    tauri.invoke.mockImplementation(async (command: string, args) => {
      if (command === 'get_notification_status') return 'enabled';
      if (command === 'claude_connection_status') return readStatus();
      if (command === 'sign_in_claude_cli') return signInResult(args);
      return null;
    });
    const view = await mount({ claudeLivePolling: true });
    view.panel('claude');
    await act(async () => {});
    return { view, state, readStatus };
  };
  const loginButton = (panel: ReturnType<typeof within>) => panel.queryByRole('button', { name: 'Open sign-in window' }) as HTMLButtonElement | null;

  it('opens claude auth login in one click and reads Claude again when the window closes', async () => {
    let finish: (signedIn: boolean) => void = () => {};
    const { view, state, readStatus } = await mountLogin(args => { finish = args.finished.onmessage; return null; });
    let panel = view.panel('claude');
    await act(async () => { fireEvent.click(loginButton(panel)!); });
    expect(tauri.invoke).toHaveBeenCalledWith('sign_in_claude_cli', { finished: expect.anything() });
    expect(panel.getByText(/Finish signing in in the Claude Code window and your browser/)).toBeTruthy();
    expect(loginButton(panel)!.disabled).toBe(true);
    // Switching provider pages keeps the open window's state.
    view.panel('codex');
    panel = view.panel('claude');
    await act(async () => {});
    expect(panel.getByText(/Finish signing in in the Claude Code window and your browser/)).toBeTruthy();
    expect(loginButton(panel)!.disabled).toBe(true);
    const reads = readStatus.mock.calls.length;
    state.signIn = null;
    await act(async () => { finish(true); });
    expect(readStatus.mock.calls.length).toBeGreaterThan(reads);
    expect(panel.getByText('Signed in to Claude Code. Live readings resume.')).toBeTruthy();
    expect(panel.queryByText(/can no longer renew/)).toBeNull();
    expect(loginButton(panel)).toBeNull();
    expect(tauri.invoke.mock.calls.filter(([command]) => command === 'sign_in_claude_cli')).toHaveLength(1);
  });

  it('says so when the window closed without a login, and offers it again', async () => {
    let finish: (signedIn: boolean) => void = () => {};
    const { view } = await mountLogin(args => { finish = args.finished.onmessage; return null; });
    const panel = view.panel('claude');
    await act(async () => { fireEvent.click(loginButton(panel)!); });
    await act(async () => { finish(false); });
    expect(panel.getByText(/Claude Code is still not signed in\. If the window closed with an error, run claude auth login/)).toBeTruthy();
    expect(panel.getByText(/can no longer renew/)).toBeTruthy();
    expect(loginButton(panel)!.disabled).toBe(false);
  });

  it.each([
    ['missing', 'Claude Code was not found. Install it, or run claude auth login in a terminal.'],
    ['busy', 'A sign-in window is already open.'],
    ['notAllowed', 'The sign-in window did not open. Run claude auth login in a terminal.'],
  ])('explains a %s failure and lets the person retry', async (failure, text) => {
    const { view } = await mountLogin(() => Promise.reject(failure));
    const panel = view.panel('claude');
    await act(async () => { fireEvent.click(loginButton(panel)!); });
    expect(panel.getByText(text).getAttribute('role')).toBe('alert');
    expect(loginButton(panel)!.disabled).toBe(false);
  });

  it('offers the sign-in window only while live reading needs a login', async () => {
    expect(loginButton(await mountWith(null, 'authentication'))).toBeTruthy();
    cleanup();
    expect(loginButton(await mountWith({ kind: 'expiring', expiresAt: 1_800_100_000 }, null))).toBeTruthy();
    cleanup();
    expect(loginButton(await mountWith(null, null))).toBeNull();
    cleanup();
    expect(loginButton(await mountWith(null, 'transport'))).toBeNull();
    cleanup();
    tauri.invoke.mockImplementation(async (command: string) => command === 'claude_connection_status'
      ? claudeStatus({ kind: 'expired', expiresAt: null }, 'authentication') : null);
    const view = await mount({ claudeLivePolling: false });
    const panel = view.panel('claude');
    await act(async () => {});
    expect(loginButton(panel)).toBeNull();
    expect(tauri.invoke).not.toHaveBeenCalledWith('sign_in_claude_cli', expect.anything());
  });
});

describe('weekly activation persistence', () => {
  it.each(['codex', 'dsh'] as const)('does not retry a failed %s enable after choosing its alternative', async first => {
    const second = first === 'codex' ? 'dsh' : 'codex';
    const writes: string[] = [];
    const enabled = 'Activate after the next confirmed weekly rollover';
    let saved = '';
    tauri.invoke.mockImplementation(async (command: string, args?: { provider: string }) => {
      const provider = args?.provider;
      if (command === 'configure_weekly_activation') {
        writes.push(provider!);
        if (writes.length === 1) throw 'storageUnavailable';
        saved = provider!;
      }
      if (command === 'weekly_activation_status' || command === 'configure_weekly_activation') {
        return { preferences: { enabled: saved === provider, model: '', target: null }, session: null, last: null };
      }
      return null;
    });
    const drain = { current: null as ((retry: boolean) => Promise<boolean>) | null };
    const view = render(<SettingsView settings={DEFAULT_SETTINGS} onPatchSettings={vi.fn()} settingsDrain={drain} />);
    for (const provider of [first, second]) {
      fireEvent.click(view.getByRole('tab', { name: i18n.t(provider === 'codex' ? 'providerCodex' : 'providerDsh') }));
      await act(async () => {});
      await act(async () => { fireEvent.click(view.getByRole('checkbox', { name: enabled })); });
      if (provider === first) expect(view.getByText(/Changes not saved/)).toBeTruthy();
    }
    await act(async () => { expect(await drain.current!(true)).toBe(true); });
    expect(writes).toEqual([first, second]);
    expect(saved).toBe(second);
  });

  it.each([
    ['codex', 'retry'], ['codex', 'discard'], ['dsh', 'retry'], ['dsh', 'discard'],
  ])('protects a pending and failed %s disable until %s', async (provider, resolution) => {
    let saved = { enabled: true, model: '', target: null };
    const status = () => ({ preferences: saved, session: null, last: null });
    let rejectDisable!: (error: string) => void;
    let attempts = 0;
    tauri.invoke.mockImplementation(async (command: string, args?: { provider: string; preferences: typeof saved; model: string }) => {
      if (command === 'weekly_activation_status' && args?.provider === provider) return status();
      if (command === 'dsh_connection_status') return verifiedDsh;
      if (command === 'weekly_activation_models') return [{ id: 'new-model', label: 'New model', efforts: [] }];
      if (command === 'configure_weekly_activation') {
        if (++attempts === 1) return new Promise((_, reject) => { rejectDisable = reject; });
        saved = args!.preferences;
        return status();
      }
      if (command === 'set_local_weekly_model') {
        saved = { ...saved, model: args!.model };
        return status();
      }
      return null;
    });
    const view = await mount(provider === 'dsh' ? { dshInstanceId: 'one', dshAccountId: 'a' } : {});
    const panel = view.panel(provider);
    await act(async () => {});
    await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Load available models' })); });
    const enabled = panel.getByRole('checkbox', { name: 'Activate after the next confirmed weekly rollover' }) as HTMLInputElement;
    const model = panel.getByRole('combobox', { name: 'Model' }) as HTMLSelectElement;
    const changeModel = () => act(async () => { fireEvent.change(model, { target: { value: 'new-model' } }); });
    const close = tauri.onCloseRequested.mock.calls.at(-1)![0];

    await act(async () => { fireEvent.click(enabled); });
    expect(model.disabled).toBe(true);
    await changeModel();
    await act(async () => { rejectDisable('storageUnavailable'); });
    expect(model.disabled).toBe(true);
    await changeModel();
    expect(enabled.checked).toBe(false);
    expect(panel.getByText(/Changes not saved/)).toBeTruthy();
    expect(panel.getByText('The last confirmed rule is still active:')).toBeTruthy();
    expect(tauri.invoke.mock.calls.some(([name]) => name === 'set_local_weekly_model')).toBe(false);
    await act(async () => { await close({ preventDefault: vi.fn() }); });
    expect(tauri.hide).not.toHaveBeenCalled();

    const name = resolution === 'retry' ? 'Retry saving' : i18n.t('weeklyActivation.discard');
    await act(async () => { fireEvent.click(panel.getByRole('button', { name })); });
    expect(attempts).toBe(resolution === 'retry' ? 2 : 1);
    expect(model.disabled).toBe(false);
    expect(panel.queryByText(/Changes not saved/)).toBeNull();
    await changeModel();
    expect(tauri.invoke).toHaveBeenCalledWith('set_local_weekly_model', { provider, model: 'new-model' });
    expect(saved).toEqual({ enabled: resolution === 'discard', model: 'new-model', target: null });
    await act(async () => { await close({ preventDefault: vi.fn() }); });
    expect(tauri.hide).toHaveBeenCalledOnce();
  });

  it('writes on toggle, then preserves the newly selected model when immediately disabled and reopened', async () => {
    let saved = { enabled: false, model: '', target: null };
    const writes: Array<typeof saved> = [];
    const status = () => ({ preferences: saved, last: null, session: null });
    tauri.invoke.mockImplementation(async (command: string, args?: { preferences: typeof saved; model: string }) => {
      if (command === 'weekly_activation_status') return status();
      if (command === 'weekly_activation_models') return [{ id: 'new-model', label: 'New model', efforts: [] }];
      if (command === 'configure_weekly_activation' || command === 'set_local_weekly_model') {
        saved = command === 'configure_weekly_activation' ? args!.preferences : { ...saved, model: args!.model };
        writes.push(saved);
        return status();
      }
      return null;
    });
    const view = await mount();
    const panel = view.panel('codex');
    const enabled = () => panel.getByRole('checkbox', { name: 'Activate after the next confirmed weekly rollover' });
    await act(async () => {});
    await act(async () => { fireEvent.click(enabled()); });
    expect(writes).toEqual([{ enabled: true, model: '', target: null }]);
    await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Load available models' })); });
    await act(async () => {
      fireEvent.change(panel.getByRole('combobox', { name: 'Model' }), { target: { value: 'new-model' } });
      fireEvent.click(enabled());
      view.page('settingsPageGeneral');
    });
    const reopened = view.panel('codex');
    await act(async () => {});
    expect(writes.at(-1)).toEqual({ enabled: false, model: 'new-model', target: null });
    expect((reopened.getByRole('combobox', { name: 'Model' }) as HTMLSelectElement).value).toBe('new-model');
  });

  it('does not re-enable Codex when editing its model from a snapshot older than a DSH enable', async () => {
    type Prefs = import('../hooks/useWeeklyActivationEditor').WeeklyPreferences;
    type Local = 'codex' | 'dsh';
    const saved: Record<Local, Prefs> = {
      codex: { enabled: true, model: '', target: null }, dsh: { enabled: false, model: '', target: null },
    };
    const status = (provider: Local) => ({ preferences: saved[provider], last: null, session: null });
    const initialCodex = status('codex');
    let holdCodexReads = false;
    tauri.invoke.mockImplementation(async (command: string, args?: { provider: Local; preferences: Prefs; model: string }) => {
      const provider = args?.provider ?? 'codex';
      if (command === 'weekly_activation_status') return holdCodexReads && provider === 'codex' ? initialCodex : status(provider);
      if (command === 'weekly_activation_models') return [{ id: 'new-model', label: 'New model', efforts: [] }];
      if (command === 'configure_weekly_activation') {
        saved[provider] = args!.preferences;
        const other = provider === 'codex' ? 'dsh' : 'codex';
        if (saved[provider].enabled) saved[other] = { ...saved[other], enabled: false };
        return status(provider);
      }
      if (command === 'set_local_weekly_model') {
        saved[provider] = { ...saved[provider], model: args!.model };
        return status(provider);
      }
      return null;
    });
    const view = await mount();
    view.panel('codex');
    await act(async () => {});
    holdCodexReads = true;
    const dsh = view.panel('dsh');
    await act(async () => {});
    await act(async () => { fireEvent.click(dsh.getByRole('checkbox', { name: 'Activate after the next confirmed weekly rollover' })); });
    expect(saved.dsh.enabled).toBe(true);
    const codex = view.panel('codex');
    await act(async () => { fireEvent.click(codex.getByRole('button', { name: 'Load available models' })); });
    await act(async () => {
      fireEvent.change(codex.getByRole('combobox', { name: 'Model' }), { target: { value: 'new-model' } });
    });
    expect(saved.codex).toEqual({ enabled: false, model: 'new-model', target: null });
    expect(saved.dsh.enabled).toBe(true);
  });

  it('drains new edits in another source before hiding a settings window already waiting for a write', async () => {
    type Prefs = import('../hooks/useWeeklyActivationEditor').WeeklyPreferences;
    const target = { workspace: 'C:\\Project', session: '', message: '', effort: '' };
    let finishAntigravity = () => {};
    let finishCodex = () => {};
    const agDisk = new Promise<void>(resolve => { finishAntigravity = resolve; });
    const codexDisk = new Promise<void>(resolve => { finishCodex = resolve; });
    tauri.invoke.mockImplementation(async (command: string, args?: { provider: string; preferences: Prefs }) => {
      if (command === 'weekly_activation_status') return {
        preferences: { enabled: false, model: '', target: args?.provider === 'antigravity' ? target : null },
        last: null, session: null,
      };
      if (command === 'configure_weekly_activation') {
        await (args?.provider === 'antigravity' ? agDisk : codexDisk);
        return { preferences: args!.preferences, last: null, session: null };
      }
      return null;
    });
    const view = await mount();
    const ag = view.panel('antigravity');
    await act(async () => {});
    const message = ag.getByRole('textbox', { name: 'Message' });
    let closing: Promise<void> | undefined;
    await act(async () => {
      message.focus();
      fireEvent.change(message, { target: { value: 'completed input' } });
      closing = tauri.onCloseRequested.mock.calls.at(-1)![0]({ preventDefault: vi.fn() });
    });
    const codex = view.panel('codex');
    await act(async () => {});
    await act(async () => { fireEvent.click(codex.getByRole('checkbox', { name: 'Activate after the next confirmed weekly rollover' })); });
    await act(async () => { finishAntigravity(); });
    const hiddenBeforeSecondWrite = tauri.hide.mock.calls.length;
    await act(async () => { finishCodex(); await closing; });
    expect(hiddenBeforeSecondWrite).toBe(0);
    expect(tauri.hide).toHaveBeenCalledOnce();
  });

  it('persists a partial Antigravity workspace and waits for final IME text before native close', async () => {
    vi.useFakeTimers();
    try {
      const workspace = 'C:\\Projects\\First';
      let saved: import('../hooks/useWeeklyActivationEditor').WeeklyPreferences = { enabled: false, model: '', target: null };
      let finish = () => {};
      const disk = new Promise<void>(resolve => { finish = resolve; });
      const writes: Array<typeof saved> = [];
      const status = () => ({ preferences: saved, session: null, last: null });
      tauri.invoke.mockImplementation(async (command: string, args?: { preferences: typeof saved }) => {
        if (command === 'weekly_activation_status') return status();
        if (command === 'list_antigravity_workspaces') return { notices: ['cliKnownSessions'], groups: [
          { id: 'cli:test', kind: 'cliDirectory', label: null, paths: [workspace], host: null,
            sessions: [{ threadId: 'test-session', hostId: null, title: null, status: null, targetWorkspace: workspace }] },
        ] };
        if (command === 'configure_weekly_activation') {
          writes.push(args!.preferences);
          if (args!.preferences.target?.message) await disk;
          saved = args!.preferences;
          return status();
        }
        return null;
      });
      const view = await mount();
      let panel = view.panel('antigravity');
      await act(async () => {});
      const picker = within(panel.getByRole('group', { name: 'Choose workspace' }));
      await act(async () => { fireEvent.click(picker.getByRole('button', { name: 'View workspaces and sessions' })); });
      expect(writes).toHaveLength(0);
      await act(async () => { fireEvent.click(picker.getByText(/Use workspace/)); });
      expect(saved).toEqual({ enabled: false, model: '', target: { workspace, session: '', message: '', effort: '' } });
      act(() => { view.page('settingsPageGeneral'); });
      panel = view.panel('antigravity');
      expect(panel.getByText(workspace)).toBeTruthy();
      const message = panel.getByRole('textbox', { name: 'Message' });
      act(() => { message.focus(); fireEvent.compositionStart(message); fireEvent.change(message, { target: { value: 'ni' } }); });
      await act(async () => { await vi.advanceTimersByTimeAsync(350); });
      expect(writes).toHaveLength(1);
      const preventDefault = vi.fn();
      let closing: Promise<void> | undefined;
      await act(async () => {
        fireEvent.change(message, { target: { value: '你好' } });
        fireEvent.compositionEnd(message, { data: '你好' });
        closing = tauri.onCloseRequested.mock.calls.at(-1)![0]({ preventDefault });
      });
      expect(preventDefault).toHaveBeenCalledOnce();
      expect(writes.at(-1)?.target?.message).toBe('你好');
      expect(tauri.hide).not.toHaveBeenCalled();
      await act(async () => { finish(); await closing; });
      expect(saved.target?.message).toBe('你好');
      expect(tauri.hide).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it('keeps failed edits separate from the active rule and ignores an older validation response', async () => {
    type Prefs = import('../hooks/useWeeklyActivationEditor').WeeklyPreferences;
    let saved: Prefs = { enabled: true, model: '', target: { workspace: 'C:\\Project', session: 'thread-id', message: 'confirmed', effort: '' } };
    const status = (preferences = saved) => ({ preferences, session: null, last: null });
    let finish = (_value: ReturnType<typeof status>) => {};
    const older = new Promise<ReturnType<typeof status>>(resolve => { finish = resolve; });
    let rejectWrite = false;
    tauri.invoke.mockImplementation(async (command: string, args?: { preferences: Prefs }) => {
      if (command === 'weekly_activation_status') return status();
      if (command === 'configure_weekly_activation') {
        if (rejectWrite) throw 'storageUnavailable';
        if (args!.preferences.enabled) return older;
        saved = args!.preferences;
        return status();
      }
      return null;
    });
    const view = await mount();
    const panel = view.panel('antigravity');
    await act(async () => {});
    const message = panel.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement;
    const enabled = panel.getByRole('checkbox', { name: 'Activate after the next confirmed weekly rollover' }) as HTMLInputElement;
    await act(async () => { fireEvent.change(message, { target: { value: 'updated' } }); fireEvent.blur(message); });
    rejectWrite = true;
    await act(async () => { fireEvent.click(enabled); });
    expect(enabled.checked).toBe(false);
    expect(message.value).toBe('updated');
    expect(panel.getByText('The last confirmed rule is still active:')).toBeTruthy();
    const onClose = tauri.onCloseRequested.mock.calls.at(-1)![0];
    await act(async () => { await onClose({ preventDefault: vi.fn() }); });
    expect(tauri.hide).not.toHaveBeenCalled();
    rejectWrite = false;
    await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Retry saving' })); });
    await act(async () => { finish(status({ ...saved, enabled: true })); });
    expect(enabled.checked).toBe(false);
    expect(saved.target?.message).toBe('updated');
    expect(panel.queryByText(/Changes not saved/)).toBeNull();
  });
});

describe('weekly activation receipts', () => {
  it.each(['zh-CN', 'zh-Hant', 'en-US', 'ru-RU'])('uses the chosen app locale for storage, deletion and receipts (%s)', async language => {
    const recordedAt = 1_800_000_100;
    const storage = { asOf: recordedAt, totalBytes: 1234567, firstAt: 1_700_000_000, lastAt: recordedAt,
      deleteBytesEstimate: 12345, deleteRecords: 12, deleteBefore: 1_790_000_000, cleanupError: null };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'preview_usage_history_retention') return storage;
      if (command === 'weekly_activation_status') return {
        preferences: { enabled: true, model: '', target: null }, session: null,
        last: { status: 'unknown', model: 'gemini', effort: 'low', requestId: 'original', recordedAt },
      };
      return null;
    });
    await i18n.changeLanguage(language);
    const view = await mount({ language });
    await act(async () => { view.page('settingsPageHistory'); });
    const date = new Date(recordedAt * 1000).toLocaleString(language);
    expect(view.container.textContent).toContain(date);
    expect(view.container.textContent).toContain(storage.totalBytes.toLocaleString(language));
    const retention = view.container.querySelector('select:has(option[value="3m"])')!;
    await act(async () => { fireEvent.change(retention, { target: { value: '3m' } }); });
    const confirmation = view.getByRole('group', { name: i18n.t('historyRetentionConfirmTitle') });
    expect(confirmation.textContent).toContain(storage.deleteBytesEstimate.toLocaleString(language));
    expect(confirmation.textContent).toContain(new Date(storage.deleteBefore * 1000).toLocaleString(language));
    view.panel('antigravity');
    await act(async () => {});
    expect(view.container.textContent).toContain(date);
  });

  it.each([false, undefined])('withholds replay for changed or legacy receipts (match=%s)', async retryMatches => {
    const status = {
      preferences: { enabled: true, model: '', target: null }, session: null, retryMatches,
      last: { status: 'unknown', model: 'gemini', effort: 'low', requestId: 'original', recordedAt: 0 },
    };
    tauri.invoke.mockImplementation(async (command: string) => command === 'weekly_activation_status' ? status : null);
    const view = await mount();
    const panel = view.panel('antigravity');
    await act(async () => {});
    expect(panel.getByText(i18n.t('weeklyActivation.retryChanged'))).toBeTruthy();
    expect(panel.queryByRole('button', { name: 'Review manual retry' })).toBeNull();
    expect(panel.queryByRole('button', { name: 'Send again' })).toBeNull();
  });

  it.each(['unavailable', 'modelUnavailable'])('rechecks an unsent %s receipt with its own target and time', async failure => {
    tauri.invoke.mockImplementation(async (command: string) => command === 'weekly_activation_status' ? {
      preferences: { enabled: true, model: '', target: null }, session: null, retryMatches: true,
      accountTag: 'ac539ca1', verifiedTarget: { pool: 'gemini', model: 'gemini', effort: 'low' },
      last: { status: failure, model: '', effort: '', requestId: 'receipt', detectedAt: 1000,
        recordedAt: 1010, targetHint: '#abcs1234 · …12345678' },
    } : null);
    const view = await mount();
    const panel = view.panel('antigravity');
    await act(async () => {});
    expect(panel.getByText(/Account #ac539ca1/)).toBeTruthy();
    expect(panel.getByText(/…12345678/)).toBeTruthy();
    expect(panel.getByText(/Detected /)).toBeTruthy();
    expect(panel.getByText(/Recorded /)).toBeTruthy();
    expect(panel.queryByRole('button', { name: 'Send again' })).toBeNull();
    await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Recheck and send' })); });
    expect(tauri.invoke).toHaveBeenCalledWith('retry_antigravity_weekly_activation', { requestId: 'receipt' });
  });

  it('explains a changed model variant rejected after confirmation', async () => {
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'weekly_activation_status') return {
        preferences: { enabled: true, model: '', target: null }, session: null, retryMatches: true,
        last: { status: 'unknown', model: 'gemini', effort: 'low', requestId: 'original', recordedAt: 0 },
      };
      if (command === 'retry_antigravity_weekly_activation') throw 'retryChanged';
      return null;
    });
    const view = await mount();
    const panel = view.panel('antigravity');
    await act(async () => {});
    fireEvent.click(panel.getByRole('button', { name: 'Review manual retry' }));
    await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Send again' })); });
    expect(panel.getByText(i18n.t('weeklyActivation.retryChanged'))).toBeTruthy();
    expect(panel.queryByRole('button', { name: 'Send again' })).toBeNull();
  });

  it('does not let the confirmation for request A authorize request B', async () => {
    vi.useFakeTimers();
    try {
      let requestId = 'request-a';
      const status = () => ({
        preferences: { enabled: true, model: '', target: null }, session: null, retryMatches: true,
        last: { status: 'unknown', model: '', effort: '', requestId, recordedAt: 0 },
      });
      tauri.invoke.mockImplementation(async (command: string) => command === 'weekly_activation_status' ? status() : null);
      const view = await mount();
      const panel = view.panel('antigravity');
      await act(async () => {});
      const open = () => fireEvent.click(panel.getByRole('button', { name: 'Review manual retry' }));
      act(open);
      expect(panel.getByRole('button', { name: 'Send again' })).toBeTruthy();
      requestId = 'request-b';
      await act(async () => { await vi.advanceTimersByTimeAsync(4000); });
      expect(panel.queryByRole('button', { name: 'Send again' })).toBeNull();
      expect(tauri.invoke.mock.calls.filter(([name]) => name === 'retry_antigravity_weekly_activation')).toEqual([]);
      act(open);
      await act(async () => { fireEvent.click(panel.getByRole('button', { name: 'Send again' })); });
      expect(tauri.invoke).toHaveBeenCalledWith('retry_antigravity_weekly_activation', { requestId: 'request-b' });
    } finally {
      vi.useRealTimers();
    }
  });

  it('clears a recovered read error without clearing a failed write', async () => {
    vi.useFakeTimers();
    try {
      let failRead = true;
      tauri.invoke.mockImplementation(async (command: string) => {
        if (command === 'weekly_activation_status') {
          if (failRead) throw 'storageUnavailable';
          return { preferences: { enabled: false, model: '', target: null }, session: null, last: null };
        }
        if (command === 'configure_weekly_activation') throw 'storageUnavailable';
        return null;
      });
      const view = await mount();
      const panel = view.panel('codex');
      await act(async () => {});
      expect(panel.getByText('Activation settings could not be loaded or saved.')).toBeTruthy();
      failRead = false;
      await act(async () => { await vi.advanceTimersByTimeAsync(4000); });
      expect(panel.queryByText('Activation settings could not be loaded or saved.')).toBeNull();
      await act(async () => { fireEvent.click(panel.getByRole('checkbox', { name: 'Activate after the next confirmed weekly rollover' })); });
      await act(async () => { await vi.advanceTimersByTimeAsync(4000); });
      expect(panel.getByText(/Changes not saved/)).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('weekly window evidence', () => {
  it.each([false, true])('displays the verified rollover for its observed source (early: %s)', async (early) => {
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_monitor_snapshots') return [{
        provider: 'codex', sourceKey: 'codex', sourceGeneration: 0, revision: 1,
        monitorEnabled: true, available: true, health: 'current', error: null, usage: null,
        weeklyWindowEvidence: { pool: 'codex', early, priorEndedAt: 1_800_000_000, newEndsAt: 1_800_604_800, observedAt: 1_800_000_020 },
      }];
      return null;
    });
    const view = await mount();
    const panel = view.panel('codex');
    const evidence = panel.getByRole('group', { name: 'Weekly window rollover observed' });
    expect(evidence.textContent).toContain('New window ends');
    expect(evidence.textContent).toContain(early ? 'Early reset first observed' : 'Previous window ended');
    expect(view.panel('claude').queryByText('Weekly window rollover observed')).toBeNull();
  });

  it('browses Codex projects, duplicate labels, empty and no-project groups without changing settings', async () => {
    const workspace = 'D:\\source\\project';
    const session = {
      threadId: '4a55300d-ab0a-4651-a6d0-61f56a7d756b',
      hostId: 'host-one', title: 'Working session', status: 'idle',
    };
    const inspect = vi.fn()
      .mockResolvedValueOnce({ notices: [], groups: [
        { id: 'p1', kind: 'codexProject', label: 'Duplicate', paths: [workspace], host: 'Local', sessions: [session] },
        { id: 'p2', kind: 'codexProject', label: 'Duplicate', paths: ['Other'], host: 'Remote', sessions: [] },
        { id: 'p3', kind: 'noProject', label: null, paths: [], host: 'Local', sessions: [{ ...session, title: 'Independent' }] },
      ] })
      .mockRejectedValueOnce('bridgeUnavailable');
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'list_codex_workspaces') return inspect();
      return null;
    });
    const view = await mount();
    const panel = view.panel('codex');
    expect(inspect).not.toHaveBeenCalled();
    const click = (name: string) => act(async () => { fireEvent.click(panel.getByRole('button', { name })); });
    await click('View workspaces and sessions');
    expect(panel.getAllByText('Duplicate')).toHaveLength(2);
    expect(panel.getByText(workspace)).toBeTruthy();
    expect(panel.getByText('No sessions in this workspace.')).toBeTruthy();
    expect(panel.getByText('No project')).toBeTruthy();
    expect(panel.getByText('Independent')).toBeTruthy();
    expect(panel.getByText('Working session')).toBeTruthy();
    expect(panel.getAllByText('Idle · host-one · 6a7d756b')).toHaveLength(2);
    expect(panel.queryByText(session.threadId)).toBeNull();
    expect(panel.getByText(/Browsing does not open/)).toBeTruthy();
    await click('Refresh workspaces and sessions');
    expect(panel.queryByText('Working session')).toBeNull();
    expect(panel.getByRole('alert').textContent).toContain('Could not read the Codex desktop project and session lists.');
    expect(view.onPatchSettings).not.toHaveBeenCalled();
    expect(view.panel('claude').queryByRole('button', { name: 'View workspaces and sessions' })).toBeNull();
  });

  it('distinguishes Antigravity CLI results, desktop-only coverage, and authentication', async () => {
    const workspace = 'D:\\source\\project';
    const desktop = { id: 'desk:1', kind: 'desktopProject', label: 'Desktop-only', paths: [], host: null, sessions: [] };
    const inspect = vi.fn()
      .mockResolvedValueOnce({ notices: ['desktopHistoryNotVerified', 'cliKnownSessions'], groups: [desktop, {
        id: 'cli:1', kind: 'cliDirectory', label: null, paths: [workspace], host: null, sessions: [{
          threadId: 'session-opaque-id', title: 'Saved conversation', hostId: null, status: null, targetWorkspace: workspace,
        }],
      }] })
      .mockResolvedValueOnce({ notices: ['cliEmpty'], groups: [] })
      .mockResolvedValueOnce({ notices: ['authenticationRequired', 'desktopHistoryNotVerified'], groups: [desktop] });
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'list_antigravity_workspaces') return inspect();
      return null;
    });
    const view = await mount({ providerPreferences: {
      ...DEFAULT_SETTINGS.providerPreferences,
      antigravity: { ...DEFAULT_SETTINGS.providerPreferences.antigravity, monitorEnabled: true },
    } });
    const panel = view.panel('antigravity');
    const report = within(panel.getByRole('group', { name: 'Antigravity workspaces and sessions' }));
    expect(inspect).not.toHaveBeenCalled();
    const click = (name: string) => act(async () => { fireEvent.click(report.getByRole('button', { name })); });
    await click('View workspaces and sessions');
    expect(report.getByText('Desktop-only')).toBeTruthy();
    expect(report.getByText(/Desktop and IDE conversation history is not verified/)).toBeTruthy();
    expect(report.getByText('Saved conversation')).toBeTruthy();
    expect(report.getByText('paque-id')).toBeTruthy();
    expect(report.queryByText(/idle|active/i)).toBeNull();
    expect(report.queryByText('session-opaque-id')).toBeNull();
    expect(report.queryByText(/Use workspace/)).toBeNull();
    await click('Refresh workspaces and sessions');
    expect(report.getByText('Antigravity CLI reported no saved sessions.')).toBeTruthy();
    await click('Refresh workspaces and sessions');
    expect(report.getByText(/Sign in to Antigravity CLI/)).toBeTruthy();
    expect(report.getByText('Desktop-only')).toBeTruthy();
    expect(report.queryByText(workspace)).toBeNull();
    expect(view.onPatchSettings).not.toHaveBeenCalled();
    expect(tauri.invoke.mock.calls.some(([command]) => command === 'list_codex_workspaces')).toBe(false);
  });
});

describe('Claude Code cache observations', () => {
  it('asks to enable observation separately and displays recent sessions without their full IDs', async () => {
    const observed = {
      sessionId: '00000000-0000-4000-8000-000000000001',
      capturedAt: 1_800_000_000,
      state: 'warm',
      ttl: '1h',
      expiresAt: 1_800_003_600,
      cacheReadTokens: 30_000,
      cacheWriteTokens: 0,
    };
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'claude_connection_status') {
        return {
          statusLine: true, hooks: true, bridgeAvailable: true,
          snapshotCapturedAt: null, blockedCount: 0, lastBlockedAt: null, error: null,
          cacheObservations: [observed],
        };
      }
      return null;
    });
    const view = await mount();
    const panel = view.panel('claude');
    await act(async () => {});
    const toggle = panel.getByRole('checkbox', { name: 'Observe prompt cache' }) as HTMLInputElement;
    expect(toggle.checked).toBe(false);
    expect(panel.queryByText(/Session …00000001/)).toBeNull();
    fireEvent.click(toggle);
    expect(view.onPatchSettings).toHaveBeenCalledWith({ claudeCacheObservation: true }, false);
    await act(async () => {
      view.rerender(<SettingsView settings={{ ...DEFAULT_SETTINGS, claudeCacheObservation: true }}
        onPatchSettings={view.onPatchSettings} />);
    });
    expect(panel.getByText('Session …00000001 · Warm at last observation')).toBeTruthy();
    expect(panel.getByText('Last response tokens read 30,000, written 0')).toBeTruthy();
    expect(panel.getByText(/Estimated expiry .*\(1 hour\)/)).toBeTruthy();
    expect(panel.queryByText(observed.sessionId)).toBeNull();
  });
});

describe('theme', () => {
  it('follows Windows by default and saves a fixed choice', async () => {
    const view = await mount();
    view.page('settingsPageOverlay');
    const theme = view.getByRole('combobox', { name: 'Theme' }) as HTMLSelectElement;
    expect(theme.value).toBe('system');
    expect([...theme.options].map(option => option.textContent)).toEqual(['Follow Windows', 'Light', 'Dark']);
    expect(theme.hasAttribute('aria-describedby')).toBe(false);
    expect(view.getByRole('option', { name: 'Labels above values' })).toBeTruthy();
    fireEvent.change(theme, { target: { value: 'dark' } });
    expect(view.onPatchSettings).toHaveBeenCalledWith({ theme: 'dark' }, false);

    view.rerender(<SettingsView settings={{ ...DEFAULT_SETTINGS, theme: 'dark' }} onPatchSettings={view.onPatchSettings} />);
    expect(theme.value).toBe('dark');
  });
});

describe('compact settings', () => {
  it.each(['codex', 'dsh'])('adapts %s controls to a weekly-only plan without overwriting preferences', async provider => {
    const snapshot = {
      provider, sourceKey: provider, sourceGeneration: 0, revision: 1, monitorEnabled: true, health: 'current',
      usage: { weeklyOnly: true, weekRemainingPercent: 28, fiveHourRemainingPercent: null, fetchedAt: 100 },
    };
    tauri.invoke.mockImplementation(async (command: string) => command === 'get_monitor_snapshots' ? [snapshot] : null);
    const view = await mount({ providerPreferences: {
      ...DEFAULT_SETTINGS.providerPreferences,
      [provider]: { ...DEFAULT_SETTINGS.providerPreferences?.codex, monitorEnabled: true, quotaDisplayMode: 'fiveHourOnly' },
    } });
    const panel = view.panel(provider);
    const layout = panel.getByRole('combobox', { name: 'Quota display' }) as HTMLSelectElement;
    expect(layout.value).toBe('weeklyOnly');
    expect(layout.disabled).toBe(true);
    expect(panel.queryByRole('slider', { name: '5-hour quota threshold' })).toBeNull();
    expect(panel.queryByText('5-hour quota reset notification')).toBeNull();
    expect(panel.getByRole('slider', { name: 'Weekly quota threshold' })).toBeTruthy();
    await act(async () => {
      tauri.listeners.get('monitor_updated')!({ payload: { ...snapshot, revision: 2, usage: {
        ...snapshot.usage, weeklyOnly: false, fiveHourRemainingPercent: 65, fetchedAt: 200,
      } } });
    });
    expect(layout.value).toBe('fiveHourOnly');
    expect(layout.disabled).toBe(false);
    expect(panel.getByRole('slider', { name: '5-hour quota threshold' })).toBeTruthy();
    expect(view.onPatchSettings).not.toHaveBeenCalled();
  });

  it('offers to rotate through all accounts for DSH only and saves the choice', async () => {
    const view = await mount();
    const toggle = { name: 'Rotate through all accounts' };
    expect(view.panel('codex').queryByRole('checkbox', toggle)).toBeNull();
    const checkbox = view.panel('dsh').getByRole('checkbox', toggle) as HTMLInputElement;
    expect(checkbox.checked).toBe(true);
    fireEvent.click(checkbox);
    expect(view.onPatchSettings).toHaveBeenCalledExactlyOnceWith({ dshShowAllAccounts: false }, false);
  });

  it.each(['zh-CN','zh-Hant','en-US','ru-RU'])('keeps scope and connection side effects visible with details folded in %s', async language => {
    await i18n.changeLanguage(language);
    const view = await mount({ language });
    const local = view.panel('codex');
    expect(local.getByRole('checkbox', { name: i18n.t('autoPauseOnLowQuota') }).getAttribute('aria-describedby')).toBe('codex-guard-hint');
    expect(local.getByText(i18n.t('autoPauseHint')).closest('details')).toBeNull();
    const dsh = view.panel('dsh');
    expect(dsh.getByRole('checkbox', { name: i18n.t('dshPauseOnLowQuota') }).getAttribute('aria-describedby')).toBe('dsh-guard-hint');
    expect(dsh.getByText(i18n.t('dshPauseHint')).closest('details')).toBeNull();
    for (const provider of ['claude', 'antigravity']) {
      const page = view.panel(provider);
      const disclosure = page.getByText(i18n.t('connectionDetails')).closest('details')!;
      expect(disclosure.open).toBe(false);
      expect(page.getByText(i18n.t('connectionEffect')).closest('details')).toBeNull();
      expect(page.getByText(i18n.t(`${provider}LivePollingHint`)).closest('details')).toBe(disclosure);
      fireEvent.click(disclosure.querySelector('summary')!);
      expect(disclosure.open).toBe(true);
    }
    expect(view.onPatchSettings).not.toHaveBeenCalled();
    await act(async () => {});
  });

  it('hides inactive sound settings and the Auto explanation in a fixed quota mode', async () => {
    const view = await mount({ providerPreferences: {
      ...DEFAULT_SETTINGS.providerPreferences,
      codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, fiveHourResetNotification: false, quotaDisplayMode: 'both' },
    } });
    const panel = view.panel('codex');
    expect(panel.queryByRole('combobox', { name: '5-hour quota reset notification Alert sound' })).toBeNull();
    expect(panel.getByRole('combobox', { name: 'Weekly quota reset notification Alert sound' })).toBeTruthy();
    expect(panel.queryByText(i18n.t('quotaDisplayHint'))).toBeNull();
    expect(view.container.querySelector('#codex-quota-display')?.hasAttribute('aria-describedby')).toBe(false);
  });
});
