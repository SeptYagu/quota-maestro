import { useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { SettingsQueue } from '../settingsQueue';

type ExitRequest = { requestId: number; retry: boolean };
export type Drain = (retry: boolean) => Promise<boolean>;

export function useExitDrain(label: string, queue: SettingsQueue) {
  const settingsDrain = useRef<Drain | null>(null);
  useEffect(() => {
    if (!['settings', 'history', 'tray-menu'].includes(label)) return;
    let active = true;
    let lastRequest = 0;
    let locked = false;
    let previous = false;
    const unlock = () => {
      if (locked) document.body.inert = previous;
      locked = false;
    };
    const drain = async ({ requestId, retry }: ExitRequest) => {
      if (!active || requestId <= lastRequest) return;
      lastRequest = requestId;
      let saved = false;
      try {
        if (!locked) {
          previous = document.body.inert;
          if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
          document.body.inert = true;
          locked = true;
        }
        saved = await (settingsDrain.current ?? queue.drain)(retry);
      } catch (error) {
        console.error('Could not finish settings before exit:', error);
      }
      if (!active || !locked || requestId !== lastRequest) return;
      try {
        await invoke('settings_exit_ack', { requestId, saved });
      } catch (error) {
        if (requestId === lastRequest) unlock();
        console.error('Could not acknowledge exit:', error);
      }
    };
    // Subscribe to cancellation first. A late save from an abandoned round
    // cannot acknowledge or unlock a newer round.
    const stops: (() => void)[] = [];
    const subscribe = async () => {
      const cancel = await listen<number>('settings_exit_cancelled', ({ payload }) => {
        if (!active || payload < lastRequest) return;
        lastRequest = payload;
        unlock();
      });
      if (!active) return cancel();
      stops.push(cancel);
      const request = await listen<ExitRequest>('settings_exit_requested', event => { void drain(event.payload); });
      if (!active) return request();
      stops.push(request);
    };
    void subscribe().catch(error => console.error('Could not subscribe to exit requests:', error));
    return () => {
      active = false;
      unlock();
      stops.forEach(stop => stop());
    };
  }, [label, queue]);
  return settingsDrain;
}
