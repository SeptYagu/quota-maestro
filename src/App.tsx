import React, { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useTranslation } from 'react-i18next';
import { useExitDrain } from './hooks/useExitDrain';
import { useSettingsQueue } from './hooks/useSettingsQueue';
import { DockStateInfo, SettingsEnvelope } from './types';
import { OverlayView } from './components/OverlayView';
import { SettingsView } from './components/SettingsView';
import { TrayMenuView } from './components/TrayMenuView';
import { HistoryView } from './components/HistoryView';
import { useDisplayState } from './hooks/useDisplayState';
import { useProviderMonitors } from './hooks/useProviderMonitors';
import { accountTag } from './providers';
import { WindowActivity, useWindowActivity } from './hooks/useWindowActivity';

export const App: React.FC = () => {
  const { t } = useTranslation();
  const [windowLabel] = useState<string>(() => getCurrentWindow().label);
  const { settings, queue, confirmed: confirmedSource, receive: applySavedSettings,
    failures, cleanupRevision, reload: loadSettings, subscriptionFailed, loadState: settingsLoadState } = useSettingsQueue();
  const settingsDrain = useExitDrain(windowLabel, queue);
  const [dockState, setDockState] = useState<DockStateInfo | null>(null);
  const dockStateRevision = useRef(0);
  const page = ['#settings', '#tray-menu', '#history'].includes(window.location.hash)
    ? window.location.hash.slice(1) : windowLabel;
  const activity = useWindowActivity(page);
  const monitors = useProviderMonitors(page === 'main' && !dockState?.hidden);
  const display = useDisplayState(page !== 'history' && activity.visible);
  const cycleProvider = React.useCallback(async () => {
    try { applySavedSettings(await invoke<SettingsEnvelope>('cycle_display_provider')); }
    catch (error) { console.error('Could not switch displayed provider:', error); }
  }, [applySavedSettings]);

  useEffect(() => {
    if (page !== 'main' && page !== 'settings') return;
    let active = true;
    // A tray toggle can land while the native listener is being registered.
    const unlistenDockState = listen<DockStateInfo>('dock_state_changed', (event) => {
      if (!active) return;
      dockStateRevision.current++;
      setDockState(event.payload);
    }).catch((error) => {
      if (active) console.error('Failed to listen for dock state:', error);
    });
    if (windowLabel === 'main' || windowLabel === 'settings' || window.location.hash === '#settings') {
      void unlistenDockState.then(async () => {
        if (!active) return;
        const revision = dockStateRevision.current;
        try {
          const initial = await invoke<DockStateInfo>('get_dock_state');
          if (active && dockStateRevision.current === revision && initial) setDockState(initial);
        } catch (error) {
          if (!active || dockStateRevision.current !== revision) return;
          console.error('Failed to get dock state:', error);
          if (windowLabel === 'main') {
            setDockState({ docked: false, edge: null, expanded: true, hidden: false });
          }
        }
      });
    }

    return () => {
      active = false;
      void unlistenDockState.then((f) => f?.());
    };
  }, [windowLabel, page]);

  // A navigation alone cannot prove that React has rendered the window.
  // The overlay and history can still return null while bootstrapping.
  const reportedReady = useRef(false);
  const pageReady = settingsLoadState !== 'loading' && (windowLabel !== 'main' || dockState !== null);
  useEffect(() => {
    if (!pageReady || reportedReady.current) return;
    reportedReady.current = true;
    void invoke('webview_ready').catch((error) => console.error('Could not confirm page readiness', error));
  }, [pageReady]);

  const displayRecovered = page === 'settings' && confirmedSource?.effects?.displayRecovered;
  const notices = (displayRecovered || subscriptionFailed || failures.length > 0) && (
    <div role="alert" className="settings-notices shrink-0 space-y-1 px-2 py-1 text-xs text-rose-700 dark:text-rose-300">
      {displayRecovered && <div>
        {t('displayRecovered', { scale: settings.scalePercent, alpha: settings.backgroundTransparencyPercent })}{' '}
        <button type="button" className="underline" onClick={() => queue.edit({
          scalePercent: settings.scalePercent, backgroundTransparencyPercent: settings.backgroundTransparencyPercent,
        }, false)}>{t('saveDisplayValues')}</button>
      </div>}
      {subscriptionFailed && <div><span>{t('settingsSubscriptionFailed')}</span> <button type="button" className="underline" onClick={loadSettings}>{t('retry')}</button></div>}
      {failures.map(({ path, target, reason, conflict, value }) => <div key={path}>
        <span>{conflict ? t('settingsConflict', { current: String(conflict.current), value: String(value) })
          : t(reason === 'persistence' ? 'settingsRollbackFailed' : reason === 'rollback' ? 'settingsOptionReverted' : 'settingsSaveFailed',
          { target: target === 'common' ? t('commonSettings') : target })} <code>{path}</code></span>{' '}
        <span>
          <button type="button" className="underline" onClick={() => queue.retry(path, confirmedSource)}>{t('retry')}</button>{' '}
          <button type="button" className="underline" onClick={() => queue.discard(path)}>{t('settingsDiscard')}</button>
        </span>
      </div>)}
    </div>
  );

  if (windowLabel === 'settings' || window.location.hash === '#settings') {
    if (settingsLoadState !== 'ready') {
      return (
        <div className="window-ui h-screen p-5 flex flex-col items-center justify-center gap-4">
          <p role={settingsLoadState === 'error' ? 'alert' : 'status'}>
            {t(settingsLoadState === 'error' ? 'settingsLoadFailed' : 'settingsLoading')}
          </p>
          {settingsLoadState === 'error' && (
            <button
              onClick={loadSettings}
              className="window-button primary"
            >
              {t('retry')}
            </button>
          )}
        </div>
      );
    }
    return (
      <WindowActivity.Provider value={activity}><SettingsView
        savedSettings={confirmedSource?.settings}
        settings={settings}
        onPatchSettings={queue.edit}
        notices={notices}
        settingsDrain={settingsDrain}
        cleanupRevision={cleanupRevision}
        queue={queue}
        display={display ?? undefined}
        overlayHidden={dockState?.hidden}
      /></WindowActivity.Provider>
    );
  }

  if (windowLabel === 'history' || window.location.hash === '#history') {
    if (settingsLoadState === 'loading') return null;
    return <WindowActivity.Provider value={activity}><HistoryView notices={notices} settings={settings} onPatchSettings={queue.edit} /></WindowActivity.Provider>;
  }

  if (windowLabel === 'tray-menu' || window.location.hash === '#tray-menu') {
    const recovery = settingsLoadState === 'ready' ? undefined : { failed: settingsLoadState === 'error', retry: loadSettings };
    return <TrayMenuView recovery={recovery} notices={notices} canRelease={queue.canRelease} setAutostart={queue.setAutostart} display={display??undefined} settings={settings} onPatchSettings={queue.edit} />;
  }

  if (windowLabel === 'main' && (settingsLoadState === 'loading' || dockState === null)) return null;

  const effectiveProvider = display?.effectiveProvider ?? settings.provider;
  const monitor = monitors[effectiveProvider];
  const expectedSourceKey = display?.sourceKey ?? confirmedSource?.sourceKey;
  const expectedSourceGeneration = display?.sourceGeneration ?? confirmedSource?.sourceGeneration;
  const matchesSource = Boolean(
    monitor && (
      (expectedSourceKey === undefined || monitor.sourceKey === expectedSourceKey)
      && (expectedSourceGeneration === undefined || monitor.sourceGeneration === expectedSourceGeneration)
    ),
  );
  // The rotation shows the accounts of a DSH subscription one at a time. The
  // active account's reading is the source's own.
  const account = matchesSource ? monitor?.accounts?.find(({ id }) => id === display?.account?.id) : undefined;
  const reading = account && !account.active ? account.usage : monitor?.usage;
  const displayedUsage = matchesSource ? reading ?? null : null;
  return (
    <OverlayView
      settings={settings}
      provider={effectiveProvider}
      usage={displayedUsage}
      account={account}
      accountTag={account && accountTag(display?.account)}
      isLoading={monitor?.health === 'checking'}
      dockState={dockState ?? undefined}
      monitors={monitors}
      onCycleProvider={cycleProvider}
    />
  );
};

export default App;
