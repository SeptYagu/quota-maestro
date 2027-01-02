import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Profiler, type ComponentProps } from 'react';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { OverlayView } from './OverlayView';
import { ProviderLogo } from './ProviderLogo';
import { mergeSettingsPatch } from '../providerSettings';
import { CodexUsage, DEFAULT_SETTINGS, type DshAccountReading, type QuotaDisplayMode, type Provider } from '../types';
import i18n from '../i18n';

const modeSettings = (quotaDisplayMode: QuotaDisplayMode, provider: Provider = 'codex') =>
  mergeSettingsPatch(DEFAULT_SETTINGS, { providerPreferences: { [provider]: { quotaDisplayMode } } });

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(async () => {}),
  setSize: vi.fn(async () => {}),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: tauri.invoke }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    setSize: tauri.setSize,
    scaleFactor: async () => 1,
    onScaleChanged: async () => () => {},
  }),
  LogicalSize: class { constructor(public width: number, public height: number) {} },
}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, callback: (event: { payload: unknown }) => void) => {
    tauri.listeners.set(name, callback);
    return () => { tauri.listeners.delete(name); };
  },
}));

const now = 1_800_000_000;
const usage: CodexUsage = {
  fiveHourRemainingPercent: 69, fiveHourBurnRatePerHour: 16.8,
  weekRemainingPercent: 62, weekBurnRatePerHour: 0.6,
  creditsDisplay: '12.5', creditsBalance: '12.5', hasCredits: true,
  fiveHourResetsAt: now + 4 * 3600 + 29 * 60,
  weekResetsAt: now + 6 * 86400 + 5 * 3600, fetchedAt: now,
};
let originalFonts: PropertyDescriptor | undefined;

beforeEach(async () => {
  vi.clearAllMocks();
  tauri.listeners.clear();
  await i18n.changeLanguage('en-US');
  vi.spyOn(Date, 'now').mockReturnValue(now * 1000);
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
  originalFonts = Object.getOwnPropertyDescriptor(document, 'fonts');
  Object.defineProperty(document, 'fonts', {
    configurable: true, value: { ready: Promise.resolve() },
  });
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({
    width: 270, height: 90,
  } as DOMRect);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  if (originalFonts) Object.defineProperty(document, 'fonts', originalFonts);
  else Reflect.deleteProperty(document, 'fonts');
});

it.each(['grouped', 'stacks'] as const)('keeps MiniMax unlimited and bonus credits in the existing %s columns', overlayLayout => {
  const sample = { ...usage, weekUnlimited: true, weekRemainingPercent: null, weekResetsAt: null, bonusCreditsDisplay: '800.00' };
  const settings = { ...DEFAULT_SETTINGS, overlayLayout };
  const { container, rerender } = render(<OverlayView provider="codex" settings={settings} usage={usage} isLoading={false} />);
  const dividerCount = container.querySelectorAll('.overlay-divider').length;
  rerender(<OverlayView provider="minimax" settings={settings} usage={sample} isLoading={false} />);
  expect(screen.getByText('∞')).toBeTruthy();
  expect(screen.queryByText('--%')).toBeNull();
  const credit = within(screen.getByRole('group', { name: 'CREDITS' }));
  expect(credit.getByText('12.50')).toBeTruthy();
  expect(credit.getByText('BCR 800.00')).toBeTruthy();
  expect(container.querySelectorAll('.overlay-credit')).toHaveLength(1);
  expect(container.querySelectorAll('.overlay-divider')).toHaveLength(dividerCount);
});

it('uses Russian quota abbreviations and a decimal comma in the compact overlay', async () => {
  await i18n.changeLanguage('ru-RU');
  const view = render(<OverlayView settings={{ ...DEFAULT_SETTINGS, overlayLayout: 'grouped', showCredits: true }} usage={usage} isLoading={false} />);
  for (const label of ['5 ч', 'Нед.', 'Кр.', '12,50']) {
    expect(view.getByText(label)).toBeTruthy();
  }
});

describe.each(['grouped', 'stacks'] as const)('%s layout', (overlayLayout) => {
  const settings = { ...DEFAULT_SETTINGS, overlayLayout, showProviderLogo: false };

  it('keeps each countdown with its quota and renders the credit balance', () => {
    const { container } = render(<OverlayView settings={settings} usage={usage} isLoading={false} />);
    const five = within(screen.getByRole('group', { name: '5 HOUR' }));
    expect(five.getByText('69%')).toBeTruthy();
    expect(five.getByText('4h 29m')).toBeTruthy();
    expect(five.getByText('16.8%/h')).toBeTruthy();
    expect(five.getByText('16.8%/h').parentElement?.classList.contains('overlay-meta-row')).toBe(true);
    const weekly = within(screen.getByRole('group', { name: 'WEEKLY' }));
    expect(weekly.getByText('62%')).toBeTruthy();
    expect(weekly.getByText('6d 05h')).toBeTruthy();
    expect(weekly.getByText('0.6%/h')).toBeTruthy();
    expect(within(screen.getByRole('group', { name: 'CREDITS' })).getByText('12.50')).toBeTruthy();
    expect(within(screen.getByRole('group', { name: 'CREDITS' })).queryByText(/%\/h$/)).toBeNull();
    expect(container.querySelectorAll('.overlay-divider').length).toBe(overlayLayout === 'grouped' ? 2 : 0);
    expect(screen.queryByText('Balance') !== null).toBe(overlayLayout === 'stacks');
  });

  it('keeps meters passive and distinguishes missing and exhausted quotas', () => {
    const view = render(<OverlayView settings={settings} usage={usage} isLoading={false} />);
    const meters = () => Array.from(view.container.querySelectorAll<HTMLElement>('.overlay-meter'));
    expect(meters().map(node => node.querySelector('span')?.style.width)).toEqual(['69%', '62%']);
    expect(meters().every(node => node.getAttribute('aria-hidden') === 'true')).toBe(true);
    view.rerender(<OverlayView settings={settings}
      usage={{ ...usage, fiveHourRemainingPercent: null, weekRemainingPercent: 0 }} isLoading={false} />);
    expect(meters()[0].classList.contains('overlay-unknown')).toBe(true);
    expect(meters()[0].childElementCount).toBe(0);
    expect(meters()[1].querySelector('span')?.style.width).toBe('0%');
    expect(screen.queryByRole('progressbar')).toBeNull();
  });

  it('shows only the projected Antigravity weekly quota, including legacy Argon snapshots', () => {
    const sample = { ...usage, hasCredits: false, argonWeekRemainingPercent: 42 };
    const props = { settings, provider: 'antigravity' as const, isLoading: false };
    const view = render(<OverlayView {...props} usage={sample} />);
    expect(view.container.querySelectorAll('.overlay-quota')).toHaveLength(2);
    expect(screen.getByText('62%')).toBeTruthy();
    expect(screen.queryByText('42%')).toBeNull();
    view.rerender(<OverlayView {...props} usage={{ ...sample, weeklyIsArgon: true,
      geminiWeekRemainingPercent: 77, weekRemainingPercent: 42, weekBurnRatePerHour: 0.9 }} />);
    const weekly = within(screen.getByRole('group', { name: 'WEEKLY' }));
    expect(weekly.getByText('42%')).toBeTruthy();
    expect(weekly.getByText('0.9%/h')).toBeTruthy();
    expect(screen.queryByText('77%')).toBeNull();
    expect(screen.queryByRole('group', { name: 'ARGON' })).toBeNull();
  });

  it.each(['left', 'right', 'top', 'bottom'] as const)('names the projected weekly pool at the %s edge', edge => {
    const dockState = { docked: true, edge, expanded: false, hidden: false };
    const sample = { ...usage, weeklyIsArgon: true, weekRemainingPercent: 42, geminiWeekRemainingPercent: 77 };
    const pill = (provider: 'antigravity' | 'codex', showFive: boolean, reading: CodexUsage) =>
      <OverlayView settings={{ ...settings, providerPreferences: modeSettings(showFive ? 'both' : 'weeklyOnly', provider).providerPreferences }} provider={provider} usage={reading}
        isLoading={false} dockState={dockState} />;
    const view = render(pill('antigravity', true, sample));
    const bars = () => screen.getAllByRole('progressbar').map(bar => [
      bar.getAttribute('aria-label'), bar.getAttribute('aria-valuenow'),
    ]);
    expect(bars()).toEqual([['5 HOUR', '69'], ['WEEKLY', '42']]);
    expect(screen.getByRole('group', { name: '5 HOUR / WEEKLY' })).toBeTruthy();
    view.rerender(pill('antigravity', false, { ...sample, geminiWeekRemainingPercent: null }));
    expect(bars()).toEqual([['WEEKLY', '42']]);
    view.rerender(pill('antigravity', false, { ...sample, weekRemainingPercent: null }));
    expect(bars()).toEqual([['WEEKLY', null]]);
    view.rerender(pill('antigravity', false, { ...usage, argonWeekRemainingPercent: 42 }));
    expect(bars()).toEqual([['WEEKLY', '62']]);
    view.rerender(pill('codex', false, sample));
    expect(bars()).toEqual([['WEEKLY', '42']]);
  });
});

