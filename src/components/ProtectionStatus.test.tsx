import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ProtectionStatusView } from './ProtectionStatus';
import { DEFAULT_SETTINGS, ProtectionStatus } from '../types';
import i18n from '../i18n';

const tauri = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn(),
  listeners: new Map<string, (event: { payload: ProtectionStatus }) => void>() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: tauri.invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen: tauri.listen }));

function snapshot(overrides: Partial<ProtectionStatus> = {}): ProtectionStatus {
  return { revision: 1, enabled: true, provider: 'codex', connection: 'available',
    mode: 'cooperative', summary: 'pauseRequested', reason: 'stoppingUnconfirmed',
    confirmedCount: 1, acceptedRequestCount: 1, confirmedInterruptionCount: 0,
    lastConfirmedAt: 100, lastProbeAt: 100, lastSuccessfulSampleAt: Math.floor(Date.now() / 1000),
    effectiveIntervalSeconds: 15, nextPollAt: null, quotaHealth: 'success', targets: [],
    pausedThreads: [], ...overrides };
}
const settings = {
  ...DEFAULT_SETTINGS,
  providerPreferences: {
    ...DEFAULT_SETTINGS.providerPreferences,
    codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, protectionEnabled: true },
    dsh: { ...DEFAULT_SETTINGS.providerPreferences.dsh, protectionEnabled: true },
  },
};
beforeEach(async () => {
  tauri.listeners.clear(); tauri.invoke.mockReset(); tauri.listen.mockReset();
  tauri.invoke.mockResolvedValue(snapshot());
  tauri.listen.mockImplementation(async (name, callback) => {
    tauri.listeners.set(name, callback);
    return () => tauri.listeners.delete(name);
  });
  await i18n.changeLanguage('en-US');
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

describe('protection status', () => {
  it.each(['armed', 'off', 'checking'] as const)('stays silent while protection is %s', async summary => {
    tauri.invoke.mockResolvedValue(snapshot({ summary, reason: null }));
    const { container } = render(<><ProtectionStatusView settings={settings} /><ProtectionStatusView settings={settings} compact /></>);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledTimes(2));
    await act(async () => {});
    expect(container.textContent).toBe('');
  });

  it.each([
    ['codex', 'Quota low, no running chats.'],
    ['claude', 'Quota low, blocking new requests.'],
  ] as const)('says what low quota means for %s', async (provider, message) => {
    tauri.invoke.mockResolvedValue(snapshot({ provider, summary: 'quotaLow', reason: null }));
    const on = { ...settings, providerPreferences: { ...settings.providerPreferences,
      claude: { ...settings.providerPreferences.claude, protectionEnabled: true } } };
    render(<ProtectionStatusView settings={on} provider={provider} />);
    expect(await screen.findByText(message)).toBeTruthy();
  });

  it('names the source in the one-line tray version', async () => {
    render(<ProtectionStatusView settings={settings} compact />);
    const line = await screen.findByRole('status');
    expect(line.textContent).toBe('Local Codex · Pause requested. Check that work has stopped.');
    // The tray measures its width from single text nodes.
    expect(line.childNodes).toHaveLength(1);
  });

  it('warns until the guard confirms a setting that changed locally', async () => {
    const provider = 'claude';
    const current = snapshot({ provider, enabled: true, summary: 'armed', reason: null,
      guardSync: { desiredRevision: 5, appliedRevision: 5, error: null } });
    tauri.invoke.mockResolvedValue(current);
    const on = { ...settings, providerPreferences: { ...settings.providerPreferences,
      claude: { ...settings.providerPreferences.claude, protectionEnabled: true } } };
    const view = render(<ProtectionStatusView settings={on} provider={provider} compact />);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledTimes(1));
    view.rerender(<ProtectionStatusView settings={DEFAULT_SETTINGS} provider={provider} compact />);
    expect(view.container.textContent).toBe('');
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: {
        ...current, revision: 2, enabled: false, summary: 'off',
        guardSync: { desiredRevision: 6, appliedRevision: 5, error: null },
      } });
    });
    expect(screen.getByText('Protection settings are out of sync. The old ones may still apply.')).toBeTruthy();
    tauri.invoke.mockResolvedValueOnce({ ...current, revision: 3, enabled: false, summary: 'off',
      guardSync: { desiredRevision: 6, appliedRevision: 6, error: null } });
    await act(async () => { fireEvent.click(screen.getByRole('button', { name: 'Retry' })); });
    expect(tauri.invoke).toHaveBeenCalledWith('retry_guard_config', { provider });
    expect(view.container.textContent).toBe('');
  });

  it.each([true, false])('warns when the guard could not save its settings (enabled=%s)', async enabled => {
    const provider = 'antigravity';
    const preferences = { ...settings.providerPreferences, antigravity: {
      ...settings.providerPreferences.antigravity, monitorEnabled: enabled, protectionEnabled: enabled,
    } };
    const current = snapshot({ provider, enabled, summary: enabled ? 'armed' : 'off',
      guardSync: { desiredRevision: 12, appliedRevision: null, error: 'Write failed' } });
    tauri.invoke.mockResolvedValue(current);
    const { container } = render(<ProtectionStatusView settings={{ ...settings, providerPreferences: preferences }} provider={provider} />);
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toBe('Protection settings are out of sync. The old ones may still apply.Write failed');
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: {
        ...current, revision: 2, guardSync: { desiredRevision: 12, appliedRevision: 12, error: null },
      } });
    });
    expect(container.textContent).toBe('');
  });
  it.each([
    ['resumeDeliveryUncertain', 'Check the chat before trying again.'],
    ['noResumePlanAvailable', 'Could not confirm the original chat to resume.'],
    ['resumeInProgress', 'A resume request is already in progress for this chat.'],
    ['quotaStillLow', 'Quota is still below the pause threshold.'],
  ])('explains the resume error %s', async (error, message) => {
    tauri.invoke.mockImplementation(async (cmd) => {
      if (cmd === 'get_auto_pause_status') return snapshot({ pausedThreads: ['chat-abc'] });
      if (cmd === 'resume_chat') throw error;
      return null;
    });
    render(<ProtectionStatusView settings={settings} />);
    fireEvent.click(await screen.findByRole('button', { name: 'Resume chat' }));
    expect((await screen.findByRole('alert')).textContent).toContain(message);
    expect(tauri.invoke.mock.calls.filter(([cmd]) => cmd === 'resume_chat')).toHaveLength(1);
  });
  it('keeps paused chats manageable with protection off and blocks resume while monitoring is off', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ enabled: false, summary: 'off', pausedThreads: ['chat-1'] }));
    const off = { ...settings, providerPreferences: { ...settings.providerPreferences,
      codex: { ...settings.providerPreferences.codex, protectionEnabled: false, monitorEnabled: false } } };
    const view = render(<ProtectionStatusView settings={off} />);
    await screen.findByText('Paused chats: 1');
    expect(screen.getByText('Turn on monitoring to resume.')).toBeTruthy();
    const resume = () => screen.getByRole('button', { name: 'Resume chat' }) as HTMLButtonElement;
    expect(resume().disabled).toBe(true);
    fireEvent.click(resume());
    view.rerender(<ProtectionStatusView settings={{ ...off, providerPreferences: { ...off.providerPreferences,
      codex: { ...off.providerPreferences.codex, monitorEnabled: true } } }} />);
    expect(resume().disabled).toBe(false);
    expect(screen.queryByText('Turn on monitoring to resume.')).toBeNull();
    expect(tauri.invoke.mock.calls.some(([cmd]) => cmd === 'resume_chat')).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: 'Clear paused chats' }));
    expect(tauri.invoke).toHaveBeenCalledWith('cancel_resume_plans', { provider: 'codex' });
  });
  it('reports a failed quota read until one succeeds', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ summary: 'needsAttention', reason: 'quotaReadFailed', quotaHealth: 'error',
      reader: { phase: 'error', attempt: 1, lastSuccess: null, lastFailure: null } }));
    const { container } = render(<ProtectionStatusView settings={settings} />);
    await screen.findByText('Quota read failed. Protection may not work.');
    const update = (payload: ProtectionStatus) => act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload });
    });
    await update(snapshot({ revision: 2, summary: 'needsAttention', reason: 'quotaReadRetrying', quotaHealth: 'error' }));
    expect(container.textContent).toBe('Reading quota again…');
    await update(snapshot({ revision: 3, summary: 'armed', reason: null }));
    expect(container.textContent).toBe('');
  });
  it('asks to check that work has stopped without claiming it did', async () => {
    const { container } = render(<ProtectionStatusView settings={settings} />);
    await screen.findByText('Pause requested. Check that work has stopped.');
    expect(container.querySelector('button, input, summary')).toBeNull();
    expect(tauri.invoke.mock.calls.every(([name]) => name === 'get_auto_pause_status')).toBe(true);
  });
  it('keeps DSH cooperative-only even when stale paused chats are present', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ provider: 'dsh',
      confirmedInterruptionCount: 9,
      targets: [{ periodId: 'period', active: true, threadId: 'dsh-session', hostId: null, turnId: null, phase: 'interrupted', reason: null, requestedAt: 100, acceptedAt: 101, interruptedAt: 102 }],
      pausedThreads: ['local-chat'] }));
    render(<ProtectionStatusView settings={{ ...settings, provider: 'dsh' }} />);
    await screen.findByText(i18n.t('protectionSummaries.pauseRequested'));
    expect(screen.queryByText(/Paused chats/)).toBeNull();
    expect(screen.queryByRole('button', { name: i18n.t('resumeChat') })).toBeNull();
    expect(screen.queryByRole('button', { name: i18n.t('cancelResumePlans') })).toBeNull();
    expect(tauri.invoke.mock.calls.every(([command]) => command === 'get_auto_pause_status')).toBe(true);
  });

  it('shows the DSH binding requirement without a fallback', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ provider: 'dsh', summary: 'needsAttention', reason: 'dshBindingRequired',
      confirmedCount: 0, acceptedRequestCount: 0, confirmedInterruptionCount: 0, targets: [], pausedThreads: [] }));
    render(<ProtectionStatusView settings={{ ...settings, provider: 'dsh' }} />);
    expect(await screen.findByText('Connect DSH and select an account.')).toBeTruthy();
    expect(screen.queryByText(i18n.t('protectionReasons.statusUnavailable'))).toBeNull();
  });

  it('drops old-provider status and resume actions immediately when selecting DSH', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ pausedThreads: ['local-chat'] }));
    const view = render(<ProtectionStatusView settings={settings} />);
    expect(await screen.findByRole('button', { name: 'Resume chat' })).toBeTruthy();
    view.rerender(<ProtectionStatusView settings={{ ...settings, provider: 'dsh' }} />);
    expect(view.container.textContent).toBe('');
  });

  it('keeps a live event when an older hydration response arrives late', async () => {
    let resolve!: (value: ProtectionStatus) => void;
    tauri.invoke.mockImplementation(() => new Promise<ProtectionStatus>(done => { resolve = done; }));
    render(<ProtectionStatusView settings={settings} />);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalled());
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: snapshot({ revision: 5, summary: 'needsAttention', reason: 'bridgeUnavailable' }) });
      resolve(snapshot({ revision: 4, summary: 'armed', reason: null }));
    });
    expect(screen.getByText('Cannot reach Codex. Pausing is unavailable.')).toBeTruthy();
  });
  it('does not let a late failed hydration hide a newer live status', async () => {
    let reject!: (value: Error) => void;
    tauri.invoke.mockImplementation(() => new Promise((_, fail) => { reject = fail; }));
    render(<ProtectionStatusView settings={settings} compact />);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalled());
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: snapshot({ revision: 2 }) });
      reject(new Error('late failure'));
    });
    expect(screen.getByRole('status').textContent).toContain('Pause requested.');
  });
  it('unsubscribes a listener registered after unmount without hydrating', async () => {
    let resolve!: (value: () => void) => void;
    const stop = vi.fn();
    tauri.listen.mockImplementation(() => new Promise<() => void>(done => { resolve = done; }));
    const view = render(<ProtectionStatusView settings={settings} />);
    view.unmount();
    await act(async () => resolve(stop));
    expect(stop).toHaveBeenCalledOnce();
    expect(tauri.invoke).not.toHaveBeenCalled();
  });
  it('goes silent immediately when the local setting is disabled', async () => {
    const view = render(<ProtectionStatusView settings={settings} compact />);
    await screen.findByText(/Pause requested/);
    view.rerender(<ProtectionStatusView settings={DEFAULT_SETTINGS} compact />);
    expect(view.container.textContent).toBe('');
  });
  it('reports status read failures instead of claiming protection is armed', async () => {
    tauri.invoke.mockRejectedValue(new Error('unavailable'));
    render(<ProtectionStatusView settings={settings} />);
    expect(await screen.findByText('Protection status is unavailable.')).toBeTruthy();
  });
  it('clears paused chats only after an explicit button click', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ pausedThreads: ['chat'] }));
    render(<ProtectionStatusView settings={settings} />);
    fireEvent.click(await screen.findByText('Clear paused chats'));
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('cancel_resume_plans', { provider: 'codex' }));
  });
  it('resumes a chat when clicking the resume button', async () => {
    tauri.invoke.mockImplementation(async (cmd) => {
      if (cmd === 'get_auto_pause_status') {
        return snapshot({ pausedThreads: ['chat-abc'] });
      }
      return null;
    });
    render(<ProtectionStatusView settings={settings} />);
    fireEvent.click(await screen.findByRole('button', { name: 'Resume chat' }));
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('resume_chat', { threadId: 'chat-abc', provider: 'codex' }));
  });

});

it('explains unknown submissions without claiming acceptance or stopping', async () => {
  tauri.invoke.mockResolvedValue(snapshot({ summary: 'needsAttention', reason: 'submissionUnknown', acceptedRequestCount: 0 }));
  const { container } = render(<ProtectionStatusView settings={settings} />);
  await screen.findByText('The pause request may have been sent. Check the chat.');
  expect(container.querySelectorAll('p')).toHaveLength(1);
});

it('falls back to a plain message for a reason it does not know', async () => {
  tauri.invoke.mockResolvedValue(snapshot({ summary: 'needsAttention', reason: 'somethingNew' }));
  render(<ProtectionStatusView settings={settings} />);
  expect(await screen.findByText('Protection status is unavailable.')).toBeTruthy();
});
