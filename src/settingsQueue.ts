import { mergePendingPatches, mergeSettingsPatch } from './providerSettings';
import { DEFAULT_SETTINGS, type Provider, type ProviderPreference, type SettingsEnvelope, type SettingsPatch } from './types';

type Edit = { id: number; patch: SettingsPatch; retryBase?: SettingsEnvelope };
export type FailedEdit = {
  path: string; target: string; patch: SettingsPatch; reason: 'save' | 'rollback' | 'persistence';
  base: SettingsEnvelope | null; value: unknown; conflict?: { current: unknown };
};

function fieldValue(snapshot: SettingsEnvelope, path: string) {
  const [key, name] = path.split('.');
  return name
    ? snapshot.settings.providerPreferences[key as Provider]?.[name as keyof ProviderPreference]
    : snapshot.settings[key as keyof SettingsEnvelope['settings']];
}

// A change in one provider must not discard another provider's retry draft.
function fields(patch: SettingsPatch) {
  const { providerPreferences, ...global } = patch;
  const result = Object.entries(global).map(([path, value]) => ({
    path, value,
    target: path.startsWith('antigravity') ? 'antigravity' : path.startsWith('claude') ? 'claude'
      : path.startsWith('minimax') ? 'minimax' : path.startsWith('autoPause') ? 'codex' : 'common',
    patch: { [path]: value } as SettingsPatch,
  }));
  for (const [target, preferences] of Object.entries(providerPreferences ?? {})) {
    for (const [name, value] of Object.entries(preferences)) {
      result.push({ path: target + '.' + name, target, value,
        patch: { providerPreferences: { [target]: { [name]: value } } } });
    }
  }
  return result;
}

export function visibleSettings(confirmed: SettingsEnvelope | null, pending: Edit[], draft: SettingsPatch) {
  const base = { ...DEFAULT_SETTINGS, ...confirmed?.settings };
  return mergeSettingsPatch(pending.reduce((settings, edit) => mergeSettingsPatch(settings, edit.patch), base), draft);
}

// One queue per WebView. Only IPC is serialized. Drafts, rollback and broadcasts
// are reflected immediately and are always composed from the latest base.
export class SettingsQueue {
  private confirmed: SettingsEnvelope | null = null;
  private pending: Edit[] = [];
  private draft: SettingsPatch = {};
  private failures = new Map<string, FailedEdit>();
  private sequence = 0;
  private cleanupRevision?: number;
  private acknowledgedCleanup = -1;
  private autostart?: { enable: boolean; failed: boolean };
  private tail = Promise.resolve();
  private timer?: ReturnType<typeof setTimeout>;

  constructor(
    private readonly save: (patch: SettingsPatch, retryBase?: Record<string, unknown>) => Promise<SettingsEnvelope>,
    private readonly read: () => Promise<SettingsEnvelope>,
    private readonly changed: () => void,
    private readonly saveAutostart?: (enable: boolean, retryBase?: boolean) => Promise<void>,
  ) {}

  view() {
    return {
      confirmed: this.confirmed,
      cleanupRevision: this.cleanupRevision,
      settings: {
        ...visibleSettings(this.confirmed, this.pending, this.draft),
        ...(this.autostart && !this.autostart.failed ? { autoStart: this.autostart.enable } : {}),
      },
      failures: [...this.failures.values()],
    };
  }

  receive(envelope: SettingsEnvelope) {
    if (!envelope?.settings || !Number.isFinite(envelope.revision)) throw new Error('Invalid settings snapshot');
    if (!this.confirmed || envelope.revision >= this.confirmed.revision) {
      if (this.confirmed?.settings.historyRetention !== envelope.settings.historyRetention) this.cleanupRevision = undefined;
      if (envelope.effects?.historyCleanupIncomplete && envelope.revision > this.acknowledgedCleanup) {
        this.cleanupRevision = envelope.revision;
      }
      this.confirmed = envelope;
    }
    this.reconcileFailures();
    this.changed();
  }

  private reconcileFailures() {
    const snapshot = this.confirmed;
    if (!snapshot) return;
    for (const [path, failure] of this.failures) {
      if (failure.base && snapshot.revision <= failure.base.revision) continue;
      const current = fieldValue(snapshot, path);
      if (current === failure.value) {
        this.failures.delete(path);
        if (path === 'autoStart') this.autostart = undefined;
      } else if (failure.conflict || !failure.base || current !== fieldValue(failure.base, path)) {
        // A bulk exit retry must not silently overwrite a newer choice.
        failure.conflict = { current };
      }
    }
  }

  cleanupSucceeded = (revision?: number) => {
    if (revision !== this.cleanupRevision) return;
    this.acknowledgedCleanup = revision ?? this.acknowledgedCleanup;
    this.cleanupRevision = undefined;
    this.changed();
  };