const groupedSettings = { ...DEFAULT_SETTINGS, overlayLayout: 'grouped', showProviderLogo: false } as const;

it('removes the credit group and its separator from the grouped capsule', () => {
  const settings = { ...groupedSettings, showProviderLogo: true };
  const { rerender, container } = render(<OverlayView settings={settings} usage={usage} isLoading={false} />);
  expect(container.querySelectorAll('.overlay-divider')).toHaveLength(3);
  rerender(<OverlayView settings={{ ...settings, showCredits: false }} usage={usage} isLoading={false} />);
  expect(screen.queryByRole('group', { name: 'CREDITS' })).toBeNull();
  expect(container.querySelectorAll('.overlay-divider')).toHaveLength(2);
});

it.each(['codex', 'dsh', 'claude', 'antigravity'] as const)('shows the %s logo before the quotas and never a Claude credit group', (provider) => {
  const { container, rerender } = render(
    <OverlayView settings={{ ...groupedSettings, provider, showProviderLogo: true }} usage={{ ...usage, hasCredits: provider !== 'claude' }} isLoading={false} />,
  );
  const current = provider === 'claude' ? 'Claude' : provider === 'dsh' ? 'DSH Codex subscription' : provider === 'antigravity' ? 'Antigravity' : 'Local Codex';
  const logo = screen.getByRole('button', { name: i18n.t('singleProviderHint', { current }) });
  expect(logo.classList.contains('overlay-provider')).toBe(true);
  expect(logo.querySelector('svg')?.getAttribute('data-provider')).toBe(provider);
  // Same position the provider label had: the first element of the capsule.
  expect(container.querySelector('.overlay-capsule')?.firstElementChild).toBe(logo);
  expect(screen.queryByText('Claude')).toBeNull();
  expect(screen.queryByRole('group', { name: 'CREDITS' }) !== null).toBe(provider !== 'claude');

  if (provider === 'antigravity') {
    rerender(<OverlayView settings={{ ...groupedSettings, provider, showProviderLogo: true }} usage={{ ...usage, hasCredits: false }} isLoading={false} />);
    expect(screen.queryByRole('group', { name: 'CREDITS' })).toBeNull();
  }

  rerender(<OverlayView settings={{ ...groupedSettings, provider, showProviderLogo: false }} usage={usage} isLoading={false} />);
  expect(container.querySelector('.overlay-provider')).toBeNull();
});

it.each(['∞', '—', '0'])('preserves credit state %s', (creditsDisplay) => {
  render(<OverlayView settings={groupedSettings} usage={{ ...usage, creditsDisplay }} isLoading={false} />);
  expect(within(screen.getByRole('group', { name: 'CREDITS' }))
    .getByText(creditsDisplay === '0' ? '0.00' : creditsDisplay)).toBeTruthy();
});

it('renders missing quotas, reset times and balance without fabricating values', () => {
  render(<OverlayView settings={groupedSettings} usage={null} isLoading={true} />);
  expect(screen.getAllByText('--%').length).toBe(2);
  expect(screen.getAllByText('--h --m').length).toBe(2);
  expect(screen.getAllByText('—')).toHaveLength(3);
  expect(screen.getByRole('status', { name: 'Refreshing usage' })).toBeTruthy();
});

it('opens the native menu once without expanding the overlay window', async () => {
  const { container } = render(<OverlayView settings={groupedSettings} usage={usage} isLoading={false} />);
  await waitFor(() => expect(tauri.setSize).toHaveBeenCalledTimes(1));
  fireEvent.contextMenu(container.querySelector('.overlay-capsule')!);
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('show_overlay_menu'));
  // The menu opens once; the only other call is the size report after the fit.
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('dock_window_resized'));
  expect(tauri.invoke).toHaveBeenCalledTimes(2);
  expect(tauri.setSize).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole('button')).toBeNull();
});

it('formats unavailable, tiny and bounded burn rates without semantic zero', () => {
  const { rerender } = render(<OverlayView settings={DEFAULT_SETTINGS}
    usage={{ ...usage, fiveHourBurnRatePerHour: null, weekBurnRatePerHour: 0.049 }} isLoading={false} />);
  expect(within(screen.getByRole('group', { name: '5 HOUR' })).getByText('—')).toBeTruthy();
  expect(within(screen.getByRole('group', { name: 'WEEKLY' })).getByText('<0.1%/h')).toBeTruthy();
  rerender(<OverlayView settings={DEFAULT_SETTINGS}
    usage={{ ...usage, fiveHourBurnRatePerHour: 1000, weekBurnRatePerHour: 0.05 }} isLoading={false} />);
  expect(screen.getByText('>999%/h')).toBeTruthy();
  expect(screen.getByText('0.1%/h')).toBeTruthy();
});

it('resizes after changing layout, scale, credits and translated labels', async () => {
  let measuredWidth = 270;
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
    width: measuredWidth, height: 90,
  } as DOMRect));
  const { rerender } = render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} />);
  await waitFor(() => expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 270 })));
  measuredWidth = 310.2;
  const stacks = { ...DEFAULT_SETTINGS, overlayLayout: 'stacks' as const };
  rerender(<OverlayView settings={stacks} usage={usage} isLoading={false} />);
  expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 311 }));
  measuredWidth = 443;
  rerender(<OverlayView settings={{ ...stacks, scalePercent: 250 }} usage={usage} isLoading={false} />);
  expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 443 }));
  measuredWidth = 320;
  rerender(<OverlayView settings={{ ...stacks, showCredits: false }} usage={usage} isLoading={false} />);
  expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 320 }));
  measuredWidth = 300;
  await act(async () => { await i18n.changeLanguage('zh-CN'); });
  rerender(<OverlayView settings={{ ...stacks, language: 'zh-CN' }} usage={usage} isLoading={false} />);
  expect(screen.getByText('5 小时')).toBeTruthy();
  expect(screen.getByText('每周')).toBeTruthy();
  expect(screen.getByText('余额')).toBeTruthy();
  expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 300 }));
});

