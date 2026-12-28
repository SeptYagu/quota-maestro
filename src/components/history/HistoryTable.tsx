import { useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';

/** Localized dates and pool names can change the intrinsic width even without a window resize. */
export function HistoryTable({ label, children }: { label: string; children: ReactNode }) {
  const { t } = useTranslation();
  const container = useRef<HTMLDivElement>(null);
  const hint = useId();
  const [horizontal, setHorizontal] = useState(false);
  const [vertical, setVertical] = useState(false);
  const scrollable = horizontal || vertical;
  useLayoutEffect(() => {
    const el = container.current;
    if (!el) return;
    const measure = () => {
      setHorizontal(el.scrollWidth > el.clientWidth);
      setVertical(el.scrollHeight > el.clientHeight);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    observer.observe(el.querySelector('table')!);
    return () => observer.disconnect();
  }, []);
  return (
    <div className="viz-table">
      {horizontal && <p className="viz-hint" id={hint}>{t('historyScrollHint')}</p>}
      <div ref={container} className="viz-table-scroll"
        tabIndex={scrollable ? 0 : undefined} role={scrollable ? 'group' : undefined}
        aria-label={scrollable ? label : undefined} aria-describedby={horizontal ? hint : undefined}>
        <table aria-label={label}>{children}</table>
      </div>
    </div>
  );
}
