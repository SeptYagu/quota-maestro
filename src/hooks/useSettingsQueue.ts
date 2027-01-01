import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { updateLanguage } from '../i18n';
import { SettingsQueue } from '../settingsQueue';
import type { SettingsEnvelope } from '../types';

const read = () => invoke<SettingsEnvelope>('get_settings');

export function useSettingsQueue() {
  const mounted = useRef(false);
  const [queue] = useState<SettingsQueue>(() => new SettingsQueue(
    (patch, retryBase) => invoke<SettingsEnvelope>('patch_settings', { patch, retryBase }),
    read,
    (): void => { if (mounted.current) setView(queue.view()); },
    (enable, retryBase) => invoke<void>('set_autostart', { enable, retryBase }),
  ));
  const [view, setView] = useState(() => queue.view());
  const [readFailed, setReadFailed] = useState(false);
  const [subscriptionFailed, setSubscriptionFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const reload = useCallback(() => { setReadFailed(false); setAttempt(value => value + 1); }, []);
  const receive = useCallback((envelope: SettingsEnvelope) => queue.receive(envelope), [queue]);

  useEffect(() => {
    mounted.current = true;
    let active = true;
    let stop: (() => void) | undefined;
    const start = async () => {
      try {
        const unlisten = await listen<SettingsEnvelope>('settings_updated', event => {
          if (active) receive(event.payload);
        });
        if (!active) return unlisten();
        stop = unlisten;
        setSubscriptionFailed(false);
      } catch (error) {
        if (!active) return;
        console.error('Could not subscribe to settings:', error);
        setSubscriptionFailed(true);
      }
      try {
        const initial = await read();
        if (active) receive(initial);
      } catch (error) {
        if (active) {
          console.error('Failed to get settings:', error);
          setReadFailed(true);
        }
      }
    };
    void start();
    window.addEventListener('pagehide', queue.flush);
    return () => {
      active = false;
      mounted.current = false;
      stop?.();
      window.removeEventListener('pagehide', queue.flush);
      queue.flush();
    };
  }, [queue, receive, attempt]);

  const language = view.confirmed && view.settings.language;
  useEffect(() => { if (language) updateLanguage(language); }, [language]);

  return { ...view, queue, receive, reload, subscriptionFailed,
    loadState: view.confirmed ? 'ready' : readFailed ? 'error' : 'loading' };
}