it('reports every free capsule resize so the backend can keep it inside the work area', async () => {
  let measuredWidth = 270;
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
    width: measuredWidth, height: 90,
  } as DOMRect));
  const { rerender } = render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} />);
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('dock_window_resized'));
  expect(tauri.invoke).toHaveBeenCalledTimes(1);
  measuredWidth = 443;
  rerender(<OverlayView settings={{ ...DEFAULT_SETTINGS, overlayLayout: 'stacks' }} usage={usage} isLoading={false} />);
  expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 443 }));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledTimes(2));
  expect(tauri.invoke).toHaveBeenLastCalledWith('dock_window_resized');
});

it('shows separate quota bars and expands a collapsed pill on hover', async () => {
  const dockState = { docked: true, edge: 'left' as const, expanded: false, hidden: false };
  const sample = { ...usage, fiveHourRemainingPercent: 19, weekRemainingPercent: 20 };
  const { container, rerender } = render(
    <OverlayView settings={DEFAULT_SETTINGS} usage={sample} isLoading={false} dockState={dockState} />,
  );
  const bars = screen.getAllByRole('progressbar');
  expect(bars[0].getAttribute('aria-valuenow')).toBe('19');
  expect(bars[1].getAttribute('aria-valuenow')).toBe('20');
  const fillHeights = () => Array.from(container.querySelectorAll<HTMLElement>('.overlay-pill-fill'))
    .map((fill) => fill.style.height);
  expect(fillHeights()).toEqual(['19%', '20%']);
  expect(tauri.setSize).not.toHaveBeenCalled();
  expect(screen.queryByText('16.8%/h')).toBeNull();
  expect(screen.queryByText('0.6%/h')).toBeNull();

  const pill = container.querySelector('.overlay-pill-host')!;
  fireEvent.mouseEnter(pill);
  fireEvent.mouseLeave(pill);
  fireEvent.mouseDown(pill, { button: 0 });
  await waitFor(() => {
    expect(tauri.invoke).toHaveBeenCalledWith('dock_mouse_enter');
    expect(tauri.invoke).toHaveBeenCalledWith('dock_mouse_leave');
  });
  expect(tauri.invoke).not.toHaveBeenCalledWith('start_dragging');

  rerender(
    <OverlayView
      settings={DEFAULT_SETTINGS}
      usage={{ ...sample, fiveHourRemainingPercent: 50, weekRemainingPercent: 100 }}
      isLoading={false}
      dockState={{ ...dockState, edge: 'top' }}
    />,
  );
  expect(container.querySelector('.overlay-pill-host')?.getAttribute('data-dock-edge')).toBe('top');
  expect(container.querySelector('.overlay-pill-bars')?.classList.contains('overlay-pill-rotated')).toBe(true);
  expect(fillHeights()).toEqual(['50%', '100%']);

  for (const percent of [7, 1, 0, 19, 20, 49, 50, 100]) {
    rerender(
      <OverlayView
        settings={DEFAULT_SETTINGS}
        usage={{ ...sample, fiveHourRemainingPercent: percent, weekRemainingPercent: null }}
        isLoading={false}
        dockState={{ ...dockState, edge: 'right' }}
      />,
    );
    const fiveHourBar = screen.getAllByRole('progressbar')[0];
    expect(fiveHourBar.getAttribute('aria-valuenow')).toBe(String(percent));
    expect(fiveHourBar.getAttribute('data-quota-state')).toBe(percent === 0 ? 'exhausted' : null);
    const fill = fiveHourBar.querySelector<HTMLElement>('.overlay-pill-fill');
    expect(fill?.style.height).toBe(`${percent}%`);
    // The colour comes from the track position bands in CSS, not from a level class.
    expect(fill?.className).toBe('overlay-pill-fill');
    expect(screen.getAllByRole('progressbar')[1].getAttribute('aria-valuenow')).toBeNull();
  }

  // An unlimited quota has no level: a full bar in its own solid colour, not the bands.
  rerender(
    <OverlayView
      settings={DEFAULT_SETTINGS}
      usage={{ ...sample, fiveHourRemainingPercent: 40, weekUnlimited: true, weekRemainingPercent: null }}
      isLoading={false}
      dockState={{ ...dockState, edge: 'right' }}
    />,
  );
  const weeklyBar = screen.getAllByRole('progressbar')[1];
  expect(weeklyBar.getAttribute('data-quota-state')).toBe('unlimited');
  const unlimitedFill = weeklyBar.querySelector<HTMLElement>('.overlay-pill-fill');
  expect(unlimitedFill?.className).toBe('overlay-pill-fill overlay-unlimited');
  expect(unlimitedFill?.style.height).toBe('100%');
  expect(screen.getAllByRole('progressbar')[0].querySelector('.overlay-pill-fill')?.className).toBe('overlay-pill-fill');
});

it('paints pill fills in five fixed 20% colour bands, red at the bottom, in both themes', () => {
  const css = readFileSync(resolve(process.cwd(), 'src/index.css'), 'utf8');
  const bands = (block: string | undefined, value = '#[0-9a-f]{6}') => [1, 2, 3, 4, 5]
    .map((band) => block?.match(new RegExp(`--overlay-band-${band}:\\s*(${value});`, 'i'))?.[1]);
  const light = css.match(/^\.overlay-surface \{([^}]*)\}/m)?.[1];
  const dark = css.match(/@media \(prefers-color-scheme: dark\) \{\s*\.overlay-surface \{([^}]*)\}/)?.[1];
  expect(bands(light)).toEqual(['#c6001a', '#d36d00', '#dfb100', '#6aaf00', '#00773b']);
  expect(bands(dark)).toEqual(['#fe4120', '#febb7c', '#fdff7a', '#90fe92', '#00ff55']);

  // One band image the length of the whole track, pinned to its bottom: a partly
  // filled bar shows only the bands it reaches, each at its own place on the track.
  const fill = (css.match(/^\.overlay-pill-fill \{([^}]*)\}/m)?.[1] ?? '')
    .replace(/\s+/g, ' ').replace(/\( /g, '(').replace(/ \)/g, ')');
  expect(fill).toContain(
    'linear-gradient(to top, var(--overlay-band-1) 0 20%, var(--overlay-band-2) 20% 40%, '
      + 'var(--overlay-band-3) 40% 60%, var(--overlay-band-4) 60% 80%, var(--overlay-band-5) 80%) '
      + 'left bottom / 100% var(--pill-track-length) no-repeat',
  );
  expect(css).toMatch(/^\.overlay-pill-bars \{[^}]*--pill-track-length: 72px;[^}]*height: var\(--pill-track-length\);/m);
  // No level colours on the pill fill; only an unlimited quota's own colour overrides the bands.
  expect(css).not.toMatch(/\.overlay-pill-fill\.overlay-(healthy|warning|low)\b/);
  // An exhausted bar's hollow endpoint takes the colour of the band it sits in.
  expect(css).toMatch(/\[data-quota-state="exhausted"\]::after \{[^}]*border: 1px solid var\(--overlay-band-1\);/);
  // Windows high contrast draws the data marks in its own palette, so the bands become one solid mark.
  const forced = css.match(
    /@media \(forced-colors: active\) \{\s*(?:\/\*[\s\S]*?\*\/\s*)?\.overlay-pill-track[^{]*\{([^}]*)\}/,
  )?.[1];
  expect(bands(forced, 'CanvasText')).toEqual(Array(5).fill('CanvasText'));
});

