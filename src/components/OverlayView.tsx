import { burnRatePresentation } from '../burnRatePresentation';
import React, { useEffect, useLayoutEffect, useState, useRef, useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow, LogicalSize } from '@tauri-apps/api/window';
import { CodexUsage, DockStateInfo, OverlaySettings, MonitorSnapshot, Provider, SignInAlert } from '../types';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import i18n from '../i18n';
import { providerPreference } from '../providerSettings';
import { ProviderLogo } from './ProviderLogo';
import { nextAvailableProvider, PROVIDER_LABEL_KEY } from '../providers';

interface OverlayViewProps {
  settings: OverlaySettings;
  provider?: Provider;
  usage: CodexUsage | null;
  isLoading: boolean;
  dockState?: DockStateInfo;
  monitors?: Partial<Record<Provider, MonitorSnapshot>>;
  onCycleProvider?: () => Promise<void>;
}

function formatResetCountdown(resetsAt: number | null | undefined, weekly = false): string {
  const russian = i18n.resolvedLanguage === 'ru-RU';
  const [day, hour, minute] = russian ? [' д', ' ч', ' мин'] : ['d', 'h', 'm'];
  if (resetsAt === null || resetsAt === undefined) return `--${hour} --${minute}`;
  const remainingSeconds = Math.max(0, resetsAt - Math.floor(Date.now() / 1000));
  const totalMinutes = Math.ceil(remainingSeconds / 60);
  const hours = Math.floor(totalMinutes / 60);
  if (weekly && hours >= 24) {
    return `${Math.floor(hours / 24)}${day} ${(hours % 24).toString().padStart(2, '0')}${hour}`;
  }
  return `${hours}${hour} ${(totalMinutes % 60).toString().padStart(2, '0')}${minute}`;
}

function usageTone(percent: number | null | undefined): string {
  if (percent === null || percent === undefined) return 'unknown';
  return percent >= 50 ? 'healthy' : percent >= 20 ? 'warning' : 'low';
}

export function formatBurnRate(rate: number | null | undefined): string {
  if (rate === null || rate === undefined || !Number.isFinite(rate) || rate < 0) return '—';
  const russian = i18n.resolvedLanguage === 'ru-RU';
  const unit = russian ? '%/ч' : '%/h';
  if (rate > 999) return `>999${unit}`;
  if (rate > 0 && rate < 0.05) return `<${russian ? '0,1' : '0.1'}${unit}`;
  const value = rate.toFixed(1);
  return `${russian ? value.replace('.', ',') : value}${unit}`;
}

/**
 * Vertical positions of the pill's percentage grid, in percent of the bar's height.
 * Nine lines split 0~100% into ten 10% cells, so the remaining quota can be counted
 * off the pill without a numeric readout.
 */
const PERCENTAGE_GRID_TICKS = [10, 20, 30, 40, 50, 60, 70, 80, 90];

function quotaReadings(settings: OverlaySettings, provider: Provider, usage: CodexUsage | null, t: TFunction) {
  const stacked = settings.overlayLayout === 'stacks';
  const mode = providerPreference(settings, provider).quotaDisplayMode ?? 'auto';
  const layout = mode === 'auto' ? usage?.autoQuotaLayout ?? 'both' : mode;
  const readings = [
    { key: 'five', name: t('fiveHourLabel'), label: stacked ? t('fiveHourLabel') : t('fiveHourShort'),
      percent: usage?.fiveHourRemainingPercent, reset: usage?.fiveHourResetsAt,
      burn: formatBurnRate(usage?.fiveHourBurnRatePerHour) },
    { key: 'week', name: t('weeklyLabel'), label: stacked ? t('weeklyLabel') : t('weeklyShort'),
      percent: usage?.weekRemainingPercent, reset: usage?.weekResetsAt,
      burn: formatBurnRate(usage?.weekBurnRatePerHour) },
  ];
  return readings.filter(q => q.key === 'five' ? layout !== 'weeklyOnly' : layout !== 'fiveHourOnly');
}

