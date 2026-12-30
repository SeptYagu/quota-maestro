import React from 'react';
import { useTranslation } from 'react-i18next';
import { HistoryTable } from './HistoryTable';
import { HistoryWindow, KIND_COLOR, KIND_LABEL_KEY, WINDOW_KINDS, WindowKind, historyDateFormatter, formatDuration, windowPercentFormatter } from '../../history';

interface WindowTableProps {
  windows: HistoryWindow[];
  filter: WindowKind | 'all';
  onFilterChange: (filter: WindowKind | 'all') => void;
}

export const WindowTable = React.memo(function WindowTable({ windows, filter, onFilterChange }: WindowTableProps) {
  const { t, i18n } = useTranslation();
  const formatDateTime = historyDateFormatter(i18n.resolvedLanguage, 'dateTime');
  const formatPercent = windowPercentFormatter(i18n.resolvedLanguage);
  const kinds = WINDOW_KINDS.filter(kind => windows.some(window => window.kind === kind));
  const shown = filter === 'all' ? windows : windows.filter(window => window.kind === filter);
  const filters: (WindowKind | 'all')[] = ['all', ...kinds];

  return (
    <>
      <div role="group" aria-label={t('historyColWindow')} className="viz-filter">
        {filters.map(option => (
          <button
            key={option}
            type="button"
            aria-pressed={filter === option}
            onClick={() => onFilterChange(option)}
          >
            {option === 'all' ? t('historyFilterAll') : t(KIND_LABEL_KEY[option])}
          </button>
        ))}
      </div>
      {shown.length === 0 ? (
        <p className="viz-hint">{t('historyWindowsEmpty')}</p>
      ) : (
        <HistoryTable label={t('historyWindowsTitle')}>
          <thead>
            <tr className="text-left" style={{ color: 'var(--viz-ink-2)' }}>
              <th className="py-1 pr-3 font-medium">{t('historyColWindow')}</th>
              <th className="py-1 pr-3 font-medium">{t('historyColStart')}</th>
              <th className="py-1 pr-3 font-medium">{t('historyColResets')}</th>
              <th className="py-1 pr-3 font-medium text-right">{t('historyColPeak')}</th>
              <th className="py-1 pr-3 font-medium">{t('historyColLimit')}</th>
              <th className="py-1 pr-3 font-medium text-right">{t('historyColTimeToLimit')}</th>
              <th className="py-1 font-medium text-right">{t('historyColUnused')}</th>
            </tr>
          </thead>
          <tbody>
            {shown.map(window => (
              <tr key={`${window.kind}-${window.resetsAt}-${window.firstSeen}`} data-window={window.kind} className="border-t" style={{ borderColor: 'var(--viz-grid)' }}>
                <td className="py-1 pr-3">
                  <span className="flex items-center gap-1.5">
                    <span aria-hidden className="inline-block h-2 w-2 rounded-sm" style={{ background: KIND_COLOR[window.kind] }} />
                    {t(KIND_LABEL_KEY[window.kind])}{window.pool ? ` · ${window.pool}` : ''}
                  </span>
                </td>
                <td className="py-1 pr-3">{formatDateTime(window.start)}</td>
                <td className="py-1 pr-3">{formatDateTime(window.resetsAt)}</td>
                <td className="py-1 pr-3 text-right">{formatPercent(window.peak)}</td>
                <td className="py-1 pr-3">{window.hitLimit ? t('historyYes') : t('historyNo')}</td>
                <td className="py-1 pr-3 text-right">{window.timeToLimitSecs !== null ? formatDuration(window.timeToLimitSecs, t) : '—'}</td>
                <td className="py-1 text-right">{window.complete ? formatPercent(window.unusedAtReset) : t('historyInProgress')}</td>
              </tr>
            ))}
          </tbody>
        </HistoryTable>
      )}
    </>
  );
});