it.each(['left', 'right', 'top', 'bottom'] as const)('keeps the %s edge logo passive and respects rotation and logo preferences', edge => {
  const dockState = { docked: true, edge, expanded: false, hidden: false };
  const renderPill = (quotaCarouselEnabled: boolean, showProviderLogo: boolean) =>
    <OverlayView settings={{ ...DEFAULT_SETTINGS, quotaCarouselEnabled, showProviderLogo, showPercentageGrid: true }}
      dockState={dockState} usage={usage} isLoading={false} provider="dsh" />;
  const { container, rerender } = render(renderPill(true, true));
  const pill = screen.getByRole('group', { name: /DSH/ });
  const logo = container.querySelector('.overlay-pill-logo svg')!;
  expect(logo.getAttribute('data-provider')).toBe('dsh');
  expect(logo.getAttribute('width')).toBe('14');
  expect(pill.title).toContain('DSH');
  expect(pill.querySelectorAll('.overlay-pill-tick')).toHaveLength(18);
  expect(screen.queryByRole('button')).toBeNull();
  fireEvent.mouseEnter(pill);
  expect(tauri.invoke).toHaveBeenCalledWith('dock_mouse_enter');
  expect(tauri.invoke).toHaveBeenCalledWith('set_display_interaction', { reason: 'hover', active: true });
  rerender(renderPill(true, false));
  expect(pill.querySelector('svg')).toBeNull();
  expect(pill.title).toContain('DSH');
  rerender(renderPill(false, true));
  expect(pill.hasAttribute('data-provider-logo')).toBe(false);
  expect(pill.querySelector('svg')).toBeNull();
  expect(tauri.setSize).not.toHaveBeenCalled();
});

it('represents unknown quota data with empty neutral bars', () => {
  const { container } = render(
    <OverlayView
      settings={DEFAULT_SETTINGS}
      usage={null}
      isLoading={false}
      dockState={{ docked: true, edge: 'bottom', expanded: false, hidden: false }}
    />,
  );
  expect(screen.getAllByRole('progressbar').map((bar) => bar.getAttribute('aria-valuetext')))
    .toEqual(['Unknown', 'Unknown']);
  expect(container.querySelectorAll('.overlay-pill-fill')).toHaveLength(0);
  expect(container.querySelector('.overlay-pill-bars')?.classList.contains('overlay-pill-rotated')).toBe(true);
});

it('draws nine 10% grid lines per pill bar only when the setting is on', () => {
  const dockState = { docked: true, edge: 'left' as const, expanded: false, hidden: false };
  const { container, rerender } = render(
    <OverlayView
      settings={{ ...DEFAULT_SETTINGS, showPercentageGrid: true }}
      usage={usage}
      isLoading={false}
      dockState={dockState}
    />,
  );
  const tracks = container.querySelectorAll('.overlay-pill-track');
  expect(tracks.length).toBe(2);
  const expected = ['10%', '20%', '30%', '40%', '50%', '60%', '70%', '80%', '90%'];
  tracks.forEach((track) => {
    const ticks = track.querySelectorAll<HTMLElement>('.overlay-pill-tick');
    expect(ticks.length).toBe(9);
    expect(Array.from(ticks).map((tick) => tick.style.bottom)).toEqual(expected);
  });

  // Off again: the bars go back to being plain columns.
  rerender(
    <OverlayView
      settings={{ ...DEFAULT_SETTINGS, showPercentageGrid: false }}
      usage={usage}
      isLoading={false}
      dockState={dockState}
    />,
  );
  expect(container.querySelectorAll('.overlay-pill-tick').length).toBe(0);
});

it('re-measures the capsule after a docked collapse and expand cycle', async () => {
  const collapsed = { docked: true, edge: 'left' as const, expanded: false, hidden: false };
  const expanded = { ...collapsed, expanded: true };
  // The real capsule is wider/taller than the backend's provisional size; the
  // measured content size must be written back on every expand.
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
    width: 498, height: 121,
  } as DOMRect));

  const { rerender } = render(
    <OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={expanded} />,
  );
  await waitFor(() => expect(tauri.setSize).toHaveBeenLastCalledWith(
    expect.objectContaining({ width: 498, height: 121 })));
  const callsAfterExpand = tauri.setSize.mock.calls.length;

  // Collapsed pill: no content measurement, no window resize.
  rerender(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={collapsed} />);
  expect(tauri.setSize.mock.calls.length).toBe(callsAfterExpand);

  // Re-expanding with an identical content size must still re-apply the size:
  // the cached measurement was invalidated by the collapse.
  rerender(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={expanded} />);
  await waitFor(() => expect(tauri.setSize.mock.calls.length).toBeGreaterThan(callsAfterExpand));
  expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 498, height: 121 }));
  expect(tauri.invoke).toHaveBeenCalledWith('dock_window_resized');
});

const invokeCount = (command: string) => tauri.invoke.mock.calls
  .filter((call: unknown[]) => call[0] === command).length;
const refoldRequests = () => invokeCount('dock_pill_mismatch');
const resizeAcks = () => invokeCount('dock_window_resized');
const withViewport = async (body: () => void | Promise<void>) => {
  const original = { width: window.innerWidth, height: window.innerHeight };
  try { await body(); } finally { setViewport(original.width, original.height); }
};

it('asks the backend to refold a pill left inside a capsule-sized window', async () => {
  await withViewport(async () => {
    const collapsed = { docked: true, edge: 'left' as const, expanded: false, hidden: false };
    const expanded = { ...collapsed, expanded: true };
    // The pill host measures 46 x 100 at 175%; the capsule is 498 x 121.
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
      width: 80.5, height: 175,
    } as DOMRect));
    setViewport(498, 121);
    const { rerender } = render(
      <OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={expanded} />,
    );
    await waitFor(() => expect(resizeAcks()).toBeGreaterThan(0));
    const beforeFold = refoldRequests();
    const acksBeforeFold = resizeAcks();

    // The expanded frame wrote the capsule size back after the native fold, so
    // the collapsed pill renders inside a window that cuts its bars off.
    rerender(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={collapsed} />);
    expect(refoldRequests()).toBe(beforeFold + 1);

    // The same wrong size is reported once, not on every event.
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(refoldRequests()).toBe(beforeFold + 1);

    // Once the backend restores the pill size, nothing more is asked.
    setViewport(81, 175);
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(refoldRequests()).toBe(beforeFold + 1);

    // A later stale write is caught again.
    setViewport(498, 121);
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(refoldRequests()).toBe(beforeFold + 2);
    expect(tauri.setSize).not.toHaveBeenCalledWith(expect.objectContaining({ width: 80.5 }));
    // Folded corrections never pose as the expanded capsule's size report.
    expect(resizeAcks()).toBe(acksBeforeFold);
  });
});

it('does not acknowledge a hover expand before the capsule is measured', async () => {
  await withViewport(async () => {
    const collapsed = { docked: true, edge: 'left' as const, expanded: false, hidden: false };
    const expanded = { ...collapsed, expanded: true };
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
      width: 80.5, height: 175,
    } as DOMRect));
    setViewport(81, 175);
    const { rerender } = render(
      <OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={collapsed} />,
    );
    expect(refoldRequests()).toBe(0);

    // Hover: the backend writes its provisional size while React still renders
    // the pill, then invalidates the size at that same viewport.
    setViewport(749, 175);
    act(() => { window.dispatchEvent(new Event('resize')); });
    act(() => { tauri.listeners.get('overlay_size_invalidated')?.({ payload: null }); });
    // One folded correction at most, which the backend ignores while
    // expanding, and none repeated by the invalidation.
    expect(refoldRequests()).toBe(1);
    expect(resizeAcks()).toBe(0);

    // The expanded state arrives and the measured capsule is written back. Only
    // that write may end the backend's hover guard.
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
      width: 498, height: 121,
    } as DOMRect));
    rerender(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={expanded} />);
    await waitFor(() => expect(resizeAcks()).toBe(1));
    const measuredWrite = tauri.setSize.mock.calls.findIndex((call: unknown[]) =>
      (call[0] as { width: number }).width === 498);
    expect(measuredWrite).toBeGreaterThanOrEqual(0);
    const ackIndex = tauri.invoke.mock.calls.findIndex((call: unknown[]) => call[0] === 'dock_window_resized');
    expect(tauri.invoke.mock.invocationCallOrder[ackIndex])
      .toBeGreaterThan(tauri.setSize.mock.invocationCallOrder[measuredWrite]);
    expect(refoldRequests()).toBe(1);
  });
});

