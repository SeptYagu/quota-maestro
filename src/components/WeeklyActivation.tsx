import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import type { Provider } from '../types';

type Source = Exclude<Provider, 'claude'>;

interface Target {
  workspace: string;
  session: string;
  message: string;
  effort: string;
}

interface Preferences {
  enabled: boolean;
  model: string;
  target: Target | null;
}

interface Model {
  id: string;
  label: string;
  efforts: string[];
}

interface State {
  preferences: Preferences;
  session: string | null;
  last: { status: string; model: string; effort: string; requestId: string; recordedAt: number } | null;
  verifiedTarget?: { pool: 'gemini' | 'argon' | '3p'; model: string; effort: string } | null;
}

interface WorkspaceReport {
  workspace: string;
  sessions: Array<{ threadId: string; title: string | null }>;
}

const emptyTarget: Target = { workspace: '', session: '', message: '', effort: '' };
const errors = new Set(['accountUnavailable', 'catalogUnavailable', 'cliUnavailable', 'invalidTarget',
  'modelUnavailable', 'targetUnavailable', 'storageUnavailable']);
const field = 'rounded border border-slate-300 px-2 py-1 dark:border-slate-600 dark:bg-slate-800';
const button = field + ' disabled:opacity-50';
const label = 'flex flex-col gap-1';

