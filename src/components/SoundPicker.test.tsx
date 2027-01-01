import { act, cleanup, fireEvent, render, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SoundPicker } from './SoundPicker';
import i18n from '../i18n';
import { createTauriEvents } from '../test/tauriEvents';

const events = createTauriEvents();
const api = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({invoke: api.invoke}));
vi.mock('@tauri-apps/api/event', () => ({
  listen: (...args: Parameters<typeof events.listen>) => events.listen(...args),
}));
beforeEach(async () => { api.invoke.mockReset(); api.invoke.mockResolvedValue(null); events.clear(); await i18n.changeLanguage('en-US'); });
afterEach(cleanup);

it('selects a custom sound, stops its preview by ID, and clears the path', async () => {
  const path = 'C:\\sounds\\alert.wav';
  const onChangePath = vi.fn();
  api.invoke.mockResolvedValueOnce(path);
  const view = render(<SoundPicker provider="codex" kind="week" path={null} onChangePath={onChangePath} />);

  fireEvent.click(view.getByRole('button', { name: 'Choose file…' }));
  await waitFor(() => expect(onChangePath).toHaveBeenCalledWith(path));
  expect(api.invoke).toHaveBeenCalledWith('pick_sound_file', { kind: 'week', provider: 'codex' });
  view.rerender(<SoundPicker provider="codex" kind="week" path={path} onChangePath={onChangePath} />);
  expect(view.getByText(path)).toBeTruthy();

  await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Preview' })); });
  expect(api.invoke).toHaveBeenCalledWith('preview_sound', { kind: 'week', provider: 'codex', expectedPath: path, playbackId: expect.any(String) });
  const playbackId = api.invoke.mock.calls.find(([cmd]) => cmd === 'preview_sound')![1].playbackId;
  await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Stop preview' })); });
  expect(api.invoke).toHaveBeenLastCalledWith('stop_preview_sound', { playbackId });
  expect(view.getByRole('button', { name: 'Preview' })).toBeTruthy();

  fireEvent.click(view.getByRole('button', { name: 'Clear' }));
  expect(onChangePath).toHaveBeenLastCalledWith(null);
});

it('does not let a stopped request failure clear its replacement preview', async () => {
  let rejectOld!: (error: Error) => void;
  const old = new Promise((_, reject) => {rejectOld = reject;});
  let calls = 0;
  api.invoke.mockImplementation(async (command: string) => command === 'preview_sound' && ++calls === 1 ? old : null);
  const view = render(<SoundPicker provider="claude" kind="week" path="C:/sound.wav" onChangePath={() => {}} />);
  await act(async () => { fireEvent.click(view.getByRole('button', {name:'Preview'})); });
  await act(async () => { fireEvent.click(view.getByRole('button', {name:'Stop preview'})); });
  await act(async () => { fireEvent.click(view.getByRole('button', {name:'Preview'})); });
  await act(async () => { rejectOld(new Error('old request failed')); });
  expect(view.getByRole('button', {name:'Stop preview'})).toBeTruthy();
  expect(view.queryByRole('alert')).toBeNull();
});

it('stops only the active preview on clear, path replacement, provider change and unmount', async () => {
  const onChangePath = vi.fn();
  const picker = (path: string | null, provider: 'codex' | 'dsh' = 'codex', savedPath = path) =>
    <SoundPicker provider={provider} kind="week" path={path} savedPath={savedPath} onChangePath={onChangePath} />;
  const view = render(picker('a.wav'));
  const play = async () => {
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Preview' })); });
    return api.invoke.mock.calls.filter(([cmd]) => cmd === 'preview_sound').at(-1)![1].playbackId;
  };
  const first = await play();
  fireEvent.click(view.getByRole('button', { name: 'Clear' }));
  expect(api.invoke).toHaveBeenLastCalledWith('stop_preview_sound', { playbackId: first });
  view.rerender(picker(null));
  view.rerender(picker('b.wav', 'codex', null));
  expect((view.getByRole('button', { name: 'Preview' }) as HTMLButtonElement).disabled).toBe(true);
  view.rerender(picker('b.wav'));
  const second = await play();
  await act(async () => { events.emit('sound_preview_finished', { playbackId: first }); });
  expect(view.getByRole('button', { name: 'Stop preview' })).toBeTruthy();
  view.rerender(picker('c.wav', 'codex', 'b.wav'));
  expect(api.invoke).toHaveBeenLastCalledWith('stop_preview_sound', { playbackId: second });
  expect((view.getByRole('button', { name: 'Preview' }) as HTMLButtonElement).disabled).toBe(true);
  view.rerender(picker('c.wav'));
  const third = await play();
  view.rerender(picker('c.wav', 'dsh'));
  expect(api.invoke).toHaveBeenLastCalledWith('stop_preview_sound', { playbackId: third });
  const last = await play();
  view.unmount();
  expect(api.invoke).toHaveBeenLastCalledWith('stop_preview_sound', { playbackId: last });
  expect(api.invoke.mock.calls.filter(([name]) => name === 'stop_preview_sound')).toHaveLength(4);
});