it('leaves a correctly sized pill alone', async () => {
  await withViewport(() => {
    const collapsed = { docked: true, edge: 'right' as const, expanded: false, hidden: false };
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
      width: 80.5, height: 175,
    } as DOMRect));
    setViewport(81, 175);
    render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={collapsed} />);
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(refoldRequests()).toBe(0);
    expect(tauri.setSize).not.toHaveBeenCalled();
  });
});

it('re-measures the capsule when the backend invalidates the window size', async () => {
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
    width: 320, height: 96,
  } as DOMRect));
  render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} />);
  await waitFor(() => expect(tauri.setSize).toHaveBeenCalledTimes(1));

  await act(async () => {
    tauri.listeners.get('overlay_size_invalidated')?.({ payload: null });
  });
  await waitFor(() => expect(tauri.setSize).toHaveBeenCalledTimes(2));
  expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 320, height: 96 }));
});

function setViewport(width: number, height: number) {
  Object.defineProperty(window, 'innerWidth', { configurable: true, value: width });
  Object.defineProperty(window, 'innerHeight', { configurable: true, value: height });
}

it('re-fits when Windows resizes the window behind its back', async () => {
  const original = { width: window.innerWidth, height: window.innerHeight };
  vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(() => ({
    width: 480, height: 67,
  } as DOMRect));
  try {
    render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} />);
    await waitFor(() => expect(tauri.setSize).toHaveBeenCalledTimes(1));

    // The resize caused by our own write matches the measurement: nothing to do.
    setViewport(480, 67);
    await act(async () => { window.dispatchEvent(new Event('resize')); });
    expect(tauri.setSize).toHaveBeenCalledTimes(1);

    // A display topology change restored an older, narrower rectangle while the
    // content kept its size. The overlay must write its real size back.
    setViewport(351, 67);
    await act(async () => { window.dispatchEvent(new Event('resize')); });
    await waitFor(() => expect(tauri.setSize).toHaveBeenCalledTimes(2));
    expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 480, height: 67 }));

    // A minimized window reports a 0x0 viewport and is left alone.
    setViewport(0, 0);
    await act(async () => { window.dispatchEvent(new Event('resize')); });
    expect(tauri.setSize).toHaveBeenCalledTimes(2);
  } finally {
    setViewport(original.width, original.height);
  }
});

it('re-reads the DPI compensation when devicePixelRatio changes after the scale event', async () => {
  const listeners = new Set<() => void>();
  vi.stubGlobal('matchMedia', () => ({
    addEventListener: (_: string, fn: () => void) => { listeners.add(fn); },
    removeEventListener: (_: string, fn: () => void) => { listeners.delete(fn); },
  }));
  vi.stubGlobal('devicePixelRatio', 1);
  const { container } = render(<OverlayView settings={{ ...DEFAULT_SETTINGS, scalePercent: 100 }}
    usage={usage} isLoading={false} />);
  const capsule = container.querySelector<HTMLElement>('.overlay-capsule')!;
  await waitFor(() => expect(capsule.style.transform).toBe('scale(1)'));

  // WebView2 applies the new ratio only after Tauri reported the scale change
  // (scaleFactor stays 1 here), so the compensation must follow the ratio.
  vi.stubGlobal('devicePixelRatio', 1.25);
  await act(async () => { [...listeners].forEach((fn) => fn()); });
  await waitFor(() => expect(capsule.style.transform).toBe('scale(0.8)'));
});

it('retains threshold colors and treats unavailable quotas as unknown', () => {
  const { rerender } = render(<OverlayView settings={DEFAULT_SETTINGS}
    usage={{ ...usage, fiveHourRemainingPercent: 50, weekRemainingPercent: 20 }} isLoading={false} />);
  expect(screen.getByText('50%').classList.contains('overlay-healthy')).toBe(true);
  expect(screen.getByText('20%').classList.contains('overlay-warning')).toBe(true);
  rerender(<OverlayView settings={DEFAULT_SETTINGS}
    usage={{ ...usage, fiveHourRemainingPercent: 19, weekRemainingPercent: null }} isLoading={false} />);
  expect(screen.getByText('19%').classList.contains('overlay-low')).toBe(true);
  expect(screen.getByText('--%').classList.contains('overlay-unknown')).toBe(true);
});

it.each([
  [now + 1, now + 86400 - 1, '0h 01m', '1d 00h'],
  [now - 1, now + 86340, '0h 00m', '23h 59m'],
  [0, null, '0h 00m', '--h --m'],
] as const)('rounds reset minutes upward and clamps expired resets (%s)', (fiveHourResetsAt, weekResetsAt, five, weekly) => {
  render(<OverlayView settings={DEFAULT_SETTINGS} usage={{ ...usage, fiveHourResetsAt, weekResetsAt }} isLoading={false} />);
  expect(within(screen.getByRole('group', { name: '5 HOUR' })).getByText(five)).toBeTruthy();
  expect(within(screen.getByRole('group', { name: 'WEEKLY' })).getByText(weekly)).toBeTruthy();
});

it('updates countdowns without a new usage payload', async () => {
  vi.useFakeTimers();
  vi.setSystemTime(now * 1000);
  render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} />);
  expect(screen.getByText('4h 29m')).toBeTruthy();
  vi.setSystemTime((now + 60) * 1000);
  await act(async () => { vi.advanceTimersByTime(1000); });
  expect(screen.getByText('4h 28m')).toBeTruthy();
});


it.each(['grouped', 'stacks'] as const)('covers every visibility combination in %s', (overlayLayout) => {
  const { container, rerender } = render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} />);
  for (const showFive of [true, false]) {
    for (const showBurnRate of [true, false]) {
      for (const showCredits of [true, false]) {
        for (const showProviderLogo of [true, false]) {
          rerender(<OverlayView settings={{ ...modeSettings(showFive ? 'both' : 'weeklyOnly'), overlayLayout, showBurnRate, showCredits, showProviderLogo }} usage={usage} isLoading={false} />);
          expect(screen.queryByRole('group', { name: i18n.t('fiveHourLabel') }) !== null).toBe(showFive);
          const weekly = within(screen.getByRole('group', { name: i18n.t('weeklyLabel') }));
          expect(weekly.getByText('62%')).toBeTruthy();
          expect(weekly.getByText('6d 05h')).toBeTruthy();
          expect(weekly.queryByText('0.6%/h') !== null).toBe(showBurnRate);
          expect(screen.queryByRole('group', { name: i18n.t('creditsLabel') }) !== null).toBe(showCredits);
          expect(container.querySelectorAll('.overlay-burn-rate')).toHaveLength(showBurnRate ? (showFive ? 2 : 1) : 0);
          expect(container.querySelectorAll('.overlay-provider')).toHaveLength(Number(showProviderLogo));
          expect(container.querySelectorAll('.overlay-divider')).toHaveLength(overlayLayout === 'grouped'
            ? Number(showFive) + Number(showCredits) + Number(showProviderLogo) : 0);
        }
      }
    }
  }
  // Restoring visibility uses the same cached DTO immediately.
  rerender(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} />);
  expect(screen.getByText('16.8%/h')).toBeTruthy();
  expect(usage.fiveHourRemainingPercent).toBe(69);
});