export function WeeklyActivation({ provider }: { provider: Source }) {
  const { t } = useTranslation();
  const [status, setStatus] = useState<State | null>(null);
  const [draft, setDraft] = useState<Preferences | null>(null);
  const [models, setModels] = useState<Model[] | null>(null);
  const [report, setReport] = useState<WorkspaceReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [retryOpen, setRetryOpen] = useState(false);
  const antigravity = provider === 'antigravity';

  useEffect(() => {
    let current = true;
    const update = async () => {
      try {
        const view = await invoke<State>('weekly_activation_status', { provider });
        if (!current || !view?.preferences) return;
        setStatus(view);
        setDraft(previous => previous ?? view.preferences);
      } catch {
        if (current) setError('storageUnavailable');
      }
    };
    void update();
    const timer = window.setInterval(() => { void update(); }, 4_000);
    return () => {
      current = false;
      window.clearInterval(timer);
    };
  }, [provider]);

  async function action(work: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (failure) {
      setError(typeof failure === 'string' && errors.has(failure) ? failure : 'unavailable');
    } finally {
      setBusy(false);
    }
  }

  if (!draft) {
    return error ? <p role="alert" className="text-xs">{t('weeklyActivation.storageUnavailable')}</p> : null;
  }

  const target = draft.target ?? emptyTarget;
  const selected = models?.find(model => model.id === draft.model);
  const patchTarget = (patch: Partial<Target>) =>
    setDraft({ ...draft, target: { ...target, ...patch } });

  const save = (preferences: Preferences) => action(async () => {
    const view = await invoke<State>('configure_weekly_activation', { provider, preferences });
    setStatus(view);
    setDraft(view.preferences);
  });

  const targetReady = !!target.session && !!target.message.trim();
  const missingModel = models !== null && !!draft.model && !selected;
  const dirty = JSON.stringify(draft) !== JSON.stringify(status?.preferences);
  return <section className="space-y-2 text-xs" aria-label={t('weeklyActivation.title')}>
    <h4 className="text-sm font-semibold">{t('weeklyActivation.title')}</h4>
    <p className="text-slate-600 dark:text-slate-300">{t('weeklyActivation.experimental')}</p>
    <label className="flex items-center justify-between">
      {t('weeklyActivation.enabled')}
      <input type="checkbox" checked={draft.enabled} disabled={busy}
        onChange={event => {
          const enabled = event.target.checked;
          if (enabled) setDraft({ ...draft, enabled });
          else if (status?.preferences.enabled) void save({ ...status.preferences, enabled });
          else setDraft({ ...draft, enabled });
        }} />
    </label>
    <p className="text-slate-600 dark:text-slate-300">
      {t(antigravity ? 'weeklyActivation.antigravityHint' : 'weeklyActivation.codexHint')}
    </p>
    <div className="flex flex-wrap items-end gap-2">
      <label className={label}>
        {t('weeklyActivation.model')}
        <select className={field} value={draft.model} disabled={busy}
          onChange={event => setDraft({ ...draft, model: event.target.value,
            target: draft.target && { ...draft.target, effort: '' } })}>
          <option value="">{t('weeklyActivation.automatic')}</option>
          {draft.model && !selected && <option value={draft.model}>{draft.model}</option>}
          {models?.map(model => <option key={model.id} value={model.id}>{model.label}</option>)}
        </select>
      </label>
      <button type="button" className={button} disabled={busy} onClick={() => void action(async () => {
        setModels(await invoke<Model[]>('weekly_activation_models', { provider }));
      })}>{t('weeklyActivation.loadModels')}</button>
    </div>
    {antigravity && <>
      <button type="button" className={button} disabled={busy} onClick={() => void action(async () => {
        const workspace = await invoke<WorkspaceReport | null>('inspect_antigravity_workspace');
        if (!workspace) return;
        setReport(workspace);
        if (workspace.workspace !== target.workspace) patchTarget({ workspace: workspace.workspace, session: '' });
      })}>{t('weeklyActivation.workspace')}</button>
      {target.workspace && <p dir="auto" className="break-all font-mono">{target.workspace}</p>}
      <label className={label}>
        {t('weeklyActivation.session')}
        <select className={field} value={target.session} disabled={busy}
          onChange={event => patchTarget({ session: event.target.value })}>
          <option value="">{t('weeklyActivation.chooseSession')}</option>
          {target.session && !report?.sessions.some(session => session.threadId === target.session) &&
            <option value={target.session}>{target.session.slice(-8)}</option>}
          {report?.sessions.map(session => <option key={session.threadId} value={session.threadId}>
            {session.title ?? t('workspaceSessions.untitled')} · {session.threadId.slice(-8)}
          </option>)}
        </select>
      </label>
      <label className={label}>
        {t('weeklyActivation.message')}
        <textarea className={field} rows={2} maxLength={2000} value={target.message} disabled={busy}
          onChange={event => patchTarget({ message: event.target.value })} />
      </label>
      <label className={label}>
        {t('weeklyActivation.effort')}
        <select className={field} value={target.effort} disabled={busy}
          onChange={event => patchTarget({ effort: event.target.value })}>
          <option value="">{t('weeklyActivation.lowest')}</option>
          {target.effort && !selected?.efforts.includes(target.effort) && <option value={target.effort}>{target.effort}</option>}
          {selected?.efforts.map(effort => <option key={effort} value={effort}>{effort}</option>)}
        </select>
      </label>
    </>}
    <button type="button" className={button} disabled={busy || !dirty || missingModel ||
      (draft.enabled && antigravity && !targetReady)} onClick={() => void save(draft)}>
      {t('weeklyActivation.save')}
    </button>
    {error && <p role="alert">{t('weeklyActivation.' + error)}</p>}
    {status?.session && <p>{t('weeklyActivation.bound', { id: status.session.slice(-8) })}</p>}
    {!dirty && status?.verifiedTarget && <p>
      {t('antigravityPoolLabel')} · {t('antigravityPool_' + status.verifiedTarget.pool)} · {status.verifiedTarget.model} / {status.verifiedTarget.effort}
    </p>}
    {status?.last && <p role="status">
      {t('weeklyActivation.' + status.last.status)}
      {status.last.recordedAt > 0 && ' · ' + new Date(status.last.recordedAt * 1000).toLocaleString()}
      {status.last.model && <span> · {status.last.model}{status.last.effort && ' / ' + status.last.effort}</span>}
    </p>}
    {antigravity && status?.preferences.enabled && status?.last?.status === 'unknown' && (
      retryOpen ? <div className="space-y-1">
        <p>{t('weeklyActivation.retryWarning')}</p>
        <button type="button" className={button} disabled={busy} onClick={() => void action(async () => {
          const view = await invoke<State>('retry_antigravity_weekly_activation', { requestId: status.last?.requestId });
          setStatus(view);
          setRetryOpen(false);
        })}>{t('weeklyActivation.retryConfirm')}</button>
      </div> : <button type="button" className={button} disabled={busy}
        onClick={() => setRetryOpen(true)}>{t('weeklyActivation.retry')}</button>
    )}
  </section>;
}
