import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import i18n from '../i18n';
import { DEFAULT_SETTINGS, DisplayState } from '../types';
import { APP_VERSION } from '../version';
import { TrayMenuView, trayMenuWidthForText } from './TrayMenuView';

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(), listeners: new Map<string, (event: { payload: unknown }) => void>(), rejectUpdates: false,
  scaleFactor: vi.fn(async () => 1), onScaleChanged: vi.fn(async (_callback: () => void) => () => {}),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: tauri.invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async (name: string, callback: (event: { payload: unknown }) => void) => {
  if (name === 'update_snapshot' && tauri.rejectUpdates) throw new Error('listener unavailable');
  tauri.listeners.set(name, callback);
  return () => { tauri.listeners.delete(name); };
} }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    scaleFactor: tauri.scaleFactor,
    onScaleChanged: tauri.onScaleChanged,
    hide: async () => {},
  }),
}));

// jsdom has no layout engine: neither `getBoundingClientRect` nor `scrollWidth`
// report anything real. `injectedTextWidth` stands in for the *net* text width of
// the longest menu label, which is what the popup width contract consumes. The
// container-bound `scrollWidth` is deliberately NOT part of the measurement — the
// spec forbids falling back to it — so the tests mock `Range.getBoundingClientRect`
// (the net-text probe) instead.
let injectedTextWidth = 260;
let originalRangeRect: PropertyDescriptor | undefined;

beforeEach(async () => {
  await i18n.changeLanguage('en-US');
  tauri.invoke.mockReset();
  tauri.scaleFactor.mockReset().mockResolvedValue(1);
  tauri.onScaleChanged.mockClear();
  tauri.rejectUpdates = false;
  tauri.listeners.clear();
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    return null;
  });
  injectedTextWidth = 260;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    const radios = this.querySelectorAll('[role="menuitemradio"]').length;
    return { height: 100 + radios * 30 } as DOMRect;
  });
  // jsdom implements `Range` but not its layout methods, so the net-text probe has
  // no `getBoundingClientRect`. This stand-in reports `injectedTextWidth` for every
  // measured text node — the deterministic substitute for a real layout engine.
  originalRangeRect = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true,
    writable: true,
    value: () => ({ width: injectedTextWidth } as DOMRect),
  });
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
  cleanup();
  vi.restoreAllMocks();
  if (originalRangeRect) {
    Object.defineProperty(Range.prototype, 'getBoundingClientRect', originalRangeRect);
  } else {
    Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
  }
});

/** The `widthLogical` of the nth `layout_tray_menu` invocation. */
const laidOutWidth = (call: number) => {
  const layouts = tauri.invoke.mock.calls.filter(([command]) => command === 'layout_tray_menu');
  expect(layouts.length).toBeGreaterThan(call - 1);
  return (layouts[call - 1][1] as { widthLogical: number }).widthLogical;
};

it('shows the provider and the reason rotation paused as one measurable tray label', async () => {
  const display: DisplayState = {
    revision: 1, settingsRevision: 1, effectiveProvider: 'claude', manualProvider: 'codex',
    sourceKey: 'claude', sourceGeneration: 1, carouselEnabled: true, intervalSeconds: 4,
    candidates: [], status: 'paused', pauseReasons: [],
  };
  const menu = (pauseReasons: string[], status: DisplayState['status'] = 'paused') =>
    <TrayMenuView settings={DEFAULT_SETTINGS} display={{ ...display, status, pauseReasons }} onPatchSettings={vi.fn()} />;
  const view = render(menu(['hidden']));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('layout_tray_menu', expect.anything()));
  const label = screen.getByText('Claude · Rotation paused (overlay hidden)');
  expect(label.childNodes).toHaveLength(1);
  view.rerender(menu(['hover']));
  expect(label.textContent).toBe('Claude · Rotation paused (pointer over overlay)');
  view.rerender(menu(['focus']));
  expect(label.textContent).toBe('Claude · Rotation paused (overlay control focused)');
  view.rerender(menu(['hover', 'interaction']));
  expect(label.textContent).toBe('Claude · Rotation paused (dragging or menu open)');
  view.rerender(menu(['unknown']));
  expect(label.textContent).toBe('Claude · Rotation paused');
  view.rerender(menu([], 'manualHold'));
  expect(label.textContent).toBe('Claude · Manual selection · 30-second hold');
});

