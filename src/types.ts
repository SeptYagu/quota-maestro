export type FiveHourBurnRateAlgorithm = 'legacy' | 'weighted' | 'personalized';
export interface CodexUsage {
  fiveHourUnlimited?: boolean;
  weekUnlimited?: boolean;
  bonusCreditsDisplay?: string;
  /** The source supplied just a weekly limit, independent of the display mode. */
  weeklyOnly?: boolean;
  autoQuotaLayout?: QuotaLayout;
  presentationRevision?: number;
  settingsRevision?: number;
  requestedAlgorithm?: FiveHourBurnRateAlgorithm | null;
  effectiveAlgorithm?: FiveHourBurnRateAlgorithm | null;
  fallbackReason?: string | null;
  personalLearningStatus?: string | null;
  fiveHourRemainingPercent: number | null;
  fiveHourBurnRatePerHour: number | null;
  weekRemainingPercent: number | null;
  weekBurnRatePerHour: number | null;
  creditsDisplay: string;
  creditsBalance: string | null;
  hasCredits: boolean;
  fiveHourResetsAt: number | null;
  weekResetsAt: number | null;
  fetchedAt: number;
  /** Legacy Antigravity metadata. The overlay uses the projected week fields. */
  argonWeekRemainingPercent?: number | null;
  argonWeekResetsAt?: number | null;
  weeklyIsArgon?: boolean;
  geminiWeekRemainingPercent?: number | null;
  geminiWeekResetsAt?: number | null;
  // Optional only for legacy fixtures; production samples identify their source.
  sourceKey?: string;
  sourceGeneration?: number;
}

export type AntigravityPool = 'auto' | 'gemini' | 'argon' | '3p';
export type Provider = 'codex' | 'dsh' | 'claude' | 'antigravity' | 'minimax';
export type HistoryRetention = '3m' | '6m' | '1y' | 'all';
export interface HistoryStorageInfo {
  asOf: number;
  totalBytes: number;
  firstAt: number | null;
  lastAt: number | null;
  deleteBytesEstimate: number;
  deleteRecords: number;
  deleteBefore: number | null;
  damagedLines?: number;
  cleanupError: 'invalidData' | 'locked' | 'storageFull' | 'io' | null;
}

export type QuotaLayout = 'both' | 'fiveHourOnly' | 'weeklyOnly';
export type QuotaDisplayMode = 'auto' | QuotaLayout;

export interface ProviderPreference {
  quotaDisplayMode: QuotaDisplayMode;
  fiveHourBurnRateAlgorithm: FiveHourBurnRateAlgorithm;
  carouselIncluded: boolean;
  monitorEnabled: boolean;
  protectionEnabled: boolean;
  fiveHourThresholdPercent: number;
  weeklyThresholdPercent: number;
  refreshIntervalSeconds: number;
  fiveHourResetNotification: boolean;
  weeklyResetNotification: boolean;
  fiveHourSoundMode: 'windows' | 'custom';
  weeklySoundMode: 'windows' | 'custom';
  fiveHourSoundPath: string | null;
  weeklySoundPath: string | null;
}

export function defaultProviderPreference(provider: Provider): ProviderPreference {
  return {
    monitorEnabled: provider !== 'minimax',
    carouselIncluded: true,
    quotaDisplayMode: 'auto',
    fiveHourBurnRateAlgorithm: 'legacy',
    protectionEnabled: false,
    fiveHourThresholdPercent: provider === 'dsh' ? 0 : 5,
    weeklyThresholdPercent: provider === 'dsh' ? 0 : 2,
    refreshIntervalSeconds: 60,
    fiveHourResetNotification: true,
    weeklyResetNotification: true,
    fiveHourSoundMode: 'windows',
    weeklySoundMode: 'windows',
    fiveHourSoundPath: null,
    weeklySoundPath: null,
  };
}

