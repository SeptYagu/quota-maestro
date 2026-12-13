import { StrictMode, useEffect } from 'react';
import { act, render } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { createTauriEvents } from './tauriEvents';

it('removes only the requested subscription even with a repeated callback', async () => {
  const events = createTauriEvents();
  const callback = vi.fn();
  const first = await events.listen('quota', callback);
  const second = await events.listen('quota', callback);
  events.emit('quota', 1);
  expect(callback).toHaveBeenCalledTimes(2);
  first();
  first();
  expect(events.count('quota')).toBe(1);
  events.emit('quota', 2);
  expect(callback).toHaveBeenLastCalledWith({ payload: 2 });
  expect(callback).toHaveBeenCalledTimes(3);
  second();
  expect(events.count('quota')).toBe(0);
});

it('a delayed StrictMode cleanup leaves the remounted listener intact', async () => {
  const events = createTauriEvents();
  const receive = vi.fn();
  let release!: () => void;
  const registration = new Promise<void>(resolve => { release = resolve; });
  function Subscriber() {
    useEffect(() => {
      const pending = events.listen('quota', receive).then(async stop => {
        await registration;
        return stop;
      });
      return () => { void pending.then(stop => stop()); };
    }, []);
    return null;
  }
  const view = render(<StrictMode><Subscriber /></StrictMode>);
  expect(events.count('quota')).toBe(2);
  await act(async () => { release(); await registration; });
  expect(events.count('quota')).toBe(1);
  events.emit('quota', 5);
  expect(receive).toHaveBeenCalledOnce();
  await act(async () => view.unmount());
  expect(events.count('quota')).toBe(0);
});