it('releases only a still-idle generation after a minute, rechecking unsaved work', async () => {
  const ready = vi.fn(() => true);
  render(<TrayMenuView canRelease={ready} settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('layout_tray_menu', expect.anything()));
  vi.useFakeTimers();
  const releases = () => tauri.invoke.mock.calls.filter(([name]) => name === 'release_idle_tray');
  await act(async () => {
    tauri.listeners.get('tray_menu_hidden')!({ payload: 3 });
    await vi.advanceTimersByTimeAsync(59_999);
    tauri.listeners.get('tray_menu_opened')!({ payload: 4 });
    tauri.listeners.get('tray_menu_hidden')!({ payload: 3 });
    await vi.advanceTimersByTimeAsync(60_000);
  });
  expect(releases()).toHaveLength(0);
  ready.mockReturnValue(false);
  tauri.listeners.get('tray_menu_hidden')!({ payload: 4 });
  await vi.advanceTimersByTimeAsync(60_000);
  expect(releases()).toHaveLength(0);
  ready.mockReturnValue(true);
  await act(async () => { fireEvent.keyDown(window, { key: 'Escape' }); });
  await vi.advanceTimersByTimeAsync(60_000);
  expect(releases()).toEqual([['release_idle_tray', { generation: 4 }]]);
});

it('uses the unique clamp(280, 500, ceil(textW) + 40) width formula', () => {
  // Precise numbers chosen so a `+20` padding bug cannot pass: 260 + 20 = 280 and
  // 340 + 20 = 360, both of which differ from the values asserted below.
  expect(trayMenuWidthForText(220)).toBe(280);
  expect(trayMenuWidthForText(260)).toBe(300);
  expect(trayMenuWidthForText(300)).toBe(340);
  expect(trayMenuWidthForText(340)).toBe(380);
  expect(trayMenuWidthForText(460)).toBe(500);
  expect(trayMenuWidthForText(600)).toBe(500);
  // Fractional text widths round up, never down, so the label always fits.
  expect(trayMenuWidthForText(260.4)).toBe(301);
});

it('measures a recovery menu, keeps normal actions unavailable, and retries once per reopen', async () => {
  const retry = vi.fn();
  const view = render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={vi.fn()} recovery={{ failed: true, retry }} />);
  await waitFor(() => expect(laidOutWidth(1)).toBe(300));
  expect(screen.getByRole('alert').textContent).toContain('Unable to load settings');
  expect(screen.queryByRole('menuitemcheckbox')).toBeNull();
  fireEvent.click(screen.getByRole('menuitem', { name: 'Settings…' }));
  expect(tauri.invoke).toHaveBeenCalledWith('open_settings_window');
  fireEvent.click(screen.getByRole('menuitem', { name: 'Exit QuotaMaestro' }));
  expect(tauri.invoke).toHaveBeenCalledWith('exit_app');
  fireEvent.click(screen.getByRole('menuitem', { name: 'Retry' }));
  expect(retry).toHaveBeenCalledOnce();
  act(() => tauri.listeners.get('tray_menu_opened')?.({ payload: 4 }));
  act(() => tauri.listeners.get('tray_menu_opened')?.({ payload: 4 }));
  expect(retry).toHaveBeenCalledTimes(2);
  expect(tauri.invoke).toHaveBeenCalledWith('layout_tray_menu', expect.objectContaining({ generation: 4 }));
  view.rerender(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={vi.fn()} />);
  expect(screen.getByRole('menuitem', { name: 'Show / Hide Overlay' })).toBeTruthy();
  act(() => tauri.listeners.get('tray_menu_opened')?.({ payload: 5 }));
  expect(retry).toHaveBeenCalledTimes(2);
});