export type OrdinarySetting =
  | 'quotaCarouselEnabled' | 'quotaCarouselIntervalSeconds' | 'provider'
  | 'autoPauseFiveHourMessage' | 'autoPauseWeeklyMessage' | 'minimaxPauseMessage'
  | 'dshShowAllAccounts' | 'claudeLivePolling' | 'claudeCacheObservation'
  | 'antigravityLivePolling' | 'antigravityPool' | 'antigravityCliPath'
  | 'showProviderLogo' | 'overlayLayout' | 'theme' | 'scalePercent'
  | 'backgroundTransparencyPercent' | 'showCredits'
  | 'showBurnRate' | 'language' | 'autoCheckUpdates' | 'autoInstallUpdates'
  | 'includePrereleaseUpdates' | 'autoEdgeHide' | 'mousePassthrough'
  | 'showPercentageGrid' | 'recordUsageHistory' | 'historyRetention' | 'historyShowUsed';

// Also reject non-literal snapshots containing a dedicated-command field.
export type SettingsPatch = Partial<Pick<OverlaySettings, OrdinarySetting>> & {
  [K in Exclude<keyof OverlaySettings, OrdinarySetting | 'providerPreferences'>]?: never;
} & {
  providerPreferences?: Partial<Record<Provider, Partial<ProviderPreference>>>;
};

/** One account of a DSH subscription. Only the active one drives protection,
 * history, notifications and burn rate; the others are display only. */
export interface DshAccountReading {
  id: string;
  label: string;
  active: boolean;
  /** Null for the active account, whose reading is the snapshot's own `usage`,
   * and for an account that has not been read yet. */
  usage: CodexUsage | null;
}

export interface MonitorSnapshot {
  provider: Provider;
  sourceKey: string;
  sourceGeneration: number;
  revision: number;
  monitorEnabled: boolean;
  available: boolean;
  health: 'disabled' | 'checking' | 'current' | 'stale' | 'failed' | 'needsSetup' | 'signInExpired';
  error: string | null;
  usage: CodexUsage | null;
  /** Every account of a DSH subscription, in DSH's order. */
  accounts?: DshAccountReading[];
  /** Claude Code's terminal login needs the person (Claude live reading). */
  signIn?: SignInAlert | null;
  weeklyWindowEvidence?: {
    pool: Exclude<AntigravityPool, 'auto'> | 'codex';
    early?: boolean;
    priorEndedAt: number;
    newEndsAt: number;
    observedAt: number;
  };
}

/** `expiresAt` is when the login stops (expiring) or stopped (expired)
 * renewing, Unix seconds; a login the server refused has none. */
export interface SignInAlert {
  kind: 'expired' | 'expiring';
  expiresAt: number | null;
}

export interface OverlaySettings {
  quotaCarouselEnabled?: boolean;
  quotaCarouselIntervalSeconds?: number;
  autoPauseFiveHourMessage?: string;
  autoPauseWeeklyMessage?: string;
  minimaxPauseMessage?: string;
  schemaVersion?: number;
  providerPreferences: Record<Provider, ProviderPreference>;
  provider: Provider;
  // Public instance origin only; pairing tokens never enter settings.
  dshBaseUrl: string;
  dshInstanceId: string;
  dshAccountId: string;
  dshSessionIds: string[];
  /** Let every account of the DSH subscription take a turn in the rotation, not only the active one. */
  dshShowAllAccounts?: boolean;
  claudeLivePolling: boolean;
  claudeCacheObservation: boolean;
  antigravityLivePolling?: boolean;
  antigravityPool?: AntigravityPool;
  /** A specific agy CLI to run; empty uses the newest installed copy. */
  antigravityCliPath?: string;
  showProviderLogo: boolean;
  overlayLayout: 'grouped' | 'stacks';
  /** Light or dark for every window; `system` follows Windows' app mode. */
  theme: 'system' | 'light' | 'dark';
  scalePercent: number;
  backgroundTransparencyPercent: number;
  showCredits: boolean;
  showBurnRate: boolean;
  language: string;
  autoStart: boolean;
  autoCheckUpdates: boolean;
  autoInstallUpdates: boolean;
  includePrereleaseUpdates: boolean;
  autoEdgeHide: boolean;
  mousePassthrough: boolean;
  showPercentageGrid: boolean;
  recordUsageHistory: boolean;
  historyRetention: HistoryRetention;
  /** The History timeline shows used percent instead of remaining. */
  historyShowUsed: boolean;
}