function availabilityHint(quotas: ReturnType<typeof quotaReadings>, usage: CodexUsage | null, t: TFunction) {
  if (!usage) return '';
  const missing = quotas.filter(q => q.percent == null);
  if (!missing.length) return '';
  const hints = missing.map(q => t('quotaUnavailable', { quota: q.name }));
  if (quotas.length === 1) {
    const five = quotas[0].key === 'week';
    const other = five ? usage.fiveHourRemainingPercent : usage.weekRemainingPercent;
    if (other != null) hints.push(`${t(five ? 'fiveHourShort' : 'weeklyShort')} ${other}%`);
  }
  return hints.join(' · ');
}

// Retain all providers in the parent for instant switching, but only pass
// the visible reading, sign-in state and next-provider hint to the capsule.
export const OverlayView: React.FC<OverlayViewProps> = ({ monitors = {}, provider, ...props }) => {
  const activeProvider = provider ?? props.settings.provider;
  const nextProvider = nextAvailableProvider(activeProvider,
    candidate => Boolean(monitors[candidate]?.available && monitors[candidate]?.monitorEnabled));
  const alert = monitors[activeProvider]?.signIn;
  return <OverlayCapsule {...props} activeProvider={activeProvider} nextProvider={nextProvider}
    signInKind={alert?.kind} expiresAt={alert?.expiresAt} />;
};

type CapsuleProps = Omit<OverlayViewProps, 'monitors' | 'provider'> & {
  activeProvider: Provider;
  nextProvider?: Provider;
  signInKind?: SignInAlert['kind'];
  expiresAt?: number | null;
};

