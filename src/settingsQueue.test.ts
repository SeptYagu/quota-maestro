import { describe, expect, it, vi } from 'vitest';
import { SettingsQueue } from './settingsQueue';
import { DEFAULT_SETTINGS, type SettingsEnvelope, type SettingsPatch } from './types';

const base = { revision: 0, settings: DEFAULT_SETTINGS };

describe('settings queue', () => {
  it.each([true, false])('requires an explicit choice on conflict (broadcast arrives before failure: %s)', async early => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => {});
    const newer = { revision: 2, settings: { ...DEFAULT_SETTINGS, language: 'ru-RU' } };
    const save = vi.fn(async (patch: SettingsPatch) => ({ revision: 3, settings: {
      ...newer.settings, language: patch.language ?? newer.settings.language, theme: patch.theme ?? 'dark' as const,
    } }));
    const queue = new SettingsQueue(save, async () => base, vi.fn());
    save.mockImplementationOnce(async () => {
      if (early) queue.receive(newer);
      throw new Error('busy');
    });
    queue.receive(base);
    queue.edit({ language: 'zh-CN', theme: 'dark' });
    expect(await queue.drain()).toBe(false);
    if (!early) queue.receive(newer);
    queue.receive(base);
    expect(await queue.drain(true)).toBe(false);
    expect(save).toHaveBeenLastCalledWith({ theme: 'dark' }, { theme: 'system' });
    expect(queue.view().settings.language).toBe('ru-RU');
    expect(queue.view().failures).toMatchObject([{ path: 'language', conflict: { current: 'ru-RU' } }]);
    queue.retry('language');
    expect(await queue.drain()).toBe(true);
    expect(save).toHaveBeenLastCalledWith({ language: 'zh-CN' }, { language: 'ru-RU' });
    log.mockRestore();
  });

  it('resolves failed nested edits and autostart when a newer snapshot already contains them', async () => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => {});
    const fail = vi.fn(async () => { throw new Error('busy'); });
    const queue = new SettingsQueue(fail, async () => base, vi.fn(), fail);
    queue.receive(base);
    queue.setAutostart(false);
    queue.edit({ providerPreferences: { dsh: { weeklyThresholdPercent: 4 } } });
    expect(await queue.drain()).toBe(false);
    queue.receive({ revision: 1, settings: { ...DEFAULT_SETTINGS, autoStart: false, providerPreferences: {
      ...DEFAULT_SETTINGS.providerPreferences, dsh: { ...DEFAULT_SETTINGS.providerPreferences.dsh, weeklyThresholdPercent: 4 },
    } } });
    expect(await queue.drain(true)).toBe(true);
    expect(queue.canRelease()).toBe(true);
    expect(fail).toHaveBeenCalledTimes(2);
    log.mockRestore();
  });

  it('isolates rapid quota edits and discards a failed provider save without reverting others', async () => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => {});
    const save = vi.fn(async (_patch: SettingsPatch) => ({ revision: 1, settings: {
      ...DEFAULT_SETTINGS, providerPreferences: { ...DEFAULT_SETTINGS.providerPreferences,
        codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, quotaDisplayMode: 'weeklyOnly' as const },
      },
    } })).mockRejectedValueOnce(new Error('write failed'));
    const queue = new SettingsQueue(save, async () => base, vi.fn());
    queue.receive(base);
    queue.edit({ providerPreferences: { claude: { quotaDisplayMode: 'both' }, codex: { quotaDisplayMode: 'fiveHourOnly' } } });
    queue.edit({ providerPreferences: { codex: { quotaDisplayMode: 'weeklyOnly' } } });
    expect(await queue.drain()).toBe(false);
    expect(queue.view().failures.map(f => f.path)).toEqual(['claude.quotaDisplayMode']);
    queue.discard('claude.quotaDisplayMode');
    expect(queue.view().settings.providerPreferences.claude.quotaDisplayMode).toBe('auto');
    expect(queue.view().settings.providerPreferences.codex.quotaDisplayMode).toBe('weeklyOnly');
    log.mockRestore();
  });

  it('keeps an immediate edit after a draft of the same field, including equal revision acknowledgements', async () => {
    const save = vi.fn(async (patch: SettingsPatch) => ({
      revision: 1, settings: { ...DEFAULT_SETTINGS, scalePercent: patch.scalePercent! },
    }));
    const queue = new SettingsQueue(save, async () => base, vi.fn());
    expect(queue.canRelease()).toBe(false);
    queue.receive(base);
    expect(queue.canRelease()).toBe(true);
    queue.edit({ scalePercent: 205 }, true);
    expect(queue.canRelease()).toBe(false);
    queue.edit({ scalePercent: 180 });
    expect(queue.canRelease()).toBe(false);
    expect(queue.view().settings.scalePercent).toBe(180);
    expect(await queue.drain()).toBe(true);
    expect(save.mock.calls.map(([patch]) => patch.scalePercent)).toEqual([205, 180]);
    expect(queue.view().settings.scalePercent).toBe(180);
    expect(queue.hasPending()).toBe(false);
    expect(queue.canRelease()).toBe(true);
  });

  it('retries only unsaved fields, leaving superseded provider edits alone', async () => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => {});
    const save = vi.fn(async (_patch: SettingsPatch) => base)
      .mockRejectedValueOnce(new Error('write failed'));
    const queue = new SettingsQueue(save, async () => base, vi.fn());
    queue.receive(base);
    queue.edit({ providerPreferences: {
      dsh: { monitorEnabled: false, weeklyThresholdPercent: 4 },
      claude: { weeklyThresholdPercent: 5 },
    } });
    queue.edit({ providerPreferences: { dsh: { weeklyThresholdPercent: 3 } } });
    expect(await queue.drain()).toBe(false);
    expect(queue.canRelease()).toBe(false);
    expect(queue.view().failures.map(item => item.path)).toEqual(['dsh.monitorEnabled', 'claude.weeklyThresholdPercent']);
    queue.discard('dsh.monitorEnabled');
    expect(await queue.drain(true)).toBe(true);
    expect(save).toHaveBeenLastCalledWith({ providerPreferences: { claude: { weeklyThresholdPercent: 5 } } },
      { 'claude.weeklyThresholdPercent': 2 });
    log.mockRestore();
  });

  it('keeps the successful fields when native rollback or cleanup fails', async () => {
    const saved: SettingsEnvelope = {
      revision: 3,
      settings: { ...DEFAULT_SETTINGS, theme: 'dark', historyRetention: '3m', autoEdgeHide: true },
      effects: { rolledBack: ['autoEdgeHide'], rollbackPersistenceFailed: true,
        historyCleanupIncomplete: true, guardSyncFailed: ['claude'] },
    };
    const read = vi.fn(async () => base);
    const save = vi.fn(async (_patch: SettingsPatch) => saved);
    const queue = new SettingsQueue(save, read, vi.fn());
    queue.edit({ theme: 'dark', autoEdgeHide: false, historyRetention: '3m' });
    expect(await queue.drain()).toBe(false);
    expect(read).not.toHaveBeenCalled();
    expect(queue.view().settings.theme).toBe('dark');
    expect(queue.view().settings.historyRetention).toBe('3m');
    expect(queue.view().settings.autoEdgeHide).toBe(true);
    expect(queue.view().failures).toMatchObject([{ path: 'autoEdgeHide', reason: 'persistence' }]);
    queue.retry();
    await queue.drain();
    expect(save).toHaveBeenLastCalledWith({ autoEdgeHide: false }, { autoEdgeHide: true });
  });

  it('does not mistake a completed save with cleanup pending for a failed settings write', async () => {
    const read = vi.fn(async () => base);
    const queue = new SettingsQueue(async () => ({
      ...base, revision: 2, settings: { ...DEFAULT_SETTINGS, historyRetention: '3m' },
      effects: { rolledBack: [], rollbackPersistenceFailed: false, historyCleanupIncomplete: true, guardSyncFailed: [] },
    }), read, vi.fn());
    queue.edit({ historyRetention: '3m' });
    expect(await queue.drain()).toBe(true);
    expect(queue.view().failures).toEqual([]);
    expect(queue.view().confirmed?.effects?.historyCleanupIncomplete).toBe(true);
    expect(read).not.toHaveBeenCalled();
  });
});

// Typecheck-only contract fixtures. Full read snapshots and dedicated commands
// cannot be passed to ordinary patch_settings.
function contract(patch: (edit: SettingsPatch) => void) {
  patch({ providerPreferences: { codex: { weeklySoundPath: null } } });
  // @ts-expect-error schema belongs to persistence
  patch({ schemaVersion: 1 });
  // @ts-expect-error autostart uses its own command
  patch({ autoStart: true });
  // @ts-expect-error connection origin is managed by the native command
  patch({ dshBaseUrl: '' });
  // @ts-expect-error instance is selected by the connection command
  patch({ dshInstanceId: '' });
  // @ts-expect-error account selection requires a binding revision
  patch({ dshAccountId: '' });
  // @ts-expect-error session selection requires a binding revision
  patch({ dshSessionIds: [] });
  // @ts-expect-error structural subtyping must not admit complete snapshots
  patch(DEFAULT_SETTINGS);
  // @ts-expect-error unknown preference
  patch({ providerPreferences: { dsh: { unsupported: false } } });
}
void contract;