it('uses the new page on reload and keeps the newest opening while the handshake is pending', async () => {
  let finish!: (value: { generation: number, page: number }) => void;
  const handshake = new Promise<{ generation: number, page: number }>(resolve => { finish = resolve; });
  tauri.invoke.mockImplementation(async (command: string) => command === 'get_tray_menu_generation' ? handshake : null);
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={vi.fn()} />);
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('get_tray_menu_generation'));
  act(() => tauri.listeners.get('tray_menu_opened')?.({ payload: 4 }));
  expect(tauri.invoke).not.toHaveBeenCalledWith('layout_tray_menu', expect.anything());
  await act(async () => finish({ generation: 3, page: 9 }));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('layout_tray_menu',
    expect.objectContaining({ generation: 4, page: 9, revision: 1 })));
  fireEvent.keyDown(window, { key: 'Escape' });
  expect(tauri.invoke).toHaveBeenCalledWith('dismiss_tray_menu', { generation: 4, page: 9 });
});

it('remeasures tray content when the language list opens and closes', async () => {
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('layout_tray_menu', {
    generation: 3,
    page: 8,
    revision: 1,
    heightLogical: 120,
    widthLogical: 300,
  }));
  fireEvent.click(screen.getByRole('menuitem', { name: /Language \/ 语言/ }));
  expect(screen.getByRole('menuitemradio', { name: 'Русский' })).toBeTruthy();
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('layout_tray_menu', {
    generation: 3,
    page: 8,
    revision: 2,
    heightLogical: 270,
    widthLogical: 300,
  }));
  fireEvent.click(screen.getByRole('menuitem', { name: /Language \/ 语言/ }));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('layout_tray_menu', {
    generation: 3,
    page: 8,
    revision: 3,
    heightLogical: 120,
    widthLogical: 300,
  }));
});

const layoutCalls = () => tauri.invoke.mock.calls
  .filter(([command]) => command === 'layout_tray_menu')
  .map(([, args]) => args as { revision: number; heightLogical: number; widthLogical: number });

const withWindowProperty = async (name: 'innerHeight' | 'devicePixelRatio', body: () => Promise<void>) => {
  const original = Object.getOwnPropertyDescriptor(window, name);
  try { await body(); } finally {
    if (original) Object.defineProperty(window, name, original);
  }
};
const setWindowProperty = (name: 'innerHeight' | 'devicePixelRatio', value: number) => {
  Object.defineProperty(window, name, { configurable: true, writable: true, value });
};

it('lays the menu out again when the window comes out taller than the menu', async () => {
  await withWindowProperty('innerHeight', async () => {
    render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
    await waitFor(() => expect(layoutCalls()).toHaveLength(1));
    expect(layoutCalls()[0].heightLogical).toBe(120);

    // A window that matches the menu is left alone.
    setWindowProperty('innerHeight', 120);
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(layoutCalls()).toHaveLength(1);

    // A window taller than the menu would show white space below it: the same
    // size is requested again, under a new revision.
    setWindowProperty('innerHeight', 160);
    act(() => { window.dispatchEvent(new Event('resize')); });
    await waitFor(() => expect(layoutCalls()).toHaveLength(2));
    expect(layoutCalls()[1]).toMatchObject({ revision: 2, heightLogical: 120, widthLogical: 300 });

    // The same wrong size is retried once, not on every event.
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(layoutCalls()).toHaveLength(2);

    // Once it fits, a later wrong size is caught again.
    setWindowProperty('innerHeight', 120);
    act(() => { window.dispatchEvent(new Event('resize')); });
    setWindowProperty('innerHeight', 160);
    act(() => { window.dispatchEvent(new Event('resize')); });
    await waitFor(() => expect(layoutCalls()).toHaveLength(3));
  });
});

it('sizes the window from the pixel ratio WebView2 applies after loading', async () => {
  const resolutionListeners = new Set<() => void>();
  const originalMatchMedia = window.matchMedia;
  window.matchMedia = ((query: string) => ({
    media: query,
    matches: true,
    addEventListener: (_: string, listener: () => void) => { resolutionListeners.add(listener); },
    removeEventListener: (_: string, listener: () => void) => { resolutionListeners.delete(listener); },
  })) as unknown as typeof window.matchMedia;
  try {
    await withWindowProperty('devicePixelRatio', async () => {
      setWindowProperty('devicePixelRatio', 1);
      render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
      await waitFor(() => expect(layoutCalls()).toHaveLength(1));
      expect(layoutCalls()[0]).toMatchObject({ heightLogical: 120, widthLogical: 300 });

      // Windows text scaling of 125% reaches the page after it measured. The
      // window scale is unchanged, so only the ratio itself reveals it.
      setWindowProperty('devicePixelRatio', 1.25);
      act(() => { [...resolutionListeners].forEach((listener) => listener()); });
      await waitFor(() => expect(layoutCalls()).toHaveLength(2));
      expect(layoutCalls()[1]).toMatchObject({ heightLogical: 150, widthLogical: 375 });
    });
  } finally {
    window.matchMedia = originalMatchMedia;
  }
});

