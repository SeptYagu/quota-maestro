import type { CodexUsage, DisplayAccount, Provider } from './types';

// Keep this order aligned with config::Provider::ALL. Rust chooses the actual
// destination. The overlay uses this order only for the next-provider hint.
export const PROVIDER_LABEL_KEY = Object.freeze({
  codex: 'providerCodex',
  claude: 'providerClaude',
  dsh: 'providerDsh',
  antigravity: 'providerAntigravity',
  minimax: 'minimax.name',
} as const satisfies Record<Provider, string>);

export const PROVIDER_ORDER = Object.freeze(Object.keys(PROVIDER_LABEL_KEY) as Provider[]);

export function isProvider(value: unknown): value is Provider {
  return PROVIDER_ORDER.some(provider => provider === value);
}

/** "A2", the short name of an account while several take turns. */
export function accountTag(account?: DisplayAccount) {
  return account && `A${account.number}`;
}

/** Subscription capability comes from the reading, independently of the saved display mode. */
export function isWeeklyOnly(provider: Provider, usage?: CodexUsage | null) {
  return (provider === 'codex' || provider === 'dsh') && usage?.weeklyOnly === true
    && usage.fiveHourRemainingPercent == null && usage.fiveHourResetsAt == null
    && usage.weekRemainingPercent != null;
}

export function nextAvailableProvider(current: Provider, available: (provider: Provider) => boolean) {
  const start = PROVIDER_ORDER.indexOf(current);
  for (let offset = 1; offset < PROVIDER_ORDER.length; offset++) {
    const candidate = PROVIDER_ORDER[(start + offset) % PROVIDER_ORDER.length];
    if (available(candidate)) return candidate;
  }
  return undefined;
}