it.each(['left', 'top'] as const)('shows only the Weekly bar at the %s edge', (edge) => {
  const dockState = { docked: true, edge, expanded: false, hidden: false };
  const settings = { ...modeSettings('weeklyOnly'), showPercentageGrid: true };
  const { container, rerender } = render(<OverlayView settings={settings} usage={usage} isLoading={false} dockState={dockState} />);
  expect(screen.getAllByRole('progressbar')).toHaveLength(1);
  expect(screen.getByRole('progressbar', { name: i18n.t('weeklyLabel') }).getAttribute('aria-valuenow')).toBe('62');
  expect(screen.queryByRole('progressbar', { name: i18n.t('fiveHourLabel') })).toBeNull();
  expect(screen.getByRole('group').getAttribute('aria-label')).toBe(i18n.t('weeklyLabel'));
  expect(container.querySelectorAll('.overlay-pill-tick')).toHaveLength(9);
  expect(container.querySelector('.overlay-pill-bars')?.classList.contains('overlay-pill-rotated')).toBe(edge === 'top');
  fireEvent.mouseEnter(container.querySelector('.overlay-pill-host')!);
  fireEvent.mouseLeave(container.querySelector('.overlay-pill-host')!);
  expect(tauri.invoke).toHaveBeenCalledWith('dock_mouse_enter');
  expect(tauri.invoke).toHaveBeenCalledWith('dock_mouse_leave');
  rerender(<OverlayView settings={settings} usage={null} isLoading={true} dockState={dockState} />);
  expect(screen.getAllByRole('progressbar')).toHaveLength(1);
  expect(screen.getByRole('progressbar').getAttribute('aria-valuetext')).toBe(i18n.t('unknown'));
  rerender(<OverlayView settings={{ ...settings, providerPreferences: modeSettings('both').providerPreferences }} usage={usage} isLoading={false} dockState={dockState} />);
  expect(screen.getAllByRole('progressbar')).toHaveLength(2);
});

it('hides unknown Burn Rate placeholders with the entire rate span', () => {
  const { container } = render(<OverlayView settings={{ ...modeSettings('weeklyOnly'), showBurnRate: false, showCredits: false }} usage={null} isLoading={true} />);
  expect(container.querySelector('.overlay-burn-rate')).toBeNull();
  expect(screen.queryByText('—')).toBeNull();
  expect(screen.getAllByText('--%')).toHaveLength(1);
});


it('remeasures docked content immediately when either display preference changes', async () => {
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    return { width: 100 + this.querySelectorAll('.overlay-quota').length * 50 + this.querySelectorAll('.overlay-burn-rate').length * 20, height: 69 } as DOMRect;
  });
  const dockState = { docked: true, edge: 'right' as const, expanded: true, hidden: false };
  const { rerender } = render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false} dockState={dockState} />);
  await waitFor(() => expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 240, height: 69 })));
  rerender(<OverlayView settings={{ ...DEFAULT_SETTINGS, showBurnRate: false }} usage={usage} isLoading={false} dockState={dockState} />);
  await waitFor(() => expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 200, height: 69 })));
  rerender(<OverlayView settings={{ ...modeSettings('weeklyOnly'), showBurnRate: false }} usage={usage} isLoading={false} dockState={dockState} />);
  await waitFor(() => expect(tauri.setSize).toHaveBeenLastCalledWith(expect.objectContaining({ width: 150, height: 69 })));
  expect(tauri.invoke).toHaveBeenCalledWith('dock_window_resized');
  expect(tauri.invoke).not.toHaveBeenCalledWith('fetch_usage');
});

it('cycles through available providers on the logo without beginning a drag', async () => {
  const onCycleProvider = vi.fn(async () => {});
  const { container } = render(<OverlayView settings={DEFAULT_SETTINGS} usage={usage} isLoading={false}
    monitors={{ claude: { provider: 'claude', sourceKey: 'claude', sourceGeneration: 0, revision: 1,
      monitorEnabled: true, available: true, health: 'current', error: null, usage: null } }} onCycleProvider={onCycleProvider} />);
  const logo = screen.getByRole('button', { name: 'Showing Local Codex. Click to show Claude.' });
  fireEvent.mouseDown(logo, { button: 0 });
  await act(async () => { fireEvent.click(logo); });
  expect(onCycleProvider).toHaveBeenCalledTimes(1);
  expect(tauri.invoke).not.toHaveBeenCalledWith('start_dragging');
  fireEvent.mouseDown(container.querySelector('.overlay-capsule')!, { button: 0 });
  expect(tauri.invoke).toHaveBeenCalledWith('start_dragging');
  fireEvent.contextMenu(logo);
  expect(tauri.invoke).toHaveBeenCalledWith('show_overlay_menu');
});

it('keeps the capsule unchanged with rotation on and the logo hidden, and correlates hover and focus pauses',async()=>{
  const view=render(<OverlayView settings={{...DEFAULT_SETTINGS,quotaCarouselEnabled:true,showProviderLogo:false,language:'en-US'}} usage={usage} isLoading={false}/>);
  await act(async()=>{});const capsule=view.container.querySelector('.overlay-shell > .overlay-capsule')!;
  expect(capsule.querySelector('.overlay-source-label')).toBeNull();expect(view.queryByRole('button')).toBeNull();
  expect(capsule.getAttribute('title')).toContain('Local Codex');
  const baseline=render(<OverlayView settings={{...DEFAULT_SETTINGS,quotaCarouselEnabled:false,showProviderLogo:false,language:'en-US'}} usage={usage} isLoading={false}/>);
  expect(capsule.innerHTML).toBe(baseline.container.querySelector('.overlay-shell > .overlay-capsule')?.innerHTML);
  baseline.unmount();
  fireEvent.mouseEnter(capsule);expect(tauri.invoke).toHaveBeenCalledWith('set_display_interaction',{reason:'hover',active:true});
  fireEvent.focus(capsule);expect(tauri.invoke).toHaveBeenCalledWith('set_display_interaction',{reason:'focus',active:true});
  fireEvent.mouseLeave(capsule);expect(tauri.invoke).toHaveBeenCalledWith('set_display_interaction',{reason:'hover',active:false});
  view.unmount();expect(tauri.invoke).toHaveBeenCalledWith('set_display_interaction',{reason:'focus',active:false});
});

it('renders the colourful Gemini four-pointed star logo with unique mask and filter ids for Antigravity', () => {
  const { container } = render(
    <div>
      <ProviderLogo provider="antigravity" />
      <ProviderLogo provider="antigravity" />
    </div>,
  );
  const svgs = [...container.querySelectorAll('svg[data-provider="antigravity"]')];
  const masks = [...container.querySelectorAll('mask')];
  const gradients = [...container.querySelectorAll('linearGradient')];
  const filters = [...container.querySelectorAll('filter')];
  const maskedGroups = [...container.querySelectorAll('g[mask]')];
  expect(svgs).toHaveLength(2);
  expect(svgs.map((node) => node.getAttribute('viewBox'))).toEqual(['0 0 65 65', '0 0 65 65']);
  expect(masks).toHaveLength(2);
  expect(gradients).toHaveLength(2);
  expect(filters).toHaveLength(22);
  expect(maskedGroups).toHaveLength(2);
  const maskIds = masks.map((node) => node.getAttribute('id'));
  const gradientIds = gradients.map((node) => node.getAttribute('id'));
  expect(maskIds[0]).toBeTruthy();
  expect(maskIds[0]).not.toBe(maskIds[1]);
  expect(gradientIds[0]).toBeTruthy();
  expect(gradientIds[0]).not.toBe(gradientIds[1]);
  expect(maskedGroups[0].getAttribute('mask')).toBe(`url(#${maskIds[0]})`);
  expect(maskedGroups[1].getAttribute('mask')).toBe(`url(#${maskIds[1]})`);
});