it('widens the tray popup to the measured net text width', async () => {
  // 340 + 40 = 380 logical px. A `+20` implementation would report 360 instead.
  injectedTextWidth = 340;
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(laidOutWidth(1)).toBe(380));
  expect(tauri.invoke).toHaveBeenCalledWith('layout_tray_menu', {
    generation: 3,
    page: 8,
    revision: 1,
    heightLogical: 120,
    widthLogical: 380,
  });
});

it('shrinks the popup back to the floor when the longest label gets shorter', async () => {
  // A long label first widens the popup...
  injectedTextWidth = 340;
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(laidOutWidth(1)).toBe(380));

  // ...then a shorter one must contract it again instead of latching at the widest
  // value ever seen (the non-contractive `scrollWidth` fixed point).
  injectedTextWidth = 196;
  fireEvent.click(screen.getByRole('menuitem', { name: /Language \/ 语言/ }));
  await waitFor(() => expect(laidOutWidth(2)).toBe(280));

  injectedTextWidth = 220;
  fireEvent.click(screen.getByRole('menuitem', { name: /Language \/ 语言/ }));
  await waitFor(() => expect(laidOutWidth(3)).toBe(280));
});

it('never sizes the popup from the container-bound scrollWidth', async () => {
  // The deprecated v1.1.3 metric: the items are `width: 100%`, so their scrollWidth
  // is bounded below by the popup's own clientWidth. Feeding it into the width is
  // what made the popup only ever grow. A huge scrollWidth must change nothing.
  injectedTextWidth = 220;
  vi.spyOn(Element.prototype, 'scrollWidth', 'get').mockReturnValue(900);
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(laidOutWidth(1)).toBe(280));
});

it('shows the client version in the check-for-updates menu item', async () => {
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  expect(screen.getByRole('menuitem', { name: `Check for Updates (v${APP_VERSION})` })).toBeTruthy();
  cleanup();
  await i18n.changeLanguage('zh-CN');
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  expect(screen.getByRole('menuitem', { name: `检查更新 (当前版本: v${APP_VERSION})` })).toBeTruthy();
});

it('navigates enabled menu commands with arrows and Home/End', () => {
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={vi.fn()} />);
  const first = screen.getAllByRole('menuitem')[0];
  first.focus();
  fireEvent.keyDown(window, { key: 'End' });
  expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Exit QuotaMaestro' }));
  fireEvent.keyDown(window, { key: 'ArrowDown' });
  expect(document.activeElement).toBe(first);
  fireEvent.keyDown(window, { key: 'ArrowUp' });
  fireEvent.keyDown(window, { key: 'Home' });
  expect(document.activeElement).toBe(first);
});

it('exposes auto edge hide as a synchronized checkbox menu item', () => {
  const onPatchSettings = vi.fn();
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={onPatchSettings} />);
  const item = screen.getByRole('menuitemcheckbox', { name: 'Auto hide at edge' });
  expect(item.getAttribute('aria-checked')).toBe('false');
  fireEvent.click(item);
  expect(onPatchSettings).toHaveBeenCalledWith({ autoEdgeHide: true });
});

it('keeps the click-through recovery switch in the tray menu', () => {
  const onPatchSettings = vi.fn();
  render(<TrayMenuView settings={{ ...DEFAULT_SETTINGS, mousePassthrough: true }} onPatchSettings={onPatchSettings} />);
  const item = screen.getByRole('menuitemcheckbox', { name: 'Mouse click-through' });
  expect(item.getAttribute('aria-checked')).toBe('true');
  fireEvent.click(item);
  expect(onPatchSettings).toHaveBeenCalledWith({ mousePassthrough: false });
});

