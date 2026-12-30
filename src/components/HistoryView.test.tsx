import { act, cleanup, fireEvent, render, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import i18n from '../i18n';
import { DEFAULT_SETTINGS, OverlaySettings, SettingsPatch } from '../types';
import type { HistorySeriesInfo, HistoryViewData } from '../history';
import { HistoryView } from './HistoryView';
import { TimelineChart } from './history/TimelineChart';
import { DailyBars } from './history/DailyBars';
import { WindowTable } from './history/WindowTable';
import { createTauriEvents } from '../test/tauriEvents';

const events = createTauriEvents();
const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  revision: vi.fn(async () => 0),
  setTitle: vi.fn(async () => {}),
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, ...args: unknown[]) => command === 'get_usage_history_revision'
    ? tauri.revision() : tauri.invoke(command, ...args),
}));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => ({ setTitle: tauri.setTitle }) }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: (...args: Parameters<typeof events.listen>) => events.listen(...args),
}));

const DAY0 = 1_794_700_800;
const H = 3600;

const SERIES: HistorySeriesInfo[] = [
  { series: 'claude', provider: 'claude', firstAt: DAY0, lastAt: DAY0 + 6 * H, records: 3 },
  { series: 'codex', provider: 'codex', firstAt: DAY0, lastAt: DAY0 + 6 * H, records: 4 },
];

function viewFor(series: string): HistoryViewData {
  return {
    series,
    provider: series === 'claude' ? 'claude' : 'codex',
    from: DAY0 - 18 * H,
    to: DAY0 + 6 * H,
    recordingSince: DAY0,
    points: [
      { t: DAY0, seg: 0, fiveHour: 10, weekly: 40, argon: null },
      { t: DAY0 + H, seg: 0, fiveHour: 60, weekly: 45, argon: null },
      { t: DAY0 + 5 * H, seg: 1, fiveHour: 5, weekly: 46, argon: null },
      { t: DAY0 + 6 * H, seg: 1, fiveHour: 20, weekly: 50, argon: null },
    ],
    resets: [{ t: DAY0 + 4 * H, kind: 'fiveHour' }],
    gaps: [{ from: DAY0 + H, to: DAY0 + 5 * H }],
    days: [
      { day: '2026-11-14', start: DAY0 - 24 * H, fiveHour: 0, weekly: 0, argon: 0, approximate: false },
      { day: '2026-11-15', start: DAY0, fiveHour: 70, weekly: 10, argon: 0, approximate: true },
    ],
    windows: [
      { kind: 'fiveHour', start: DAY0 + 4 * H, resetsAt: DAY0 + 9 * H, firstSeen: DAY0 + 5 * H, lastSeen: DAY0 + 6 * H, peak: 20, hitLimit: false, limitAt: null, timeToLimitSecs: null, unusedAtReset: null, complete: false },
      { kind: 'weekly', start: DAY0 - 2 * 24 * H, resetsAt: DAY0 + 5 * 24 * H, firstSeen: DAY0, lastSeen: DAY0 + 6 * H, peak: 50, hitLimit: false, limitAt: null, timeToLimitSecs: null, unusedAtReset: null, complete: false },
      { kind: 'fiveHour', start: DAY0 - H, resetsAt: DAY0 + 4 * H, firstSeen: DAY0, lastSeen: DAY0 + H, peak: 100, hitLimit: true, limitAt: DAY0 + H, timeToLimitSecs: 2 * H, unusedAtReset: 0, complete: true },
    ],
    hasArgon: false,
  };
}

