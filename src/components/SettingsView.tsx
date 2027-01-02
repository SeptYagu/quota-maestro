import type { SettingsQueue } from '../settingsQueue';
import type { Drain } from '../hooks/useExitDrain';
import { useState, useEffect, useLayoutEffect, useRef, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { OverlaySettings, Provider, ProviderPreference, SettingsPatch, OrdinarySetting, DisplayState, HistoryRetention, HistoryStorageInfo } from '../types';
import { providerPreference } from '../providerSettings';
import { carouselStatusKey } from '../carouselStatus';
import { useProviderMonitors } from '../hooks/useProviderMonitors';
import { useWindowVisible } from '../hooks/useWindowActivity';
import { useWeeklyActivationEditor, useWeeklyActivationReservation, type WeeklyActivationEditor } from '../hooks/useWeeklyActivationEditor';
import { appIcon, type IconName, WindowIcon } from './WindowIcon';
import { APP_VERSION } from '../version';
import { useTranslation } from 'react-i18next';
import { languageOptions } from '../i18n';
import { PauseMessageInput } from './PauseMessageInput';
import { CodexOptions } from './CodexOptions';
import { type CatalogState, useWorkspaceCatalog, WorkspaceCatalogView, WorkspaceSessions } from './WorkspaceSessions';
import { type AntigravityCliSetup, useAntigravityCliSetup } from '../hooks/useAntigravityCliSetup';
import { type ClaudeLogin, useClaudeLogin } from '../hooks/useClaudeLogin';
import { WeeklyActivation } from './WeeklyActivation';
import { isWeeklyOnly, PROVIDER_LABEL_KEY, PROVIDER_ORDER } from '../providers';
import { HistoryMode } from './history/HistoryMode';
import { BurnRateOptions } from './BurnRateOptions';
import { SoundPicker } from './SoundPicker';
import { ProtectionStatusView } from './ProtectionStatus';
import { ClaudeConnectionView } from './ClaudeConnection';
import { AntigravityConnectionView } from './AntigravityConnection';
import { DshConnectionView, type DshCatalogBinding } from './DshConnection';

interface SettingsViewProps {
  settings: OverlaySettings;
  savedSettings?: OverlaySettings;
  display?: DisplayState;
  overlayHidden?: boolean;
  notices?: React.ReactNode;
  queue?: SettingsQueue;
  settingsDrain?: React.MutableRefObject<Drain | null>;
  cleanupRevision?: number;
  onPatchSettings: (patch: SettingsPatch, debounce?: boolean) => void;
}

type SavePatch = SettingsViewProps['onPatchSettings'];

const appPages = [
  { id: 'general', label: 'settingsPageGeneral' },
  { id: 'overlay', label: 'settingsPageOverlay' },
  { id: 'rotation', label: 'settingsPageRotation' },
  { id: 'history', label: 'settingsPageHistory' },
] as const;
const providerPages = PROVIDER_ORDER.map(provider => ({
  id: provider, label: PROVIDER_LABEL_KEY[provider], provider,
}));
const settingsPages = [...appPages, ...providerPages];
type SettingsPage = typeof settingsPages[number]['id'];

const toggleRow = 'setting-row setting-toggle';
const selectRow = 'setting-row setting-select';
const checkbox = 'setting-switch';
const select = 'window-select';
const slider = 'setting-slider';
const hint = 'setting-hint';
const button = 'window-button';

function Section({ id, title, children }: { id: string; title: string; children: ReactNode }) {
  return <section aria-labelledby={id} className="settings-group">
    <h3 id={id} tabIndex={-1}>{title}</h3>
    <div className="settings-surface">{children}</div>
  </section>;
}

function Toggle({ label, checked, onChange, hintText, hintId, icon, disabled = false }: {
  label: string; checked: boolean; onChange: (checked: boolean) => void;
  hintText?: string; hintId?: string; icon?: IconName; disabled?: boolean;
}) {
  return <label className={toggleRow}>
    {icon && <WindowIcon name={icon} />}
    <span className="setting-copy">
      <span>{label}</span>
      {hintText && <span id={hintId} className={hint}>{hintText}</span>}
    </span>
    <input type="checkbox" className={checkbox} checked={checked} disabled={disabled}
      aria-label={label} aria-describedby={hintText ? hintId : undefined} onChange={e => onChange(e.target.checked)} />
  </label>;
}

function Slider({ label, value, unit = '%', min, max, step, defaultValue, onChange, marks, hintText, hintId }: {
  label: string; value: number; unit?: string; min: number; max: number; step: number; defaultValue: number;
  onChange: (value: number) => void; marks: [string, string, string]; hintText?: string; hintId?: string;
}) {
  const { t } = useTranslation();
  return <div className="setting-range">
    <div className="flex flex-wrap gap-y-1 justify-between items-center text-sm font-medium">
      <span>{label}</span>
      {value !== defaultValue && <button type="button"
        className="setting-reset"
        aria-label={`${t('sliderReset')} · ${label} · ${marks[1]}`}
        onClick={() => onChange(defaultValue)}>{t('sliderReset')}</button>}
      <span className="setting-value">
        {value === defaultValue ? marks[1] : `${value}${unit}`}
      </span>
    </div>
    <input aria-label={label} aria-describedby={hintText ? hintId : undefined} type="range" min={min} max={max} step={step} value={value} onChange={e => onChange(parseInt(e.target.value, 10))} className={slider} />
    <div className="setting-marks">{[marks[0], marks[2]].map(mark => <span key={mark}>{mark}</span>)}</div>
    {hintText && <p id={hintId} className={hint}>{hintText}</p>}
  </div>;
}

export const SettingsView = ({ settings, savedSettings = settings, onPatchSettings, notices, queue, settingsDrain, cleanupRevision, display, overlayHidden }: SettingsViewProps) => {
  const { t } = useTranslation();
  const visible = useWindowVisible();
  const monitors = useProviderMonitors(visible);
  const [isInstalled, setIsInstalled] = useState(false);
  const [notificationStatus, setNotificationStatus] = useState<string>('loading');
  const [activePage, setActivePage] = useState<SettingsPage>('general');
  // A clear or cleanup retry can outlive the history tab.
  const [historyMutating, setHistoryMutating] = useState(false);
  const savingRetention = (savedSettings.historyRetention ?? 'all') !== (settings.historyRetention ?? 'all');
  const reserve = useWeeklyActivationReservation();
  const codex = useWeeklyActivationEditor('codex', activePage === 'codex', reserve);
  const dsh = useWeeklyActivationEditor('dsh', activePage === 'dsh', reserve);
  const antigravity = useWeeklyActivationEditor('antigravity', activePage === 'antigravity', reserve);
  const weekly = { codex, dsh, antigravity };
  const antigravityWorkspaces = useWorkspaceCatalog('antigravity');
  const cliSetup = useAntigravityCliSetup(antigravityWorkspaces.refresh);
  const claudeLogin = useClaudeLogin();
  const { retry: retryCodex, flushLatest: flushCodex, hasPending: pendingCodex, refresh: refreshCodex } = codex;
  const { retry: retryDsh, flushLatest: flushDsh, hasPending: pendingDsh, refresh: refreshDsh } = dsh;
  const { retry: retryAntigravity, flushLatest: flushAntigravity, hasPending: pendingAntigravity } = antigravity;
  const body = useRef<HTMLDivElement>(null);
  const codexEnabled = codex.status?.preferences.enabled;
  const dshEnabled = dsh.status?.preferences.enabled;
  useEffect(() => { if (codexEnabled) void refreshDsh(); }, [codexEnabled, refreshDsh]);
  useEffect(() => { if (dshEnabled) void refreshCodex(); }, [dshEnabled, refreshCodex]);

  useEffect(() => {
    const native = getCurrentWindow();
    let disposed = false;
    let closing = false;
    const drain: Drain = async retry => {
      const blurInput = () => {
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      };
      // Finalize any IME composition before reading the pending values.
      blurInput();
      if (retry) {
        retryCodex();
        retryDsh();
        retryAntigravity();
      }
      while (!disposed) {
        const results = await Promise.all([flushCodex(), flushDsh(), flushAntigravity(), queue?.drain(retry) ?? true]);
        retry = false;
        if (disposed) return false;
        const failed = results.indexOf(false);
        if (failed !== -1) {
          if (failed < 3) setActivePage((['codex', 'dsh', 'antigravity'] as const)[failed]);
          return false;
        }
        blurInput();
        if (!pendingCodex() && !pendingDsh() && !pendingAntigravity() && !queue?.hasPending()) return true;
      }
      return false;
    };
    if (settingsDrain) settingsDrain.current = drain;
    const listener = native.onCloseRequested(async event => {
      event.preventDefault();
      if (closing || disposed) return;
      closing = true;
      const bodyAtClose = body.current;
      try {
        if (!await drain(false) || disposed) return;
        if (bodyAtClose) bodyAtClose.inert = true;
        await native.hide();
        window.dispatchEvent(new Event('settings-hidden'));
      } catch (failure) {
        console.error(failure);
      } finally {
        if (bodyAtClose) bodyAtClose.inert = false;
        closing = false;
      }
    });
    void listener.then(() => {
      if (!disposed) return invoke('settings_close_delegation_ready');
    }).catch(console.error);
    return () => {
      disposed = true;
      if (settingsDrain?.current === drain) settingsDrain.current = null;
      void listener.then(unlisten => unlisten()).catch(() => {});
    };
  }, [flushCodex, flushDsh, flushAntigravity, pendingCodex, pendingDsh, pendingAntigravity,
    retryCodex, retryDsh, retryAntigravity, queue, settingsDrain]);

  function navigate(page: SettingsPage) {
    if (page === activePage) return;
    if (activePage === 'codex' || activePage === 'dsh' || activePage === 'antigravity') {
      if (document.activeElement instanceof HTMLElement && content.current?.contains(document.activeElement)) {
        document.activeElement.blur();
      }
      void weekly[activePage].flush();
    }
    setActivePage(page);
  }
  const content = useRef<HTMLDivElement>(null);
  // Each page opens at its top, not at the previous page's scroll position.
  useEffect(() => { content.current?.scrollTo?.({ top: 0 }); }, [activePage]);
  useEffect(() => {
    if (!visible) return;
    invoke<boolean>('is_installed_version').then(setIsInstalled).catch(() => {});
    invoke<string>('get_notification_status').then(setNotificationStatus).catch(() => setNotificationStatus('unavailable'));
  }, [visible]);
  useEffect(() => { getCurrentWindow().setTitle(t('windowSettings')).catch(console.error); }, [t, settings.language]);
  const displayed = display?.effectiveProvider ?? settings.provider;
  const page = settingsPages.find(item => item.id === activePage)!;

  const navButton = (item: typeof settingsPages[number], index: number) => {
    const selected = activePage === item.id;
    const provider = 'provider' in item ? item.provider : null;
    return <button key={item.id} type="button" role="tab" aria-label={t(item.label)} aria-description={provider === displayed ? t('currentlyDisplayed') : undefined} id={`settings-tab-${item.id}`} aria-controls="settings-tab-panel" aria-selected={selected} tabIndex={selected ? 0 : -1}
      onClick={() => navigate(item.id)}
      onKeyDown={event => {
        const last = settingsPages.length - 1;
        const next = event.key === 'Home' ? 0 : event.key === 'End' ? last
          : event.key === 'ArrowDown' ? (index + 1) % settingsPages.length
            : event.key === 'ArrowUp' ? (index - 1 + settingsPages.length) % settingsPages.length : -1;
        if (next >= 0) { event.preventDefault(); navigate(settingsPages[next].id); document.getElementById(`settings-tab-${settingsPages[next].id}`)?.focus(); }
      }}
      className="settings-tab">
      <WindowIcon name={item.id} />
      <span>{t(item.label)}</span>
      {provider === displayed && <span role="img" aria-label={t('currentlyDisplayed')} title={t('currentlyDisplayed')} className="showing-provider">
        <WindowIcon name="monitor" size={16} />
      </span>}
    </button>;
  };

  return <main className="settings-shell window-ui">
    <div ref={body} className="settings-body">
      <header className="settings-brand">
        <img src={appIcon} width="36" height="36" alt="" />
        <h1 aria-label={t('windowSettings')}>
          QuotaMaestro
          <span>{t('settingsHeading')}</span>
        </h1>
      </header>
      <select className="settings-picker window-select" aria-label={t('windowSettings')}
        value={activePage} onChange={event => navigate(event.target.value as SettingsPage)}>
        <optgroup label={t('commonSettings')}>
          {appPages.map(item => <option key={item.id} value={item.id}>{t(item.label)}</option>)}
        </optgroup>
        <optgroup label={t('settingsProviders')}>
          {providerPages.map(item => <option key={item.id} value={item.id}>
            {t(item.label)}{item.provider === displayed ? ` · ${t('currentlyDisplayed')}` : ''}
          </option>)}
        </optgroup>
      </select>
      <nav role="tablist" aria-orientation="vertical" aria-label={t('windowSettings')} className="settings-nav">
        {appPages.map((item, index) => navButton(item, index))}
        <p aria-hidden>{t('settingsProviders')}</p>
        {providerPages.map((item, index) => navButton(item, appPages.length + index))}
      </nav>
      <div ref={content} id="settings-tab-panel" role="tabpanel" aria-labelledby={`settings-tab-${activePage}`}
        tabIndex={0} className="settings-content">
        {'provider' in page
          ? <ProviderPage key={page.provider} provider={page.provider} label={t(page.label)} settings={settings} savedSettings={savedSettings} savePatch={onPatchSettings} monitors={monitors} displayed={displayed} weeklyEditor={page.provider === 'claude' || page.provider === 'minimax' ? undefined : weekly[page.provider]} antigravityWorkspaces={antigravityWorkspaces} cliSetup={cliSetup} claudeLogin={claudeLogin} />
          : <div className="settings-page" data-app-settings={page.id}>
            <h2>{t(page.label)}</h2>
            {page.id === 'general' && <GeneralPage setAutostart={queue?.setAutostart} settings={settings} savePatch={onPatchSettings} isInstalled={isInstalled} notificationStatus={notificationStatus} />}
            {page.id === 'overlay' && <OverlayPage settings={settings} savePatch={onPatchSettings} overlayHidden={overlayHidden} />}
            {page.id === 'rotation' && <RotationPage settings={settings} savePatch={onPatchSettings} display={display} />}
            {page.id === 'history' && <HistoryPage cleanupRevision={cleanupRevision} onCleanup={queue?.cleanupSucceeded}
              mutating={historyMutating || savingRetention} setMutating={setHistoryMutating} settings={settings} savePatch={onPatchSettings} />}
          </div>}
      </div>
      <footer className="settings-footer">
        <details>
          <summary><WindowIcon name="feedback" size={16} />{t('feedbackTitle')}</summary>
          <span className="select-text">septwind@agent.qq.com</span>
        </details>
        <button
          type="button"
          aria-label={`v${APP_VERSION} · ${t('openProjectRepository')}`}
          title={t('openProjectRepository')}
          onClick={() => { void invoke('open_project_repository').catch(console.error); }}
          className="settings-version"
        >
          {/* GitHub brand mark from Simple Icons 16.36.0 (CC0-1.0). */}
          <svg aria-hidden="true" className="h-4 w-4" viewBox="0 0 24 24" fill="currentColor">
            <path d="M12 .297c-6.63 0-12 5.373-12 12 0 5.303 3.438 9.8 8.205 11.385.6.113.82-.258.82-.577 0-.285-.01-1.04-.015-2.04-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729 1.205.084 1.838 1.236 1.838 1.236 1.07 1.835 2.809 1.305 3.495.998.108-.776.417-1.305.76-1.605-2.665-.3-5.466-1.332-5.466-5.93 0-1.31.465-2.38 1.235-3.22-.135-.303-.54-1.523.105-3.176 0 0 1.005-.322 3.3 1.23.96-.267 1.98-.399 3-.405 1.02.006 2.04.138 3 .405 2.28-1.552 3.285-1.23 3.285-1.23.645 1.653.24 2.873.12 3.176.765.84 1.23 1.91 1.23 3.22 0 4.61-2.805 5.625-5.475 5.92.42.36.81 1.096.81 2.22 0 1.606-.015 2.896-.015 3.286 0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12" />
          </svg>
          <span>v{APP_VERSION}</span>
        </button>
      </footer>
    </div>
    {notices}
  </main>;
};

function GeneralPage({ setAutostart, settings, savePatch, isInstalled, notificationStatus }: {
  settings: OverlaySettings; savePatch: SavePatch; setAutostart?: (enable: boolean) => void; isInstalled: boolean; notificationStatus: string;
}) {
  const { t } = useTranslation();
  return <>
    <Section id="settings-language-startup" title={t('sectionLanguageStartup')}>
      <label className={selectRow}>
        <WindowIcon name="language" />
        <span>{t('language')}</span>
        <select value={settings.language} onChange={event => savePatch({ language: event.target.value }, false)} className={select}>
          {languageOptions.map(([locale, label]) => <option key={locale} value={locale}>{t(label)}</option>)}
        </select>
      </label>
      {/* Autostart is only meaningful for installed builds. */}
      {isInstalled && <Toggle icon="power" label={t('autoStart')} checked={settings.autoStart} onChange={setAutostart ?? (enable => { invoke('set_autostart', { enable }).catch(console.error); })} />}
    </Section>
    <Section id="settings-updates" title={t('sectionUpdates')}>
      <Toggle icon="rotation" label={t('autoCheckUpdates')} checked={settings.autoCheckUpdates}
        onChange={checked => savePatch(checked ? { autoCheckUpdates: true } : { autoCheckUpdates: false, autoInstallUpdates: false }, false)} />
      <Toggle icon="install" label={t('autoInstallUpdates')} checked={settings.autoInstallUpdates} hintText={t('autoInstallUpdatesHint')} hintId="auto-install-hint"
        onChange={checked => savePatch(checked ? { autoInstallUpdates: true, autoCheckUpdates: true } : { autoInstallUpdates: false }, false)} />
      <Toggle icon="preview" label={t('includePrereleaseUpdates')} checked={settings.includePrereleaseUpdates} hintText={t('includePrereleaseUpdatesHint')} hintId="prerelease-hint"
        onChange={includePrereleaseUpdates => savePatch({ includePrereleaseUpdates }, false)} />
    </Section>
    {notificationStatus === 'disabled' && <p role="status" className={hint}>{t('notifyPermissionDenied')}</p>}
    {notificationStatus === 'unavailable' && <p role="status" className={hint}>{t('notificationStatusUnavailable')}</p>}
  </>;
}

function OverlayPage({ settings, savePatch, overlayHidden }: {
  settings: OverlaySettings; savePatch: SavePatch; overlayHidden?: boolean;
}) {
  const { t } = useTranslation();
  const [showFailed, setShowFailed] = useState(false);
  const showOverlay = () => {
    setShowFailed(false);
    invoke('show_overlay_window').catch(() => setShowFailed(true));
  };
  const update = <K extends OrdinarySetting>(key: K, value: OverlaySettings[K]) =>
    savePatch({ [key]: value }, key === 'scalePercent' || key === 'backgroundTransparencyPercent');
  return <>
    <Section id="settings-appearance" title={t('sectionAppearance')}>
      <div className={selectRow}>
        <label htmlFor="app-theme" className="text-sm font-medium">{t('theme')}</label>
        <select id="app-theme" value={settings.theme ?? 'system'}
          onChange={e => update('theme', e.target.value as OverlaySettings['theme'])} className={select}>
          <option value="system">{t('themeSystem')}</option>
          <option value="light">{t('themeLight')}</option>
          <option value="dark">{t('themeDark')}</option>
        </select>
      </div>
      <div className={selectRow}>
        <label htmlFor="overlay-layout" className="text-sm font-medium">{t('overlayLayout')}</label>
        <select id="overlay-layout" value={settings.overlayLayout}
          onChange={e => update('overlayLayout', e.target.value as OverlaySettings['overlayLayout'])} className={select}>
          <option value="grouped">{t('groupedLayout')}</option>
          <option value="stacks">{t('stacksLayout')}</option>
        </select>
      </div>
      <Slider label={t('scale')} value={settings.scalePercent} min={100} max={250} step={5} defaultValue={175} marks={['100%', t('defaultScale'), '250%']}
        onChange={value => update('scalePercent', value)} />
      <Slider label={t('transparency')} value={settings.backgroundTransparencyPercent} min={0} max={80} step={1} defaultValue={23} marks={[t('opaque'), t('defaultAlpha'), t('transparent')]}
        hintText={t('transparencyHint')} hintId="transparency-hint" onChange={value => update('backgroundTransparencyPercent', value)} />

    </Section>
    <Section id="settings-show-on-overlay" title={t('sectionShowOnOverlay')}>
      <Toggle label={t('showProviderLogo')} checked={settings.showProviderLogo} onChange={v => update('showProviderLogo', v)} />
      {settings.provider !== 'claude' && <Toggle label={t('showCredits')} checked={settings.showCredits} onChange={v => update('showCredits', v)} />}
      <Toggle label={t('showBurnRate')} checked={settings.showBurnRate} onChange={v => update('showBurnRate', v)} />
    </Section>
    <Section id="settings-behavior" title={t('sectionBehavior')}>
      {overlayHidden !== undefined && <div className="flex flex-wrap items-center justify-between gap-2">
        <p role="status" className={hint}>{t(overlayHidden ? 'overlayManuallyHidden' : 'overlayShown')}</p>
        {overlayHidden && <button type="button" className="rounded border px-2 py-1 text-xs" onClick={showOverlay}>
          {t('showHiddenOverlay')}
        </button>}
      </div>}
      {overlayHidden && showFailed && <p role="alert" className={hint}>{t('showHiddenOverlayFailed')}</p>}
      <Toggle label={t('autoEdgeHide')} checked={settings.autoEdgeHide} hintText={t('autoEdgeHideHint')} hintId="edge-hide-hint" onChange={v => update('autoEdgeHide', v)} />
      {/* The grid applies only to the collapsed edge bars. */}
      {settings.autoEdgeHide && <Toggle label={t('showPercentageGrid')} checked={settings.showPercentageGrid} hintText={t('showPercentageGridHint')} hintId="percentage-grid-hint" onChange={v => update('showPercentageGrid', v)} />}
      <Toggle label={t('mousePassthrough')} checked={settings.mousePassthrough} hintText={t('mousePassthroughHint')} hintId="mouse-passthrough-hint" onChange={v => update('mousePassthrough', v)} />
    </Section>
  </>;
}

function RotationPage({ settings, savePatch, display }: { settings: OverlaySettings; savePatch: SavePatch; display?: DisplayState }) {
  const { t } = useTranslation();
  const interval = settings.quotaCarouselIntervalSeconds ?? 8;
  return <>
    <div className="settings-surface" data-carousel-settings>
      <Toggle label={t('quotaCarouselEnabled')} checked={settings.quotaCarouselEnabled ?? false} onChange={quotaCarouselEnabled => savePatch({ quotaCarouselEnabled })} />
      <Slider label={t('quotaCarouselInterval')} value={interval} unit={` ${t('seconds')}`} min={3} max={30} step={1} defaultValue={8}
        marks={[`3 ${t('seconds')}`, t('carouselDefault'), `30 ${t('seconds')}`]} onChange={quotaCarouselIntervalSeconds => savePatch({ quotaCarouselIntervalSeconds }, true)} />
      <p className={hint}>{t('carouselHint')}</p>
      {display?.carouselEnabled && <p role="status" className="setting-status">
        {t(carouselStatusKey(display))} · {new Set(display.candidates.map(candidate => candidate.provider)).size} {t('carouselSources')}
      </p>}
    </div>
    <Section id="settings-rotation-providers" title={t('sectionRotationProviders')}>
      {providerPages.map(({ provider, label }) => (
        <Toggle key={provider} icon={provider} label={t(label)} checked={providerPreference(settings, provider).carouselIncluded ?? true}
          onChange={carouselIncluded => savePatch({ providerPreferences: { [provider]: { carouselIncluded } } })} />
      ))}
    </Section>
  </>;
}

type HistoryChoice = { kind: 'clear' | 'preview' } | { kind: 'retention'; value: HistoryRetention; info: HistoryStorageInfo };

/** Local usage history: recording, display mode, open, and clear. */
function HistoryPage({ settings, savePatch, cleanupRevision, onCleanup, mutating, setMutating }: {
  settings: OverlaySettings; savePatch: SavePatch; cleanupRevision?: number; onCleanup?: (revision?: number) => void;
  mutating: boolean; setMutating: (busy: boolean) => void;
}) {
  const { t, i18n } = useTranslation();
  const locale = i18n.resolvedLanguage;
  const historyDate = (seconds: number | null) => seconds === null
    ? t('historyStorageNone') : new Date(seconds * 1000).toLocaleString(locale);
  const [status, setStatus] = useState<'idle' | 'cleared' | 'failed'>('idle');
  const [clearRevision, setClearRevision] = useState(0);
  const visible = useWindowVisible();
  const [storage, setStorage] = useState<HistoryStorageInfo | null>(null);
  const [storageBusy, setStorageBusy] = useState(false);
  const [storageError, setStorageError] = useState(false);
  const [choice, setChoice] = useState<HistoryChoice | null>(null);
  const pendingRetention = choice?.kind === 'retention' ? choice : null;
  const damagedLines = pendingRetention?.info.damagedLines ?? storage?.damagedLines ?? 0;
  const locked = mutating || choice !== null;
  const previewVersion = useRef(0);
  useLayoutEffect(() => {
    // Discard both the prompt and its in-flight estimate, even if retention changes back.
    setChoice(null);
    return () => { ++previewVersion.current; };
  }, [settings.historyRetention, cleanupRevision, visible, mutating]);
  useEffect(() => {
    if (!visible || mutating) return;
    let active = true;
    setStorageBusy(true);
    setStorage(null);
    void invoke<HistoryStorageInfo>('preview_usage_history_retention', { retention: 'all' })
      .then(info => { if (active) { setStorage(info); setStorageError(false); } })
      .catch(error => { console.error('Could not inspect usage history:', error); if (active) setStorageError(true); })
      .finally(() => { if (active) setStorageBusy(false); });
    return () => { active = false; };
  }, [settings.historyRetention, clearRevision, cleanupRevision, visible, mutating]);
  const retryCleanup = async () => {
    if (locked) return;
    setMutating(true);
    try {
      await invoke('retry_history_cleanup');
      onCleanup?.(cleanupRevision);
      setStorage(null);
    } catch (error) {
      console.error('History cleanup is still incomplete:', error);
    } finally {
      setMutating(false);
      setClearRevision(value => value + 1);
    }
  };
  const changeRetention = async (value: HistoryRetention) => {
    if (locked || value === settings.historyRetention) return;
    const order: Record<HistoryRetention, number> = { '3m': 0, '6m': 1, '1y': 2, all: 3 };
    if (order[value] > order[settings.historyRetention]) {
      savePatch({ historyRetention: value });
      return;
    }
    const request = ++previewVersion.current;
    setChoice({ kind: 'preview' });
    try {
      const info = await invoke<HistoryStorageInfo>('preview_usage_history_retention', { retention: value });
      if (request !== previewVersion.current) return;
      setChoice({ kind: 'retention', value, info });
      setStorageError(false);
    } catch (error) {
      if (request !== previewVersion.current) return;
      console.error('Could not inspect usage history:', error);
      setStorageError(true);
      setChoice(null);
    }
  };
  const clear = async () => {
    if (mutating || choice?.kind !== 'clear') return;
    setChoice(null);
    setMutating(true);
    try {
      await invoke('clear_usage_history');
      setStatus('cleared');
    } catch (error) {
      console.error('Could not clear usage history:', error);
      setStatus('failed');
    } finally {
      // Some files may have been deleted even if a later one was locked.
      setMutating(false);
      setClearRevision(current => current + 1);
    }
  };
  return <>
    <Section id="settings-history-recording" title={t('sectionRecording')}>
      <div data-usage-history-settings>
        <Toggle label={t('recordUsageHistory')} checked={settings.recordUsageHistory ?? true} hintText={t('recordUsageHistoryHint')} hintId="record-history-hint"
          onChange={recordUsageHistory => savePatch({ recordUsageHistory })} />
        <label className={selectRow}>
          <span className="text-sm font-medium">{t('historyRetentionLabel')}</span>
          <select value={settings.historyRetention ?? 'all'} disabled={locked}
            onChange={event => void changeRetention(event.target.value as HistoryRetention)} className={select}>
            <option value="3m">{t('historyRetention3m')}</option>
            <option value="6m">{t('historyRetention6m')}</option>
            <option value="1y">{t('historyRetention1y')}</option>
            <option value="all">{t('historyRetentionAll')}</option>
          </select>
        </label>
        {damagedLines > 0 && !mutating && <p role="alert" className={hint}>
          {t('historyDamagedLines', { lines: damagedLines.toLocaleString(locale) })}
        </p>}
        {pendingRetention && <div role="group" aria-label={t('historyRetentionConfirmTitle')} className="px-1 space-y-2 text-xs">
          <p>{t('historyRetentionConfirm', {
            choice: t(`historyRetention${pendingRetention.value === '3m' ? '3m' : pendingRetention.value === '6m' ? '6m' : pendingRetention.value === '1y' ? '1y' : 'All'}`),
            records: pendingRetention.info.deleteRecords.toLocaleString(locale),
            bytes: pendingRetention.info.deleteBytesEstimate.toLocaleString(locale),
            first: historyDate(pendingRetention.info.firstAt),
            before: historyDate(pendingRetention.info.deleteBefore),
          })}</p>
          <div className="flex flex-wrap gap-2">
            <button type="button" className="rounded bg-red-600 px-2.5 py-1 text-white" onClick={() => {
              savePatch({ historyRetention: pendingRetention.value });
              setChoice(null);
            }}>{t('historyRetentionConfirmYes')}</button>
            <button type="button" className={button} onClick={() => setChoice(null)}>{t('clearUsageHistoryCancel')}</button>
          </div>
        </div>}
        {(storageBusy || mutating || choice?.kind === 'preview') && <p className={hint} role="status">{t('historyLoading')}</p>}
        {storage && !mutating && <details className="settings-disclosure text-xs">
          <summary>{t('historyStorageDetails', { bytes: storage.totalBytes.toLocaleString(locale) })}</summary>
          <p className={hint}>{t('historyStorageSummary', {
            asOf: historyDate(storage.asOf),
            first: historyDate(storage.firstAt),
            last: historyDate(storage.lastAt),
          })}</p>
        </details>}
        {(cleanupRevision !== undefined || storage?.cleanupError) && (
          <p role="alert" className="px-1 text-xs text-red-600">
            {t(cleanupRevision !== undefined ? 'historyRetentionSaved' : 'historyCleanupIncomplete')}{' '}
            {storage?.cleanupError && <>{t(`historyCleanupReason.${storage.cleanupError}`)}{' '}</>}
            <button type="button" className="underline" disabled={locked} onClick={retryCleanup}>{t('retryHistoryCleanup')}</button>
          </p>
        )}
        {storageError && <p role="alert" className="px-1 text-xs text-red-600">{t('historyStorageFailed')}</p>}
        <HistoryMode className={selectRow} labelClassName="text-sm font-medium" showUsed={settings.historyShowUsed ?? false} save={savePatch} />
        <div className="setting-action">
          <button type="button" className="window-button primary" onClick={() => void invoke('open_history_window').catch(error => console.error('Could not open usage history:', error))}>
            {t('openUsageHistory')}
          </button>
        </div>
        <div className="setting-action danger-zone">
          {choice?.kind === 'clear' ? (
            <span role="group" aria-label={t('clearUsageHistory')} className="flex flex-wrap items-center gap-2 text-xs">
              <span>{t('clearUsageHistoryConfirm')}</span>
              <button type="button" className="rounded bg-red-600 px-2.5 py-1 text-white" onClick={() => void clear()}>{t('clearUsageHistoryYes')}</button>
              <button type="button" className={button} onClick={() => setChoice(null)}>{t('clearUsageHistoryCancel')}</button>
            </span>
          ) : (
            <button type="button" className="window-button destructive" disabled={locked} onClick={() => { setStatus('idle'); setChoice({ kind: 'clear' }); }}>{t('clearUsageHistory')}</button>
          )}
        </div>
        {status === 'cleared' && <p role="status" className="setting-status">{t('clearUsageHistoryDone')}</p>}
        {status === 'failed' && <p role="alert" className="px-1 text-xs text-red-600">{t('clearUsageHistoryFailed')}</p>}
      </div>
    </Section>
  </>;
}

function ProviderPage({ provider, label, settings, savedSettings, savePatch, monitors, displayed, weeklyEditor, antigravityWorkspaces, cliSetup, claudeLogin }: {
  savedSettings: OverlaySettings;
  weeklyEditor?: WeeklyActivationEditor;
  antigravityWorkspaces: CatalogState;
  cliSetup: AntigravityCliSetup;
  claudeLogin: ClaudeLogin;
  provider: Provider;
  label: string;
  settings: OverlaySettings;
  savePatch: SavePatch;
  monitors: ReturnType<typeof useProviderMonitors>;
  displayed: Provider;
}) {
  const { t, i18n } = useTranslation();
  const preference = providerPreference(settings, provider);
  const patchPreference = (patch: Partial<ProviderPreference>, debounce = false) => {
    savePatch({ providerPreferences: { [provider]: patch } }, debounce);
  };
  const onPatchSettings = (patch: SettingsPatch, debounce = false) => savePatch(patch, debounce);

  // The smart-pause thresholds only apply while the master switch is on.
  const protectionEnabled = preference.monitorEnabled && preference.protectionEnabled;
  const weeklyDetails = useRef<HTMLDetailsElement>(null);
  // Preserve the user's expansion while a save completes. A failed write must stay discoverable.
  const showWeekly = Boolean(weeklyEditor?.status?.preferences.enabled || weeklyEditor?.status?.last ||
    weeklyEditor?.writeError || weeklyEditor?.readError || weeklyEditor?.pending);
  useEffect(() => {
    if (showWeekly && weeklyDetails.current) weeklyDetails.current.open = true;
  }, [showWeekly, weeklyEditor?.writeError, weeklyEditor?.readError]);
  const [confirmStop, setConfirmStop] = useState(false);
  useEffect(() => { if (!protectionEnabled) setConfirmStop(false); }, [protectionEnabled]);
  const stopBoth = () => {
    setConfirmStop(false);
    patchPreference({ monitorEnabled: false, protectionEnabled: false });
  };
  // Claude has no credit balance and is protected by Claude Code hooks instead
  // of a Codex pause request.
  const minimax = provider === 'minimax';
  // Enabling protection can immediately deliver a message on the first reading.
  const autoPauseDisabled = minimax ? !preference.monitorEnabled : !protectionEnabled;
  const claude = provider === 'claude';
  const antigravity = provider === 'antigravity';
  const dsh = provider === 'dsh';
  const monitor = monitors[provider];
  const [dshBinding, setDshBinding] = useState<DshCatalogBinding | null>(null);
  const dshBound = !!dshBinding && dshBinding.instanceId === settings.dshInstanceId
    && dshBinding.activeAccountId === settings.dshAccountId;
  const modelScope = dsh
    ? JSON.stringify([monitor?.sourceKey, monitor?.sourceGeneration, settings.dshInstanceId,
        settings.dshAccountId, dshBinding, preference.monitorEnabled])
    : antigravity
      ? JSON.stringify([cliSetup.dataRevision, settings.antigravityPool, settings.antigravityCliPath, settings.antigravityLivePolling])
      : provider;
  const hasWeeklyReading = monitor?.health === 'current' && monitor.usage?.weekRemainingPercent != null
    && (monitor.usage.weekResetsAt ?? 0) > Date.now() / 1000 && (!dsh || dshBound)
    && (!antigravity || monitor.sourceKey === `antigravity-${settings.antigravityPool ?? 'auto'}`);
  const weeklyState = !preference.monitorEnabled ? 'monitorOff'
    : antigravity && settings.antigravityLivePolling === false ? 'liveOff'
    : hasWeeklyReading ? 'saved' : 'waitingReading';
  const weeklyEvidence = preference.monitorEnabled && (!antigravity
    || (settings.antigravityLivePolling && monitor?.sourceKey === `antigravity-${settings.antigravityPool ?? 'auto'}`))
    ? monitor?.weeklyWindowEvidence : undefined;
  const weeklyTime = (seconds: number) => new Date(seconds * 1000).toLocaleString(i18n.resolvedLanguage);
  const guardLabel = t(minimax ? 'minimax.pause' : claude ? 'claudeGuardOnLowQuota' : antigravity ? 'antigravityGuardOnLowQuota' : dsh ? 'dshPauseOnLowQuota' : 'autoPauseOnLowQuota');
  const weeklyOnly = preference.monitorEnabled && monitor?.health === 'current' && isWeeklyOnly(provider, monitor.usage);
  const autoDisplay = !weeklyOnly && (preference.quotaDisplayMode ?? 'auto') === 'auto';
  const sectionId = (name: string) => `${provider}-${name}-title`;

  // Wrapped translations and the controls above the jumps vary in height.
  // Keep keyboard focus and scrollIntoView targets below the pinned header.
  const header = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const bar = header.current;
    const panel = bar?.closest<HTMLElement>('.settings-content');
    if (!bar || !panel || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      panel.style.setProperty('--source-height', bar.offsetHeight + 'px');
    });
    observer.observe(bar);
    return () => {
      observer.disconnect();
      panel.style.removeProperty('--source-height');
    };
  }, []);

  return <section data-provider-settings={provider} aria-label={label} className="settings-provider-column settings-page">
    <header ref={header} className="source-header">
      <div className="source-title">
        <h2><WindowIcon name={provider} size={24} />{label}</h2>
        <span className="source-guard" data-enabled={protectionEnabled}>
          {protectionEnabled && <WindowIcon name="shield" size={16} />}
          {t(protectionEnabled ? 'guardSettingOn' : 'guardSettingOff')}
        </span>
        <button type="button" aria-pressed={displayed === provider} disabled={!monitors[provider]?.available}
          onClick={() => savePatch({ provider })} className="window-button">
          <WindowIcon name={displayed === provider ? 'check' : 'monitor'} size={16} />
          {t(displayed === provider ? 'currentlyDisplayed' : 'displayThisProvider')}
        </button>
      </div>
      <nav aria-label={label} className="section-jumps">
        {([
          ['monitoring', 'sourceOverview'], ['protection', 'sectionProtection'],
          ['reset-notifications', 'notificationSection'], ['display', 'sourceMore'],
        ] as const).map(([key, title]) => (
          <button key={key} type="button" aria-controls={sectionId(key)}
            onClick={() => {
              const heading = document.getElementById(sectionId(key));
              if (!heading) return;
              heading.focus({ preventScroll: true });
              heading.scrollIntoView?.({ block: 'start' });
            }}>{t(title)}</button>
        ))}
      </nav>
    </header>
    <div className="settings-provider-body">
      <Section id={sectionId('monitoring')} title={t('sectionMonitoring')}>
        <label className={toggleRow}>
          <span className="setting-copy">
            <span>{t('monitorProvider')}</span>
            <span role="status" className={hint}>
              {t(`monitorHealth.${monitor?.health ?? (preference.monitorEnabled ? 'checking' : 'disabled')}`)}
            </span>
          </span>
          <input type="checkbox" className={checkbox} checked={preference.monitorEnabled} aria-label={t('monitorProvider')}
            aria-describedby={protectionEnabled ? 'stop-warning' : undefined}
            onChange={event => {
              if (event.target.checked) patchPreference({ monitorEnabled: true });
              else if (protectionEnabled) setConfirmStop(true);
              else stopBoth();
            }} />
        </label>
        {protectionEnabled && <div className={confirmStop ? 'rounded-lg bg-amber-50 dark:bg-amber-950 p-3 text-xs space-y-2' : 'sr-only'}>
          <p id="stop-warning">{t('stopMonitorWarning')}</p>
          {confirmStop && <div className="flex flex-wrap gap-2" role="group" aria-describedby="stop-warning">
            <button type="button" className={button} autoFocus onClick={() => setConfirmStop(false)}>{t('clearUsageHistoryCancel')}</button>
            <button type="button" className="rounded bg-red-700 text-white px-3 py-1" onClick={stopBoth}>{t('stopMonitorBoth')}</button>
          </div>}
        </div>}
        {provider === 'minimax' && <div className={hint}>
          <p>{t('minimax.connection')}</p>
          {preference.monitorEnabled && monitor?.error && <p role="status" className="text-amber-700 dark:text-amber-300">
            {t('minimax.' + monitor.error, { defaultValue: t('minimax.minimaxResponse') })}
          </p>}
        </div>}
        {claude && <ClaudeConnectionView settings={settings} onPatchSettings={onPatchSettings} login={claudeLogin} />}
        {antigravity && <AntigravityConnectionView settings={settings} onPatchSettings={onPatchSettings} setup={cliSetup} />}
        {dsh && <DshConnectionView settings={settings} onCatalogBinding={setDshBinding} />}
        <div className={selectRow}>
          <span className="setting-copy">
            <span>{t('refreshInterval')}</span>
            <span id={`${provider}-refresh-interval-hint`} className={claude ? hint : 'sr-only'}>{t(claude ? 'refreshIntervalHint' : 'providerRefreshHint')}</span>
          </span>
          <select aria-label={t('refreshInterval')} title={t(claude ? 'refreshIntervalHint' : 'providerRefreshHint')} aria-describedby={`${provider}-refresh-interval-hint`} value={preference.refreshIntervalSeconds}
            onChange={(e) => patchPreference({ refreshIntervalSeconds: parseInt(e.target.value, 10) })} className={`${select} font-mono`}>
            {![30, 60, 120, 300].includes(preference.refreshIntervalSeconds) && <option value={preference.refreshIntervalSeconds}>{preference.refreshIntervalSeconds} s</option>}
            <option value="30">{t('sec30')}</option>
            <option value="60">{t('sec60')}</option>
            <option value="120">{t('min2')}</option>
            <option value="300">{t('min5')}</option>
          </select>
        </div>
        {weeklyEvidence && (
          <details className="settings-disclosure text-xs" aria-label={t('weeklyWindowEvidenceTitle')}>
            <summary>
              {t('weeklyWindowEvidenceTitle')}
              {weeklyEvidence.pool !== 'codex' && <> · {t(`antigravityPool_${weeklyEvidence.pool}`)}</>}
            </summary>
            <p className={hint}>{t(weeklyEvidence.early ? 'weeklyWindowEarlyTimes' : 'weeklyWindowEvidenceTimes', {
              oldEnd: weeklyTime(weeklyEvidence.priorEndedAt),
              newEnd: weeklyTime(weeklyEvidence.newEndsAt),
              observed: weeklyTime(weeklyEvidence.observedAt),
            })}</p>
          </details>
        )}
        {provider === 'codex' && preference.monitorEnabled && <WorkspaceSessions provider="codex" />}
        {antigravity && preference.monitorEnabled && <WorkspaceCatalogView provider="antigravity" state={antigravityWorkspaces} autoLoad={cliSetup.dataRevision > 0} />}
        {provider !== 'claude' && provider !== 'minimax' && weeklyEditor && <details ref={weeklyDetails} className="settings-disclosure">
          <summary>{t('weeklyActivation.title')}
            {weeklyEditor.pending && !weeklyEditor.writeError && <span className="ml-2 text-xs">{t('weeklyActivation.saving')}</span>}
            {(weeklyEditor.writeError || weeklyEditor.readError) && <span className="ml-2 text-amber-700 dark:text-amber-300">!</span>}
          </summary>
          <WeeklyActivation provider={provider} editor={weeklyEditor} workspaces={antigravityWorkspaces}
            catalogAllowed={!dsh || dshBound}
            autoCatalog={dsh ? preference.monitorEnabled : antigravity && cliSetup.dataRevision > 0}
            modelScope={modelScope} execution={weeklyState} />
        </details>}
      </Section>

      {/* Smart pause: asks the running Codex session to pause when the quota runs low,
          or, for Claude, lets the Claude Code hooks refuse new requests */}
      <Section id={sectionId('protection')} title={t('sectionProtection')}>
        <label className={toggleRow}>
          <span className="setting-copy">
            <span>{guardLabel}</span>
            <span id={`${provider}-guard-hint`} className={hint}>
              {t(minimax ? 'minimax.pauseHint' : claude ? 'claudeGuardHint' : antigravity ? 'antigravityGuardHint' : dsh ? 'dshPauseHint' : 'autoPauseHint')}
            </span>
          </span>
          <input type="checkbox" aria-label={guardLabel} aria-describedby={`${provider}-guard-hint`}
            checked={protectionEnabled} disabled={!preference.monitorEnabled}
            onChange={(e) => patchPreference({ protectionEnabled: e.target.checked })} className={checkbox} />
        </label>
        <div className="setting-thresholds">
          {([
            { label: 'autoPauseFiveHourThreshold', value: preference.fiveHourThresholdPercent, max: 15, key: 'fiveHourThresholdPercent' },
            { label: 'autoPauseWeeklyThreshold', value: preference.weeklyThresholdPercent, max: 10, key: 'weeklyThresholdPercent' },
          ] as const).filter(item => !weeklyOnly || item.key === 'weeklyThresholdPercent').map(item => (
            <div key={item.key} className="space-y-1">
              <div className="flex justify-between items-center text-sm font-semibold">
                <span>{t(item.label)}</span>
                <span className="setting-value">{item.value}%</span>
              </div>
              <input aria-label={t(item.label)} title={t(minimax ? 'minimax.threshold' : dsh ? 'quotaThresholdZeroHint' : 'quotaThresholdRoundedHint')} aria-describedby={`${provider}-threshold-hint`} type="range" min={dsh ? 0 : 1} max={item.max} step="1" disabled={autoPauseDisabled} value={item.value}
                onChange={(e) => patchPreference({ [item.key]: parseInt(e.target.value, 10) }, true)} className={slider} />
            </div>
          ))}
        </div>
        <p id={`${provider}-threshold-hint`} className={dsh ? hint : 'sr-only'}>{t(minimax ? 'minimax.threshold' : dsh ? 'quotaThresholdZeroHint' : 'quotaThresholdRoundedHint')}</p>
        {!claude && !antigravity && <ProtectionStatusView settings={settings} provider={provider} />}
        {minimax && <details className="settings-disclosure">
          <summary>{t('minimax.options')}</summary>
          <p className={hint}>{t('minimax.sidecar')}</p>
          <PauseMessageInput id="minimax-message" label={t('minimax.message')}
            value={settings.minimaxPauseMessage || t('minimax.template')}
            defaultValue={t('minimax.template')} hint={t('minimax.templateHint')}
            disabled={autoPauseDisabled} onSave={minimaxPauseMessage => onPatchSettings({ minimaxPauseMessage })} />
        </details>}
        {provider === 'codex' && <details className="settings-disclosure">
          <summary>{t('codexOptions')}</summary>
          <CodexOptions settings={settings} weeklyOnly={weeklyOnly} disabled={autoPauseDisabled} onPatchSettings={onPatchSettings} />
        </details>}
      </Section>

      <Section id={sectionId('reset-notifications')} title={t('notificationSection')}>
        {([
          { title: 'fiveHourResetNotify', enabled: 'fiveHourResetNotification', mode: 'fiveHourSoundMode', path: 'fiveHourSoundPath' },
          { title: 'weeklyResetNotify', enabled: 'weeklyResetNotification', mode: 'weeklySoundMode', path: 'weeklySoundPath' },
        ] as const).filter(item => !weeklyOnly || item.enabled === 'weeklyResetNotification').map(({ title, enabled, mode, path }) => (
          <div key={enabled} className="notification-option">
            <label className={toggleRow}>
              <span>{t(title)}</span>
              <input type="checkbox" aria-label={`${t(title)} ${t('enableNotification')}`} checked={preference[enabled]}
                onChange={(e) => patchPreference({ [enabled]: e.target.checked })} className={checkbox} />
            </label>
            {preference[enabled] && <label className={selectRow}>
              <span>{t('soundMode')}</span>
              <select aria-label={`${t(title)} ${t('soundMode')}`} value={preference[mode]}
                onChange={(e) => patchPreference({ [mode]: e.target.value as 'windows' | 'custom' })} className={select}>
                <option value="windows">{t('soundModeWindows')}</option>
                <option value="custom">{t('soundModeCustom')}</option>
              </select>
            </label>}
            {preference[mode] === 'custom' && preference[enabled] && (
              <SoundPicker provider={provider} kind={enabled === 'fiveHourResetNotification' ? 'fiveHour' : 'week'} path={preference[path]}
                savedPath={providerPreference(savedSettings, provider)[path]}
                disabled={!preference[enabled]} onChangePath={(value) => patchPreference({ [path]: value })} />
            )}
          </div>
        ))}
      </Section>

      <Section id={sectionId('display')} title={t('sectionDisplay')}>
        <div>
          <label className={selectRow} htmlFor={`${provider}-quota-display`}>
            <span>{t('quotaDisplay')}</span>
            <select id={`${provider}-quota-display`} className={select}
              aria-describedby={autoDisplay ? `${provider}-quota-display-hint` : undefined}
              disabled={weeklyOnly}
              value={weeklyOnly ? 'weeklyOnly' : (preference.quotaDisplayMode ?? 'auto')}
              onChange={event => patchPreference({ quotaDisplayMode: event.target.value as ProviderPreference['quotaDisplayMode'] })}>
              {(['auto', 'both', 'fiveHourOnly', 'weeklyOnly'] as const).map(mode =>
                <option key={mode} value={mode}>{t(`quotaDisplay_${mode}`)}</option>)}
            </select>
          </label>
          {autoDisplay && <p id={`${provider}-quota-display-hint`} className={hint}>{t('quotaDisplayHint')}</p>}
        </div>
        {provider === 'dsh' && <Toggle label={t('dshShowAllAccounts')} checked={settings.dshShowAllAccounts !== false}
          onChange={dshShowAllAccounts => onPatchSettings({ dshShowAllAccounts })}
          hintText={t('dshShowAllAccountsHint')} hintId="dsh-show-all-accounts-hint" />}
        {!weeklyOnly && <BurnRateOptions provider={provider} algorithm={preference.fiveHourBurnRateAlgorithm ?? 'legacy'} usage={monitors[provider]?.usage} onPatchSettings={onPatchSettings} />}
      </Section>
    </div>
  </section>;
}