it('uses the status line as the install action and allows retry after a failed install', async () => {
  const update = { version: '1.2.1', currentVersion: '1.2.0', notes: null };
  let installAttempts = 0;
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_available_update') return update;
    if (command === 'install_update' && ++installAttempts === 1) throw new Error('installer unavailable');
    return null;
  });
  vi.spyOn(console, 'error').mockImplementation(() => {});
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  fireEvent.click(await screen.findByRole('menuitem', { name: 'Version 1.2.1 available — click to install' }));
  await waitFor(() => expect(screen.getByRole('menuitem', { name: 'Retry installation' })).toBeTruthy());
  fireEvent.click(screen.getByRole('menuitem', { name: 'Retry installation' }));
  await waitFor(() => expect(installAttempts).toBe(2));
});

it('shows a prepared update in the status line with an immediate install action', async () => {
  const update = { version: '1.2.1', currentVersion: '1.2.0', notes: null };
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_available_update') return update;
    if (command === 'get_update_ready') return true;
    return null;
  });
  render(<TrayMenuView settings={{ ...DEFAULT_SETTINGS, autoInstallUpdates: true }} onPatchSettings={() => {}} />);
  fireEvent.click(await screen.findByRole('menuitem', { name: 'Version 1.2.1 ready — install now' }));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('install_update'));
});

it('explains an MSI block during manual checking without offering an unsafe retry', async () => {
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'check_for_updates') throw 'update-msi-detected';
    return null;
  });
  vi.spyOn(console, 'error').mockImplementation(() => {});
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  fireEvent.click(screen.getByRole('menuitem', { name: `Check for Updates (v${APP_VERSION})` }));
  expect((await screen.findByRole('alert')).textContent).toContain('registered as an MSI installation');
  expect(screen.queryByRole('menuitem', { name: 'Retry installation' })).toBeNull();
});

it('does not replace a manual MSI warning with an older startup snapshot', async () => {
  let releaseSnapshot!: (value: null) => void;
  const snapshot = new Promise<null>((resolve) => { releaseSnapshot = resolve; });
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_update_error') return snapshot;
    if (command === 'check_for_updates') throw 'update-msi-detected';
    return null;
  });
  vi.spyOn(console, 'error').mockImplementation(() => {});
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('get_update_error'));
  fireEvent.click(screen.getByRole('menuitem', { name: `Check for Updates (v${APP_VERSION})` }));
  expect((await screen.findByRole('alert')).textContent).toContain('registered as an MSI installation');
  await act(async () => { releaseSnapshot(null); await snapshot; });
  expect(screen.getByRole('alert').textContent).toContain('registered as an MSI installation');
});

it('shows automatic MSI check failures and clears the warning after a successful recheck', async () => {
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(tauri.listeners.has('update_check_blocked')).toBe(true));
  act(() => { tauri.listeners.get('update_check_blocked')?.({ payload: 'update-msi-check-unavailable' }); });
  expect(screen.getByRole('alert').textContent).toContain('installation could not be checked');
  act(() => { tauri.listeners.get('update_check_unblocked')?.({ payload: null }); });
  expect(screen.queryByRole('alert')).toBeNull();
});

it('keeps an MSI warning when older update events arrive after it', async () => {
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(tauri.listeners.has('update_check_blocked')).toBe(true));
  const stale = { version: '1.2.1', currentVersion: '1.2.0' };
  act(() => {
    tauri.listeners.get('update_check_blocked')?.({ payload: 'update-msi-detected' });
    tauri.listeners.get('update_ready')?.({ payload: stale });
    tauri.listeners.get('update_available')?.({ payload: stale });
    tauri.listeners.get('update_progress')?.({ payload: { downloaded: 1, total: 2 } });
  });
  expect(screen.getByRole('alert').textContent).toContain('registered as an MSI installation');
  expect(screen.queryByRole('menuitem', { name: /install now/ })).toBeNull();
  act(() => {
    tauri.listeners.get('update_check_unblocked')?.({ payload: null });
    tauri.listeners.get('update_available')?.({ payload: stale });
  });
  expect(screen.getByRole('menuitem', { name: 'Version 1.2.1 available — click to install' })).toBeTruthy();
});

