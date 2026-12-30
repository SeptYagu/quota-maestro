import { useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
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
    let previous: boolean | undefined;
    const freeze = () => {
      if (previous !== undefined) return;
      previous = !!document.body.inert;
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      document.body.inert = true;
    };
    const unlock = () => {
      if (previous !== undefined) document.body.inert = previous;
      previous = undefined;
      locked = false;
    };
    const drain = async ({ requestId, retry }: ExitRequest) => {
      if (!active || requestId <= lastRequest) return;
      lastRequest = requestId;
      let saved = false;
      try {
        freeze();
        locked = true;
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
    if (label === 'history') {
      // Tauri defers destruction to this listener. pagehide alone cannot wait
      // for the second edit behind an outstanding patch_settings call.
      let closing = false;
      void getCurrentWindow().onCloseRequested(async event => {
        event.preventDefault();
        if (!active || locked || closing) return;
        closing = true;
        try {
          // Blur may finish the active edit. Include it in the final drain,
          // and stop new edits while the window is waiting for native close.
          freeze();
          if (await queue.drain() && active && !locked) {
            await invoke('close_saved_history');
          }
        } catch (error) {
          console.error('Could not close history:', error);
        } finally {
          closing = false;
          if (!locked) unlock();
        }
      }).then(stop => { if (active) stops.push(stop); else stop(); })
        .catch(error => console.error('Could not wait for history edits:', error));
    }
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
