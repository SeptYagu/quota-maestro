// Only injected by review.cjs, outside the Vite app entry. No credentials or native calls.
import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
import { emit } from '@tauri-apps/api/event';
import { DEFAULT_SETTINGS } from '/src/types.ts';
import { mergeSettingsPatch } from '/src/providerSettings.ts';

const scenario = window.scenario;
const now = Math.floor(Date.now() / 1000);
const day = 86400;
const start = now - 120 * day;
const state = window.fixture = {
  calls: [], emit, ready: false, revision: 1,
  settings: mergeSettingsPatch(DEFAULT_SETTINGS, {
    language: scenario.locale, quotaCarouselEnabled: true, autoEdgeHide: true,
    showPercentageGrid: true, providerPreferences: { codex: { protectionEnabled: true } },
    ...scenario.settings,
  }),
};
// Model a fresh profile with four histories until the MiniMax scenario opts in.
const providers = ['codex', 'claude', 'dsh', 'antigravity'];
if (state.settings.providerPreferences.minimax.monitorEnabled) providers.push('minimax');
const candidate = provider => ({ provider, sourceKey: provider === 'antigravity' ? 'antigravity-auto' : provider, sourceGeneration: 1 });
const envelope = () => ({ settings: state.settings, revision: state.revision, ...candidate(state.settings.provider) });
const display = () => ({
  ...candidate(state.settings.provider), revision: state.revision, settingsRevision: state.revision,
  effectiveProvider: state.settings.provider, manualProvider: state.settings.provider,
  carouselEnabled: state.settings.quotaCarouselEnabled, intervalSeconds: 8, candidates: providers.map(candidate),
  pauseReasons: scenario.hidden ? ['hidden'] : [], status: scenario.hidden ? 'paused' : 'rotating',
});
const monitor = provider => ({
  ...candidate(provider), revision: 1, monitorEnabled: true, available: true, health: 'current',
  usage: {
    fiveHourRemainingPercent: 76, weekRemainingPercent: 42, creditsDisplay: '128.50', hasCredits: true,
    fiveHourBurnRatePerHour: 8.2, weekBurnRatePerHour: 1.4, fetchedAt: now - 12,
    fiveHourResetsAt: now + 9780, weekResetsAt: now + 298800, ...scenario.usage,
  },
  ...(scenario.expired && provider === 'claude' && { signIn: { kind: 'expired', expiresAt: now - 400 } }),
  ...scenario.monitors?.[provider],
});

function history({ series, rangeSeconds }) {
  const provider = series.split('-')[0];
  const from = now - rangeSeconds;
  const points = [], gaps = [], resets = [], days = [], windows = [];
  const count = rangeSeconds / day;
  const hasArgon = provider === 'antigravity';
  const hour = 3600;
  let seg = 0;
  // Each day has two distinct five-hour windows. The clock is fixed at 18:00.
  // The newest sample therefore agrees with the overlay (76% and 42% left).
  for (let i = 0; i < count; i++) {
    const midnight = now - 18 * hour - (count - i - 1) * day;
    const index = (i - count + 91) % 7;
    const fiveHour = [52, 81, 116, 64, 98, 42, 36][index];
    const weekly = [7, 9, 13, 5, 12, 7, 5][index];
    const weeklyTotal = [7, 16, 29, 34, 46, 53, 58][index];
    const approximate = i === 2;
    days.push({ day: String(i), start: midnight, fiveHour, weekly, argon: hasArgon ? 10 : 0, approximate });
    if (approximate) gaps.push({ from: midnight + 2 * hour, to: midnight + 7 * hour });
    const morning = index === 6 ? 12 : Math.round(fiveHour * (0.48 + 0.1 * Math.sin(i)));
    for (const slot of [0, 1]) {
      const first = midnight + (slot ? 14 : 8) * hour;
      const peak = slot ? fiveHour - morning : morning;
      const complete = first + 5 * hour <= now;
      if (complete) resets.push({ kind: 'fiveHour', t: first + 5 * hour });
      const steps = count > 30 ? 5 : 12;
      for (let j = 0; j <= steps; j++) {
        const f = j / steps, t = first + Math.round(f * 4 * hour);
        const used = f + Math.sin((f * 4 + slot) * Math.PI) * .04;
        const fraction = (slot + used) / 2;
        points.push({ t, seg, fiveHour: Math.round(peak * used),
          weekly: Math.round(weeklyTotal - weekly + weekly * fraction),
          argon: hasArgon ? Math.round((index + fraction) * 10) : null });
      }
      seg++;
      windows.unshift({ kind: 'fiveHour', start: first, firstSeen: first, lastSeen: first + 4 * hour,
        resetsAt: first + 5 * hour, peak, complete, unusedAtReset: complete ? 100 - peak : null,
        hitLimit: false, limitAt: null, timeToLimitSecs: null });
    }
    if (index === 6) {
      const resetsAt = midnight + day;
      if (resetsAt <= now) resets.push({ kind: 'weekly', t: resetsAt });
      windows.unshift({ kind: 'weekly', start: resetsAt - 7 * day, firstSeen: resetsAt - 7 * day + 8 * hour,
        lastSeen: midnight + 18 * hour, resetsAt, peak: weeklyTotal, complete: resetsAt <= now,
        hitLimit: false, limitAt: null, timeToLimitSecs: null, unusedAtReset: resetsAt <= now ? 42 : null });
    }
  }
  return { series, provider, from, to: now, recordingSince: start, points, gaps, resets, days, windows,
    hasArgon, partial: scenario.partial };
}