export interface SettingsEnvelope {
  effects?: {
    displayRecovered?: boolean;
    rolledBack: ('autoEdgeHide' | 'mousePassthrough')[];
    rollbackPersistenceFailed: boolean;
    historyCleanupIncomplete: boolean;
    guardSyncFailed: Provider[];
  };
  revision: number;
  settings: OverlaySettings;
  sourceKey?: string;
  sourceGeneration?: number;
}

export type QuotaKind = 'fiveHour' | 'week';
export type DockEdge = 'left' | 'right' | 'top' | 'bottom';

export interface DockStateInfo {
  docked: boolean;
  edge: DockEdge | null;
  expanded: boolean;
  hidden: boolean;
}

export const DEFAULT_SETTINGS: OverlaySettings = {
  schemaVersion: 5,
  providerPreferences: {
    codex: defaultProviderPreference('codex'),
    claude: defaultProviderPreference('claude'),
    dsh: defaultProviderPreference('dsh'),
    antigravity: defaultProviderPreference('antigravity'),
    minimax: defaultProviderPreference('minimax'),
  },
  quotaCarouselEnabled: false, quotaCarouselIntervalSeconds: 8,
  provider: 'codex',
  dshBaseUrl: '',
  dshInstanceId: '',
  dshAccountId: '',
  dshSessionIds: [],
  dshShowAllAccounts: true,
  claudeLivePolling: false,
  claudeCacheObservation: false,
  antigravityLivePolling: true,
  antigravityPool: 'auto',
  antigravityCliPath: '',
  showProviderLogo: true,
  overlayLayout: 'grouped',
  theme: 'system',
  scalePercent: 175,
  backgroundTransparencyPercent: 23,
  showCredits: true,
  showBurnRate: true,
  language: 'auto',
  autoStart: true,
  autoCheckUpdates: true,
  autoInstallUpdates: false,
  includePrereleaseUpdates: false,
  autoEdgeHide: false,
  mousePassthrough: false,
  showPercentageGrid: false,
  recordUsageHistory: true,
  historyRetention: 'all',
  historyShowUsed: false,
};

export interface ProtectionStatus {
  revision: number;
  guardSync?: {
    desiredRevision: number;
    appliedRevision: number | null;
    error: string | null;
  } | null;
  enabled: boolean;
  provider: Provider;
  connection: 'unknown' | 'available' | 'unavailable';
  mode: 'cooperative' | 'direct';
  summary: 'off' | 'checking' | 'armed' | 'quotaLow' | 'pauseRequested' | 'needsAttention';
  reason: string | null;
  confirmedCount: number;
  acceptedRequestCount: number;
  confirmedInterruptionCount: number;
  lastConfirmedAt: number | null;
  lastProbeAt: number | null;
  lastSuccessfulSampleAt: number | null;
  effectiveIntervalSeconds: number;
  nextPollAt: number | null;
  quotaHealth: 'pending' | 'success' | 'error' | 'stale';
  reader?: {
    phase: string;
    attempt: number;
    lastSuccess: QuotaReadDiagnostic | null;
    lastFailure: QuotaReadDiagnostic | null;
  } | null;
  targets: Array<{
    periodId: string; active: boolean;
    threadId: string; hostId: string | null; turnId: string | null;
    phase: string; reason: string | null; requestedAt: number;
    acceptedAt: number | null; interruptedAt: number | null;
  }>;
  pausedThreads: string[];
}

