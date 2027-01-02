import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ClaudeConnectionView } from './ClaudeConnection';
import { AntigravityConnectionView } from './AntigravityConnection';
import { DEFAULT_SETTINGS, type ProtectionStatus } from '../types';
import i18n from '../i18n';

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  listeners: new Map<string, (event: { payload: ProtectionStatus }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: tauri.invoke }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: (event: { payload: ProtectionStatus }) => void) => {
    tauri.listeners.set(name, callback);
    return () => tauri.listeners.delete(name);
  },
}));

const disconnected = {
  statusLine: false, hooks: false, bridgeAvailable: true, cliAvailable: true,
  cacheObservations: [], blockedCount: 0, snapshotCapturedAt: null,
};
const connected = { ...disconnected, statusLine: true, hooks: true, snapshotCapturedAt: 1_789_000_000 };

type Bridge = 'claude' | 'antigravity';
const status = (provider: Bridge, revision: number, appliedRevision: number | null, error: string | null) => ({
  provider, revision, enabled: false, summary: 'off',
  guardSync: { desiredRevision: 7, appliedRevision, error },
});

function card(provider: Bridge, settings = DEFAULT_SETTINGS) {
  const props = { settings, onPatchSettings: vi.fn() };
  return render(provider === 'claude' ? <ClaudeConnectionView {...props} login={{ phase: null, error: null, revision: 0, open: vi.fn() }} /> :
    <AntigravityConnectionView {...props} sessionsNeedSignIn={false} setup={{
      stage: null, error: null, version: null, auth: null, refreshRevision: 0, dataRevision: 0,
      install: vi.fn(), signIn: vi.fn(), observeStatus: vi.fn(),
    }} />);
}

beforeEach(async () => {
  tauri.invoke.mockReset();
  await i18n.changeLanguage('en-US');
});
afterEach(() => {
  cleanup();
  tauri.listeners.clear();
  vi.useRealTimers();
});

describe.each(['claude', 'antigravity'] as const)('%s connection', provider => {
  it.each([
    ['en-US', 'Protection settings are out of sync. The old ones may still apply.'],
    ['zh-CN', '保护设置尚未同步，旧设置可能仍在生效。'],
    ['zh-Hant', '保護設定尚未同步，舊設定可能仍在生效。'],
    ['ru-RU', 'Настройки защиты не синхронизированы, могут действовать прежние.'],
  ])('reports unapplied settings in %s and retries for the selected provider', async (language, message) => {
    await i18n.changeLanguage(language);
    let finish!: () => void;
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_auto_pause_status') return status(provider, 4, 3, 'File in use');
      if (command === 'retry_guard_config') {
        await new Promise<void>(resolve => { finish = resolve; });
        return status(provider, 5, 7, null);
      }
      return connected;
    });
    card(provider);
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toBe(message + 'File in use');
    expect(screen.getByRole('group', { name: i18n.t(`${provider}Connection`) })).toBeTruthy();
    const retry = screen.getByRole('button', { name: i18n.t('retry') }) as HTMLButtonElement;
    fireEvent.click(retry);
    expect(retry.disabled).toBe(true);
    expect(tauri.invoke).toHaveBeenCalledWith('retry_guard_config', { provider });
    await act(async () => { finish(); });
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.queryByRole('button', { name: i18n.t('retry') })).toBeNull();
  });

  it('rejects an older retry result after a newer failure and remains retryable after IPC failure', async () => {
    let finish!: () => void;
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_auto_pause_status') return status(provider, 4, null, 'Write failed');
      if (command !== 'retry_guard_config') return connected;
      await new Promise<void>(resolve => { finish = resolve; });
      return status(provider, 5, 7, null);
    });
    card(provider);
    fireEvent.click(await screen.findByRole('button', { name: 'Retry' }));
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: {
        ...status(provider, 6, 7, 'Disk full'), guardSync: { desiredRevision: 9, appliedRevision: 7, error: 'Disk full' },
      } as ProtectionStatus });
      finish();
    });
    expect(screen.getByRole('alert').textContent).toContain('Disk full');
    tauri.invoke.mockRejectedValueOnce(new Error('IPC'));
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Retry' })); });
    expect(screen.getByRole('alert').textContent).toContain('Could not retry');
    expect((screen.getByRole('button', { name: 'Retry' }) as HTMLButtonElement).disabled).toBe(false);
  });

  it('keeps connect and disconnect results ahead of a stale background read', async () => {
    vi.useFakeTimers();
    let stale!: () => void;
    let reads = 0;
    tauri.invoke.mockImplementation(async (command: string) => {
      if (command === 'get_auto_pause_status') return status(provider, 1, 7, null);
      if (command === `${provider}_connection_status` && ++reads === 2) {
        await new Promise<void>(resolve => { stale = resolve; });
      }
      return command === `${provider}_connect` ? connected : disconnected;
    });
    card(provider);
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    expect(screen.getByText(i18n.t('connectionEffect'))).toBeTruthy();
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: i18n.t(`${provider}Connect`) })); });
    await act(async () => { stale(); });
    expect(tauri.invoke).toHaveBeenCalledWith(`${provider}_connect`);
    expect(screen.getByText(i18n.t(`${provider}Connected`))).toBeTruthy();
    expect(screen.queryByText(i18n.t(`${provider}Connect`))).toBeNull();
    expect(screen.queryByText(i18n.t('connectionEffect'))).toBeNull();
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: i18n.t(`${provider}Disconnect`) })); });
    expect(tauri.invoke).toHaveBeenCalledWith(`${provider}_disconnect`);
    expect(screen.getByText(i18n.t(`${provider}NotConnected`))).toBeTruthy();
  });

  it.each([
    ['timeout', 'Live reading failed: Timed out.'],
    [null, 'Quota read failed. Protection may not work.'],
  ])('gives one reason when protection cannot rely on the quota (live failure: %s)', async (readFailure, message) => {
    tauri.invoke.mockImplementation(async (command: string) => command === 'get_auto_pause_status'
      ? { provider, revision: 1, enabled: true, summary: 'needsAttention', reason: 'quotaReadFailed', guardSync: null }
      : { ...connected, readFailure });
    const { providerPreferences } = DEFAULT_SETTINGS;
    const view = card(provider, { ...DEFAULT_SETTINGS, claudeLivePolling: true, antigravityLivePolling: true, providerPreferences: {
      ...providerPreferences, [provider]: { ...providerPreferences[provider], monitorEnabled: true, protectionEnabled: true },
    } });
    expect(await screen.findByText(message)).toBeTruthy();
    expect(view.container.textContent!.match(/failed/g)).toHaveLength(1);
  });
});
