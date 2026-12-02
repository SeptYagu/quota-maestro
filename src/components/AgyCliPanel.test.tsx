import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AgyCliPanel } from './AntigravityConnection';
import { AgyDiscovery } from '../types';
import i18n from '../i18n';

const ide = String.raw`C:\Users\me\.gemini\bin\agy.exe`;
const old = String.raw`C:\Users\me\AppData\Local\agy\bin\agy.exe`;
const discovery = (overrides: Partial<AgyDiscovery> = {}): AgyDiscovery => ({
  installations: [
    { path: ide, origin: 'ide', version: '1.5.20', incompatible: false, updating: false, chosen: true },
    { path: old, origin: 'path', version: '1.0.7', incompatible: true, updating: false, chosen: false },
  ],
  chosenPath: ide, chosenVersion: '1.5.20', supportsProfiles: true, settingMissing: false,
  ...overrides,
});

beforeEach(async () => { await i18n.changeLanguage('en-US'); });
afterEach(cleanup);

describe('agy CLI panel', () => {
  it('names the copy in use and lists the others', () => {
    const { container } = render(<AgyCliPanel cli={discovery()} setting="" onPatchSettings={vi.fn()} />);
    const text = container.textContent ?? '';
    expect(text).toContain(`Live reading uses agy 1.5.20: ${ide}. The Antigravity IDE keeps this copy up to date.`);
    expect(text).toContain('Other copies found:');
    expect(container.querySelector('li')?.textContent).toBe(`1.0.7 · ${old} (too old for live reading)`);
    expect(text).not.toContain('track several accounts at once');
  });

  it('notes when the copy in use is too old for several accounts', () => {
    const cli = discovery({
      installations: [{ path: old, origin: 'path', version: '1.5.9', incompatible: false, updating: false, chosen: true }],
      chosenPath: old, chosenVersion: '1.5.9', supportsProfiles: false,
    });
    render(<AgyCliPanel cli={cli} setting="" onPatchSettings={vi.fn()} />);
    expect(screen.getByText('agy 1.5.16 or newer is needed to track several accounts at once.')).toBeTruthy();
  });

  it('saves a trimmed path on blur and clears it back to automatic', () => {
    const onPatchSettings = vi.fn();
    const { rerender } = render(<AgyCliPanel cli={discovery()} setting="" onPatchSettings={onPatchSettings} />);
    const field = screen.getByRole('textbox', { name: 'agy path' }) as HTMLInputElement;
    expect(field.placeholder).toBe('Automatic: newest installed copy');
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
    expect(screen.getByRole('alert').textContent).toBe('No agy CLI is at the path set below. Fix or clear it to read live limits.');
  });
});