mockWindows(location.hash.slice(1) || 'main');
mockIPC((cmd, args) => {
  state.calls.push([cmd, args]);
  const provider = args?.provider;
  switch (cmd) {
    case 'webview_ready': state.ready = true; return;
    case 'get_settings':
      if (scenario.failSettings) throw new Error('offline fixture');
      return envelope();
    case 'patch_settings':
      if (scenario.failPatch) {
        scenario.failPatch = false;
        throw new Error('offline fixture');
      }
      state.settings = mergeSettingsPatch(state.settings, args.patch);
      state.revision++;
      return envelope();
    case 'cycle_display_provider':
      state.settings = { ...state.settings, provider: providers[(providers.indexOf(state.settings.provider) + 1) % providers.length] };
      state.revision++;
      void emit('display_updated', display());
      return envelope();
    case 'get_dock_state': return { docked: !!scenario.edge, edge: scenario.edge, expanded: !scenario.edge, hidden: !!scenario.hidden };
    case 'get_display_state': return display();
    case 'get_monitor_snapshots': return providers.map(monitor);
    case 'plugin:window|is_visible': return true;
    case 'plugin:window|is_minimized': return false;
    case 'plugin:window|scale_factor': return scenario.scaleFactor || devicePixelRatio;
    case 'is_installed_version': return !scenario.portable;
    case 'get_notification_status': return 'enabled';
    case 'get_tray_menu_generation': return { generation: 1, page: 1 };
    case 'get_update_snapshot': return { revision: 1, checked: false };
    case 'get_auto_pause_status': return { provider, revision: 1, summary: 'armed', enabled: provider === 'codex',
      lastSuccessfulSampleAt: now - 12, effectiveIntervalSeconds: 60, targets: [], pausedThreads: [],
      ...scenario.protection?.[provider] };
    case 'weekly_activation_status': return { preferences: { enabled: false, model: '', target: null }, session: null, last: null };
    case 'get_pause_templates': return { pause: 'Pause', continuation: 'Pause until the reset' };
    case 'list_codex_workspaces':
    case 'list_antigravity_workspaces': return { groups: [], notices: [] };
    case 'claude_connection_status':
    case 'antigravity_connection_status': return { hooks: true, statusLine: true, bridgeAvailable: true, cliAvailable: true,
      snapshotCapturedAt: now - 12, cacheObservations: [], blockedCount: 0, settingsPath: null };
    case 'dsh_connection_status': return scenario.dsh ?? { connected: true, autoPhase: 'ready', autoRevision: 1, connectionRevision: 1,
      instanceId: 'lab', activeAccountId: 'lab-user', accounts: [{ id: 'lab-user', label: 'Studio', active: true }],
      sessions: [{ id: 'lab-01', title: 'Interface review', busy: false }] };
    case 'preview_usage_history_retention': return { asOf: now, firstAt: start, lastAt: now, totalBytes: 138561,
      deleteRecords: 0, deleteBytesEstimate: 0, deleteBefore: null, cleanupError: null };
    case 'get_usage_history_revision': return 0;
    case 'get_usage_history_series': return scenario.empty ? [] : providers.concat(
      scenario.many ? ['dsh-2', 'dsh-3', 'dsh-4'] : []).map(series => ({
      series, provider: series.split('-')[0], firstAt: start, lastAt: now, records: 421,
    }));
    case 'get_usage_history':
      if (scenario.failHistory) {
        scenario.failHistory = false;
        throw new Error('offline fixture');
      }
      return history(args);
    default: return null;
  }
}, { shouldMockEvents: true });
await import('/src/main.tsx');
