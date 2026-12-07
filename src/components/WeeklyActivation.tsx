import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { weeklyError, type WeeklyActivationEditor, type WeeklySource, type WeeklyState, type WeeklyTarget } from '../hooks/useWeeklyActivationEditor';

interface Model {
  id: string;
  label: string;
  efforts: string[];
}

interface WorkspaceReport {
  workspace: string;
  sessions: Array<{ threadId: string; title: string | null }>;
}

const emptyTarget: WeeklyTarget = { workspace: '', session: '', message: '', effort: '' };
const field = 'rounded border border-slate-300 px-2 py-1 dark:border-slate-600 dark:bg-slate-800';
const button = field + ' disabled:opacity-50';
const label = 'flex flex-col gap-1';

export function WeeklyActivation({ provider, editor }: { provider: WeeklySource; editor: WeeklyActivationEditor }) {
  const { t } = useTranslation();
  const { status, draft, edit, flush, pending, readError, writeError } = editor;
  const [models, setModels] = useState<Model[] | null>(null);
  const [report, setReport] = useState<WorkspaceReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [retryFor, setRetryFor] = useState<string | null>(null);
  const composing = useRef(false);
  const antigravity = provider === 'antigravity';
  const retryable = antigravity && !pending && status?.preferences.enabled && status.last?.status === 'unknown'
    ? status.last.requestId : null;
  useEffect(() => { setRetryFor(null); }, [retryable]);

  async function action(work: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (failure) {
      setError(weeklyError(failure));
    } finally {
      setBusy(false);
    }
  }

  if (!draft) {
    return readError ? <p role="alert" className="text-xs">{t('weeklyActivation.storageUnavailable')}</p> : null;
  }

  const target = draft.target ?? emptyTarget;
  const selected = models?.find(model => model.id === draft.model);
  const patchTarget = (patch: Partial<WeeklyTarget>, timing?: 'now' | 'debounce' | 'compose') =>
    edit(value => ({ ...value, target: { ...(value.target ?? emptyTarget), ...patch } }), timing);
  const targetReady = !!target.workspace && !!target.session && !!target.message.trim();

  return <section className="space-y-2 text-xs" aria-label={t('weeklyActivation.title')}>
    <h4 className="text-sm font-semibold">{t('weeklyActivation.title')}</h4>
    <p className="text-slate-600 dark:text-slate-300">{t('weeklyActivation.experimental')}</p>
    <label className="flex items-center justify-between">
      {t('weeklyActivation.enabled')}
      <input type="checkbox" checked={draft.enabled} disabled={antigravity && !draft.enabled && !targetReady}
        onChange={event => {
          const enabled = event.target.checked;
          edit(value => ({ ...value, enabled }));
        }} />
    </label>
    <p className="text-slate-600 dark:text-slate-300">
      {t(antigravity ? 'weeklyActivation.antigravityHint' : 'weeklyActivation.codexHint')}
    </p>
    <div className="flex flex-wrap items-end gap-2">
      <label className={label}>
        {t('weeklyActivation.model')}
        <select className={field} value={draft.model}
          onChange={event => {
            const model = event.target.value;
            edit(value => ({ ...value, model, target: value.target && { ...value.target, effort: '' } }));
          }}>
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
        edit(value => workspace.workspace === value.target?.workspace ? value : ({
          ...value, enabled: false, target: { ...(value.target ?? emptyTarget), workspace: workspace.workspace, session: '' },
        }));
      })}>{t('weeklyActivation.workspace')}</button>
      {target.workspace && <p dir="auto" className="break-all font-mono">{target.workspace}</p>}
      <label className={label}>
        {t('weeklyActivation.session')}
        <select className={field} value={target.session}
          onChange={event => {
            const session = event.target.value;
            edit(value => ({ ...value, enabled: !!session && value.enabled, target: { ...(value.target ?? emptyTarget), session } }));
          }}>
          <option value="">{t('weeklyActivation.chooseSession')}</option>
          {target.session && !report?.sessions.some(session => session.threadId === target.session) &&
            <option value={target.session}>{target.session.slice(-8)}</option>}
          {report?.sessions.map(session => <option key={session.threadId} value={session.threadId}>
            {session.title ?? t('workspaceSessions.untitled')} · {session.threadId.slice(-8)}
          </option>)}
        </select>
      </label>
      {target.workspace && !target.session && <p>{t('weeklyActivation.selectBeforeEnabling')}</p>}
      <label className={label}>
        {t('weeklyActivation.message')}
        <textarea className={field} rows={2} maxLength={2000} value={target.message}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={event => { composing.current = false; patchTarget({ message: event.currentTarget.value }, 'debounce'); }}
          onChange={event => patchTarget({ message: event.target.value }, composing.current ? 'compose' : 'debounce')}
          onBlur={() => { composing.current = false; void flush(); }} />
      </label>
      <label className={label}>
        {t('weeklyActivation.effort')}
        <select className={field} value={target.effort}
          onChange={event => patchTarget({ effort: event.target.value })}>
          <option value="">{t('weeklyActivation.lowest')}</option>
          {target.effort && !selected?.efforts.includes(target.effort) && <option value={target.effort}>{target.effort}</option>}
          {selected?.efforts.map(effort => <option key={effort} value={effort}>{effort}</option>)}
        </select>
      </label>
    </>}
    {pending && !writeError && <p role="status">{t('weeklyActivation.saving')}</p>}
    {readError && <p role="alert">{t('weeklyActivation.storageUnavailable')}</p>}
    {writeError && <div role="alert" className="space-y-1">
      <p>{t('weeklyActivation.unsaved')} {t('weeklyActivation.' + writeError)}</p>
      <p>{t(status?.preferences.enabled ? 'weeklyActivation.previousActive' : 'weeklyActivation.previousDisabled')}</p>
      {status?.preferences.enabled && status.preferences.target && <p dir="auto" className="break-all">
        {status.preferences.target.workspace} · {status.preferences.target.session.slice(-8)} · {status.preferences.target.message}
      </p>}
      <button type="button" className={button} onClick={editor.retry}>{t('weeklyActivation.retrySave')}</button>{' '}
      <button type="button" className={button} onClick={editor.discard}>{t('weeklyActivation.discard')}</button>
    </div>}
    {error && <p role="alert">{t('weeklyActivation.' + error)}</p>}
    {status?.session && <p>{t('weeklyActivation.bound', { id: status.session.slice(-8) })}</p>}
    {status?.verifiedTarget && <p>
      {t('antigravityPoolLabel')} · {t('antigravityPool_' + status.verifiedTarget.pool)} · {status.verifiedTarget.model} / {status.verifiedTarget.effort}
    </p>}
    {status?.last && <p role="status">
      {t('weeklyActivation.' + status.last.status)}
      {status.last.recordedAt > 0 && ' · ' + new Date(status.last.recordedAt * 1000).toLocaleString()}
      {status.last.model && <span> · {status.last.model}{status.last.effort && ' / ' + status.last.effort}</span>}
    </p>}
    {retryable && (
      retryFor === retryable ? <div className="space-y-1">
        <p>{t('weeklyActivation.retryWarning')}</p>
        <button type="button" className={button} disabled={busy} onClick={() => {
          const requestId = retryFor;
          setRetryFor(null);
          void action(async () => {
            try { await invoke<WeeklyState>('retry_antigravity_weekly_activation', { requestId }); }
            finally { void editor.refresh(); }
          });
        }}>{t('weeklyActivation.retryConfirm')}</button>
      </div> : <button type="button" className={button} disabled={busy}
        onClick={() => setRetryFor(retryable)}>{t('weeklyActivation.retry')}</button>
    )}
  </section>;
}
