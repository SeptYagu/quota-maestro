import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { weeklyError, type WeeklyActivationEditor, type WeeklySource, type WeeklyState, type WeeklyTarget } from '../hooks/useWeeklyActivationEditor';

interface Model {
  id: string;
  label: string;
  efforts: string[];
  availability?: 'available' | 'otherPool' | 'unverified';
  fixedEffort?: boolean;
}

import { type CatalogState, WorkspaceCatalogView } from './WorkspaceSessions';

const emptyTarget: WeeklyTarget = { workspace: '', session: '', message: '', effort: '' };
const field = 'rounded border border-slate-300 px-2 py-1 dark:border-slate-600 dark:bg-slate-800';
const button = field + ' disabled:opacity-50';
const label = 'flex flex-col gap-1';

export function WeeklyActivation({ provider, editor, workspaces, modelScope, catalogAllowed, autoCatalog, execution }: {
  provider: WeeklySource; editor: WeeklyActivationEditor; workspaces: CatalogState;
  modelScope: string; catalogAllowed: boolean; autoCatalog: boolean;
  execution: 'saved' | 'waitingReading' | 'monitorOff' | 'liveOff';
}) {
  const { t, i18n } = useTranslation();
  const { status, draft, edit, flush, pending, readError, writeError } = editor;
  const [catalog, setCatalog] = useState<{ models: Model[] | null; loading: boolean; error: string | null; scope: string }>({
    models: null, loading: false, error: null, scope: modelScope,
  });
  const catalogRequest = useRef(0);
  const catalogRequested = useRef(false);
  const loadModels = useCallback(async () => {
    if (!catalogAllowed) return;
    const request = ++catalogRequest.current;
    catalogRequested.current = true;
    setCatalog(previous => ({ scope: modelScope, loading: true, error: null,
      models: previous.scope === modelScope ? previous.models : null }));
    try {
      const models = await invoke<Model[]>('weekly_activation_models', { provider });
      if (!Array.isArray(models)) throw 'catalogUnavailable';
      if (request === catalogRequest.current) setCatalog({ models, scope: modelScope, loading: false, error: null });
    } catch (failure) {
      if (request === catalogRequest.current) setCatalog(previous => ({
        ...previous, loading: false, error: failure === 'cliUnavailable' ? failure : 'catalogUnavailable',
      }));
    }
  }, [provider, modelScope, catalogAllowed]);
  useEffect(() => {
    // DSH catalogs are requested explicitly. Revalidate an open catalog on
    // reconnect without starting new requests just by visiting the settings.
    if (catalogAllowed && autoCatalog && (provider !== 'dsh' || catalogRequested.current)) void loadModels();
    else setCatalog(previous => !catalogAllowed || previous.scope !== modelScope
      ? { scope: modelScope, loading: false, error: null, models: null }
      : previous.loading ? { ...previous, loading: false } : previous);
    return () => { catalogRequest.current++; };
  }, [loadModels, catalogAllowed, autoCatalog, modelScope, provider]);
  const models = catalogAllowed && catalog.scope === modelScope ? catalog.models : null;
  const stale = !catalogAllowed || catalog.scope !== modelScope || !!catalog.error;
  const [retryError, setRetryError] = useState<{ requestId: string; code: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [retryFor, setRetryFor] = useState<string | null>(null);
  const composing = useRef(false);
  const antigravity = provider === 'antigravity';
  const uncertain = antigravity && !pending && execution !== 'monitorOff' && execution !== 'liveOff'
    && status?.preferences.enabled && status.last?.status === 'unknown'
    ? status.last.requestId : null;
  const unsubmitted = antigravity && !pending && execution !== 'monitorOff' && execution !== 'liveOff'
    && status?.preferences.enabled && status.retryMatches && status.last
    && ['unavailable', 'modelUnavailable'].includes(status.last.status) ? status.last.requestId : null;
  const retryId = uncertain ?? unsubmitted;
  const error = uncertain && !status?.retryMatches ? 'retryChanged'
    : retryError?.requestId === retryId ? retryError.code : null;
  const retryable = error === 'retryChanged' ? null : retryId;
  useEffect(() => { setRetryFor(null); }, [retryable]);

  async function retry(requestId: string) {
    setBusy(true);
    setRetryError(null);
    try {
      await invoke<WeeklyState>('retry_antigravity_weekly_activation', { requestId });
    } catch (failure) {
      setRetryError({ requestId, code: weeklyError(failure) });
    } finally {
      void editor.refresh();
      setBusy(false);
    }
  }

  if (!draft) {
    return readError ? <p role="alert" className="text-xs">{t('weeklyActivation.storageUnavailable')}</p> : null;
  }

  const target = draft.target ?? emptyTarget;
  const sessions = workspaces.catalog?.groups.flatMap(group => group.sessions)
    .filter(session => session.targetWorkspace && session.targetWorkspace === target.workspace) ?? [];
  const selected = models?.find(model => model.id === draft.model);
  const available = (model: Model) => !antigravity || model.availability === 'available';
  const canSetEffort = selected && available(selected) && !selected.fixedEffort && !catalog.loading && !stale;
  const patchTarget = (patch: Partial<WeeklyTarget>, timing?: 'now' | 'debounce' | 'compose') =>
    edit(value => ({ ...value, target: { ...(value.target ?? emptyTarget), ...patch } }), timing);
  const targetReady = !!target.workspace && !!target.session && !!target.message.trim();

  return <section className="space-y-2 text-xs" aria-label={t('weeklyActivation.title')}>
    <p className="text-slate-600 dark:text-slate-300">{t('weeklyActivation.experimental')}</p>
    <label className="flex items-center justify-between">
      {t('weeklyActivation.enabled')}
      <input type="checkbox" checked={draft.enabled} disabled={antigravity && !draft.enabled && !targetReady}
        onChange={event => {
          const enabled = event.target.checked;
          edit(value => ({ ...value, enabled }));
        }} />
    </label>
    {!pending && !readError && status?.preferences.enabled && <p role="status">{t(`weeklyActivation.${execution}`)}</p>}
    <p className="text-slate-600 dark:text-slate-300">
      {t(antigravity ? 'weeklyActivation.antigravityHint' : 'weeklyActivation.codexHint')}
    </p>
    <div className="flex flex-wrap items-end gap-2">
      <label className={label}>
        {t('weeklyActivation.model')}
        <select className={field} value={draft.model} disabled={editor.modelDisabled}
          onChange={event => {
            const model = event.target.value;
            if (model && (stale || catalog.loading || !models?.some(item => item.id === model && available(item)))) return;
            edit(value => ({ ...value, model, target: value.target && { ...value.target, effort: '' } }), 'now', !antigravity);
          }}>
          <option value="">{t('weeklyActivation.automatic')}</option>
          {draft.model && !selected && <option value={draft.model} disabled>{draft.model}</option>}
          {models?.map(model => <option key={model.id} value={model.id}
            disabled={stale || catalog.loading || !available(model)}>
            {model.label}{antigravity && ` · ${t(`weeklyActivation.catalog_${model.availability ?? 'unverified'}`)}`}
            {model.fixedEffort && ` · ${t('weeklyActivation.fixedEffort')}`}
          </option>)}
        </select>
      </label>
      <button type="button" className={button} disabled={!catalogAllowed || catalog.loading} onClick={() => void loadModels()}>
        {t(catalog.loading ? 'weeklyActivation.loadingModels' : 'weeklyActivation.loadModels')}
      </button>
    </div>
    {catalog.error && <p role="alert">{t(`weeklyActivation.${catalog.error}`)} {models && t('weeklyActivation.staleModels')}</p>}
    {!catalog.loading && !stale && models?.length === 0 && <p role="status">{t('weeklyActivation.noModels')}</p>}
    {!catalog.loading && !stale && antigravity && !!models?.length && !models.some(available) && <p role="status">{t('weeklyActivation.noPoolModels')}</p>}
    {antigravity && <>
      <WorkspaceCatalogView provider="antigravity" state={workspaces} selectedWorkspace={target.workspace}
        selectWorkspace={workspace => edit(value => workspace === value.target?.workspace ? value : ({
          ...value, enabled: false, target: { ...(value.target ?? emptyTarget), workspace, session: '' },
        }))} />
      {target.workspace && <p dir="auto" className="break-all font-mono">{target.workspace}</p>}
      <label className={label}>
        {t('weeklyActivation.session')}
        <select className={field} value={target.session}
          onChange={event => {
            const session = event.target.value;
            edit(value => ({ ...value, enabled: !!session && value.enabled, target: { ...(value.target ?? emptyTarget), session } }));
          }}>
          <option value="">{t('weeklyActivation.chooseSession')}</option>
          {target.session && !sessions.some(session => session.threadId === target.session) &&
            <option value={target.session}>{target.session.slice(-8)}</option>}
          {sessions.map(session => <option key={session.threadId} value={session.threadId}>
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
        <select className={field} value={target.effort} disabled={!canSetEffort}
          onChange={event => patchTarget({ effort: event.target.value })}>
          <option value="">{t(selected?.fixedEffort ? 'weeklyActivation.fixedEffort' : 'weeklyActivation.lowest')}</option>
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
    {status?.verifiedTarget && !pending && <p className="break-words">
      {status.accountTag && <span>{t('weeklyActivation.accountTag', {id: status.accountTag})} · </span>}
      {t('antigravityPoolLabel')} · {t('antigravityPool_' + status.verifiedTarget.pool)} · {status.verifiedTarget.model} / {status.verifiedTarget.effort}
    </p>}
    {status?.last && <p role="status">
      {t('weeklyActivation.' + status.last.status)}
      {antigravity && <span> · {status.last.targetHint ?? t('weeklyActivation.unknownTarget')}</span>}
      {status.last.detectedAt && <span className="block">{t('weeklyActivation.detectedAt', {
        time: new Date(status.last.detectedAt * 1000).toLocaleString(i18n.resolvedLanguage)
      })}</span>}
      {status.last.recordedAt > 0 && <span className="block">{t('weeklyActivation.recordedAt', {
        time: new Date(status.last.recordedAt * 1000).toLocaleString(i18n.resolvedLanguage)
      })}</span>}
      {status.last.model && <span className="block">{status.last.model}{status.last.effort && ' / ' + status.last.effort}</span>}
    </p>}
    {retryable && (
      unsubmitted ? <button type="button" className={button} disabled={busy}
        onClick={() => { void retry(unsubmitted); }}>{t('weeklyActivation.retryUnsent')}</button>
      : retryFor === retryable ? <div className="space-y-1">
        <p>{t('weeklyActivation.retryWarning')}</p>
        <button type="button" className={button} disabled={busy} onClick={() => {
          const requestId = retryFor;
          setRetryFor(null);
          void retry(requestId);
        }}>{t('weeklyActivation.retryConfirm')}</button>
      </div> : <button type="button" className={button} disabled={busy}
        onClick={() => setRetryFor(retryable)}>{t('weeklyActivation.retry')}</button>
    )}
  </section>;
}