const OverlayCapsule = React.memo(function OverlayCapsule({
  settings, activeProvider, nextProvider, usage, isLoading, dockState, onCycleProvider, signInKind, expiresAt,
}: CapsuleProps) {
  const { t } = useTranslation();
  const [, refreshTimezone] = useState(0);
  const timezoneChanged = useCallback(() => refreshTimezone(n => n + 1), []);
  const rootRef = useRef<HTMLDivElement>(null);
  const lastSizeRef = useRef({ width: 0, height: 0 });
  // Tracks the dock state and backend size invalidations already accounted for,
  // so a programmatic resize drops the cached measurement exactly once.
  const lastDockStateRef = useRef(dockState);
  const lastInvalidationRef = useRef(0);
  const [sizeInvalidation, setSizeInvalidation] = useState(0);
  const [dprComp, setDprComp] = useState(1);
  const scale = settings.scalePercent / 100;
  const layout = settings.overlayLayout === 'stacks' ? 'stacks' : 'grouped';
  const collapsed = Boolean(dockState?.docked && !dockState.expanded);
  // Claude has no credit balance; Antigravity shows credits only when reported.
  const showCredits = settings.showCredits && ((activeProvider !== 'claude' && activeProvider !== 'antigravity') || Boolean(usage?.hasCredits));
  const showLogo = settings.showProviderLogo;
  const [switching, setSwitching] = useState(false);
  const providerLabel = (target: Provider) => t(PROVIDER_LABEL_KEY[target]);
  const logoHint = nextProvider ? t('switchProviderHint', { current: providerLabel(activeProvider), next: providerLabel(nextProvider) })
    : t('singleProviderHint', { current: providerLabel(activeProvider) });
  // An expired Claude Code login keeps the last reading on screen, dimmed and
  // badged, so it is not mistaken for a current one.
  const signInExpired = signInKind === 'expired';
  const readingTime = usage ? new Date(usage.fetchedAt * 1000).toLocaleTimeString() : '—';
  const quotas = quotaReadings(settings, activeProvider, usage, t);
  const hint = availabilityHint(quotas, usage, t);
  const surfaceTitle = signInExpired
    ? `${providerLabel(activeProvider)} · ${t('signInExpiredTooltip', { time: readingTime })}`
    : `${providerLabel(activeProvider)} · ${usage ? t('tooltipUpdated', { time: readingTime }) : t('loadingTooltip')}`
      + (signInKind === 'expiring' && expiresAt
        ? ` ${t('signInExpiringTooltip', { time: new Date(expiresAt * 1000).toLocaleString() })}` : '')
      + (hint ? `\n${hint}` : '');
  const attentionBadge = signInExpired
    ? <span role="img" aria-label={t('signInExpiredBadge')} className="overlay-attention">!</span> : null;

  const interaction=(reason:'hover'|'focus',active:boolean)=>{void invoke('set_display_interaction',{reason,active}).catch(()=>{});};
  useEffect(()=>{
    const clear=()=>{interaction('hover',false);interaction('focus',false);};
    window.addEventListener('blur',clear);window.addEventListener('pagehide',clear);
    return()=>{window.removeEventListener('blur',clear);window.removeEventListener('pagehide',clear);clear();};
  },[]);
  // WebView2 renders content at devicePixelRatio = monitor DPI scale x system
  // text scaling (Windows "make text bigger"), while Tauri converts window
  // logical/physical sizes using the monitor DPI scale only. When the user
  // has text scaling != 100% the two diverge and the capsule overflows its
  // window. Compensate with comp = devicePixelRatio / window scaleFactor:
  // render the capsule at scale/comp and size the window at rect*comp, which
  // keeps the physical size identical on every machine.
  useEffect(() => {
    const currentWindow = getCurrentWindow();
    let unlisten: (() => void) | null = null;
    const update = async () => {
      try {
        const sf = await currentWindow.scaleFactor();
        setDprComp(window.devicePixelRatio > 0 ? window.devicePixelRatio / sf : 1);
      } catch {
        setDprComp(1);
      }
    };
    // WebView2 picks up a new monitor scale asynchronously, so devicePixelRatio
    // can still hold the old value when Tauri's scale-change event arrives (a
    // remote-desktop virtual display switches DPI exactly like this). Re-read
    // the ratio whenever it actually changes, or the compensation stays stale.
    let resolution: MediaQueryList | null = null;
    const onResolutionChange = () => { watchResolution(); void update(); };
    function watchResolution() {
      resolution?.removeEventListener('change', onResolutionChange);
      resolution = typeof window.matchMedia === 'function'
        ? window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`)
        : null;
      resolution?.addEventListener('change', onResolutionChange);
    }
    watchResolution();
    void update();
    currentWindow.onScaleChanged(() => { void update(); })
      .then((fn) => { unlisten = fn; })
      .catch(() => {});
    return () => {
      resolution?.removeEventListener('change', onResolutionChange);
      if (unlisten) unlisten();
    };
  }, []);

  // The backend resizes the window programmatically (provisional expand size,
  // show/hide). The cached content measurement is stale afterwards, so force a
  // fresh measurement instead of trusting the value cached before the resize.
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    listen('overlay_size_invalidated', () => {
      setSizeInvalidation((token) => token + 1);
    })
      .then((fn) => { if (active) unlisten = fn; else fn(); })
      .catch(() => {});
    return () => { active = false; if (unlisten) unlisten(); };
  }, []);

  const fitCapsuleSize = useCallback(async () => {
    if (collapsed) return;
    const el = rootRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const width = Math.ceil(rect.width);
    const height = Math.ceil(rect.height);
    if (width <= 0 || height <= 0 ||
      (width === lastSizeRef.current.width && height === lastSizeRef.current.height)) return;
    lastSizeRef.current = { width, height };
    try {
      await getCurrentWindow().setSize(new LogicalSize(width * dprComp, height * dprComp));
      // setSize grows the window right and down from its top-left corner, so the
      // backend re-places it after every size change: a docked capsule against
      // its edge, a free one at its anchor inside the work area.
      void invoke('dock_window_resized').catch((err) => console.error('Failed to reposition overlay:', err));
    } catch (err) {
      lastSizeRef.current = { width: 0, height: 0 };
      console.error('Failed to fit overlay size:', err);
    }
  }, [collapsed, dprComp]);

  // The backend owns the folded pill's window size, but a capsule size written
  // by the expanded frame just before the fold can land after it. A left or
  // right pill (100 tall) inside that capsule-sized window (about 70 tall) has
  // its bars cut off, and no later resize event would reveal it. When the
  // viewport does not match the pill, ask the backend to fold the window again.
  // This is a separate command from `dock_window_resized`: a hover expand
  // resizes the window before React learns it is expanded, and that report must
  // not end the hover's wait for the measured capsule size. The backend ignores
  // it once the overlay is expanding. Each mismatched size is reported once, even
  // across size invalidations, so a size the backend cannot change right now
  // never turns into a request loop.
  const reportedPillMismatchRef = useRef<{ width: number; height: number } | null>(null);
  const checkPillWindow = useCallback(() => {
    if (!collapsed) return;
    const el = rootRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const viewportWidth = window.innerWidth;
    const viewportHeight = window.innerHeight;
    if (rect.width <= 0 || rect.height <= 0 || viewportWidth <= 0 || viewportHeight <= 0) return;
    // Physical rounding of the pill and integer viewport sizes stay within a pixel.
    if (Math.abs(viewportWidth - rect.width) <= 1.5 && Math.abs(viewportHeight - rect.height) <= 1.5) {
      reportedPillMismatchRef.current = null;
      return;
    }
    const reported = reportedPillMismatchRef.current;
    if (reported && reported.width === viewportWidth && reported.height === viewportHeight) return;
    reportedPillMismatchRef.current = { width: viewportWidth, height: viewportHeight };
    void invoke('dock_pill_mismatch').catch((err) => console.error('Failed to refold overlay:', err));
  }, [collapsed]);

  useLayoutEffect(() => {
    // Collapse/expand, show/hide and backend invalidations all change the window
    // size programmatically: drop the cached measurement so the real capsule is
    // re-measured and its size written back (spec §3.4/§3.5).
    if (lastDockStateRef.current !== dockState) {
      reportedPillMismatchRef.current = null;
    }
    if (lastDockStateRef.current !== dockState || lastInvalidationRef.current !== sizeInvalidation) {
      lastDockStateRef.current = dockState;
      lastInvalidationRef.current = sizeInvalidation;
      lastSizeRef.current = { width: 0, height: 0 };
    }
    void fitCapsuleSize();
    checkPillWindow();
  }, [scale, layout, showCredits, activeProvider, showLogo, settings.providerPreferences, settings.showBurnRate, settings.language, usage, fitCapsuleSize, checkPillWindow, dprComp, dockState, sizeInvalidation]);

  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const observer = new ResizeObserver(() => { void fitCapsuleSize(); });
    observer.observe(el);
    return () => observer.disconnect();
  }, [fitCapsuleSize]);

  // The cached measurement only describes the content. Windows can resize the
  // window behind our back: after a display topology change (a remote-desktop
  // virtual display coming and going) it restores the window rectangle it
  // remembered for that topology. The content does not change, so neither the
  // ResizeObserver nor the cache would notice and the capsule would stay
  // cropped. The viewport always equals the last written size (within
  // rounding) unless someone else resized the window, so a mismatch re-fits.
  useEffect(() => {
    const onResize = () => {
      if (collapsed) {
        checkPillWindow();
        return;
      }
      const { width, height } = lastSizeRef.current;
      const viewportWidth = window.innerWidth;
      const viewportHeight = window.innerHeight;
      // Nothing written yet (a fit is pending anyway), or minimized (0x0).
      if (width === 0 || viewportWidth <= 0 || viewportHeight <= 0) return;
      if (Math.abs(viewportWidth - width) <= 1 && Math.abs(viewportHeight - height) <= 1) return;
      lastSizeRef.current = { width: 0, height: 0 };
      void fitCapsuleSize();
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [collapsed, fitCapsuleSize, checkPillWindow]);

  useEffect(() => {
    let active = true;
    document.fonts?.ready.then(() => { if (active) void fitCapsuleSize(); });
    return () => { active = false; };
  }, [fitCapsuleSize]);

  const handleContextMenu = async (event: React.MouseEvent) => {
    event.preventDefault();
    event.stopPropagation();
    try {
      await invoke('show_overlay_menu');
    } catch (err) {
      console.error('Failed to open overlay menu:', err);
    }
  };

  const handleDragStart = (event: React.MouseEvent) => {
    if (event.button !== 0 || collapsed) return;
    event.preventDefault();
    void invoke('start_dragging').catch((err) => console.error('Failed to start overlay drag:', err));
  };

  const handleMouseEnter = () => {
    interaction('hover',true);
    if (dockState?.docked) void invoke('dock_mouse_enter').catch((err) => console.error(err));
  };

  const handleMouseLeave = () => {
    interaction('hover',false);
    if (dockState?.docked) void invoke('dock_mouse_leave').catch((err) => console.error(err));
  };

  if (collapsed) {
    const edge = dockState?.edge ?? 'left';
    const pillLogo = settings.quotaCarouselEnabled && showLogo;
    const quotaLabel = quotas.map(quota => quota.name).join(' / ');
    return (
      <div className="overlay-shell overlay-shell-pill">
        <div
          ref={rootRef}
          className="overlay-surface overlay-pill-host"
          data-dock-edge={edge}
          data-provider-logo={pillLogo || undefined}
          data-attention={signInExpired ? 'sign-in' : undefined}
          title={signInExpired || settings.quotaCarouselEnabled ? surfaceTitle : hint || undefined}
          role="group"
          aria-label={settings.quotaCarouselEnabled ? `${providerLabel(activeProvider)} · ${quotaLabel}` : quotaLabel}
          onMouseEnter={handleMouseEnter}
          onMouseLeave={handleMouseLeave}
          onContextMenu={handleContextMenu}
          style={{
            '--overlay-alpha': (100 - settings.backgroundTransparencyPercent) / 100,
            transform: `scale(${scale / dprComp})`,
          } as React.CSSProperties}
        >
          <div key={activeProvider} className={`overlay-pill-bars ${edge === 'top' || edge === 'bottom' ? 'overlay-pill-rotated' : ''}`}>
            {quotas.map((quota) => {
              const percent = quota.percent === null || quota.percent === undefined
                ? null : Math.max(0, Math.min(100, quota.percent));
              return (
                <div
                  key={quota.key}
                  className="overlay-pill-track"
                  data-quota-state={percent === null ? 'unknown' : percent === 0 ? 'exhausted' : undefined}
                  role="progressbar"
                  aria-label={quota.name}
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={percent ?? undefined}
                  aria-valuetext={percent === null ? t('unknown') : `${percent}%`}
                >
                  {percent !== null && (
                    <span
                      className={`overlay-pill-fill overlay-${usageTone(percent)}`}
                      style={{ height: `${percent}%` }}
                    />
                  )}
                  {settings.showPercentageGrid && PERCENTAGE_GRID_TICKS.map((bottom) => (
                    <span
                      key={bottom}
                      aria-hidden="true"
                      className="overlay-pill-tick"
                      style={{ bottom: `${bottom}%` }}
                    />
                  ))}
                </div>
              );
            })}
          </div>
          {pillLogo && (
            <span className="overlay-pill-logo" aria-hidden="true">
              <ProviderLogo provider={activeProvider} size={14} />
            </span>
          )}
          {attentionBadge}
        </div>
      </div>
    );
  }

  return (
    <div className="overlay-shell">
      <div
        ref={rootRef}
        data-layout={layout}
        onFocusCapture={()=>interaction('focus',true)}
        onBlurCapture={event=>{if(!event.currentTarget.contains(event.relatedTarget as Node|null))interaction('focus',false);}}
        onMouseDown={handleDragStart}
        onMouseEnter={handleMouseEnter}
        onMouseLeave={handleMouseLeave}
        onDoubleClick={(event) => { event.preventDefault(); event.stopPropagation(); }}
        onContextMenu={handleContextMenu}
        data-attention={signInExpired ? 'sign-in' : undefined}
        title={surfaceTitle}
        style={{
          '--overlay-alpha': (100 - settings.backgroundTransparencyPercent) / 100,
          transform: `scale(${scale / dprComp})`,
          transformOrigin: 'top left',
        } as React.CSSProperties}
        className={`overlay-surface overlay-capsule overlay-${layout}`}
      >
        {showLogo && (
          <>
            <button type="button" className="overlay-provider" aria-label={logoHint} title={logoHint}
              disabled={!nextProvider || !onCycleProvider || switching}
              onMouseDown={event => { event.stopPropagation(); }}
              onDoubleClick={event => { event.preventDefault(); event.stopPropagation(); }}
              onClick={async event => {
                event.stopPropagation();
                if (!nextProvider || !onCycleProvider || switching) return;
                setSwitching(true);
                try { await onCycleProvider(); } finally { setSwitching(false); }
              }}>
              <ProviderLogo provider={activeProvider} />
            </button>
            {layout === 'grouped' && <span aria-hidden="true" className="overlay-divider" />}
          </>
        )}
        <CapsuleReadings hidden={!!dockState?.hidden} onTimezoneChange={timezoneChanged} settings={settings} quotas={quotas} showCredits={showCredits} usage={usage} isLoading={isLoading} />
        {attentionBadge}
      </div>
    </div>
  );
});

function countdowns(quotas: ReturnType<typeof quotaReadings>) {
  return quotas.map(q => formatResetCountdown(q.reset, q.key !== 'five'));
}

function CapsuleReadings({ settings, quotas, showCredits, usage, isLoading, hidden, onTimezoneChange }: {
  hidden: boolean;
  onTimezoneChange: () => void;
  settings: OverlaySettings; quotas: ReturnType<typeof quotaReadings>; showCredits: boolean;
  usage: CodexUsage | null; isLoading: boolean;
}) {
  const {t}=useTranslation();const layout=settings.overlayLayout;
  // Render new props immediately. Only invalidate this subtree when the visible
  // text changes, even for offset reset times, clock corrections and resume.
  const [, refresh] = useState(0);
  const labels = countdowns(quotas);
  const latest = useRef({ quotas, labels });
  useLayoutEffect(() => { latest.current = { quotas, labels }; });
  useEffect(() => {
    if (hidden) return;
    let zone = new Date().getTimezoneOffset();
    const timer = window.setInterval(() => {
      const nextZone = new Date().getTimezoneOffset();
      if (nextZone !== zone) {
        zone = nextZone;
        onTimezoneChange();
      }
      const next = countdowns(latest.current.quotas);
      if (next.some((value, i) => value !== latest.current.labels[i])) {
        refresh(n => n + 1);
      }
    }, 1000);
    return () => window.clearInterval(timer);
  }, [hidden, onTimezoneChange]);
  const raw=usage?.creditsDisplay??'—';const numeric=Number(raw);
  const formattedCredit = raw.trim() !== '' && Number.isFinite(numeric) ? numeric.toFixed(2) : raw;
  const credit = i18n.resolvedLanguage === 'ru-RU' ? formattedCredit.replace('.', ',') : formattedCredit;
  return <>
    {quotas.map((quota,index)=><React.Fragment key={quota.key}>
      {index>0&&layout==='grouped'&&<span aria-hidden="true" className="overlay-divider"/>}
      <div className="overlay-quota" role="group" aria-label={quota.name}>
        <div className="overlay-reading"><span className="overlay-label" title={quota.name}>{quota.label}</span><span className={`overlay-value overlay-${usageTone(quota.percent)}`}>{quota.percent==null?'--%':`${quota.percent}%`}</span></div>
        <div className="overlay-meta-row"><span className="overlay-countdown">{labels[index]}</span>{settings.showBurnRate&&quota.burn&&<span className="overlay-burn-rate" title={quota.key==='five'?burnRatePresentation(usage,t):undefined}>{quota.burn}</span>}</div>
      </div>
    </React.Fragment>)}
    {showCredits&&<>
      {layout==='grouped'&&<span aria-hidden="true" className="overlay-divider"/>}
      <div className="overlay-credit" role="group" aria-label={t('creditsLabel')}><div className="overlay-reading"><span className="overlay-label" title={t('creditsLabel')}>{layout==='stacks'?t('creditsLabel'):t('creditsShort')}</span><span className="overlay-value">{credit}</span></div>{layout==='stacks'&&<span className="overlay-countdown">{t('balanceLabel')}</span>}</div>
    </>}
    {isLoading&&<span role="status" aria-label={t('refreshing')} className="overlay-loading"/>}
  </>;
}