it('does not replace an MSI warning with an older manual check result', async () => {
  let releaseCheck!: (value: { version: string; currentVersion: string }) => void;
  const check = new Promise<{ version: string; currentVersion: string }>((resolve) => { releaseCheck = resolve; });
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'check_for_updates') return check;
    return null;
  });
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(tauri.listeners.has('update_check_blocked')).toBe(true));
  fireEvent.click(screen.getByRole('menuitem', { name: `Check for Updates (v${APP_VERSION})` }));
  act(() => { tauri.listeners.get('update_check_blocked')?.({ payload: 'update-msi-detected' }); });
  await act(async () => { releaseCheck({ version: '1.2.1', currentVersion: '1.2.0' }); await check; });
  expect(screen.getByRole('alert').textContent).toContain('registered as an MSI installation');
  expect(screen.queryByRole('menuitem', { name: /click to install/ })).toBeNull();
});

it('restores an MSI warning instead of offering a stale prepared update', async () => {
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_available_update') return { version: '1.2.1', currentVersion: '1.2.0' };
    if (command === 'get_update_error') return 'update-msi-detected';
    if (command === 'get_update_ready') return true;
    return null;
  });
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  expect((await screen.findByRole('alert')).textContent).toContain('registered as an MSI installation');
  expect(screen.queryByRole('menuitem', { name: /ready — install now/ })).toBeNull();
});

it('drops an update offer and in-flight results when the channel changes', async () => {
  const update = { version: '1.2.1', currentVersion: '1.2.0' };
  let completeCheck!: (value: typeof update) => void;
  const oldCheck = new Promise<typeof update>((resolve) => { completeCheck = resolve; });
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_available_update') return update;
    if (command === 'check_for_updates') return oldCheck;
    return null;
  });
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await screen.findByRole('menuitem', { name: /click to install/ });
  act(() => { tauri.listeners.get('update_channel_changed')?.({ payload: null }); });
  expect(screen.queryByRole('menuitem', { name: /click to install/ })).toBeNull();
  fireEvent.click(screen.getByRole('menuitem', { name: `Check for Updates (v${APP_VERSION})` }));
  act(() => {
    tauri.listeners.get('update_channel_changed')?.({ payload: null });
    tauri.listeners.get('update_progress')?.({ payload: { downloaded: 1, total: 2 } });
  });
  await act(async () => { completeCheck(update); await oldCheck; });
  expect(screen.queryByRole('menuitem', { name: /click to install/ })).toBeNull();
  expect(screen.getByRole('menuitem', { name: `Check for Updates (v${APP_VERSION})` }).hasAttribute('disabled')).toBe(false);
});

it('opens the usage history window from the tray menu', async () => {
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  fireEvent.click(await screen.findByRole('menuitem', { name: 'Usage History…' }));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('open_history_window'));
});

const updateSnapshot = {
  revision: 5,
  checked: true,
  available: { version: '1.2.1', currentVersion: '1.2.0', notes: null },
  ready: true,
  installing: false,
  progress: null,
  error: null,
};

it('keeps a verified package visible after a failed manual check and reopening the tray', async () => {
  const offline = { ...updateSnapshot, revision: 6, checked: false, error: 'offline' };
  let reads = 0;
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_update_snapshot') return ++reads === 1 ? updateSnapshot : offline;
    if (command === 'check_for_updates') throw new Error('offline');
    return null;
  });
  vi.spyOn(console, 'error').mockImplementation(() => {});
  render(<TrayMenuView settings={{...DEFAULT_SETTINGS, autoInstallUpdates: true}} onPatchSettings={() => {}} />);
  await screen.findByRole('menuitem', { name: /ready — install now/ });
  fireEvent.click(screen.getByRole('menuitem', { name: 'Check for Updates (v' + APP_VERSION + ')' }));
  expect((await screen.findByRole('alert')).textContent).toContain('offline');
  expect(screen.getByRole('menuitem', { name: /ready — install now/ })).toBeTruthy();
  act(() => tauri.listeners.get('tray_menu_opened')?.({ payload: 4 }));
  await waitFor(() => expect(reads).toBe(3));
  expect(screen.getByText(i18n.t('autoInstallUpdatesHint'))).toBeTruthy();
  fireEvent.click(screen.getByRole('menuitem', { name: /ready — install now/ }));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('install_update', { expectedRevision: 6 }));
});

