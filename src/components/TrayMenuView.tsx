import { watchWindowScale } from '../hooks/watchWindowScale';
import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { languageOptions } from '../i18n';
import { OverlaySettings, DisplayState, SettingsPatch } from '../types';
import { APP_VERSION } from '../version';
import { PROVIDER_LABEL_KEY } from '../providers';
import { carouselStatusKey } from '../carouselStatus';
import { ProtectionStatusView } from './ProtectionStatus';

interface UpdateInfo {
  version: string;
  currentVersion: string;
  notes?: string | null;
}

interface UpdateProgress {
  downloaded: number;
  total: number | null;
}

interface UpdateSnapshot {
  revision: number;
  checked: boolean;
  available: UpdateInfo | null;
  ready: boolean;
  installing: boolean;
  progress: UpdateProgress | null;
  error: string | null;
}

interface TrayMenuViewProps {
  canRelease?: () => boolean;
  recovery?: { failed: boolean; retry: () => void };
  notices?: React.ReactNode;
  setAutostart?: (enable: boolean) => void;
  settings: OverlaySettings;
  display?: DisplayState;
  onPatchSettings: (patch: SettingsPatch) => void;
}

// Logical width bounds for the tray popup, mirroring `TRAY_MENU_MIN_WIDTH` /
// `TRAY_MENU_MAX_WIDTH` in `src-tauri/src/tray.rs`. The backend re-clamps
// authoritatively when it sizes the native window; clamping here keeps the width we
// request within those bounds so the adaptive logic is well defined and testable.
const TRAY_MENU_MIN_WIDTH = 280;
const TRAY_MENU_MAX_WIDTH = 500;
// Everything the popup adds around the longest label: the menu item's own left/right
// padding (20px) plus the outer container's `p-2.5` padding (20px).
const TRAY_MENU_WIDTH_PADDING = 40;

/**
 * The single width contract for the tray popup: `clamp(280, 500, ceil(textW) + 40)`,
 * where `textW` is the *net* width of the longest menu label.
 *
 * `textW` has to come from a measurement that is independent of the popup's current
 * width. Measuring the menu items instead is a non-contractive fixed point: they are
 * `width: 100%`, so `scrollWidth >= clientWidth` always holds and a popup widened by
 * one long label can never shrink back once that label gets shorter.
 */
export const trayMenuWidthForText = (textW: number): number => Math.min(
  TRAY_MENU_MAX_WIDTH,
  Math.max(TRAY_MENU_MIN_WIDTH, Math.ceil(textW) + TRAY_MENU_WIDTH_PADDING),
);

/**
 * Rendered width of a single text node. A `Range` measures the text itself, so a
 * `white-space: nowrap` label reports its intrinsic width even while the popup
 * container is narrower than the label — which is what makes the contract above
 * able to shrink as well as grow.
 */
const textNodeWidth = (node: Node): number => {
  const range = document.createRange();
  range.selectNodeContents(node);
  return range.getBoundingClientRect().width;
};

/**
 * Net text width of one menu item: the widest of its text nodes. Rows whose label is
 * split across inline spans (e.g. the language row's trailing chevron) are driven by
 * their longest part, and the unwrapped `Range` measurement above reports that part's
 * intrinsic width rather than a container-clipped one.
 */
const menuItemTextWidth = (item: HTMLElement): number => {
  const walker = document.createTreeWalker(item, NodeFilter.SHOW_TEXT);
  let widest = 0;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    widest = Math.max(widest, textNodeWidth(node));
  }
  return widest;
};

/** The longest menu label's net text width, in CSS pixels. */
export const measureLongestTextWidth = (content: HTMLElement): number => {
  let longest = 0;
  content.querySelectorAll<HTMLElement>('.tray-menu-item').forEach((item) => {
    longest = Math.max(longest, menuItemTextWidth(item));
  });
  return longest;
};

