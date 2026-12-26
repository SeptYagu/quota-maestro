import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';

type Read = () => Promise<void>;
type Flight = { done: Promise<void>; next?: Read };
type Reads = Map<string, Flight>;
export const WindowActivity = createContext<{ visible: boolean; reads?: Reads }>({ visible: true });
export const useWindowVisible = () => useContext(WindowActivity).visible;

// Native hide and minimize do not always cause a WebView visibilitychange.
// Losing focus alone is not a reason to suspend a visible window.
export function useWindowActivity(label: string) {
  const observed = label === 'settings' || label === 'history';
  const [visible, setVisible] = useState(() => !observed || !getCurrentWindow().isVisible);
  const [reads] = useState<Reads>(() => new Map());
  useEffect(() => {
    if (!observed) return;
    const native = getCurrentWindow();
    let active = true;
    let revision = 0;
    const check = async () => {
      const token = ++revision;
      if (document.hidden) { setVisible(false); return; }
      try {
        const [shown, minimized] = await Promise.all([native.isVisible?.(), native.isMinimized?.()]);
        if (active && token === revision) setVisible(shown !== false && !minimized);
      } catch {
        if (active && token === revision) setVisible(!document.hidden);
      }
    };
    const hide = () => { revision++; setVisible(false); };
    const stop = listen<string>('auxiliary_window_shown', event => {
      if (active && event.payload === label) void check();
    }).catch(() => undefined);
    window.addEventListener('settings-hidden', hide);
    window.addEventListener('focus', check);
    window.addEventListener('blur', check);
    window.addEventListener('resize', check);
    document.addEventListener('visibilitychange', check);
    void stop.then(() => { if (active) void check(); });
    return () => {
      active = false;
      void stop.then(fn => fn?.());
      window.removeEventListener('settings-hidden', hide);
      window.removeEventListener('focus', check);
      window.removeEventListener('blur', check);
      window.removeEventListener('resize', check);
      document.removeEventListener('visibilitychange', check);
    };
  }, [label, observed]);
  return { visible, reads };
}

// A tab may unmount and remount while the native read is still running. Keep
// one flight per command/source in this window, and only the latest follow-up.
// Actions and saves bypass this read-only scheduling.
export function useCoalescedRead(key: string, read: Read) {
  const { visible, reads } = useContext(WindowActivity);
  const [local] = useState<Reads>(() => new Map());
  const slots = reads ?? local;
  const current = useRef<Read>();
  useLayoutEffect(() => {
    if (!visible) return;
    current.current = read;
    return () => {
      current.current = undefined;
      const slot = slots.get(key);
      if (slot?.next === read) slot.next = undefined;
    };
  }, [key, read, slots, visible]);

  return useCallback(() => {
    const task = current.current;
    if (!task) return Promise.resolve();
    const running = slots.get(key);
    if (running) {
      running.next = task;
      return running.done;
    }
    const flight: Flight = { done: Promise.resolve() };
    slots.set(key, flight);
    flight.done = (async () => {
      try {
        let next: Read | undefined = task;
        while (next) {
          flight.next = undefined;
          await next();
          next = flight.next;
        }
      } finally {
        slots.delete(key);
      }
    })();
    return flight.done;
  }, [key, slots]);
}