it('restores the ready button after a cancelled exit when the snapshot listener is unavailable', async () => {
  tauri.rejectUpdates = true;
  vi.spyOn(console, 'error').mockImplementation(() => {});
  let reads = 0;
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_update_snapshot') return { ...updateSnapshot, revision: ++reads + 4 };
    return null;
  });
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  fireEvent.click(await screen.findByRole('menuitem', { name: /ready — install now/ }));
  await screen.findByRole('menuitem', { name: /ready — install now/ });
  expect(reads).toBe(2);
  expect(screen.queryByRole('alert')).toBeNull();
});

it('loads the initial revision even if the snapshot listener fails to register', async () => {
  tauri.rejectUpdates = true;
  vi.spyOn(console, 'error').mockImplementation(() => {});
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_update_snapshot') return updateSnapshot;
    return null;
  });
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await screen.findByRole('menuitem', { name: /ready — install now/ });
  expect(tauri.invoke).toHaveBeenCalledWith('get_update_snapshot');
  expect(tauri.invoke).not.toHaveBeenCalledWith('get_available_update');
});

it('ignores queued legacy callbacks as soon as a revisioned snapshot arrives', async () => {
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(tauri.listeners.has('update_ready')).toBe(true));
  const queuedReady = tauri.listeners.get('update_ready')!;
  const queuedBlocked = tauri.listeners.get('update_check_blocked')!;
  act(() => {
    tauri.listeners.get('update_snapshot')?.({
      payload: { ...updateSnapshot, revision: 8, available: null, ready: false },
    });
    queuedReady({ payload: updateSnapshot.available });
    queuedBlocked({ payload: 'update-msi-detected' });
  });
  expect(screen.getByText(i18n.t('upToDate'))).toBeTruthy();
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.queryByRole('menuitem', { name: /install now/ })).toBeNull();
});

it('reloads a single update snapshot on reopen after automatic installation was disabled offline', async () => {
  const cleared = { ...updateSnapshot, revision: 6, ready: false };
  let reads = 0;
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_update_snapshot') return ++reads === 1 ? updateSnapshot : cleared;
    if (command === 'check_for_updates') throw new Error('offline');
    return null;
  });
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await screen.findByRole('menuitem', { name: /ready — install now/ });
  act(() => tauri.listeners.get('tray_menu_opened')?.({ payload: 4 }));
  await screen.findByRole('menuitem', { name: /available — click to install/ });
  act(() => {
    tauri.listeners.get('update_snapshot')?.({ payload: updateSnapshot });
    tauri.listeners.get('update_ready')?.({ payload: updateSnapshot.available });
  });
  expect(screen.queryByRole('menuitem', { name: /ready — install now/ })).toBeNull();
  expect(reads).toBe(2);
  for (const stale of ['check_for_updates', 'get_available_update', 'get_update_error', 'get_update_ready', 'get_update_installing']) {
    expect(tauri.invoke).not.toHaveBeenCalledWith(stale);
  }
  fireEvent.click(screen.getByRole('menuitem', { name: /available — click to install/ }));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('install_update', { expectedRevision: 6 }));
});

it('a newer snapshot clears an offer and takes priority over delayed loading, ready and progress events', async () => {
  let release!: (snapshot: typeof updateSnapshot) => void;
  const initial = new Promise<typeof updateSnapshot>(resolve => { release = resolve; });
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_update_snapshot') return initial;
    return null;
  });
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith('get_update_snapshot'));
  const emit = (payload: unknown) => act(() => tauri.listeners.get('update_snapshot')?.({ payload }));
  emit({ ...updateSnapshot, revision: 9, error: 'update-msi-detected', installing: true });
  await act(async () => { release(updateSnapshot); await initial; });
  emit({ ...updateSnapshot, revision: 8, installing: true, progress: { downloaded: 1, total: 2 } });
  expect(screen.getByRole('alert').textContent).toContain('registered as an MSI installation');
  emit({ ...updateSnapshot, revision: 10, available: null, ready: false });
  emit(updateSnapshot);
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.queryByRole('menuitem', { name: /install now/ })).toBeNull();
  expect(screen.getByText(i18n.t('upToDate'))).toBeTruthy();
});