type UpdateState =
  | { kind: 'idle' }
  | { kind: 'checking' }
  | { kind: 'current' }
  | { kind: 'available'; update: UpdateInfo }
  | { kind: 'ready'; update: UpdateInfo; message?: string }
  | { kind: 'installing'; progress: UpdateProgress }
  | { kind: 'ownership'; reason: 'msi' | 'unavailable' }
  | { kind: 'error'; update?: UpdateInfo; message?: string };

const ownershipIssue = (error: unknown): 'msi' | 'unavailable' | undefined => {
  const code = error instanceof Error ? error.message : error;
  if (code === 'update-msi-detected') return 'msi';
  if (code === 'update-msi-check-unavailable') return 'unavailable';
  return undefined;
};

const updateFromSnapshot = (snapshot: UpdateSnapshot): UpdateState => {
  const { available, error, ready, installing, progress, checked } = snapshot;
  const reason = ownershipIssue(error);
  if (reason) return { kind: 'ownership', reason };
  if (installing) return { kind: 'installing', progress: progress ?? { downloaded: 0, total: null } };
  if (ready && available) return { kind: 'ready', update: available, message: error ?? undefined };
  if (error) return { kind: 'error', update: checked ? available ?? undefined : undefined, message: error };
  if (available) return { kind: 'available', update: available };
  return { kind: checked ? 'current' : 'idle' };
};