it('orders preview starts across pickers even when the cancelled first start reaches the worker late', async () => {
  let release!: () => void;
  const slow = new Promise<void>(resolve => { release = resolve; });
  const starts: string[] = [];
  let current: string | null = null;
  api.invoke.mockImplementation(async (command: string, { playbackId, expectedPath }) => {
    if (command === 'preview_sound') {
      if (expectedPath === 'slow.wav') await slow;
      // The audio worker replaces all prior previews on each accepted start.
      starts.push(expectedPath);
      current = playbackId;
    } else if (command === 'stop_preview_sound' && current === playbackId) current = null;
  });
  const view = render(<>
    <SoundPicker kind="week" path="slow.wav" onChangePath={vi.fn()} />
    <SoundPicker kind="fiveHour" path="next.wav" onChangePath={vi.fn()} />
  </>);
  const [first, second] = view.getAllByRole('button', { name: 'Preview' });
  fireEvent.click(first);
  fireEvent.click(first); // Stop the pending A.
  fireEvent.click(second);
  fireEvent.click(second); // Stop B before it reaches the worker.
  fireEvent.click(second); // C must win.
  await act(async () => { release(); });
  expect(starts).toEqual(['slow.wav', 'next.wav']);
  const winner = api.invoke.mock.calls.filter(([command]) => command === 'preview_sound')[1][1].playbackId;
  expect(current).toBe(winner);
});

it('repeats the ID-scoped stop if playback starts after the picker was removed', async () => {
  let started!: () => void;
  api.invoke.mockImplementationOnce(() => new Promise<void>(resolve => { started = resolve; }));
  const view = render(<SoundPicker kind="week" path="old.wav" onChangePath={vi.fn()} />);
  fireEvent.click(view.getByRole('button', { name: 'Preview' }));
  const playbackId = api.invoke.mock.calls.find(([cmd]) => cmd === 'preview_sound')![1].playbackId;
  view.unmount();
  expect(api.invoke).toHaveBeenLastCalledWith('stop_preview_sound', { playbackId });
  api.invoke.mockClear();
  await act(async () => { started(); });
  expect(api.invoke).toHaveBeenCalledWith('stop_preview_sound', { playbackId });
  expect(events.count('sound_preview_finished')).toBe(0);
  expect(events.count('sound_playback_error')).toBe(0);
});

it('routes preview completion to its own provider component and playback ID', async () => {
  const view = render(<><div data-testid="claude"><SoundPicker provider="claude" kind="week" path="C:/one.wav" onChangePath={() => {}} /></div>
    <div data-testid="dsh"><SoundPicker provider="dsh" kind="week" path="C:/two.wav" onChangePath={() => {}} /></div></>);
  const claude = within(view.getByTestId('claude')), dsh = within(view.getByTestId('dsh'));
  await act(async () => { fireEvent.click(claude.getByRole('button', {name:'Preview'})); });
  await act(async () => { fireEvent.click(dsh.getByRole('button', {name:'Preview'})); });
  const id = api.invoke.mock.calls.find(([cmd,args]) => cmd === 'preview_sound' && args?.provider === 'claude')![1].playbackId;
  await act(async () => { events.emit('sound_preview_finished', { provider: 'claude', playbackId: id }); });
  expect(claude.getByRole('button', {name:'Preview'})).toBeTruthy();
  expect(dsh.getByRole('button', {name:'Stop preview'})).toBeTruthy();
});

it('restores a notification failure for the matching file and filters live changes', async () => {
  let failure: string | null = 'sound_path_missing';
  api.invoke.mockImplementation(async (cmd, args) =>
    cmd === 'notification_sound_error' && args.expectedPath === 'alert.wav' ? failure : null);
  const picker = (path: string) => <SoundPicker provider="dsh" kind="week" path={path} onChangePath={vi.fn()} />;
  const view = render(picker('alert.wav'));
  expect((await view.findByRole('alert')).textContent).toContain('Sound file is missing');
  failure = null;
  await act(async () => {
    events.emit('notification_sound_changed', { provider: 'codex', kind: 'week' });
    events.emit('notification_sound_changed', { provider: 'dsh', kind: 'fiveHour' });
  });
  expect(view.getByRole('alert')).toBeTruthy();
  await act(async () => { events.emit('notification_sound_changed', { provider: 'dsh', kind: 'week' }); });
  expect(view.queryByRole('alert')).toBeNull();
  failure = 'sound_device_unavailable';
  await act(async () => { events.emit('notification_sound_changed', { provider: 'dsh', kind: 'week' }); });
  expect(view.getByRole('alert').textContent).toContain('No audio output');
  view.rerender(picker('replacement.wav'));
  await waitFor(() => expect(view.queryByRole('alert')).toBeNull());
  view.unmount();
  await waitFor(() => expect(events.count('notification_sound_changed')).toBe(0));
});