export interface QuotaReadDiagnostic {
  startedAt: number;
  attempt: number;
  elapsedMs: number;
  initializeMs: number | null;
  quotaMs: number | null;
  success: boolean;
  failure: {
    stage: string;
    kind: string;
    rpcCode: number | null;
    httpStatus: number | null;
    retryAfterSeconds: number | null;
  } | null;
  cliVersion: string | null;
  stderr: { modelTimeouts: number; pluginFailures: number; otherLines: number; oversizedLines: number };
  cleanupFailed: boolean;
}

export interface DshConnectionStatus {
  connected: boolean;
  origin: string | null;
  instanceId: string | null;
  activeAccountId: string | null;
  // Binding epoch, checked atomically by dsh_bind_targets before saving.
  connectionRevision: number;
  autoPhase: string;
  autoMessage?: string | null;
  // Monotonic cached-status revision, including across automatic reconnects.
  autoRevision: number;
  accounts: Array<{ id: string; label: string; active: boolean }>;
  sessions: Array<{ id: string; title: string; provider: string; busy: boolean }>;
  sessionsError?: boolean;
  error: string | null;
}

export interface ClaudeCacheObservation {
  sessionId: string;
  capturedAt: number;
  state: 'unknown' | 'cold' | 'warm' | 'expired';
  ttl: '5m' | '1h' | null;
  expiresAt: number | null;
  cacheReadTokens: number | null;
  cacheWriteTokens: number | null;
}

export interface ClaudeConnectionStatus {
  cacheObservations: ClaudeCacheObservation[];
  statusLine: boolean;
  hooks: boolean;
  bridgeAvailable: boolean;
  settingsPath: string | null;
  snapshotCapturedAt: number | null;
  claudeVersion: string | null;
  blockedCount: number;
  lastBlockedAt: number | null;
  error: string | null;
  readFailure: string | null;
  readHttpStatus: number | null;
  signIn?: SignInAlert | null;
}

export interface AntigravityConnectionStatus {
  statusLine: boolean;
  hooks: boolean;
  bridgeAvailable: boolean;
  cliAvailable: boolean;
  /** A direct executable for sessions, models, and the interactive sign-in. */
  compatibleCli: { path: string; version: string | null } | null;
  settingsPath: string | null;
  hooksPath: string | null;
  snapshotCapturedAt: number | null;
  antigravityVersion: string | null;
  activeModelId: string | null;
  activeModelName: string | null;
  detectedPool: AntigravityPool | null;
  effectivePool: AntigravityPool | null;
  blockedCount: number;
  lastBlockedAt: number | null;
  error: string | null;
  readFailure: string | null;
  readHttpStatus: number | null;
  /** The installed agy CLIs and the one live reading runs. */
  cli?: AgyDiscovery;
}

export interface AgyInstallation {
  path: string;
  /** setting: the path set in Settings; ide: kept current by the Antigravity IDE. */
  origin: 'setting' | 'ide' | 'path' | 'known' | 'managed';
  version: string | null;
  incompatible: boolean;
  updating: boolean;
  chosen: boolean;
}

export interface AgyDiscovery {
  installations: AgyInstallation[];
  chosenPath: string | null;
  chosenVersion: string | null;
  supportsProfiles: boolean;
  settingMissing: boolean;
}

/** One account of a source whose accounts take turns on the overlay. */
export interface DisplayAccount { id: string; number: number }

export interface DisplayState {
  revision: number; settingsRevision: number;
  effectiveProvider: Provider; manualProvider: Provider;
  /** Only while the rotation shows several accounts of the source in turn. */
  account?: DisplayAccount;
  sourceKey: string; sourceGeneration: number;
  carouselEnabled: boolean; intervalSeconds: number;
  candidates: Array<{provider: Provider; account?: DisplayAccount; sourceKey: string; sourceGeneration: number}>;
  pauseReasons: string[]; status: 'off'|'waiting'|'paused'|'manualHold'|'rotating';
}
