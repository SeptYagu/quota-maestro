import { describe, expect, it } from 'vitest';
import i18n, { formatDateTime, formatReadingTime, matchSupportedLocale } from './i18n';

const keys = (node: object, prefix = ''): string[] =>
  Object.entries(node).flatMap(([key, value]) => {
    if (value && typeof value === 'object') return keys(value, `${prefix}${key}.`);
    const fields = (String(value).match(/{{[^}]+}}/g) ?? []).sort();
    return [[prefix + key, ...fields].join(' ')];
  });

const bundle = (locale: string) => keys(i18n.getResourceBundle(locale, 'translation')).sort();

describe('locale key parity', () => {
  it.each(['zh-CN', 'zh-Hant', 'ru-RU'])('%s matches the en-US keys and interpolation arguments', (locale) => {
    expect(bundle(locale)).toEqual(bundle('en-US'));
  });
});

it('maps Windows locale tags to supported languages', () => {
  expect(matchSupportedLocale('zh_TW')).toBe('zh-Hant');
  expect(matchSupportedLocale('zh-CN')).toBe('zh-CN');
  expect(matchSupportedLocale('en-US')).toBe('en-US');
  expect(matchSupportedLocale('ru-RU')).toBe('ru-RU');
});

it.each(['zh-CN', 'zh-Hant', 'ru-RU', 'en-US'])('formats timestamps in %s without changing the time zone', async locale => {
  await i18n.changeLanguage(locale);
  const date = new Date(1_799_999_000_000);
  expect(formatReadingTime(undefined)).toBe('—');
  expect(formatReadingTime(date.getTime() / 1000)).toBe(date.toLocaleTimeString(locale));
  expect(formatReadingTime(date.getTime() / 1000, true)).toBe(date.toLocaleString(locale));
  expect(formatDateTime(date.getTime() / 1000)).toBe(date.toLocaleString(locale, { dateStyle: 'short', timeStyle: 'short' }));
});
