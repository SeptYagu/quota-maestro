import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ProtectionStatusView } from './ProtectionStatus';
import { WindowActivity } from '../hooks/useWindowActivity';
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
  it('shares one visible clock for sample age and retries, and stops when neither is shown', async () => {
    vi.useFakeTimers();
    try {
      const now = Math.floor(Date.now() / 1000);
      tauri.invoke.mockResolvedValue(snapshot({ lastSuccessfulSampleAt: null }));
      const panel = (visible: boolean) => <WindowActivity.Provider value={{ visible }}>
        <ProtectionStatusView settings={settings} />
      </WindowActivity.Provider>;
      const view = render(panel(true));
      await act(async () => {});
      expect(vi.getTimerCount()).toBe(0);
      const update = (payload: ProtectionStatus) => act(() => {
        tauri.listeners.get('auto_pause_status_changed')!({ payload });
      });
      const error = snapshot({
        revision: 2, nextPollAt: now + 5, lastSuccessfulSampleAt: now - 3,
        reader: { phase: 'error', attempt: 1, lastFailure: null, lastSuccess: null },
      });
      update(error);
      expect(vi.getTimerCount()).toBe(1);
      act(() => { vi.advanceTimersByTime(2000); });
      expect(screen.getByText('Next quota check in 3s.')).toBeTruthy();
      expect(screen.getByText(/Quota sample 5s ago/)).toBeTruthy();
      view.rerender(panel(false));
      expect(vi.getTimerCount()).toBe(0);
      act(() => { vi.advanceTimersByTime(10000); });
      tauri.invoke.mockResolvedValue(error);
      view.rerender(panel(true));
      await act(async () => {});
      expect(screen.getByText('Next quota check in 0s.')).toBeTruthy();
      expect(screen.getByText(/Quota sample 15s ago/)).toBeTruthy();
      update(snapshot({ revision: 3, lastSuccessfulSampleAt: null }));
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it('waits for guard confirmation when the local setting changes first', async () => {
    const provider = 'claude';
    const current = snapshot({ provider, enabled: true, summary: 'armed', reason: null,
      guardSync: { desiredRevision: 5, appliedRevision: 5, error: null } });
    tauri.invoke.mockResolvedValue(current);
    const on = { ...settings, providerPreferences: { ...settings.providerPreferences,
      claude: { ...settings.providerPreferences.claude, protectionEnabled: true } } };
    const view = render(<ProtectionStatusView settings={on} provider={provider} compact />);
    await screen.findByText('Protection armed');
    view.rerender(<ProtectionStatusView settings={DEFAULT_SETTINGS} provider={provider} compact />);
    expect(screen.queryByText('Protection off')).toBeNull();
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: {
        ...current, revision: 2, enabled: false, summary: 'off',
        guardSync: { desiredRevision: 6, appliedRevision: 5, error: null },
      } });
    });
    expect(screen.getByText(/Guard settings are out of sync/)).toBeTruthy();
    tauri.invoke.mockResolvedValueOnce({ ...current, revision: 3, enabled: false, summary: 'off',
      guardSync: { desiredRevision: 6, appliedRevision: 6, error: null } });
    await act(async () => { fireEvent.click(screen.getByRole('menuitem', { name: 'Retry' })); });
    expect(tauri.invoke).toHaveBeenCalledWith('retry_guard_config', { provider });
    expect(screen.getByText('Protection off')).toBeTruthy();
  });

  it.each([true, false])('does not claim settings are applied before guard sync (enabled=%s)', async enabled => {
    const provider = 'antigravity';
    const preferences = { ...settings.providerPreferences, antigravity: {
      ...settings.providerPreferences.antigravity, monitorEnabled: enabled, protectionEnabled: enabled,
    } };
    const current = snapshot({ provider, enabled, summary: enabled ? 'armed' : 'off',
      guardSync: { desiredRevision: 12, appliedRevision: null, error: 'Write failed' } });
    tauri.invoke.mockResolvedValue(current);
    render(<ProtectionStatusView settings={{ ...settings, providerPreferences: preferences }} provider={provider} compact />);
    const status = await screen.findByText(/Guard settings are out of sync/);
    expect(status.textContent).toContain('12');
    expect(status.textContent).toContain('unknown');
    expect(screen.queryByText(enabled ? 'Protection armed' : 'Protection off')).toBeNull();
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: {
        ...current, revision: 2, guardSync: { desiredRevision: 12, appliedRevision: 12, error: null },
      } });
    });
    expect(screen.getByText(enabled ? 'Protection armed' : 'Protection off')).toBeTruthy();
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
    await screen.findByText(/Chats awaiting manual review: 1/);
    fireEvent.click(screen.getByText('Protection details'));
    const resume = () => screen.getByRole('button', { name: 'Resume chat' }) as HTMLButtonElement;
    expect(resume().disabled).toBe(true);
    fireEvent.click(resume());
    view.rerender(<ProtectionStatusView settings={{ ...off, providerPreferences: { ...off.providerPreferences,
      codex: { ...off.providerPreferences.codex, monitorEnabled: true } } }} />);
    expect(resume().disabled).toBe(false);
    expect(tauri.invoke.mock.calls.some(([cmd]) => cmd === 'resume_chat')).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: 'Clear paused chats' }));
    expect(tauri.invoke).toHaveBeenCalledWith('cancel_resume_plans', { provider: 'codex' });
  });
  it('shows quota recovery in progress', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ summary: 'needsAttention', reason: 'quotaReadRetrying', quotaHealth: 'error',
      reader: { phase: 'retrying', attempt: 1, lastSuccess: null, lastFailure: null } }));
    render(<ProtectionStatusView settings={settings} />);
    await screen.findByText('Retrying quota read…');
    expect(screen.queryByText('Protection armed')).toBeNull();
  });
  it('shows the next recovery and keeps failure details after successful recovery', async () => {
    const now = 1_792_800_000;
    vi.spyOn(Date, 'now').mockReturnValue(now * 1000);
    const diagnostic = { startedAt: now - 5, attempt: 1, elapsedMs: 43000, initializeMs: 200,
      quotaMs: 42800, success: false, failure: { stage: 'quota', kind: 'timeout', rpcCode: null, httpStatus: null, retryAfterSeconds: null },
      cliVersion: null, stderr: { modelTimeouts: 0, pluginFailures: 0, otherLines: 0, oversizedLines: 0 }, cleanupFailed: false };
    tauri.invoke.mockResolvedValue(snapshot({ summary: 'needsAttention', reason: 'quotaReadFailed', quotaHealth: 'error', nextPollAt: now + 15,
      reader: { phase: 'error', attempt: 1, lastSuccess: null, lastFailure: diagnostic } }));
    render(<ProtectionStatusView settings={settings} />);
    await screen.findByText('Next quota check in 15s.');
    expect(screen.getByText(/Last failure: Timed out during quota request/)).toBeTruthy();
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: snapshot({ revision: 2, summary: 'armed', reason: null,
        reader: { phase: 'success', attempt: 1, lastSuccess: { ...diagnostic, success: true, failure: null, elapsedMs: 450 }, lastFailure: diagnostic } }) });
    });
    expect(screen.getByText('Protection armed')).toBeTruthy();
    expect(screen.getByText(/Last failure: Timed out during quota request/)).toBeTruthy();
    expect(screen.getByText('Last successful read: 450 ms · attempt 1.')).toBeTruthy();
    expect(screen.queryByText('Next quota check in 15s.')).toBeNull();
  });
  it('shows acceptance separately from verified stopping without auto-resume toggle', async () => {
    render(<ProtectionStatusView settings={settings} />);
    await screen.findByText('Pause requested — stopping unconfirmed');
    fireEvent.click(screen.getByText('Protection details'));
    expect(screen.getByText('Requests accepted: 1 · Interruptions verified: 0')).toBeTruthy();
    expect(screen.queryByRole('checkbox')).toBeNull();
    expect(tauri.invoke.mock.calls.every(([name]) => name === 'get_auto_pause_status')).toBe(true);
  });
  it('directs the user to the original chat after a Codex relay is accepted', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ reason: 'codexRelayAccepted' }));
    render(<ProtectionStatusView settings={settings} />);
    const warning = await screen.findByText(/stopping and any timer are unverified/);
    expect(warning.textContent).toContain('Check the original Codex chat');
    expect(warning.textContent).toContain('use Steer if available, not Queue');
    expect(tauri.invoke.mock.calls.every(([command]) => command === 'get_auto_pause_status')).toBe(true);
  });
  it('keeps DSH cooperative-only even when stale paused chats are present', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ provider: 'dsh',
      confirmedInterruptionCount: 9,
      targets: [{ periodId: 'period', active: true, threadId: 'dsh-session', hostId: null, turnId: null, phase: 'interrupted', reason: null, requestedAt: 100, acceptedAt: 101, interruptedAt: 102 }],
      pausedThreads: ['local-chat'] }));
    render(<ProtectionStatusView settings={{ ...settings, provider: 'dsh' }} />);
    await screen.findByText(i18n.t('protectionSummaries.pauseRequested'));
    fireEvent.click(screen.getByText(i18n.t('protectionDetails')));
    expect(screen.getByText(i18n.t('protectionCounts', { accepted: 1, stopped: 0 }))).toBeTruthy();
    expect(screen.getByText(new RegExp(i18n.t('protectionPhases.accepted')))).toBeTruthy();
    expect(screen.getByText(i18n.t('dshResumeUnavailable'))).toBeTruthy();
    expect(screen.queryByRole('button', { name: i18n.t('resumeChat') })).toBeNull();
    expect(screen.queryByRole('button', { name: i18n.t('cancelResumePlans') })).toBeNull();
    expect(tauri.invoke.mock.calls.every(([command]) => command === 'get_auto_pause_status')).toBe(true);
  });

  it('shows the DSH binding requirement without a fallback', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ provider: 'dsh', summary: 'needsAttention', reason: 'dshBindingRequired',
      confirmedCount: 0, acceptedRequestCount: 0, confirmedInterruptionCount: 0, targets: [], pausedThreads: [] }));
    render(<ProtectionStatusView settings={{ ...settings, provider: 'dsh' }} />);
    await screen.findByText('Connect the DSH bridge and explicitly select the active subscription account and target sessions.');
    expect(screen.queryByText(i18n.t('protectionReasons.statusUnavailable'))).toBeNull();
  });

  it('drops old-provider status and resume actions immediately when selecting DSH', async () => {
    tauri.invoke.mockResolvedValue(snapshot({ pausedThreads: ['local-chat'] }));
    const view = render(<ProtectionStatusView settings={settings} />);
    fireEvent.click(await screen.findByText('Protection details'));
    expect(screen.getByRole('button', { name: 'Resume chat' })).toBeTruthy();
    view.rerender(<ProtectionStatusView settings={{ ...settings, provider: 'dsh' }} />);
    expect(screen.queryByRole('button', { name: 'Resume chat' })).toBeNull();
    expect(screen.queryByText('Pause requested — stopping unconfirmed')).toBeNull();
    expect(screen.getByText(i18n.t('protectionSummaries.checking'))).toBeTruthy();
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
    expect(screen.getByText('Protection needs attention')).toBeTruthy();
    expect(screen.queryByText('Protection armed')).toBeNull();
  });
  it('does not let a late failed hydration hide a newer live status', async () => {
    let reject!: (value: Error) => void;
    tauri.invoke.mockImplementation(() => new Promise((_, fail) => { reject = fail; }));
    render(<ProtectionStatusView settings={settings} compact />);
    await waitFor(() => expect(tauri.invoke).toHaveBeenCalled());
    await act(async () => {
      tauri.listeners.get('auto_pause_status_changed')!({ payload: snapshot({ revision: 2, summary: 'armed', reason: null }) });
      reject(new Error('late failure'));
    });
    expect(screen.getByText('Protection armed')).toBeTruthy();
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
  it('shows off immediately when the local setting is disabled', async () => {
    const view = render(<ProtectionStatusView settings={settings} compact />);
    await screen.findByText('Pause requested — stopping unconfirmed');
    view.rerender(<ProtectionStatusView settings={DEFAULT_SETTINGS} compact />);
    expect(screen.getByText('Protection off')).toBeTruthy();
  });
  it('reports status read failures instead of claiming protection is armed', async () => {
    tauri.invoke.mockRejectedValue(new Error('unavailable'));
    render(<ProtectionStatusView settings={settings} />);
    await screen.findByText('Protection needs attention');
    expect(screen.getByText('Protection status is unavailable.')).toBeTruthy();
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
  tauri.invoke.mockResolvedValue(snapshot({summary:'needsAttention',reason:'submissionUnknown',acceptedRequestCount:0,confirmedInterruptionCount:0,
    targets:[{periodId:'p',active:true,threadId:'chat',hostId:null,turnId:null,phase:'unknown',reason:'submissionUnknown',requestedAt:Math.floor(Date.now()/1000),acceptedAt:null,interruptedAt:null}]}));
  const view = render(<ProtectionStatusView settings={settings} />);
  await screen.findByText(i18n.t('protectionReasons.submissionUnknown'));
  fireEvent.click(view.getByText(i18n.t('protectionDetails')));
  expect(view.getByText(i18n.t('protectionCounts',{accepted:0,stopped:0}))).toBeTruthy();
});