describe('Claude Code sign-in', () => {
  const claudeMonitor = (signIn: { kind: 'expired' | 'expiring'; expiresAt: number | null } | null) => ({
    claude: { provider: 'claude' as const, sourceKey: 'claude', sourceGeneration: 0, revision: 1, monitorEnabled: true,
      available: true, health: signIn?.kind === 'expired' ? 'signInExpired' as const : 'current' as const, error: null, usage: null, signIn },
  });
  const settings = { ...DEFAULT_SETTINGS, provider: 'claude' as const, language: 'en-US' };

  it('badges and dims an expired login and says to run /login', async () => {
    const view = render(<OverlayView settings={settings} usage={usage} isLoading={false} monitors={claudeMonitor({ kind: 'expired', expiresAt: null })} />);
    await act(async () => {});
    const capsule = view.container.querySelector('.overlay-capsule')!;
    expect(capsule.getAttribute('data-attention')).toBe('sign-in');
    expect(screen.getByRole('img', { name: 'Claude Code sign-in expired' })).toBeTruthy();
    expect(capsule.getAttribute('title')).toBe(`Claude · Claude Code sign-in expired — run /login in a terminal. Showing the reading from ${new Date(now * 1000).toLocaleTimeString()}. Hold Left-Click to drag; Right-Click for menu.`);
    // The last reading stays on screen.
    expect(view.getByText('69%')).toBeTruthy();
  });

  it('keeps the alternate quota and uses the chosen language for cached times after expiry', async () => {
    await i18n.changeLanguage('ru-RU');
    const sample = { ...usage, fiveHourRemainingPercent: null };
    const view = render(<OverlayView settings={modeSettings('fiveHourOnly', 'claude')} provider="claude"
      usage={sample} isLoading={false} monitors={claudeMonitor({ kind: 'expired', expiresAt: null })} />);
    const title = view.container.querySelector('.overlay-capsule')!.getAttribute('title');
    expect(title).toContain(new Date(now * 1000).toLocaleTimeString('ru-RU'));
    expect(title).toContain('Нед. 62%');
    expect(title).toContain('/login');
  });

  it('badges the docked pill too', async () => {
    const view = render(<OverlayView settings={settings} usage={usage} isLoading={false} dockState={{ docked: true, expanded: false, edge: 'left', hidden: false }}
      monitors={claudeMonitor({ kind: 'expired', expiresAt: now - 60 })} />);
    await act(async () => {});
    expect(view.container.querySelector('.overlay-pill-host')!.getAttribute('data-attention')).toBe('sign-in');
    expect(screen.getByRole('img', { name: 'Claude Code sign-in expired' })).toBeTruthy();
  });

  it('warns about an upcoming expiry only in the tooltip', async () => {
    const view = render(<OverlayView settings={settings} usage={usage} isLoading={false} monitors={claudeMonitor({ kind: 'expiring', expiresAt: now + 86_400 })} />);
    await act(async () => {});
    const capsule = view.container.querySelector('.overlay-capsule')!;
    expect(capsule.hasAttribute('data-attention')).toBe(false);
    expect(screen.queryByRole('img', { name: 'Claude Code sign-in expired' })).toBeNull();
    expect(capsule.getAttribute('title')).toContain(`Claude Code sign-in stops renewing at ${new Date((now + 86_400) * 1000).toLocaleString()}; run /login in a terminal before then.`);
  });

  it('shows nothing for a current login', async () => {
    const view = render(<OverlayView settings={settings} usage={usage} isLoading={false} monitors={claudeMonitor(null)} />);
    await act(async () => {});
    expect(view.container.querySelector('.overlay-capsule')!.hasAttribute('data-attention')).toBe(false);
    expect(view.container.querySelector('.overlay-attention')).toBeNull();
  });
});
it.each([[18000,60],[17987,61]])('isolates timer commits with a %i second reset', async (offset, expected) => {
  vi.useFakeTimers({ toFake: ['Date','setInterval','clearInterval'] });
  vi.setSystemTime(now * 1000);
  const fixture = { ...usage, fiveHourResetsAt: now + offset, weekResetsAt: now + 604800 };
  const title = vi.spyOn(Date.prototype, 'toLocaleTimeString');
  let commits = 0;
  const view = render(<Profiler id="overlay" onRender={() => { commits++; }}>
    <OverlayView settings={DEFAULT_SETTINGS} usage={fixture} isLoading={false} />
  </Profiler>);
  await act(async () => {});
  commits = 0;
  title.mockClear();

  for (let t = 1; t <= 3600; t++) {
    act(() => { vi.advanceTimersByTime(1000); });
  }
  expect(view.container.querySelector('.overlay-countdown')?.textContent).toBe('4h 00m');
  expect(commits).toBe(expected);
  expect(title).not.toHaveBeenCalled();
}, 30000);

it('stops the countdown while hidden or folded and catches up on expansion', async () => {
  vi.useFakeTimers();
  vi.setSystemTime(now * 1000);
  const draw = (hidden: boolean, expanded: boolean) => <OverlayView settings={DEFAULT_SETTINGS} usage={usage}
    isLoading={false} dockState={{ docked: true, edge: 'left', expanded, hidden }} />;
  const view = render(draw(false, true));
  await act(async () => {});
  const total = vi.getTimerCount();
  view.rerender(draw(true, true));
  expect(vi.getTimerCount()).toBeLessThan(total);
  view.rerender(draw(false, false));
  expect(vi.getTimerCount()).toBeLessThan(total);
  vi.setSystemTime((now + 120) * 1000);
  view.rerender(draw(false, true));
  expect(screen.getByText('4h 27m')).toBeTruthy();
});

it.each(['grouped', 'stacks'] as const)('uses the displayed provider and published Auto layout in %s', overlayLayout => {
  const settings = mergeSettingsPatch({ ...DEFAULT_SETTINGS, overlayLayout }, { providerPreferences: {
    codex: { quotaDisplayMode: 'weeklyOnly' }, claude: { quotaDisplayMode: 'fiveHourOnly' },
    antigravity: { quotaDisplayMode: 'both' }, dsh: { quotaDisplayMode: 'auto' },
  } });
  const show = (provider: Provider, sample: CodexUsage) =>
    <OverlayView settings={settings} provider={provider} usage={sample} isLoading={false} />;
  const sample: CodexUsage = { ...usage, autoQuotaLayout: 'weeklyOnly' };
  const view = render(show('codex', sample));
  const labels = () => Array.from(view.container.querySelectorAll('.overlay-quota'), q => q.getAttribute('aria-label'));
  expect(labels()).toEqual(['WEEKLY']);
  view.rerender(show('claude', sample));
  expect(labels()).toEqual(['5 HOUR']);
  view.rerender(show('antigravity', sample));
  expect(labels()).toEqual(['5 HOUR', 'WEEKLY']);
  view.rerender(show('dsh', { ...sample, fiveHourRemainingPercent: null, weekRemainingPercent: null }));
  expect(labels()).toEqual(['WEEKLY']);
  expect(screen.getByText('--%')).toBeTruthy();
  expect(screen.getByText('12.50')).toBeTruthy();
  view.rerender(show('dsh', { ...sample, autoQuotaLayout: 'fiveHourOnly', fiveHourRemainingPercent: 0 }));
  expect(labels()).toEqual(['5 HOUR']);
  expect(screen.getByText('0%')).toBeTruthy();
});

