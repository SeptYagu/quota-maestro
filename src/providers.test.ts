import { describe, expect, it } from 'vitest';
import { isProvider, nextAvailableProvider, PROVIDER_ORDER } from './providers';

describe('provider switch hints', () => {
  it('matches the native cycle for all origins and all available sets', () => {
    // Independent expected order from config::Provider::ALL and Registry::next.
    const native = ['codex', 'claude', 'dsh', 'antigravity', 'minimax'] as const;
    expect(PROVIDER_ORDER).toEqual(native);
    for (const [index, current] of native.entries()) {
      const after = [...native.slice(index + 1), ...native.slice(0, index)];
      for (let mask = 0; mask < (1 << native.length); mask++) {
        const available = new Set(native.filter((_, bit) => (mask & (1 << bit)) !== 0));
        const expected = after.find(candidate => available.has(candidate));
        expect(nextAvailableProvider(current, candidate => available.has(candidate)),
          `${current} / ${mask}`).toBe(expected);
      }
    }
  });

  it('rejects unknown names and inherited properties', () => {
    expect(PROVIDER_ORDER.every(isProvider)).toBe(true);
    for (const value of ['unknown', 'toString', '__proto__', null, 0, ['codex']]) {
      expect(isProvider(value)).toBe(false);
    }
  });
});