it('refreshes a stale ready click after a missed invalidation instead of offering a stale retry', async () => {
  let reads = 0;
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_update_snapshot') return ++reads === 1 ? updateSnapshot :
      { ...updateSnapshot, revision: 7, available: null, checked: false, ready: false };
    if (command === 'install_update') throw 'offer changed';
    return null;
  });
  vi.spyOn(console, 'error').mockImplementation(() => {});
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  fireEvent.click(await screen.findByRole('menuitem', { name: /ready — install now/ }));
  await waitFor(() => expect(reads).toBe(2));
  expect(tauri.invoke).toHaveBeenCalledWith('install_update', { expectedRevision: 5 });
  expect(screen.queryByRole('menuitem', { name: /Retry installation|install now/ })).toBeNull();
});

it('does not revive an older offer after manual checking when a newer empty snapshot has arrived', async () => {
  let release!: (value: typeof updateSnapshot.available) => void;
  const check = new Promise<typeof updateSnapshot.available>(resolve => { release = resolve; });
  tauri.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_tray_menu_generation') return { generation: 3, page: 8 };
    if (command === 'layout_tray_menu') return 300;
    if (command === 'get_update_snapshot') return updateSnapshot;
    if (command === 'check_for_updates') return check;
    return null;
  });
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={() => {}} />);
  await screen.findByRole('menuitem', { name: /ready — install now/ });
  fireEvent.click(screen.getByRole('menuitem', { name: `Check for Updates (v${APP_VERSION})` }));
  act(() => tauri.listeners.get('update_snapshot')?.({
    payload: { ...updateSnapshot, revision: 6, available: null, checked: false, ready: false },
  }));
  await act(async () => { release(updateSnapshot.available); await check; });
  expect(screen.queryByRole('menuitem', { name: /click to install|install now/ })).toBeNull();
  expect(tauri.invoke).not.toHaveBeenCalledWith('get_update_ready');
});

it('keeps Home and arrow navigation in the menu while leaving notice buttons accessible', async () => {
  render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={vi.fn()}
    notices={<button>Retry saving</button>} />);
  await act(async () => {});
  const notice = screen.getByRole('button', { name: 'Retry saving' });
  const items = screen.getAllByRole('menuitem');
  fireEvent.keyDown(window, { key: 'Home' });
  expect(document.activeElement).toBe(items[0]);
  fireEvent.keyDown(window, { key: 'ArrowUp' });
  expect(document.activeElement).toBe(items[items.length - 1]);
  notice.focus();
  fireEvent.keyDown(notice, { key: 'ArrowDown' });
  expect(document.activeElement).toBe(notice);
});

it('remeasures when WebView2 updates its pixel ratio after the native scale event', async () => {
  const listeners = new Set<() => void>();
  vi.stubGlobal('matchMedia', () => ({
    addEventListener: (_: string, fn: () => void) => { listeners.add(fn); },
    removeEventListener: (_: string, fn: () => void) => { listeners.delete(fn); },
  }));
  vi.stubGlobal('devicePixelRatio', 1);
  const view = render(<TrayMenuView settings={DEFAULT_SETTINGS} onPatchSettings={vi.fn()} />);
  await act(async () => {});
  expect(laidOutWidth(1)).toBe(300);
  const nativeScaleChanged = tauri.onScaleChanged.mock.calls[0][0];
  tauri.scaleFactor.mockResolvedValue(1.5);
  await act(async () => { nativeScaleChanged(); });
  expect(laidOutWidth(2)).toBe(200);
  let resolveOld!: (scale: number) => void;
  tauri.scaleFactor.mockReturnValueOnce(new Promise(resolve => { resolveOld = resolve; }));
  nativeScaleChanged();
  vi.stubGlobal('devicePixelRatio', 1.5);
  await act(async () => { [...listeners].forEach(fn => fn()); });
  expect(laidOutWidth(3)).toBe(300);
  await act(async () => resolveOld(1));
  expect(tauri.invoke.mock.calls.filter(([command]) => command === 'layout_tray_menu')).toHaveLength(3);
  view.unmount();
  expect(listeners.size).toBe(0);
});