  // This native operation has its own IPC contract and rollback. Serialize it
  // with ordinary edits so exit also waits for its acknowledgement.
  setAutostart = (enable: boolean, retryBase?: SettingsEnvelope) => {
    const request = { enable, failed: false };
    this.autostart = request;
    this.failures.delete('autoStart');
    this.tail = this.tail.then(async () => {
      const base = retryBase ?? this.confirmed;
      try {
        if (!this.saveAutostart) throw new Error('Autostart unavailable');
        await this.saveAutostart(enable, retryBase?.settings.autoStart);
      } catch (error) {
        console.error('Autostart update failed:', error);
        if (this.autostart === request) {
          request.failed = true;
          this.failures.set('autoStart', { path: 'autoStart', target: 'common', patch: {}, reason: 'save', base, value: enable });
          this.reconcileFailures();
        }
      }
      try { this.receive(await this.read()); }
      catch (error) { console.error('Could not refresh saved settings:', error); }
      if (this.autostart === request && !request.failed) this.autostart = undefined;
      this.changed();
    });
    this.changed();
  };

  edit = (patch: SettingsPatch, debounce = false) => {
    const keys = new Set(fields(patch).map(field => field.path));
    if (!keys.size) return;
    for (const key of keys) this.failures.delete(key);
    if (debounce) {
      this.draft = mergePendingPatches(this.draft, patch);
      clearTimeout(this.timer);
      this.timer = setTimeout(this.flush, 250);
      this.changed();
    } else {
      if (fields(this.draft).some(field => keys.has(field.path))) this.flush();
      this.enqueue(patch);
    }
  };

  private enqueue(patch: SettingsPatch, retryBase?: SettingsEnvelope) {
    const edit = { id: ++this.sequence, patch, retryBase };
    this.pending.push(edit);
    this.tail = this.tail.then(() => this.submit(edit));
    this.changed();
  }

  private async submit(edit: Edit) {
    const { retryBase, patch } = edit;
    const base = retryBase ?? this.confirmed;
    let receipt: SettingsEnvelope | undefined;
    try {
      const expected = retryBase
        ? Object.fromEntries(fields(patch).map(({ path }) => [path, fieldValue(retryBase, path)]))
        : undefined;
      const result = await this.save(patch, expected);
      if (result?.settings && Number.isFinite(result.revision)) receipt = result;
    } catch (error) {
      console.error('Save settings error:', error);
    }
    this.pending = this.pending.filter(item => item.id !== edit.id);
    const rollback = receipt?.effects?.rolledBack ?? [];
    if (!receipt || rollback.length) {
      const newer = new Set([...this.pending.map(item => item.patch), this.draft]
        .flatMap(fields).map(field => field.path));
      for (const field of fields(edit.patch)) {
        if (newer.has(field.path) || (receipt && !rollback.some(key => key === field.path))) continue;
        const reason = !receipt ? 'save' : receipt.effects?.rollbackPersistenceFailed ? 'persistence' : 'rollback';
        this.failures.set(field.path, { ...field, reason, base: receipt ?? base });
      }
    }
    if (receipt) {
      // A late acknowledgement still removes its own optimistic edit.
      this.receive(receipt);
    } else {
      this.reconcileFailures();
      this.changed();
      try { this.receive(await this.read()); }
      catch (error) { console.error('Could not refresh saved settings:', error); }
    }
  }

  flush = () => {
    clearTimeout(this.timer);
    this.timer = undefined;
    const patch = this.draft;
    this.draft = {};
    if (Object.keys(patch).length) this.enqueue(patch);
  };

  retry = (path?: string, displayed = this.confirmed) => {
    const base = displayed ?? undefined;
    let patch: SettingsPatch = {};
    for (const field of this.failures.values()) {
      if (path ? path !== field.path : field.conflict) continue;
      if (field.path === 'autoStart' && this.autostart?.failed) {
        this.setAutostart(this.autostart.enable, base);
      } else {
        this.failures.delete(field.path);
        patch = mergePendingPatches(patch, field.patch);
      }
    }
    if (Object.keys(patch).length) this.enqueue(patch, base);
  };

  discard = (path: string) => {
    if (path === 'autoStart' && this.autostart?.failed) this.autostart = undefined;
    this.failures.delete(path);
    this.changed();
  };

  hasPending = () => this.pending.length > 0 || this.timer !== undefined || !!this.autostart && !this.autostart.failed;

  canRelease = () => !!this.confirmed && !this.hasPending() && !this.failures.size
    && !this.autostart && !Object.keys(this.draft).length;

  drain = async (retry = false) => {
    if (retry) this.retry();
    do {
      this.flush();
      await this.tail;
    } while (this.hasPending());
    return this.failures.size === 0;
  };
}
