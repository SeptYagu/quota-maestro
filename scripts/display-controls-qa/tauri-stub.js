import { createTauriEvents } from '../../src/test/tauriEvents.ts';
const events = createTauriEvents();
export const listen = events.listen;
export class Channel {
    onmessage = () => {};
}
let protection = null;
let monitors = [];
let revision = 0;
export const setProtectionFixture = (fixture, settings, samples) => {
    monitors = Object.values(samples);
    const now = Math.floor(Date.now() / 1000);
    const quotaRecovery = ['protection-retrying', 'protection-quota-error', 'protection-stale'].includes(fixture);
    const summary = fixture === 'protection-requested' ? 'pauseRequested' : fixture === 'protection-error' || quotaRecovery
        ? 'needsAttention' : fixture === 'protection-low' ? 'quotaLow' : 'armed';
    const provider = settings.provider;
    const preference = settings.providerPreferences[provider];
    protection = { revision: ++revision, provider, enabled: preference.monitorEnabled && preference.protectionEnabled, mode: 'cooperative',
        connection: fixture === 'protection-error' ? 'unavailable' : 'available',
        summary, reason: fixture === 'protection-error' ? 'bridgeUnavailable' : fixture === 'protection-requested' ? 'stoppingUnconfirmed'
            : fixture === 'protection-retrying' ? 'quotaReadRetrying' : fixture === 'protection-quota-error' ? 'quotaReadFailed' : fixture === 'protection-stale' ? 'quotaStale' : null,
        confirmedCount: 1, acceptedRequestCount: 1, confirmedInterruptionCount: 0, lastConfirmedAt: now,
        lastProbeAt: now, lastSuccessfulSampleAt: now, effectiveIntervalSeconds: 15, nextPollAt: now + 15,
        quotaHealth: quotaRecovery ? fixture === 'protection-stale' ? 'stale' : 'error' : 'success',
        reader: quotaRecovery ? { phase: fixture === 'protection-retrying' ? 'retrying' : fixture === 'protection-stale' ? 'stale' : 'error', attempt: 1,
            lastSuccess: { elapsedMs: 35000, attempt: 1 },
            lastFailure: { startedAt: now - 60, failure: { kind: 'timeout', stage: 'quota' } } } : null,
        targets: fixture === 'protection-requested' ? [{ threadId: '0199b0d2-4444-7000-8000-000000000004', periodId: 'fixture-period', active: true,
            hostId: 'local', turnId: null, phase: 'accepted', reason: 'stoppingUnconfirmed', requestedAt: now,
            acceptedAt: now, interruptedAt: null }] : [],
        pausedThreads: fixture === 'protection-low' ? ['fixture-paused-chat'] : [] };
    events.emit('auto_pause_status_changed', protection);
};
export const invoke = async (cmd, args) => {
    (window.qaInvocations ??= []).push(cmd);
    if (cmd === 'get_monitor_snapshots') return monitors;
    if (cmd === 'weekly_activation_status') return { preferences: { enabled: false, model: '', target: null }, last: null };
    if (cmd === 'get_update_snapshot') return { revision: 0, checked: false, available: null, ready: false, installing: false, progress: null, error: null };
    if (cmd === 'list_codex_workspaces' || cmd === 'list_antigravity_workspaces') return { groups: [], notices: [] };
    if (cmd === 'dsh_connection_status') return { connected: false, instanceId: null, accounts: [], sessions: [], error: null };
    if (cmd === 'claude_connection_status') return { statusLine: false, hooks: false, bridgeAvailable: true, settingsPath: null, snapshotCapturedAt: null, error: null };
    if (cmd === 'antigravity_connection_status') return { statusLine: false, hooks: false, bridgeAvailable: true, settingsPath: null, hooksPath: null, snapshotCapturedAt: null, blockedCount: 0, lastBlockedAt: null, error: null };
    if (cmd === 'is_installed_version') return true;
    if (cmd === 'get_notification_status') return 'enabled';
    if (cmd === 'get_auto_pause_status') return args.provider === protection.provider ? protection :
        { ...protection, provider: args.provider, enabled: false, summary: 'off', targets: [], pausedThreads: [] };
    if (cmd === 'get_tray_menu_generation') return { generation: 1, page: 1 };
    // Record the requested layout; the browser QA controls the actual viewport.
    if (cmd === 'layout_tray_menu') { window.qaTrayLayout = args; return; }
    return null;
};
export class LogicalSize {
    constructor(width, height) { this.width = width; this.height = height; }
}
export const getCurrentWindow = () => ({
    scaleFactor: async () => window.devicePixelRatio,
    onScaleChanged: callback => listen('scale_changed', callback),
    onCloseRequested: callback => listen('close_requested', callback),
    setSize: async () => {}, setTitle: async () => {}, close: async () => {}, hide: async () => {},
});
export const addPluginListener = async () => ({ unregister: async () => { } });