export const TrayMenuView: React.FC<TrayMenuViewProps> = ({ settings, onPatchSettings, display, notices, setAutostart, recovery, canRelease }) => {
  const { t } = useTranslation();
  const [isInstalled, setIsInstalled] = useState(false);
  const [languageOpen, setLanguageOpen] = useState(false);
  const [updateState, setUpdateState] = useState<UpdateState & { revision?: number }>({ kind: 'idle' });
  const latestUpdate = useRef<UpdateSnapshot | null>(null);
  const [legacyUpdates, setLegacyUpdates] = useState(false);
  const updateActionRevision = useRef(0);
  const updateInvalidation = useRef(0);
  const menuRef = useRef<HTMLDivElement>(null);
  const generationRef = useRef(0);
  const pageRef = useRef<number>();
  const idleTimer = useRef<number>();
  const actions = useRef(0);
  const safeToRelease = useRef<() => boolean>(() => false);
  useLayoutEffect(() => {
    safeToRelease.current = () => !recovery && !notices && !document.body.inert && actions.current === 0
      && updateState.kind !== 'checking' && updateState.kind !== 'installing' && !!canRelease?.();
  });
  const cancelRelease = useCallback(() => {
    window.clearTimeout(idleTimer.current);
    idleTimer.current = undefined;
  }, []);
  const scheduleRelease = useCallback((generation: number) => {
    if (!generation || generation !== generationRef.current) return;
    cancelRelease();
    idleTimer.current = window.setTimeout(() => {
      if (generation === generationRef.current && safeToRelease.current()) {
        void invoke('release_idle_tray', { generation }).catch(console.error);
      }
    }, 60_000);
  }, [cancelRelease]);
  const closeMenu = useCallback(() => {
    const generation = generationRef.current;
    const page = pageRef.current;
    if (generation && page !== undefined) {
      // Native dismissal also wakes rotation and emits tray_menu_hidden.
      void invoke('dismiss_tray_menu', { generation, page }).then(() => scheduleRelease(generation)).catch(console.error);
    }
  }, [scheduleRelease]);
  useEffect(() => {
    let active = true;
    const stop = listen<number>('tray_menu_hidden', ({ payload }) => {
      if (active) scheduleRelease(payload);
    }).catch(() => undefined);
    return () => {
      active = false;
      cancelRelease();
      void stop.then(unlisten => unlisten?.());
    };
  }, [cancelRelease, scheduleRelease]);
  const recoveryRef = useRef(recovery);
  useLayoutEffect(() => { recoveryRef.current = recovery; }, [recovery]);
  const dprCompRef = useRef(1);
  const scaleReadyRef = useRef(false);
  const lastLayoutKey = useRef('');
  const layoutRevision = useRef(0);
  // The CSS height last asked of the backend, and a viewport height already found
  // taller than that (so one wrong size triggers one re-layout, not a loop).
  const requestedCssHeight = useRef(0);
  const reportedTallViewport = useRef(0);

  const applySnapshot = useCallback((snapshot: UpdateSnapshot) => {
    if (latestUpdate.current && snapshot.revision <= latestUpdate.current.revision) return;
    latestUpdate.current = snapshot;
    updateInvalidation.current += 1;
    setLegacyUpdates(false);
    setUpdateState({ ...updateFromSnapshot(snapshot), revision: snapshot.revision });
  }, []);

  const refreshSnapshot = useCallback(async () => {
    const action = updateActionRevision.current;
    try {
      const snapshot = await invoke<UpdateSnapshot>('get_update_snapshot');
      if (!snapshot) return false;
      if (action === updateActionRevision.current) applySnapshot(snapshot);
      return true;
    } catch (error) {
      if (latestUpdate.current) console.error('Could not load update status:', error);
      return false;
    }
  }, [applySnapshot]);

  const measureMenu = useCallback(async () => {
    const content = menuRef.current;
    const generation = generationRef.current;
    const page = pageRef.current;
    if (!content || !generation || page === undefined || !scaleReadyRef.current) return;
    // 20px covers the outer `p-2.5` padding on both axes.
    const height = Math.ceil(content.getBoundingClientRect().height + 20);
    if (height <= 20) return;
    // The popup width follows the longest label's *net* text width only, so it is
    // free to shrink again when the label gets shorter (see `trayMenuWidthForText`).
    const width = trayMenuWidthForText(measureLongestTextWidth(content));
    const dprComp = dprCompRef.current;
    const key = `${generation}:${height}:${width}:${dprComp}`;
    if (lastLayoutKey.current === key) return;
    lastLayoutKey.current = key;
    requestedCssHeight.current = height;
    const revision = ++layoutRevision.current;
    try {
      await invoke('layout_tray_menu', {
        generation,
        page,
        revision,
        heightLogical: height * dprComp,
        widthLogical: width * dprComp,
      });
    } catch (error) {
      if (generation === generationRef.current && revision === layoutRevision.current) {
        lastLayoutKey.current = '';
        console.error('Tray menu layout failed:', error);
      }
    }
  }, []);

  useEffect(() => {
    let active = true;
    let unlistenOpen: (() => void) | undefined;
    const unlistenScale = watchWindowScale(factor => {
      dprCompRef.current = factor;
      scaleReadyRef.current = true;
      void measureMenu();
    });
    listen<number>('tray_menu_opened', (event) => {
      if (!active || event.payload <= generationRef.current) return;
      cancelRelease();
      generationRef.current = event.payload;
      recoveryRef.current?.retry();
      reportedTallViewport.current = 0;
      void refreshSnapshot();
      void measureMenu();
    }).then((fn) => { if (active) unlistenOpen = fn; else fn(); }).catch(console.error)
      .then(async () => {
        if (!active) return;
        const { generation, page } = await invoke<{ generation: number, page: number }>('get_tray_menu_generation');
        if (!active) return;
        // A click can arrive after subscription and before the page handshake.
        generationRef.current = Math.max(generationRef.current, generation);
        pageRef.current = page;
        void measureMenu();
      }).catch(console.error);
    document.fonts?.ready.then(() => { if (active) void measureMenu(); });
    return () => {
      active = false;
      unlistenOpen?.();
      unlistenScale();
    };
  }, [measureMenu, refreshSnapshot, cancelRelease]);

  useEffect(() => {
    if (!menuRef.current || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => { void measureMenu(); });
    observer.observe(menuRef.current);
    return () => observer.disconnect();
  }, [measureMenu]);

  useLayoutEffect(() => { void measureMenu(); });

  // The window should be exactly as tall as the menu that was measured. If it
  // comes out taller, the menu sits above empty space, so lay it out again.
  // A shorter window is fine: the backend caps it at the work area and the
  // menu scrolls.
  useEffect(() => {
    const onResize = () => {
      const requested = requestedCssHeight.current;
      const viewport = window.innerHeight;
      if (!requested || viewport <= 0 || document.visibilityState === 'hidden') return;
      if (viewport <= requested + 1.5) {
        reportedTallViewport.current = 0;
        return;
      }
      if (reportedTallViewport.current === viewport) return;
      reportedTallViewport.current = viewport;
      lastLayoutKey.current = '';
      void measureMenu();
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, [measureMenu]);

  useEffect(() => {
    invoke<boolean>('is_installed_version').then(setIsInstalled).catch(() => setIsInstalled(false));
    let active = true;
    let stop: (() => void) | undefined;
    const subscribe = async () => {
      try {
        const unlisten = await listen<UpdateSnapshot>('update_snapshot', ({ payload }) => {
          if (active) applySnapshot(payload);
        });
        if (!active) return unlisten();
        stop = unlisten;
      } catch (error) {
        console.error('Could not listen for update status:', error);
      }
      if (!active) return;
      const supported = await refreshSnapshot();
      if (active && !supported && !latestUpdate.current) setLegacyUpdates(true);
    };
    void subscribe();
    return () => { active = false; stop?.(); };
  }, [applySnapshot, refreshSnapshot]);

  // Older backends have no revisioned snapshot. Only use the separate reads
  // and events when the new command is unavailable.
  useEffect(() => {
    if (!legacyUpdates) return;
    let active = true;
    let eventSeen = false;
    const legacy = <T,>(name: string, handle: (event: { payload: T }) => void) =>
      listen<T>(name, (event) => {
        // A callback can already be queued when React tears down this effect.
        if (!active || latestUpdate.current) return;
        if (name !== 'update_progress') eventSeen = true;
        handle(event);
      });
    const updateAvailable = legacy<UpdateInfo>('update_available', (event) => {
      setUpdateState((current) => current.kind === 'ownership' ? current : { kind: 'available', update: event.payload });
    });
    const updateStarted = legacy('update_install_started', () => {
      setUpdateState((current) => current.kind === 'ownership' ? current : { kind: 'installing', progress: { downloaded: 0, total: null } });
    });
    const updateReady = legacy<UpdateInfo>('update_ready', (event) => {
      setUpdateState((current) => current.kind === 'ownership' ? current : { kind: 'ready', update: event.payload });
    });
    const updateFailed = legacy<UpdateInfo>('update_install_failed', (event) => {
      setUpdateState((current) => current.kind === 'ownership' ? current : { kind: 'error', update: event.payload });
    });
    const updateBlocked = legacy<string>('update_check_blocked', (event) => {
      const reason = ownershipIssue(event.payload);
      if (!reason) return;
      updateInvalidation.current += 1;
      setUpdateState({ kind: 'ownership', reason });
    });
    const updateUnblocked = legacy('update_check_unblocked', () => {
      setUpdateState((current) => current.kind === 'ownership' ? { kind: 'idle' } : current);
    });
    const channelChanged = legacy('update_channel_changed', () => {
      updateInvalidation.current += 1;
      setUpdateState((current) => current.kind === 'ownership' ? current : { kind: 'idle' });
    });
    const updateCheckFailed = legacy<string>('update_check_failed', (event) => {
      setUpdateState((current) => current.kind === 'ownership' ? current : { kind: 'error', message: event.payload });
    });
    const updateProgress = legacy<UpdateProgress>('update_progress', (event) => {
      setUpdateState((current) => current.kind === 'installing'
        ? { kind: 'installing', progress: event.payload } : current);
    });
    const subscriptions = [updateAvailable, updateStarted, updateReady, updateFailed, updateCheckFailed, updateProgress, updateBlocked, updateUnblocked, channelChanged];
    void Promise.all(subscriptions)
      .then(() => Promise.all([
        invoke<UpdateInfo | null>('get_available_update'),
        invoke<string | null>('get_update_error'),
        invoke<boolean>('get_update_installing'),
        invoke<boolean>('get_update_ready'),
      ] as const))
      .then(([update, error, installing, ready]) => {
        if (!active || eventSeen || latestUpdate.current || updateActionRevision.current !== 0) return;
        if (installing) setUpdateState({ kind: 'installing', progress: { downloaded: 0, total: null } });
        else if (ownershipIssue(error)) setUpdateState({ kind: 'ownership', reason: ownershipIssue(error)! });
        else if (ready && update) setUpdateState({ kind: 'ready', update, message: error ?? undefined });
        else if (error) setUpdateState({ kind: 'error', update: update ?? undefined, message: error });
        else if (update) setUpdateState({ kind: 'available', update });
      })
      .catch((error) => console.error('Could not load update status:', error));
    return () => {
      active = false;
      for (const registered of subscriptions) void registered.then((unlisten) => unlisten()).catch(console.error);
    };
  }, [legacyUpdates]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        closeMenu();
        return;
      }
      if (event.altKey || event.metaKey || event.ctrlKey || !menuRef.current) return;
      const menu = menuRef.current.querySelector('[role="menu"]');
      const focus = document.activeElement;
      if (!menu || (menuRef.current.contains(focus) && !menu.contains(focus))) return;
      const items = Array.from(menu.querySelectorAll<HTMLButtonElement>('[role^="menuitem"]:not(:disabled)'));
      const index = items.findIndex(item => item === document.activeElement);
      const last = items.length - 1;
      if (last < 0) return;
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? last
        : event.key === 'ArrowDown' ? (index + 1) % items.length
        : event.key === 'ArrowUp' ? (index <= 0 ? last : index - 1) : -1;
      if (next >= 0) {
        event.preventDefault();
        items[next].focus();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [closeMenu]);

  const runMenuAction = async (action: () => Promise<unknown>) => {
    actions.current++;
    closeMenu();
    try {
      await action();
    } catch (error) {
      console.error(error);
    } finally {
      actions.current--;
    }
  };

  const checkForUpdates = async () => {
    updateActionRevision.current += 1;
    const revision = updateInvalidation.current;
    setUpdateState({ kind: 'checking' });
    try {
      const update = await invoke<UpdateInfo | null>('check_for_updates');
      if (updateInvalidation.current !== revision) return;
      if (latestUpdate.current) {
        await refreshSnapshot();
        if (updateInvalidation.current === revision) setUpdateState({ kind: 'error' });
        return;
      }
      if (!update) setUpdateState({ kind: 'current' });
      else {
        const ready = await invoke<boolean>('get_update_ready');
        if (updateInvalidation.current !== revision) return;
        setUpdateState(ready ? { kind: 'ready', update } : { kind: 'available', update });
      }
    } catch (error) {
      console.error('Update check failed:', error);
      if (updateInvalidation.current !== revision) return;
      if (latestUpdate.current) await refreshSnapshot();
      if (updateInvalidation.current !== revision) return;
      const cached = latestUpdate.current;
      if (cached?.ready && cached.available && !cached.installing && !ownershipIssue(cached.error) && !ownershipIssue(error)) {
        setUpdateState({ kind: 'ready', update: cached.available, revision: cached.revision, message: String(error) });
        return;
      }
      const reason = ownershipIssue(error) ?? ownershipIssue(latestUpdate.current?.error);
      setUpdateState(reason ? { kind: 'ownership', reason } : { kind: 'error', message: String(error) });
    }
  };

  const installUpdate = async () => {
    updateActionRevision.current += 1;
    const revision = updateInvalidation.current;
    const update = updateState.kind === 'available' || updateState.kind === 'ready' || updateState.kind === 'error'
      ? updateState.update : undefined;
    // Bind the click to the offer that was actually rendered. An invalidation
    // may have reached the listener while React is still rendering the change.
    const expectedRevision = updateState.revision;
    setUpdateState({ kind: 'installing', progress: { downloaded: 0, total: null } });
    try {
      if (expectedRevision === undefined) await invoke('install_update');
      else await invoke('install_update', { expectedRevision });
      // A cancelled pre-install save is a normal return. Recover the ready
      // state even if this webview missed the cancellation snapshot.
      if (latestUpdate.current) await refreshSnapshot();
    } catch (error) {
      console.error('Update installation failed:', error);
      if (latestUpdate.current) await refreshSnapshot();
      if (updateInvalidation.current !== revision) return;
      const reason = ownershipIssue(error);
      setUpdateState(reason ? { kind: 'ownership', reason } : { kind: 'error', update, message: String(error), revision: expectedRevision });
    }
  };

  const chooseLanguage = (language: string) => {
    onPatchSettings({ language });
  };

  const progressText = (progress: UpdateProgress) => {
    const percent = progress.total && progress.total > 0
      ? Math.min(99, Math.floor((progress.downloaded / progress.total) * 100))
      : 0;
    return t('updateProgress', { percent });
  };

  return (
    // Paint the whole native viewport, even while a shorter menu is waiting
    // for a resize. Only the inner menu's intrinsic height is measured above.
    <main className="h-full overflow-y-auto bg-white dark:bg-slate-900 text-slate-800 dark:text-slate-100 p-2.5 font-sans select-none">
      <h1 className="sr-only">QuotaMaestro</h1>
      <div ref={menuRef} className="tray-menu window-ui space-y-0.5">
        {/* Live status and recovery notices are not menu items. Measure them
            with the actions, but keep them outside the ARIA menu. */}
        {notices}
        {recovery ? (
          <p role={recovery.failed ? 'alert' : 'status'} className="px-2.5 py-1 text-xs">
            {t(recovery.failed ? 'settingsLoadFailed' : 'settingsLoading')}
          </p>
        ) : <>
          {display?.carouselEnabled && <div className="tray-menu-item text-xs" role="status">
            {`${t(PROVIDER_LABEL_KEY[display.effectiveProvider])} · ${t(carouselStatusKey(display))}`}
          </div>}
          <ProtectionStatusView settings={settings} provider={display?.effectiveProvider ?? settings.provider} compact />
          {updateState.kind === 'current' && <p role="status" className="px-2.5 py-1 text-xs text-slate-500">{t('upToDate')}</p>}
          {updateState.kind === 'installing' && <p role="status" className="px-2.5 py-1 text-xs text-cyan-700 dark:text-cyan-300">{t('installingUpdate')} {progressText(updateState.progress)}</p>}
          {updateState.kind === 'ownership' && (
            <p role="alert" className="px-2.5 py-1 text-xs text-rose-600 whitespace-normal break-words">
              {t(updateState.reason === 'msi' ? 'updateMsiBlocked' : 'updateMsiCheckUnavailable')}
            </p>
          )}
          {updateState.kind === 'ready' && settings.autoInstallUpdates && (
            <p className="px-2.5 py-1 text-xs text-slate-500 whitespace-normal">{t('autoInstallUpdatesHint')}</p>
          )}
          {(updateState.kind === 'error' || (updateState.kind === 'ready' && updateState.message)) && (
            <p role="alert" className="px-2.5 py-1 text-xs text-rose-600">{t('updateFailed')}{updateState.message && <span className="block break-words">{updateState.message}</span>}</p>
          )}
        </>}
        <div role="menu" aria-label={t('menuSettings')} className="space-y-0.5">
          {recovery ? <>
            <button className="tray-menu-item" role="menuitem" onClick={recovery.retry}>{t('retry')}</button>
            <button className="tray-menu-item" role="menuitem" onClick={() => runMenuAction(() => invoke('open_settings_window'))}>
              {t('menuSettings')}
            </button>
          </> : <>
            <button className="tray-menu-item" role="menuitem" onClick={() => runMenuAction(() => invoke('toggle_overlay_window'))}>
              {t('menuToggleOverlay')}
            </button>
            <button className="tray-menu-item" role="menuitem" onClick={() => runMenuAction(() => invoke('fetch_usage'))}>
              {t('menuRefreshUsage')}
            </button>
            <div className="tray-menu-separator" role="separator" />
            <button className="tray-menu-item" role="menuitem" onClick={() => runMenuAction(() => invoke('open_history_window'))}>
              {t('menuUsageHistory')}
            </button>
            <button className="tray-menu-item" role="menuitem" onClick={() => runMenuAction(() => invoke('open_settings_window'))}>
              {t('menuSettings')}
            </button>
            <button className="tray-menu-item" role="menuitem" onClick={checkForUpdates} disabled={updateState.kind === 'checking' || updateState.kind === 'installing'}>
              {updateState.kind === 'checking' ? t('checkingUpdates') : t('menuCheckUpdates', { version: APP_VERSION })}
            </button>
            {updateState.kind === 'available' && (
              <button className="tray-menu-item text-cyan-700 dark:text-cyan-300" role="menuitem" onClick={installUpdate}>
                {t('clickToInstallUpdate', { version: updateState.update.version })}
              </button>
            )}
            {updateState.kind === 'ready' && (
              <button className="tray-menu-item text-cyan-700 dark:text-cyan-300" role="menuitem" onClick={installUpdate}>
                {t('updateReadyInstallNow', { version: updateState.update.version })}
              </button>
            )}
            {updateState.kind === 'error' && updateState.update && (
              <button className="tray-menu-item text-cyan-700 dark:text-cyan-300" role="menuitem" onClick={installUpdate}>{t('retryInstallUpdate')}</button>
            )}
            <div className="tray-menu-separator" role="separator" />
            <button
              className="tray-menu-item justify-between"
              role="menuitem"
              aria-expanded={languageOpen}
              onClick={() => setLanguageOpen((open) => !open)}
            >
              <span>{t('menuLanguage')}</span><span aria-hidden="true">{languageOpen ? '⌄' : '›'}</span>
            </button>
            {languageOpen && (
              <div role="group" aria-label={t('menuLanguage')} className="ml-3 border-l border-slate-200 dark:border-slate-700 pl-2">
                {languageOptions.map(([language, label]) => (
                  <button
                    key={language}
                    role="menuitemradio"
                    autoFocus={settings.language === language}
                    aria-checked={settings.language === language}
                    className="tray-menu-item justify-between"
                    onClick={() => chooseLanguage(language)}
                  >
                    <span>{t(label)}</span><span aria-hidden="true">{settings.language === language ? '✓' : ''}</span>
                  </button>
                ))}
              </div>
            )}

            <button
              className="tray-menu-item justify-between"
              role="menuitemcheckbox"
              aria-checked={settings.autoEdgeHide}
              onClick={() => onPatchSettings({ autoEdgeHide: !settings.autoEdgeHide })}
            >
              <span>{t('menuAutoEdgeHide')}</span>
              <span aria-hidden="true">{settings.autoEdgeHide ? '✓' : ''}</span>
            </button>

            <button
              className="tray-menu-item justify-between"
              role="menuitemcheckbox"
              aria-checked={settings.mousePassthrough}
              onClick={() => onPatchSettings({ mousePassthrough: !settings.mousePassthrough })}
            >
              <span>{t('menuMousePassthrough')}</span>
              <span aria-hidden="true">{settings.mousePassthrough ? '✓' : ''}</span>
            </button>

            {isInstalled && (
              <button type="button" className="tray-menu-item justify-between" role="menuitemcheckbox"
                aria-checked={settings.autoStart} onClick={() => {
                  const enable = !settings.autoStart;
                  if (setAutostart) return setAutostart(enable);
                  invoke('set_autostart', { enable }).catch(error => console.error('Autostart update failed:', error));
                }}>
                <span>{t('menuAutoStart')}</span>
                <span aria-hidden="true">{settings.autoStart ? '✓' : ''}</span>
              </button>
            )}

          </>}
          <div className="tray-menu-separator" role="separator" />
          <button className="tray-menu-item" role="menuitem" onClick={() => runMenuAction(() => invoke('exit_app'))}>
            {t('menuExit')}
          </button>
        </div>
      </div>
    </main>
  );
};
