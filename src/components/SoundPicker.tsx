import React, { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { Provider, QuotaKind } from '../types';

interface SoundPickerProps {
  provider?: Provider;
  kind: QuotaKind;
  path: string | null;
  savedPath?: string | null;
  disabled?: boolean;
  onChangePath: (path: string | null) => void;
}

const ERROR_TRANSLATIONS: Record<string, string> = {
  sound_unsupported_format: 'soundErrUnsupported',
  sound_path_missing: 'soundErrPathMissing',
  sound_undecodable: 'soundErrUndecodable',
  sound_device_unavailable: 'soundErrDevice',
  sound_audio_busy: 'soundErrBusy',
};

function errorKey(error: unknown): string {
  return String(error).split(':', 1)[0].trim();
}

function stopPreview(id: string) {
  return invoke<void>('stop_preview_sound', { playbackId: id }).catch(console.error);
}

// The native worker replaces any playing preview on start. All pickers share
// one settings window, so order their starts here, including across tab changes.
// Stops remain immediate and ID-specific. Notification sounds use another path.
let starting: Promise<void> | undefined;
async function startPreview(start: () => Promise<void>) {
  const request = starting ? starting.then(start, start) : start();
  starting = request;
  try {
    await request;
  } finally {
    if (starting === request) starting = undefined;
  }
}

export const SoundPicker: React.FC<SoundPickerProps> = ({ provider = 'codex', kind, path, savedPath = path, disabled = false, onChangePath }) => {
  const { t } = useTranslation();
  const [error, setError] = useState<string | null>(null);
  const [notificationError, setNotificationError] = useState<string | null>(null);
  const [previewing, setPreviewing] = useState(false);
  const playbackId = useRef<string | null>(null);
  const selection = useRef(0);

  const stop = () => {
    const id = playbackId.current;
    if (!id) return;
    playbackId.current = null;
    setPreviewing(false);
    stopPreview(id);
  };

  useEffect(() => {
    let active = true;
    const error = listen<{ provider?: Provider; kind?: QuotaKind; playbackId?: string; error: string }>('sound_playback_error', (event) => {
      if (active && playbackId.current && event.payload.provider === provider && event.payload.kind === kind && event.payload.playbackId === playbackId.current) {
        playbackId.current = null;
        setError(errorKey(event.payload.error));
        setPreviewing(false);
      }
    }).catch(console.error);
    const finished = listen<{playbackId?: string}>('sound_preview_finished', event => {
      if (!active || !playbackId.current || event.payload?.playbackId !== playbackId.current) return;
      playbackId.current = null;
      setPreviewing(false);
    }).catch(console.error);
    return () => {
      active = false;
      void error.then(unlisten => unlisten?.());
      void finished.then(unlisten => unlisten?.());
    };
  }, [kind, provider]);

  useEffect(() => {
    setError(null);
    setPreviewing(false);
    return () => {
      ++selection.current;
      const id = playbackId.current;
      playbackId.current = null;
      if (id) stopPreview(id);
    };
  }, [provider, kind, path]);

  useEffect(() => {
    setNotificationError(null);
    if (!path || path !== savedPath) return;
    let active = true;
    let revision = 0;
    const read = async () => {
      if (!active) return;
      const requested = ++revision;
      const failure = await invoke<string | null>('notification_sound_error', {
        provider, kind, expectedPath: path,
      }).catch(() => null);
      if (active && revision === requested) setNotificationError(failure);
    };
    const subscription = listen<{provider: Provider; kind: QuotaKind}>('notification_sound_changed', ({payload}) => {
      if (payload.provider === provider && payload.kind === kind) void read();
    }).catch(() => undefined);
    void subscription.then(read);
    return () => {
      active = false;
      void subscription.then(unlisten => unlisten?.());
    };
  }, [provider, kind, path, savedPath]);

  const visibleError = error ?? notificationError;
  const chooseFile = async () => {
    const request = ++selection.current;
    setError(null);
    try {
      const selected = await invoke<string | null>('pick_sound_file', { kind, provider });
      if (selected && request === selection.current) {
        stop();
        onChangePath(selected);
      }
    } catch (reason) {
      if (request === selection.current) setError(errorKey(reason));
    }
  };

  const preview = async () => {
    if (playbackId.current) return stop();
    if (!path || path !== savedPath || disabled) return;
    setError(null);
    const id = crypto.randomUUID();
    try {
      playbackId.current = id;
      setPreviewing(true);
      await startPreview(async () => {
        if (playbackId.current !== id) return;
        await invoke('preview_sound', { kind, provider, playbackId: id, expectedPath: path });
        // A stop may have reached the worker before this preview was queued.
        if (playbackId.current !== id) await stopPreview(id);
      });
    } catch (reason) {
      if (playbackId.current === id) { playbackId.current = null; setPreviewing(false); setError(errorKey(reason)); }
    }
  };

  return (
    <div className="space-y-1.5 pt-0.5">
      <p className="truncate select-text rounded bg-white/70 dark:bg-slate-900/60 px-2 py-1 text-xs text-slate-600 dark:text-slate-300 font-mono" title={path ?? undefined}>
        {path || t('chooseSoundFile')}
      </p>
      <div className="flex flex-wrap gap-1.5">
        <button type="button" className="rounded border border-slate-300 dark:border-slate-600 px-2 py-0.5 text-xs hover:bg-white dark:hover:bg-slate-700 disabled:opacity-50" disabled={disabled} onClick={chooseFile}>
          {t('chooseSoundFileAction')}
        </button>
        <button type="button" className="rounded border border-slate-300 dark:border-slate-600 px-2 py-0.5 text-xs hover:bg-white dark:hover:bg-slate-700 disabled:opacity-50" disabled={!previewing && (disabled || !path || savedPath !== path)} onClick={preview}>
          {previewing ? t('stopPreview') : t('previewSound')}
        </button>
        <button type="button" className="rounded border border-slate-300 dark:border-slate-600 px-2 py-0.5 text-xs hover:bg-white dark:hover:bg-slate-700 disabled:opacity-50" disabled={disabled || !path} onClick={() => { ++selection.current; stop(); setError(null); onChangePath(null); }}>
          {t('clearSoundFile')}
        </button>
      </div>
      {visibleError && <p role="alert" className="text-xs text-rose-600 dark:text-rose-400">{t(ERROR_TRANSLATIONS[visibleError] ?? 'soundErrGeneric')}</p>}
    </div>
  );
};