it.each(['weeklyOnly', 'fiveHourOnly'] as const)('preserves manual %s when the other quota is available', mode => {
  const weekly = mode === 'weeklyOnly';
  const reading = { ...usage, [weekly ? 'weekRemainingPercent' : 'fiveHourRemainingPercent']: null };
  const view = render(<OverlayView settings={modeSettings(mode)} usage={reading} isLoading={false} />);
  expect(screen.getByText('--%')).toBeTruthy();
  expect(screen.getByText(weekly ? '6d 05h' : '4h 29m')).toBeTruthy();
  expect(view.container.querySelector('.overlay-capsule')?.getAttribute('title'))
    .toContain(weekly ? 'WEEKLY unavailable · 5H 69%' : '5 HOUR unavailable · WK 62%');
  view.rerender(<OverlayView settings={modeSettings(mode)} usage={reading} isLoading={false}
    dockState={{ docked: true, expanded: false, hidden: false, edge: 'top' }} />);
  expect(screen.getByRole('progressbar').getAttribute('data-quota-state')).toBe('unknown');
  expect(screen.getByRole('group').getAttribute('title')).toContain(weekly ? '5H 69%' : 'WK 62%');
});

describe('DSH accounts', () => {
  const settings = { ...DEFAULT_SETTINGS, overlayLayout: 'grouped' as const, showProviderLogo: false };
  const work: DshAccountReading = { id: 'work', label: 'Work', active: true, usage: null, failed: false };
  const home: DshAccountReading = { id: 'home', label: 'Home', active: false, failed: false, usage: {
    ...usage, fiveHourRemainingPercent: 88, weekRemainingPercent: 17, creditsDisplay: '3', fetchedAt: now - 60 } };
  const spare: DshAccountReading = { id: 'spare', label: 'Spare', active: false, failed: false, usage: {
    ...usage, weeklyOnly: true, fiveHourRemainingPercent: null, fiveHourResetsAt: null, weekRemainingPercent: 93 } };
  const docked = { docked: true, edge: 'left' as const, expanded: false, hidden: false };
  const show = (accounts?: DshAccountReading[], props: Partial<ComponentProps<typeof OverlayView>> = {}) =>
    <OverlayView settings={settings} provider="dsh" usage={usage} accounts={accounts} isLoading={false} {...props} />;
  const row = (name: string) => screen.getByRole('group', { name });
  const title = (container: HTMLElement) => container.querySelector('.overlay-capsule')!.getAttribute('title')!.split('\n');

  it('gives every account a row in DSH order and marks the active one', () => {
    const { container } = render(show([home, work, spare]));
    expect([...container.querySelectorAll('.overlay-account-name')].map(node => node.textContent)).toEqual(['Home', 'Work', 'Spare']);
    for (const text of ['69%', '62%', '16.8%/h', '12.50']) expect(within(row('Work')).getByText(text)).toBeTruthy();
    expect(row('Work').getAttribute('aria-current')).toBe('true');
    for (const text of ['88%', '17%', '3.00']) expect(within(row('Home')).getByText(text)).toBeTruthy();
    expect(row('Home').hasAttribute('aria-current')).toBe(false);
    // The burn rate is only tracked for the active account.
    expect(within(row('Home')).queryByText(/%\/h$/)).toBeNull();
    expect([...row('Spare').querySelectorAll('[data-quota]')].map(node => node.getAttribute('data-quota'))).toEqual(['week']);
    expect(container.querySelectorAll('.overlay-divider')).toHaveLength(0);
    expect(title(container).slice(-3)).toEqual([
      'Home · 5H 88% · WK 17%', 'Work · Active in DSH · 5H 69% · WK 62%', 'Spare · WK 93%']);
  });

  it.each(['grouped', 'stacks'] as const)('keeps the ordinary %s capsule for a single account and when turned off', overlayLayout => {
    const base = { ...settings, overlayLayout };
    const { container, rerender } = render(show(undefined, { settings: base }));
    const ordinary = container.innerHTML;
    rerender(show([work], { settings: base }));
    expect(container.innerHTML).toBe(ordinary);
    rerender(show([home, work], { settings: base }));
    expect(container.querySelectorAll('.overlay-account')).toHaveLength(2);
    rerender(show([home, work], { settings: { ...base, dshShowAllAccounts: false } }));
    expect(container.innerHTML).toBe(ordinary);
  });

  it('keeps the last reading of an account that could not be read and says so', () => {
    const { container } = render(show([work, { ...home, failed: true }, { ...spare, usage: null, failed: true }]));
    expect(row('Work').hasAttribute('data-failed')).toBe(false);
    expect(row('Home').hasAttribute('data-failed')).toBe(true);
    expect(within(row('Home')).getByText('88%')).toBeTruthy();
    expect(within(row('Spare')).getAllByText('--%')).toHaveLength(2);
    const last = new Date((now - 60) * 1000).toLocaleString('en-US');
    expect(title(container).slice(-2)).toEqual([
      `Home · 5H 88% · WK 17% · Read failed (last reading: ${last})`,
      'Spare · 5H --% · WK --% · Read failed (last reading: —)']);
  });

  it('keeps the edge bars on the active account', () => {
    render(show([home, work], { dockState: docked }));
    expect(screen.getAllByRole('progressbar').map(bar => bar.getAttribute('aria-valuenow'))).toEqual(['69', '62']);
  });

  it('shrinks a long list to stay on the screen, but not the edge bars', () => {
    vi.stubGlobal('screen', { availHeight: 500 });
    const many = [work, ...Array.from({ length: 9 }, (_, i) => ({ ...home, id: `home-${i}`, label: `Home ${i}` }))];
    const { container, rerender } = render(show(many));
    const scale = () => Number(/scale\((.+)\)/.exec(container.querySelector<HTMLElement>('.overlay-surface')!.style.transform)![1]);
    expect(scale()).toBeGreaterThan(0.8);
    expect(scale()).toBeLessThan(0.9);
    rerender(show([work, home]));
    expect(scale()).toBe(settings.scalePercent / 100);
    rerender(show(many, { dockState: docked }));
    expect(scale()).toBe(settings.scalePercent / 100);
  });
});

it.each(['codex', 'dsh'] as const)('keeps %s weekly-only subscriptions readable without five-hour warnings', provider => {
  const reading = { ...usage, weeklyOnly: true, fiveHourRemainingPercent: null, fiveHourResetsAt: null, weekRemainingPercent: 0 };
  for (const mode of ['auto', 'both', 'fiveHourOnly', 'weeklyOnly'] as const) {
    const settings = modeSettings(mode, provider);
    const view = render(<OverlayView settings={settings} provider={provider} usage={reading} isLoading={false} />);
    expect(screen.queryByText('--%')).toBeNull();
    expect(screen.getByText('0%')).toBeTruthy();
    expect(view.container.querySelector('.overlay-capsule')?.getAttribute('title')).not.toContain('unavailable');
    view.rerender(<OverlayView settings={settings} provider={provider} usage={reading} isLoading={false}
      dockState={{ docked: true, expanded: false, hidden: false, edge: 'top' }} />);
    expect(screen.getAllByRole('progressbar')).toHaveLength(1);
    expect(screen.getByRole('progressbar').getAttribute('aria-label')).toContain('WEEKLY');
    view.rerender(<OverlayView settings={settings} provider={provider} usage={usage} isLoading={false} />);
    expect(!!screen.queryByText('69%')).toBe(mode !== 'weeklyOnly');
    expect(!!screen.queryByText('62%')).toBe(mode !== 'fiveHourOnly');
    view.unmount();
  }
});
