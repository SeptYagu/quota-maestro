/// <reference types="vite/client" />
import { act, cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import * as history from '../../history';
import i18n from '../../i18n';
import { TimelineChart } from './TimelineChart';
import * as size from './useChartWidth';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  document.documentElement.classList.remove('dark');
});

function report(metric: string, samples: number[]) {
  const sorted = [...samples].sort((a, b) => a - b);
  const percentile = (p: number) => sorted[Math.ceil(sorted.length * p) - 1];
  console.info('history_timing', JSON.stringify({
    metric, unit: 'us', count: sorted.length, median: percentile(0.5), p95: percentile(0.95), samples,
  }));
}

it('reuses 90-day paths for pointer, keyboard and theme updates, and recomputes on geometry or data changes', async () => {
  await i18n.changeLanguage('en-US');
  const measure = import.meta.env.VITE_HISTORY_TIMING === '1';
  const from = 1_794_700_800;
  const to = from + 90 * 86_400;
  const points = Array.from({ length: 1_200 }, (_, i) => ({
    t: from + Math.round((to - from) * i / 1_199), seg: 0, fiveHour: i % 100, weekly: (i / 10) % 100, argon: null,
  }));
  const data: history.HistoryViewData = {
    series: 'codex', provider: 'codex', from, to, recordingSince: from, points,
    resets: [], gaps: [], days: [], windows: [], hasArgon: false,
  };
  const kinds: history.WindowKind[] = ['fiveHour', 'weekly'];
  const oldLine = history.linePath;
  const oldDots = history.isolatedPoints;
  const paths = vi.spyOn(history, 'linePath');
  const dots = vi.spyOn(history, 'isolatedPoints');
  const width = vi.spyOn(size, 'useChartWidth').mockReturnValue([{ current: null }, 900]);
  const chart = (view = data, showUsed = false) => <TimelineChart view={view} kinds={kinds} thresholds={{}} showUsed={showUsed} />;
  const view = render(chart());
  const svg = view.getByRole('img');
  expect(paths).toHaveBeenCalledTimes(2);
  const rebuild: number[] = [], update: number[] = [];
  const frames = measure ? 90 : 4;
  for (let i = 0; i < frames; i++) {
    if (measure) {
      // Measure the work formerly repeated per move separately from the
      // React/jsdom update. This does not measure native WebView painting.
      const start = performance.now();
      for (const args of paths.mock.calls.slice(0, 2)) oldLine(...args);
      for (const kind of kinds) oldDots(points, kind);
      rebuild.push(Math.round((performance.now() - start) * 1_000));
    }
    const start = performance.now();
    fireEvent(svg, new MouseEvent('pointermove', { bubbles: true, clientX: 44 + 840 * i / (frames - 1) }));
    update.push(Math.round((performance.now() - start) * 1_000));
  }
  expect(view.getByRole('tooltip').textContent).toContain('1%');
  if (measure) {
    report('rebuild_geometry', rebuild);
    report('jsdom_pointer_update', update);
    console.info('history_timing', JSON.stringify({ frames, pointerPathBuilds: paths.mock.calls.length - 2 }));
  }
  fireEvent.keyDown(svg, { key: 'Home' });
  expect(view.getByRole('tooltip').textContent).toContain('100%');
  document.documentElement.classList.add('dark');
  view.rerender(chart());
  expect(paths).toHaveBeenCalledTimes(2);
  expect(dots).toHaveBeenCalledTimes(2);
  width.mockReturnValue([{ current: null }, 720]);
  view.rerender(chart());
  expect(paths).toHaveBeenCalledTimes(4);
  view.rerender(chart(data, true));
  expect(paths).toHaveBeenCalledTimes(6);
  expect(view.getByRole('tooltip').textContent).toContain('0%');
  await act(async () => { view.rerender(chart({ ...data, points: points.slice(1) }, true)); });
  expect(paths).toHaveBeenCalledTimes(8);
  expect(dots).toHaveBeenCalledTimes(8);
});
