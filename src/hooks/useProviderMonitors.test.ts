import { describe, expect, it } from 'vitest';
import { mergeMonitorSnapshot, usageIsOlder } from './useProviderMonitors';
import { CodexUsage, MonitorSnapshot } from '../types';

describe('usageIsOlder', () => {
  it('orders same-sample algorithm projections by presentation revision rather than timestamp', () => {
    const current = { sourceKey: 'codex', sourceGeneration: 1, presentationRevision: 10, fetchedAt: 1000 } as CodexUsage;
    expect(usageIsOlder({ ...current, presentationRevision: 9 }, current)).toBe(true);
    expect(usageIsOlder({ ...current, presentationRevision: 11 }, current)).toBe(false);
    expect(usageIsOlder({ ...current, presentationRevision: 10, fetchedAt: 999 }, current)).toBe(true);
  });
});

describe('mergeMonitorSnapshot', () => {
  const usage: CodexUsage = {
    fiveHourRemainingPercent: 60,
    fiveHourBurnRatePerHour: 10,
    weekRemainingPercent: 70,
    weekBurnRatePerHour: 1,
    creditsDisplay: '10',
    creditsBalance: '10',
    hasCredits: true,
    fiveHourResetsAt: 1_900_000_000,
    weekResetsAt: 1_900_500_000,
    fetchedAt: 1_800_000_000,
    sourceKey: 'codex',
    sourceGeneration: 1,
    presentationRevision: 5,
  };
  const snapshot: MonitorSnapshot = {
    provider: 'codex',
    sourceKey: 'codex',
    sourceGeneration: 1,
    revision: 5,
    monitorEnabled: true,
    available: true,
    health: 'current',
    error: null,
    usage,
  };

  it('reuses only identical readings and advances the envelope even on a heartbeat', () => {
    const current = { codex: snapshot };
    const next = { ...snapshot, revision: 7, usage: { ...usage } };
    const heartbeat = mergeMonitorSnapshot(current, next);
    expect(heartbeat.codex?.revision).toBe(7);
    expect(heartbeat.codex?.usage).toBe(usage);
    expect(mergeMonitorSnapshot(heartbeat, { ...snapshot, revision: 6 })).toBe(heartbeat);
    for (const correction of [
      { creditsBalance: '9' }, { presentationRevision: 6 }, { argonWeekRemainingPercent: 0 },
    ]) {
      const changed = { ...next, usage: { ...usage, ...correction } };
      expect(mergeMonitorSnapshot(current, changed).codex?.usage).toBe(changed.usage);
    }
    expect(mergeMonitorSnapshot(current, { ...next, sourceGeneration: 2 }).codex?.usage).toBe(next.usage);
  });

  it('reuses an unchanged account list and follows every change to it', () => {
    const accounts = [
      { id: 'a', label: 'A', active: true, usage: null },
      { id: 'b', label: 'B', active: false, usage },
    ];
    const current = mergeMonitorSnapshot({}, { ...snapshot, accounts });
    const heartbeat = mergeMonitorSnapshot(current, { ...snapshot, revision: 6, accounts: accounts.map(line => ({ ...line })) });
    expect(heartbeat.codex?.revision).toBe(6);
    expect(heartbeat.codex?.accounts).toBe(accounts);
    const changed = [accounts[0], { ...accounts[1], usage: { ...usage, fetchedAt: usage.fetchedAt + 1 } }];
    expect(mergeMonitorSnapshot(heartbeat, { ...snapshot, revision: 7, accounts: changed }).codex?.accounts).toBe(changed);
    expect(mergeMonitorSnapshot(heartbeat, { ...snapshot, revision: 7 }).codex?.accounts).toBeUndefined();
  });

  it('rejects out-of-order revisions and older usage within the same source identity', () => {
    const base = mergeMonitorSnapshot({}, snapshot);
    expect(mergeMonitorSnapshot(base, { ...snapshot, provider: 'unknown' as MonitorSnapshot['provider'] })).toBe(base);
    expect(mergeMonitorSnapshot(base, { ...snapshot, revision: 4 })).toBe(base);
    const sameGenOlderUsage = mergeMonitorSnapshot(base, {
      ...snapshot,
      revision: 6,
      usage: { ...usage, presentationRevision: 4, fiveHourRemainingPercent: 10 },
    });
    expect(sameGenOlderUsage.codex?.usage?.fiveHourRemainingPercent).toBe(60);
    const nextGen = mergeMonitorSnapshot(base, {
      ...snapshot,
      sourceGeneration: 2,
      revision: 7,
      usage: { ...usage, sourceGeneration: 2, fiveHourRemainingPercent: 80 },
    });
    expect(nextGen.codex?.usage?.fiveHourRemainingPercent).toBe(80);
  });

  it('keeps separate provider slots and rejects late updates from a previous generation', () => {
    const claude: MonitorSnapshot = { ...snapshot, provider: 'claude', sourceKey: 'claude', sourceGeneration: 2, usage: null };
    const first = mergeMonitorSnapshot({}, claude);
    const background = mergeMonitorSnapshot(first, { ...claude, provider: 'codex', sourceKey: 'codex', revision: 6 });
    const antigravity = mergeMonitorSnapshot(background, { ...claude, provider: 'antigravity', sourceKey: 'antigravity-auto', revision: 7 });
    expect(antigravity.antigravity?.sourceKey).toBe('antigravity-auto');
    expect(background.claude).toBe(claude);
    expect(background.codex?.sourceKey).toBe('codex');
    expect(mergeMonitorSnapshot(background, { ...claude, revision: 99, sourceGeneration: 1 })).toBe(background);
    expect(mergeMonitorSnapshot(background, { ...claude, revision: 7, sourceGeneration: 3 }).claude?.sourceGeneration).toBe(3);
  });
});