function mockHistory(series: HistorySeriesInfo[] = SERIES) {
  tauri.invoke.mockImplementation(async (command: string, args?: { series: string; rangeSeconds: number }) => {
    if (command === 'get_usage_history_series') return series;
    if (command === 'get_usage_history') return viewFor(args!.series);
    return null;
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

function fiveHourOnly(series: string) {
  const data = viewFor(series);
  data.points = data.points.map(point => ({ ...point, weekly: null }));
  data.days = data.days.map(day => ({ ...day, weekly: 0 }));
  data.windows = data.windows.filter(window => window.kind === 'fiveHour');
  return data;
}

async function refreshHistory() {
  await act(async () => { events.emit('monitor_updated', {}); });
}

async function mount(settings: Partial<OverlaySettings> = {}, onPatchSettings?: (patch: SettingsPatch) => void) {
  const view = render(<HistoryView settings={{ ...DEFAULT_SETTINGS, ...settings }} onPatchSettings={onPatchSettings} />);
  await act(async () => {});
  await act(async () => {});
  return view;
}

beforeEach(async () => {
  tauri.invoke.mockReset();
  tauri.revision.mockReset().mockResolvedValue(0);
  events.clear();
  await i18n.changeLanguage('en-US');
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('usage history window', () => {
  it('shares one date formatter across window cells and updates on language changes', async () => {
    const windows = viewFor('codex').windows;
    const formatter = vi.spyOn(Intl, 'DateTimeFormat');
    const view = render(<WindowTable windows={windows} filter="all" onFilterChange={() => {}} />);
    expect(formatter).toHaveBeenCalledTimes(1);
    const start = () => view.container.querySelector('tr[data-window] td:nth-child(2)')!.textContent;
    const english = start();
    await act(async () => { await i18n.changeLanguage('zh-CN'); });
    expect(start()).not.toBe(english);
    expect(start()).toBe(new Intl.DateTimeFormat('zh-CN', {
      month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit',
    }).format(windows[0].start * 1000));
  });

  it('keeps a single keyboard entry in a 90-day chart and closes the tooltip with Escape', () => {
    const sample = viewFor('codex').days[0];
    const days = Array.from({ length: 90 }, (_, index) => ({
      ...sample, day: String(index), start: DAY0 + index * 24 * H, weekly: index + 1,
    }));
    const formatter = vi.spyOn(Intl, 'DateTimeFormat');
    const view = render(<DailyBars days={days} kinds={['weekly']} />);
    expect(formatter).toHaveBeenCalledTimes(1);
    formatter.mockClear();
    const bars = view.container.querySelectorAll<SVGGElement>('[data-day]');
    expect([...bars].filter(bar => bar.tabIndex === 0)).toEqual([bars[0]]);
    act(() => bars[0].focus());
    for (const [key, index] of [['ArrowRight', 1], ['End', 89], ['ArrowLeft', 88], ['Home', 0]] as const) {
      fireEvent.keyDown(document.activeElement!, { key });
      expect(document.activeElement).toBe(bars[index]);
      expect([...bars].filter(bar => bar.tabIndex === 0)).toEqual([bars[index]]);
      expect(view.getByRole('tooltip').textContent).toContain(String(index + 1));
    }
    fireEvent.keyDown(bars[0], { key: 'Escape' });
    expect(view.queryByRole('tooltip')).toBeNull();
    expect(document.activeElement).toBe(bars[0]);
    expect(formatter).not.toHaveBeenCalled();
  });

  it('scrolls the selected source into view and moves between sources with the keyboard', async () => {
    mockHistory();
    const view = await mount({ provider: 'codex' });
    const tabs = view.getAllByRole('tab');
    const scroll = vi.fn();
    tabs[1].scrollIntoView = scroll;
    act(() => tabs[0].focus());
    await act(async () => { fireEvent.keyDown(tabs[0], { key: 'End' }); });
    expect(document.activeElement).toBe(tabs[1]);
    expect(tabs[1].getAttribute('aria-selected')).toBe('true');
    expect(tabs[0].tabIndex).toBe(-1);
    expect(scroll).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
    await act(async () => { fireEvent.keyDown(tabs[1], { key: 'ArrowRight' }); });
    expect(document.activeElement).toBe(tabs[0]);
  });

  it('opens on the displayed provider and draws all three views', async () => {
    mockHistory();
    const view = await mount({ provider: 'codex' });
    expect(view.getByRole('tab', { name: 'Local Codex' }).getAttribute('aria-selected')).toBe('true');
    expect(tauri.invoke).toHaveBeenCalledWith('get_usage_history', { series: 'codex', rangeSeconds: 7 * 24 * H });
    expect(tauri.setTitle).toHaveBeenCalledWith('Usage history');
    expect(view.getByText(/Earliest reading in the last 90 days/)).toBeTruthy();

    // Timeline: one line per window kind, broken at the segment change.
    const fiveHour = view.container.querySelector('[data-series="fiveHour"]')!;
    expect(fiveHour.getAttribute('d')!.match(/M/g)).toHaveLength(2);
    const remainingYs = [...fiveHour.getAttribute('d')!.matchAll(/[ML][\d.]+,([\d.]+)/g)].map(match => Number(match[1]));
    expect(remainingYs).toEqual([34, 144, 23, 56]); // used 10 → 60, reset to 5 → 20
    expect(view.container.querySelector('[data-series="weekly"]')).not.toBeNull();
    expect(view.container.querySelector('[data-series="argon"]')).toBeNull();
    expect(view.container.querySelectorAll('[data-reset="fiveHour"]')).toHaveLength(1);
    expect(view.container.querySelectorAll('[data-gap]')).toHaveLength(1);
    expect(view.container.querySelector('[data-threshold]')).toBeNull();

    // Daily: a day with no use draws no bars; the approximate day is dimmed.
    expect(view.container.querySelectorAll('[data-day="2026-11-14"] [data-bar]')).toHaveLength(0);
    const bars = view.container.querySelectorAll('[data-day="2026-11-15"] [data-bar]');
    expect(bars).toHaveLength(2);
    expect(bars[0].getAttribute('fill-opacity')).toBe('0.55');

    // Windows: newest first; a finished window that hit the limit says so.
    const rows = view.container.querySelectorAll('tr[data-window]');
    expect(rows).toHaveLength(3);
    expect(rows[0].textContent).toContain('In progress');
    expect(rows[2].textContent).toContain('Yes');
    expect(rows[2].textContent).toContain('2h 0m');
  });

  it('switches provider and range, and filters the window table', async () => {
    mockHistory();
    const view = await mount({ provider: 'codex' });
    await act(async () => { fireEvent.click(view.getByRole('tab', { name: 'Claude' })); });
    expect(tauri.invoke).toHaveBeenLastCalledWith('get_usage_history', { series: 'claude', rangeSeconds: 7 * 24 * H });
    await act(async () => { fireEvent.click(view.getByRole('button', { name: '90 days' })); });
    expect(tauri.invoke).toHaveBeenLastCalledWith('get_usage_history', { series: 'claude', rangeSeconds: 90 * 24 * H });

    const filters = within(view.getByRole('group', { name: 'Window' }));
    fireEvent.click(filters.getByRole('button', { name: 'Weekly' }));
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(1);
    expect(view.container.querySelector('tr[data-window]')!.getAttribute('data-window')).toBe('weekly');
  });

  it.each(['series', 'range'])('hides all old results while changing %s and after failure', async change => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    mockHistory();
    const view = await mount({ provider: 'codex' });
    const read = deferred<HistoryViewData>();
    tauri.invoke.mockReturnValueOnce(read.promise);
    const target = change === 'series' ? view.getByRole('tab', { name: 'Claude' }) : view.getByRole('button', { name: '90 days' });
    fireEvent.click(target);
    expect(view.getByText('Loading usage history…')).toBeTruthy();
    expect(view.container.querySelector('[data-series], [data-day], tr[data-window]')).toBeNull();
    await act(async () => { read.reject(new Error('read failed')); });
    expect(view.getByRole('alert')).toBeTruthy();
    expect(view.container.querySelector('[data-series], [data-day], tr[data-window]')).toBeNull();
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Retry' })); });
    expect(view.queryByRole('alert')).toBeNull();
    expect(tauri.invoke).toHaveBeenCalledWith('get_usage_history', {
      series: change === 'series' ? 'claude' : 'codex', rangeSeconds: (change === 'range' ? 90 : 7) * 24 * H,
    });
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(3);
  });

  it('ignores old responses after switching away and back to the same series', async () => {
    const first = deferred<HistoryViewData>();
    const second = deferred<HistoryViewData>();
    tauri.invoke.mockResolvedValueOnce(SERIES).mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise).mockResolvedValueOnce(fiveHourOnly('codex'));
    const view = await mount({ provider: 'codex' });
    fireEvent.click(view.getByRole('tab', { name: 'Claude' }));
    await act(async () => { fireEvent.click(view.getByRole('tab', { name: 'Local Codex' })); });
    await act(async () => { first.resolve(viewFor('codex')); second.reject(new Error('late failure')); });
    expect(view.queryByRole('alert')).toBeNull();
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(2);
  });

  it('keeps same-query results with the last update time if a quiet refresh fails', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    mockHistory();
    const view = await mount();
    const read = deferred<HistoryViewData>();
    tauri.invoke.mockResolvedValueOnce(SERIES).mockReturnValueOnce(read.promise);
    await refreshHistory();
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(3);
    await act(async () => { read.reject(new Error('temporary')); });
    expect(view.getByRole('alert').textContent).toMatch(/Last updated .+/);
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(3);
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Retry' })); });
    expect(view.queryByRole('alert')).toBeNull();
  });

  it('preserves list errors independently of successful detail refreshes', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    mockHistory();
    const view = await mount();
    tauri.invoke.mockRejectedValueOnce(new Error('list unavailable')).mockResolvedValueOnce(fiveHourOnly('codex'));
    await refreshHistory();
    expect(view.getByRole('alert')).toBeTruthy();
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(2);
  });

  it('ignores a late initial list and a pending detail after a newer empty list', async () => {
    const initial = deferred<HistorySeriesInfo[]>();
    const detail = deferred<HistoryViewData>();
    tauri.invoke.mockReturnValueOnce(initial.promise).mockResolvedValueOnce(SERIES)
      .mockReturnValueOnce(detail.promise).mockResolvedValueOnce([]);
    const view = await mount();
    await refreshHistory();
    expect(view.getByRole('tab', { name: 'Local Codex' })).toBeTruthy();
    view.rerender(<HistoryView settings={{ ...DEFAULT_SETTINGS, provider: 'claude' }} />);
    expect(await view.findByText(/No readings in the last 90 days/)).toBeTruthy();
    await act(async () => { initial.resolve(SERIES); detail.resolve(viewFor('codex')); });
    expect(view.queryByRole('tab')).toBeNull();
    expect(view.container.querySelector('tr[data-window]')).toBeNull();
    expect(view.getByText(/No readings in the last 90 days/)).toBeTruthy();
  });

  it.each(['series', 'range', 'refresh'])('preserves a valid filter and clears it when absent after a %s change', async change => {
    mockHistory();
    const view = await mount({ provider: 'codex' });
    const filter = (name: string) => within(view.getByRole('group', { name: 'Window' })).getByRole('button', { name });
    fireEvent.click(filter('Weekly'));
    await act(async () => { fireEvent.click(view.getByRole('button', { name: '90 days' })); });
    expect(filter('Weekly').getAttribute('aria-pressed')).toBe('true');
    if (change === 'refresh') tauri.invoke.mockResolvedValueOnce(SERIES);
    tauri.invoke.mockResolvedValueOnce(fiveHourOnly(change === 'series' ? 'claude' : 'codex'));
    if (change === 'refresh') await refreshHistory();
    else await act(async () => {
      fireEvent.click(change === 'series' ? view.getByRole('tab', { name: 'Claude' }) : view.getByRole('button', { name: '24 hours' }));
    });
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(2);
    expect(filter('All').getAttribute('aria-pressed')).toBe('true');
    await act(async () => { fireEvent.click(view.getByRole('button', { name: '7 days' })); });
    expect(filter('All').getAttribute('aria-pressed')).toBe('true');
  });

  it.each([['weekly', 'Weekly'], ['argon', 'Argon weekly']] as const)(
    'keeps %s on the chart but resets the table filter when reset times are missing', async (kind, name) => {
      const initial = viewFor('codex');
      initial.windows[1].kind = kind;
      const next = fiveHourOnly('claude');
      next.points = next.points.map(point => ({ ...point, [kind]: 30 }));
      tauri.invoke.mockResolvedValueOnce(SERIES).mockResolvedValueOnce(initial).mockResolvedValueOnce(next);
      const view = await mount({ provider: 'codex' });
      const filters = () => within(view.getByRole('group', { name: 'Window' }));
      fireEvent.click(filters().getByRole('button', { name }));
      await act(async () => { fireEvent.click(view.getByRole('tab', { name: 'Claude' })); });
      expect(view.container.querySelector(`[data-series="${kind}"]`)).toBeTruthy();
      expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(2);
      expect(filters().queryByRole('button', { name })).toBeNull();
      expect(filters().getByRole('button', { name: 'All' }).getAttribute('aria-pressed')).toBe('true');
    },
  );

  it('shows the crosshair readout on hover and from the keyboard', async () => {
    mockHistory();
    const view = await mount();
    const chart = view.getByRole('img', { name: 'Remaining quota over time' });
    fireEvent.keyDown(chart, { key: 'End' });
    const tooltip = view.getByRole('tooltip');
    expect(tooltip.textContent).toContain('80%');
    expect(tooltip.textContent).toContain('50%');
    fireEvent.keyDown(chart, { key: 'Home' });
    expect(tooltip.textContent).toContain('90%');
    expect(tooltip.textContent).toContain('60%');
    fireEvent(chart, new MouseEvent('pointermove', { bubbles: true, clientX: 44 + 840 }));
    expect(tooltip.textContent).toContain('80%');
    fireEvent.keyDown(chart, { key: 'Escape' });
    expect(view.queryByRole('tooltip')).toBeNull();
  });

  it.each([false, true])('shows enabled DSH zero thresholds with fractional precision (used=%s)', async showUsed => {
    const series = 'dsh-synthetic';
    const data = { ...viewFor(series), provider: 'dsh' as const };
    data.points = [
      { t: DAY0, seg: 0, fiveHour: 99.6, weekly: 94.6, argon: null },
      { t: DAY0 + H, seg: 0, fiveHour: 100, weekly: 95.1, argon: null },
    ];
    tauri.invoke.mockResolvedValueOnce([{ ...SERIES[0], series, provider: 'dsh' }]).mockResolvedValueOnce(data);
    const prefs = { ...DEFAULT_SETTINGS.providerPreferences, dsh: {
      ...DEFAULT_SETTINGS.providerPreferences.dsh, protectionEnabled: true, monitorEnabled: true,
      fiveHourThresholdPercent: 0, weeklyThresholdPercent: 0,
    } };
    const view = await mount({ provider: 'dsh', providerPreferences: prefs, historyShowUsed: showUsed });
    const lines = view.container.querySelectorAll('[data-threshold] line');
    expect(lines).toHaveLength(2);
    for (const line of lines) expect(line.getAttribute('y1')).toBe(showUsed ? '12' : '232');
    const chart = view.getByRole('img', { name: showUsed ? 'Usage over time' : 'Remaining quota over time' });
    fireEvent.keyDown(chart, { key: 'Home' });
    expect(view.getByRole('tooltip').textContent).toContain(showUsed ? '99.6%' : '0.4%');
    expect(view.getByRole('tooltip').textContent).toContain(showUsed ? '94.6%' : '5.4%');
    fireEvent.keyDown(chart, { key: 'End' });
    expect(view.getByRole('tooltip').textContent).toContain(showUsed ? '100%' : '0%');
    expect(view.getByRole('tooltip').textContent).toContain(showUsed ? '95.1%' : '4.9%');
    expect(view.getByText(/DSH uses the exact balance/)).toBeTruthy();
    view.rerender(<HistoryView settings={{ ...DEFAULT_SETTINGS, provider: 'dsh' }} />);
    expect(view.container.querySelector('[data-threshold]')).toBeNull();
  });

  it('draws protection thresholds at their remaining percentages', async () => {
    mockHistory();
    const prefs = { ...DEFAULT_SETTINGS.providerPreferences, codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, protectionEnabled: true } };
    const view = await mount({ providerPreferences: prefs });
    expect(view.getByText(/rounding to a whole percent/)).toBeTruthy();
    expect(view.container.querySelector('[data-threshold="fiveHour"] line')!.getAttribute('y1')).toBe('221'); // 5% remaining
    expect(view.container.querySelector('[data-threshold="weekly"] line')!.getAttribute('y1')).toBe('227.6'); // 2% remaining
    const axis = view.getByRole('img', { name: 'Remaining quota over time' });
    expect(within(axis).getByText('100%').getAttribute('y')).toBe('12');
    expect(within(axis).getByText('0%').getAttribute('y')).toBe('232');
  });

  it('switches the timeline between remaining and used quota', async () => {
    mockHistory();
    const onPatchSettings = vi.fn();
    const prefs = { ...DEFAULT_SETTINGS.providerPreferences, codex: { ...DEFAULT_SETTINGS.providerPreferences.codex, protectionEnabled: true } };
    const remaining = await mount({ providerPreferences: prefs }, onPatchSettings);
    const mode = remaining.getByRole('combobox', { name: 'Display mode' }) as HTMLSelectElement;
    expect(mode.value).toBe('remaining');
    fireEvent.change(mode, { target: { value: 'remaining' } });
    expect(onPatchSettings).not.toHaveBeenCalled();
    fireEvent.change(mode, { target: { value: 'used' } });
    expect(onPatchSettings).toHaveBeenCalledWith({ historyShowUsed: true });
    expect(onPatchSettings).toHaveBeenCalledTimes(1);
    cleanup();

    const used = await mount({ providerPreferences: prefs, historyShowUsed: true }, onPatchSettings);
    expect((used.getByRole('combobox', { name: 'Display mode' }) as HTMLSelectElement).value).toBe('used');
    expect(used.getByRole('heading', { name: 'Usage over time' })).toBeTruthy();
    const fiveHour = used.container.querySelector('[data-series="fiveHour"]')!;
    const usedYs = [...fiveHour.getAttribute('d')!.matchAll(/[ML][\d.]+,([\d.]+)/g)].map(match => Number(match[1]));
    expect(usedYs).toEqual([210, 100, 221, 188]); // used 10 → 60, reset to 5 → 20
    expect(Number(used.container.querySelector('[data-threshold="fiveHour"] line')!.getAttribute('y1'))).toBeCloseTo(23); // 95% used
    const chart = used.getByRole('img', { name: 'Usage over time' });
    fireEvent.keyDown(chart, { key: 'Home' });
    expect(used.getByRole('tooltip').textContent).toContain('10%');
  });

  it('selects a series from the compact picker and keeps both navigation modes in sync', async () => {
    mockHistory();
    const view = await mount({ provider: 'codex' });
    const picker = view.getByRole('combobox', { name: 'Providers' }) as HTMLSelectElement;
    await act(async () => { fireEvent.change(picker, { target: { value: 'claude' } }); });
    expect(tauri.invoke).toHaveBeenLastCalledWith('get_usage_history', { series: 'claude', rangeSeconds: 7 * 24 * H });
    expect(view.getByRole('tab', { name: 'Claude' }).getAttribute('aria-selected')).toBe('true');
    await act(async () => { fireEvent.click(view.getByRole('tab', { name: 'Local Codex' })); });
    expect(picker.value).toBe('codex');
  });

  it('labels the latest historical sample without substituting older or rounded values', () => {
    const data = viewFor('codex');
    data.points[3] = { ...data.points[3], fiveHour: 99.6, weekly: null };
    const chart = (showUsed: boolean) => <TimelineChart view={data} kinds={['fiveHour', 'weekly']} thresholds={{}} showUsed={showUsed} />;
    const view = render(chart(false));
    const readings = () => [...view.container.querySelectorAll('.viz-legend strong')].map(el => el.textContent);
    expect(view.getByText(/Latest reading/)).toBeTruthy();
    expect(readings()).toEqual(['0.4%', '—']);
    view.rerender(chart(true));
    expect(readings()).toEqual(['99.6%', '—']);
  });

  it('has no mode switch without a way to save it', async () => {
    mockHistory();
    const view = await mount();
    expect(view.queryByRole('combobox', { name: 'Display mode' })).toBeNull();
  });

  it('keeps missing Argon readings absent and maps an isolated point to remaining quota', () => {
    const data = viewFor('codex');
    data.points = [
      { t: DAY0, seg: 0, fiveHour: null, weekly: null, argon: null },
      { t: DAY0 + H, seg: 0, fiveHour: null, weekly: null, argon: 20 },
      { t: DAY0 + 2 * H, seg: 0, fiveHour: null, weekly: null, argon: null },
    ];
    const view = render(<TimelineChart view={data} kinds={['argon']} thresholds={{}} />);
    const dot = view.container.querySelector('[data-isolated="argon"]')!;
    expect(Number(dot.getAttribute('cy'))).toBeCloseTo(56); // 20% used = 80% remaining
    expect(view.container.querySelector('[data-series="argon"]')!.getAttribute('d')!.match(/[ML]/g)).toHaveLength(1);
    fireEvent.keyDown(view.getByRole('img', { name: 'Remaining quota over time' }), { key: 'Home' });
    expect(view.getByRole('tooltip').textContent).toContain('—');
  });

  it.each([false, true])('only breaks the reset window and shows both isolated readings (used %s)', showUsed => {
    const data = viewFor('codex');
    data.points = [
      { t: DAY0, seg: 0, fiveHour: 90, weekly: 20, argon: null },
      { t: DAY0 + 60, seg: 0, fiveHour: 1, weekly: 20, argon: null, breakBefore: ['fiveHour'] },
    ];
    data.resets = [{ kind: 'fiveHour', t: DAY0 + 30 }];
    data.gaps = [];
    const { container } = render(<TimelineChart view={data} kinds={['fiveHour', 'weekly']} thresholds={{}} showUsed={showUsed} />);
    expect(container.querySelector('[data-series="fiveHour"]')!.getAttribute('d')!.match(/[ML]/g)).toEqual(['M', 'M']);
    expect(container.querySelectorAll('[data-isolated="fiveHour"]')).toHaveLength(2);
    expect(container.querySelectorAll('[data-reset="fiveHour"]')).toHaveLength(1);
    expect(container.querySelector('[data-series="weekly"]')!.getAttribute('d')!.match(/[ML]/g)).toEqual(['M', 'L']);
    expect(container.querySelectorAll('[data-isolated="weekly"]')).toHaveLength(0);
  });

  it('does not round a window close to its limit up to 100%', () => {
    const row = { ...viewFor('codex').windows[2], peak: 99.99, unusedAtReset: 0.01, hitLimit: false, limitAt: null, timeToLimitSecs: null };
    const view = render(<WindowTable windows={[row]} filter="all" onFilterChange={() => {}} />);
    for (const text of ['99.99%', '0.01%', 'No']) expect(view.getByText(text)).toBeTruthy();
  });

  it('offers the daily numbers as a table', async () => {
    mockHistory();
    const view = await mount();
    fireEvent.click(view.getByRole('button', { name: 'Show table' }));
    expect(view.getByText('Includes time without readings')).toBeTruthy();
  });

  it('explains an empty history and a disabled recorder', async () => {
    mockHistory([]);
    const view = await mount({ recordUsageHistory: false });
    expect(view.getByText(/No readings in the last 90 days/)).toBeTruthy();
    expect(view.getByText(/Recording is off/)).toBeTruthy();
    expect(tauri.invoke).not.toHaveBeenCalledWith('get_usage_history', expect.anything());
  });

  it('reports a failed load with a retry', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    mockHistory();
    tauri.invoke.mockRejectedValueOnce(new Error('boom'));
    const view = await mount();
    expect(view.getByRole('alert').textContent).toContain('Could not load usage history.');

    fireEvent.click(view.getByRole('button', { name: 'Retry' }));

    expect(await view.findByRole('img', { name: 'Remaining quota over time' })).toBeTruthy();
    expect(view.queryByRole('alert')).toBeNull();
    expect(tauri.invoke.mock.calls.filter(([command]) => command === 'get_usage_history_series')).toHaveLength(2);
  });

  it('invalidates immediately without a monitor event, ignores late replies and shows later recordings', async () => {
    mockHistory();
    const view = await mount({ provider: 'codex' });
    const oldList = deferred<HistorySeriesInfo[]>();
    const oldDetail = deferred<HistoryViewData>();
    const cleared = deferred<HistorySeriesInfo[]>();
    tauri.invoke.mockReturnValueOnce(oldList.promise).mockReturnValueOnce(oldDetail.promise)
      .mockReturnValueOnce(cleared.promise);
    await refreshHistory();
    await act(async () => { events.emit('usage_history_changed', 2); });
    expect(view.queryByRole('tab')).toBeNull();
    expect(view.container.querySelector('[data-series], tr[data-window]')).toBeNull();
    expect(tauri.invoke).toHaveBeenLastCalledWith('get_usage_history_series');
    await act(async () => {
      oldList.resolve(SERIES);
      oldDetail.resolve(viewFor('codex'));
      cleared.resolve([]);
    });
    expect(view.getByText(/No readings in the last 90 days/)).toBeTruthy();
    await act(async () => { events.emit('usage_history_changed', 1); });
    expect(view.queryByRole('tab')).toBeNull();
    await refreshHistory();
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(3);
  });

  it('checks missed revisions after subscribing and on focus, refetching only after changes', async () => {
    mockHistory();
    const view = await mount({ provider: 'codex' });
    expect(tauri.revision).toHaveBeenCalledTimes(1);
    const before = tauri.invoke.mock.calls.length;
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    expect(tauri.invoke).toHaveBeenCalledTimes(before);
    tauri.revision.mockResolvedValue(3);
    tauri.invoke.mockResolvedValueOnce([SERIES[0]]);
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    expect(view.queryByRole('tab', { name: 'Local Codex' })).toBeNull();
    expect(view.getByRole('tab', { name: 'Claude' }).getAttribute('aria-selected')).toBe('true');
    expect(tauri.invoke).toHaveBeenLastCalledWith('get_usage_history', { series: 'claude', rangeSeconds: 7 * 24 * H });
  });

  it.each(['list', 'detail'])('warns about a partial %s without discarding readable points and retries it', async source => {
    mockHistory();
    const list = SERIES.map(item => ({ ...item, partial: source === 'list' }));
    tauri.invoke.mockResolvedValueOnce(list).mockResolvedValueOnce({ ...viewFor('codex'), partial: source === 'detail' });
    const view = await mount({ provider: 'codex' });
    expect(view.getByRole('alert').textContent).toContain('Some usage history could not be read.');
    expect(view.container.querySelectorAll('tr[data-window]')).toHaveLength(3);
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Retry' })); });
    expect(tauri.invoke).toHaveBeenCalledWith('get_usage_history_series', { retry: true });
    expect(view.queryByRole('alert')).toBeNull();
  });

  it('refreshes quietly when a monitor publishes a new reading', async () => {
    mockHistory();
    await mount();
    const calls = tauri.invoke.mock.calls.filter(([command]) => command === 'get_usage_history').length;
    await act(async () => { events.emit('monitor_updated', {}); });
    expect(tauri.invoke.mock.calls.filter(([command]) => command === 'get_usage_history').length).toBe(calls + 1);
  });
});
