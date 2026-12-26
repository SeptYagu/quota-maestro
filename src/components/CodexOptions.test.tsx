import { cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { CodexOptions } from './CodexOptions';
import { DEFAULT_SETTINGS } from '../types';
import i18n from '../i18n';

beforeEach(async () => { await i18n.changeLanguage('en-US'); });
afterEach(cleanup);

it('keeps both message editors disabled with protection controls', () => {
  const view = render(<CodexOptions settings={DEFAULT_SETTINGS} disabled onPatchSettings={vi.fn()} />);
  for (const control of [...view.getAllByRole('button'), ...view.getAllByRole('textbox')]) {
    expect(control.hasAttribute('disabled')).toBe(true);
  }
});

it('preserves custom text until restore and only restores a pause for that window', () => {
  const patch = vi.fn();
  const settings = { ...DEFAULT_SETTINGS, autoPauseFiveHourMessage: 'Wait until {resume_at}' };
  const view = render(<CodexOptions settings={settings} disabled={false} onPatchSettings={patch} />);
  expect(view.getByDisplayValue(settings.autoPauseFiveHourMessage)).toBeTruthy();
  expect(view.getByText(/Resume manually/)).toBeTruthy();
  expect(view.getAllByRole('button')).toHaveLength(2);
  expect(patch).not.toHaveBeenCalled();
  fireEvent.click(view.getAllByRole('button', { name: 'Restore default' })[0]);
  expect(patch).toHaveBeenCalledWith({ autoPauseFiveHourMessage: 'Pause' });
});
