import React, { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useTranslation } from 'react-i18next';
import type { OverlaySettings, SettingsPatch } from '../types';
import {
  HISTORY_RANGES, HistoryRange, HistorySeriesInfo, HistoryViewData, RANGE_SECONDS, WINDOW_KINDS, WindowKind,
  historyDateFormatter, seriesLabels, sortSeries, usedThresholds,
} from '../history';
import { TimelineChart } from './history/TimelineChart';
import { DailyBars } from './history/DailyBars';
import { WindowTable } from './history/WindowTable';
import { useWindowVisible } from '../hooks/useWindowActivity';

/** New readings arrive about once a minute; refetch at most this often. */
const REFRESH_THROTTLE_MS = 15_000;

interface HistoryResult {
  series: string;
  range: HistoryRange;
  revision: number;
  data: HistoryViewData | null;
  failed: boolean;
}

function presentKinds(view: HistoryViewData): WindowKind[] {
  return WINDOW_KINDS.filter(kind =>
    view.points.some(point => point[kind] !== null && point[kind] !== undefined)
    || view.windows.some(window => window.kind === kind)
    || view.days.some(day => day[kind] > 0));
}

export const HistoryView: React.FC<{
  settings: OverlaySettings;
  notices?: React.ReactNode;
  onPatchSettings?: (patch: SettingsPatch) => void;
}> = ({ settings, onPatchSettings, notices }) => {
  const { t, i18n } = useTranslation();
  const [seriesList, setSeriesList] = useState<HistorySeriesInfo[] | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const selectedTab = useRef<HTMLButtonElement>(null);
  const [range, setRange] = useState<HistoryRange>('7d');
  const [seriesFailed, setSeriesFailed] = useState(false);
  const [result, setResult] = useState<HistoryResult | null>(null);
  const [filter, setFilter] = useState<WindowKind | 'all'>('all');
  const [refresh, setRefresh] = useState(0);
  const lastRefresh = useRef(0);
  const [revision, setRevision] = useState(0);
  const latestRevision = useRef(0);
  const visible = useWindowVisible();

  useEffect(() => {
    document.title = t('historyTitle');
    void getCurrentWindow().setTitle(t('historyTitle')).catch(() => {});
  }, [t]);

  useEffect(() => {
    if (!visible) return;
    let active = true;
    let unlisten: (() => void) | undefined;
    const invalidate = (next: number) => {
      if (!active || !Number.isSafeInteger(next) || next <= latestRevision.current) return;
      // Invalidate in-flight work before scheduling the next React render.
      latestRevision.current = next;
      lastRefresh.current = 0;
      setResult(null);
      setSeriesList(null);
      setSeriesFailed(false);
      setRevision(next);
    };
    const checkRevision = () => {
      void invoke<number>('get_usage_history_revision').then(invalidate)
        .catch(error => console.error('Could not check history revision:', error));
    };
    void listen<number>('usage_history_changed', event => invalidate(event.payload)).then(fn => {
      if (!active) { fn(); return; }
      unlisten = fn;
      checkRevision();
    }).catch(error => console.error('Could not subscribe to history changes:', error));
    window.addEventListener('focus', checkRevision);
    return () => {
      active = false;
      unlisten?.();
      window.removeEventListener('focus', checkRevision);
    };
  }, [visible]);

  // Only the latest request of each kind can update its own data and error.
  useEffect(() => {
    if (!visible) return;
    let active = true;
    void invoke<HistorySeriesInfo[]>('get_usage_history_series').then(series => {
      if (!active || revision !== latestRevision.current) return;
      const list = sortSeries(series);
      setSeriesFailed(false);
      setSeriesList(list);
      setSelected(current => {
        if (current && list.some(item => item.series === current)) return current;
        return list.find(item => item.provider === settings.provider)?.series ?? list[0]?.series ?? null;
      });
    }).catch(error => {
      if (!active || revision !== latestRevision.current) return;
      console.error('Could not list usage history:', error);
      setSeriesFailed(true);
    });
    return () => { active = false; };
  }, [settings.provider, refresh, revision, visible]);

  // Retain the selection through a cleanup if it still exists, but only
  // request its detail after the new list has confirmed it.
  const hasList = seriesList !== null;
  useEffect(() => {
    if (!visible) return;
    if (!hasList || !selected) {
      setResult(null);
      if (!selected) setFilter('all');
      return;
    }
    let active = true;
    setResult(current => current?.series === selected && current.range === range && current.revision === revision ? current : null);
    void invoke<HistoryViewData>('get_usage_history', { series: selected, rangeSeconds: RANGE_SECONDS[range] }).then(data => {
      if (!active || revision !== latestRevision.current) return;
      if (data.series !== selected) throw new Error('Unexpected history series');
      setResult({ series: selected, range, revision, data, failed: false });
      setFilter(current => current === 'all' || data.windows.some(row => row.kind === current) ? current : 'all');
    }).catch(error => {
      if (!active || revision !== latestRevision.current) return;
      console.error('Could not load usage history:', error);
      setResult(current => ({ series: selected, range, revision, data: current?.data ?? null, failed: true }));
    });
    return () => { active = false; };
  }, [hasList, selected, range, refresh, revision, visible]);

  useEffect(() => {
    if (!visible) return;
    let active = true;
    let unlisten: (() => void) | undefined;
    void listen('monitor_updated', () => {
      if (!active) return;
      const now = Date.now();
      if (now >= lastRefresh.current && now - lastRefresh.current < REFRESH_THROTTLE_MS) return;
      lastRefresh.current = now;
      setRefresh(current => current + 1);
    }).then(fn => { if (active) unlisten = fn; else fn(); });
    return () => { active = false; unlisten?.(); };
  }, [visible]);

  // The render with a new tab or range precedes effect cleanup. Never show
  // the previous query's charts, even for that first render.
  const current = result && result.series === selected && result.range === range && result.revision === revision ? result : null;
  const view = current?.data;
  const failed = seriesFailed || current?.failed;
  const partial = view?.partial || seriesList?.some(item => item.partial);
  const loading = !hasList ? !seriesFailed : (selected !== null && !current);
  const labels = useMemo(() => seriesLabels(seriesList ?? [], t), [seriesList, t]);
  const kinds = useMemo(() => view ? presentKinds(view) : [], [view]);
  const thresholds = view ? usedThresholds(settings, view.provider) : {};
  const locale = i18n.resolvedLanguage;
  const recordingDate = useMemo(() => view?.recordingSince == null ? null
    : historyDateFormatter(locale, 'day')(view.recordingSince), [view, locale]);
  const showUsed = settings.historyShowUsed ?? false;
  useEffect(() => {
    selectedTab.current?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [selected, labels]);

  return (
    <div className="viz-root h-screen overflow-y-auto flex flex-col bg-[#F5F6F8] dark:bg-slate-900 text-slate-800 dark:text-slate-100 font-sans">
      {notices}
      <header className="shrink-0 flex flex-wrap items-center gap-3 px-5 pt-4 pb-3 border-b border-slate-200 dark:border-slate-700">
        <h1 className="text-base font-semibold mr-2">{t('historyTitle')}</h1>
        {seriesList && seriesList.length > 0 && (
          <nav role="tablist" aria-label={t('historyProviders')} className="flex min-w-0 max-w-full overflow-x-auto gap-1 py-1">
            {seriesList.map((item, index) => (
              <button
                key={item.series}
                ref={selected === item.series ? selectedTab : undefined}
                type="button"
                role="tab"
                tabIndex={selected === item.series ? 0 : -1}
                aria-selected={selected === item.series}
                onClick={() => setSelected(item.series)}
                onKeyDown={event => {
                  const count = seriesList.length;
                  const next = event.key === 'Home' ? 0 : event.key === 'End' ? count - 1
                    : event.key === 'ArrowRight' ? (index + 1) % count
                      : event.key === 'ArrowLeft' ? (index + count - 1) % count : -1;
                  if (next < 0) return;
                  event.preventDefault();
                  setSelected(seriesList[next].series);
                  event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus();
                }}
                className={`shrink-0 whitespace-nowrap rounded-lg px-3 py-1 text-sm font-medium ${selected === item.series ? 'bg-white dark:bg-slate-800 text-cyan-700 dark:text-cyan-300 border border-slate-200 dark:border-slate-700' : 'text-slate-500 hover:text-slate-800 dark:hover:text-slate-100'}`}
              >
                {labels[item.series]}
              </button>
            ))}
          </nav>
        )}
        <div role="group" aria-label={t('historyRangeLabel')} className="ml-auto flex flex-wrap gap-1">
          {HISTORY_RANGES.map(option => (
            <button
              key={option}
              type="button"
              aria-pressed={range === option}
              onClick={() => setRange(option)}
              className={`rounded-md px-2.5 py-1 text-xs font-medium border ${range === option ? 'border-cyan-600 bg-cyan-600 text-white' : 'border-slate-300 dark:border-slate-600'}`}
            >
              {t(`historyRange${option}`)}
            </button>
          ))}
        </div>
      </header>
      <main className="min-h-36 flex-1 overflow-auto px-5 py-4 space-y-4">
        {!settings.recordUsageHistory && <p role="status" className="text-sm rounded-lg border border-amber-300 bg-amber-50 dark:bg-amber-950/40 dark:border-amber-700 px-3 py-2">{t('historyDisabled')}</p>}
        {(failed || partial) && (
          <div role="alert" className="text-sm space-y-2">
            <p>{t(failed ? 'historyLoadFailed' : 'historyPartial')}</p>
            {view && current?.failed && <p>{t('historyLastUpdated', { time: new Date(view.to * 1000).toLocaleString(locale) })}</p>}
            <button type="button" className="rounded-md bg-cyan-600 px-3 py-1 text-white" onClick={() => setRefresh(value => value + 1)}>{t('retry')}</button>
          </div>
        )}
        {!failed && seriesList?.length === 0 && <p role="status" className="text-sm" style={{ color: 'var(--viz-ink-2)' }}>{t('historyEmpty')}</p>}
        {loading && <p role="status" className="text-sm" style={{ color: 'var(--viz-ink-2)' }}>{t('historyLoading')}</p>}
        {view && (
          <>
            <nav className="flex flex-wrap gap-2 text-xs" aria-label={t('historyTitle')}>
              {(['timeline', 'daily', 'windows'] as const).map((key, i) =>
                <button key={key} type="button" className="rounded-md border border-slate-300 dark:border-slate-600 px-2 py-1 hover:underline"
                  onClick={() => {
                    const heading = document.getElementById(`history-${key}-title`);
                    heading?.focus({ preventScroll: true });
                    heading?.parentElement?.closest('section')?.scrollIntoView?.({ block: 'start' });
                  }}>{[t(showUsed ? 'historyTimelineTitleUsed' : 'historyTimelineTitle'), t('historyDailyTitle'), t('historyWindowsTitle')][i]}</button>)}
            </nav>
            {recordingDate !== null && (
              <p className="text-xs" style={{ color: 'var(--viz-ink-2)' }}>{t('historyRecordingSince', { date: recordingDate })}</p>
            )}
            <section className="viz-card p-4 space-y-2" aria-labelledby="history-timeline-title">
              <div className="flex flex-wrap items-center gap-2">
                <h2 tabIndex={-1} id="history-timeline-title" className="text-sm font-semibold">{t(showUsed ? 'historyTimelineTitleUsed' : 'historyTimelineTitle')}</h2>
                {onPatchSettings && (
                  <label className="ml-auto flex flex-wrap items-center gap-2 text-xs font-medium">
                    <span>{t('historyTimelineModeLabel')}</span>
                    <select
                      value={showUsed ? 'used' : 'remaining'}
                      onChange={event => {
                        const used = event.target.value === 'used';
                        if (showUsed !== used) onPatchSettings({ historyShowUsed: used });
                      }}
                      className="bg-white dark:bg-slate-700 border border-slate-300 dark:border-slate-600 rounded-md px-2 py-1 focus:outline-none focus:ring-1 focus:ring-cyan-500"
                    >
                      <option value="remaining">{t('historyTimelineModeRemaining')}</option>
                      <option value="used">{t('historyTimelineModeUsed')}</option>
                    </select>
                  </label>
                )}
              </div>
              <p className="text-xs" style={{ color: 'var(--viz-ink-2)' }}>{t(showUsed ? 'historyTimelineHintUsed' : 'historyTimelineHint')}</p>
              {kinds.some(kind => thresholds[kind] !== undefined) && (
                <p className="text-xs" style={{ color: 'var(--viz-ink-2)' }}>{t(view.provider === 'dsh' ? 'quotaThresholdZeroHint' : 'quotaThresholdRoundedHint')}</p>
              )}
              <TimelineChart view={view} kinds={kinds} thresholds={thresholds} showUsed={showUsed} />
            </section>
            <section className="viz-card p-4 space-y-2" aria-labelledby="history-daily-title">
              <h2 tabIndex={-1} id="history-daily-title" className="text-sm font-semibold">{t('historyDailyTitle')}</h2>
              <p className="text-xs" style={{ color: 'var(--viz-ink-2)' }}>{t('historyDailyHint')}</p>
              <DailyBars days={view.days} kinds={kinds} />
            </section>
            <section className="viz-card p-4 space-y-2" aria-labelledby="history-windows-title">
              <h2 tabIndex={-1} id="history-windows-title" className="text-sm font-semibold">{t('historyWindowsTitle')}</h2>
              <WindowTable windows={view.windows} filter={filter} onFilterChange={setFilter} />
            </section>
          </>
        )}
      </main>
    </div>
  );
};
