import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AgyCliPanel } from './AntigravityConnection';
import { AgyDiscovery } from '../types';
import i18n from '../i18n';

const ide = String.raw`C:\Users\me\.gemini\bin\agy.exe`;
const old = String.raw`C:\Users\me\AppData\Local\agy\bin\agy.exe`;
const discovery = (): AgyDiscovery => ({
  installations: [
    { path: ide, origin: 'ide', version: '1.5.20', incompatible: false, updating: false, chosen: true },
    { path: old, origin: 'path', version: '1.0.7', incompatible: true, updating: false, chosen: false },
  ],
  chosenPath: ide, chosenVersion: '1.5.20', supportsProfiles: true, settingMissing: false,
});

beforeEach(async () => { await i18n.changeLanguage('en-US'); });
afterEach(cleanup);

describe('agy CLI panel', () => {
  it('shows the copy in use while none is set', () => {
    const { rerender } = render(<AgyCliPanel setting="" onPatchSettings={vi.fn()} />);
    const field = screen.getByRole('textbox', { name: 'agy path' }) as HTMLInputElement;
    expect(field.placeholder).toBe('Find automatically');
    rerender(<AgyCliPanel cli={discovery()} setting="" onPatchSettings={vi.fn()} />);
    expect(field.placeholder).toBe(ide);
    rerender(<AgyCliPanel cli={discovery()} setting={old} onPatchSettings={vi.fn()} />);
    expect(field.value).toBe(old);
    expect(field.placeholder).toBe('Find automatically');
  });

  it('saves a trimmed path on blur and clears it back to automatic', () => {
    const onPatchSettings = vi.fn();
    const { rerender } = render(<AgyCliPanel cli={discovery()} setting="" onPatchSettings={onPatchSettings} />);
    const field = screen.getByRole('textbox', { name: 'agy path' }) as HTMLInputElement;
    fireEvent.change(field, { target: { value: `  ${old}  ` } });
    fireEvent.blur(field);
    expect(onPatchSettings).toHaveBeenCalledWith({ antigravityCliPath: old });
    rerender(<AgyCliPanel cli={discovery()} setting={old} onPatchSettings={onPatchSettings} />);
    fireEvent.change(field, { target: { value: '' } });
    fireEvent.keyDown(field, { key: 'Enter' });
    expect(onPatchSettings).toHaveBeenLastCalledWith({ antigravityCliPath: '' });
    // An unchanged value saves nothing.
    onPatchSettings.mockClear();
    rerender(<AgyCliPanel cli={discovery()} setting="" onPatchSettings={onPatchSettings} />);
    fireEvent.blur(field);
    expect(onPatchSettings).not.toHaveBeenCalled();
  });

  it('warns when the set path has no agy', () => {
    render(<AgyCliPanel cli={{ installations: [], chosenPath: null, chosenVersion: null, supportsProfiles: false, settingMissing: true }} setting="Z:\agy.exe" onPatchSettings={vi.fn()} />);
    expect(screen.getByRole('alert').textContent).toBe('There is no agy CLI at this path. Change or clear it.');
  });
});
