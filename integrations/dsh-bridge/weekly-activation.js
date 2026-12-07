import { createHash, randomUUID } from 'node:crypto';
import * as fs from 'node:fs/promises';
import path from 'node:path';
import { assertSafeDirectory } from './file-security.js';

const PROVIDER = 'openai-codex';
const TITLE = 'DSH Codex 周额度激活';
const SESSION = /^(?:session-)?[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const EFFORTS = new Set(['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra']);

const field = (item, max) => typeof item === 'string' && item.length > 0 && item.length <= max &&
  !/[\x00-\x1f\x7f]/u.test(item);
const incomplete = (status = 'unavailable') => ({ status });

export function weeklyPayload(payload, activate) {
  if (typeof payload !== 'object' || payload === null || Array.isArray(payload)) return;
  const names = activate ? ['accountId', 'requestId', 'model', 'effort'] : ['accountId'];
  if (Object.keys(payload).length !== names.length || !names.every(key => Object.hasOwn(payload, key)) ||
      !field(payload.accountId, 256)) return;
  if (activate && (typeof payload.requestId !== 'string' || !SESSION.test(payload.requestId) || payload.requestId.startsWith('session-') ||
      !field(payload.model, 200) || !EFFORTS.has(payload.effort))) return;
  return Object.fromEntries(names.map(key => [key, payload[key]]));
}

function activeAccount(value, requested) {
  if (value?.authenticated !== true || value.provider !== PROVIDER ||
      !Array.isArray(value.accounts) || value.accounts.length > 256) return false;
  const active = value.accounts.filter(account => account.active === true);
  return active.length === 1 && active[0].id === requested;
}

async function readBinding(filename) {
  try {
    const stat = await fs.lstat(filename);
    if (!stat.isFile() || stat.isSymbolicLink() || stat.size > 1024) throw new Error('Invalid activation binding');
    const value = JSON.parse(await fs.readFile(filename, 'utf8'));
    if (!SESSION.test(value.sessionId)) throw new Error('Invalid activation session');
    return value.sessionId;
  } catch (error) {
    if (error.code === 'ENOENT') return undefined;
    throw error;
  }
}

async function writeBinding(filename, sessionId, secure, signal) {
  const tmp = filename + '.' + randomUUID();
  try {
    await fs.writeFile(tmp, JSON.stringify({ sessionId }), { flag: 'wx', mode: 0o600 });
    await secure(tmp, 'file', signal);
    signal.throwIfAborted();
    await fs.rename(tmp, filename);
  } finally {
    await fs.unlink(tmp).catch(() => {});
  }
}

export function createWeeklyActivation({ root, profileId, getController, getArchivedSessionIds, call, secure }) {
  const running = new Set();
  async function catalog(accountId, signal) {
    const controller = getController?.();
    if (!profileId || !controller || typeof controller.resolveAgent !== 'function' ||
        typeof controller.modelCatalog !== 'function') return undefined;
    const status = await call('codex-subscription/status', {}, signal);
    if (!activeAccount(status, accountId)) return undefined;
    const catalog = await controller.modelCatalog();
    const group = catalog.groups?.find(group => group.id === PROVIDER);
    const models = (group?.models ?? []).slice(0, 100).flatMap(model => {
      const efforts = model.reasoning?.efforts?.map(effort => effort.id).filter(id => EFFORTS.has(id)) ?? [];
      return field(model.id, 200) && field(model.name, 200) && efforts.length ?
        [{ id: model.id, label: model.name, efforts }] : [];
    });
    return { profileId, models };
  }

  async function activate({ accountId, requestId, model, effort }, signal) {
    if (!profileId || running.has(accountId)) return incomplete();
    running.add(accountId);
    let submitted = false;
    try {
      const available = await catalog(accountId, signal);
      if (!available) return incomplete();
      if (!available.models.some(item => item.id === model && item.efforts.includes(effort))) {
        return incomplete('modelUnavailable');
      }

      await assertSafeDirectory(root);
      const key = createHash('sha256').update(accountId).digest('hex');
      const file = path.join(root, 'weekly-' + profileId + '-' + key + '.json');
      const archivedSessionIds = getArchivedSessionIds?.();
      if (!Array.isArray(archivedSessionIds)) return incomplete();
      let sessionId = await readBinding(file);
      if (sessionId !== undefined && archivedSessionIds.includes(sessionId)) {
        sessionId = undefined;
      } else if (sessionId !== undefined) {
        const listed = await call('session/list', { args: { _request: {} } }, signal);
        if (!Array.isArray(listed?.items)) return incomplete();
        const existing = listed.items.filter(item => item.sessionId === sessionId);
        if (existing.length > 1) return incomplete();
        if (!existing.length || existing[0].archived === true || existing[0].projections?.archived === true) {
          sessionId = undefined;
        } else if (existing[0].running !== false || existing[0].origin === 'subagent' ||
                   existing[0].parentSessionId) {
          return incomplete();
        }
      }
      if (sessionId === undefined) {
        const created = await call('session/create', { args: { request: {} } }, signal);
        if (typeof created?.sessionId !== 'string' || !SESSION.test(created.sessionId)) return incomplete();
        sessionId = created.sessionId;
        await writeBinding(file, sessionId, secure, signal);
        await call('session/rename', { args: { request: { sessionId, title: TITLE } } }, signal);
      }

      const controller = getController?.();
      const resolved = await controller?.resolveAgent(sessionId);
      if (resolved?.agent?.id !== sessionId) return incomplete();
      const selected = { provider: PROVIDER, model, reasoningEffort: effort };
      const status = await call('codex-subscription/status', {}, signal);
      if (!activeAccount(status, accountId)) return incomplete();
      const currentArchives = getArchivedSessionIds?.();
      if (!Array.isArray(currentArchives) || currentArchives.includes(sessionId)) return incomplete();
      signal.throwIfAborted();
      resolved.agent.model.select(selected);
      const actual = resolved.agent.model.current();
      if (actual?.provider !== PROVIDER || actual.model !== model || actual.reasoningEffort !== effort) {
        return incomplete('modelUnavailable');
      }
      signal.throwIfAborted();
      submitted = true;
      const receipt = await call('session/prompt', {
        args: { request: { requestId, sessionId, mode: 'queue', content: [{ type: 'text', text: 'hi' }] } },
      }, signal);
      return { status: receipt?.accepted === true ? 'sent' : 'unknown', profileId, sessionId };
    } catch {
      return incomplete(submitted ? 'unknown' : 'unavailable');
    } finally {
      running.delete(accountId);
    }
  }

  return { catalog, activate };
}
