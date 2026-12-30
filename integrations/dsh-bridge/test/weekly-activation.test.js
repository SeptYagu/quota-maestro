import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { createWeeklyActivation, weeklyPayload } from '../weekly-activation.js';

const ACCOUNT = 'test-account';
const PROFILE = 'e'.repeat(64);
const SESSION = 'session-9e69463d-899f-43f1-a93e-5048740efc14';
const REPLACEMENT = 'session-844f0848-e948-4e4d-a997-09dcc5112303';
const REQUEST = '31dcb94a-fecb-4536-8ccc-609225a79567';
const NEXT_REQUEST = '448a68a5-1a6a-4a03-a187-125ad1678e8f';
const REPLACEMENT_REQUEST = '11615dfa-82b5-495c-8038-e8c61daf3261';
const PROVIDER = 'openai-codex';

test('weekly activation accepts an account and one fixed prompt operation', () => {
  assert.equal(weeklyPayload({ accountId: ACCOUNT, sessionId: SESSION, model: 'm', effort: 'low', requestId: REQUEST }, true), undefined);
  assert.equal(weeklyPayload({ accountId: ACCOUNT, prompt: 'hi' }, false), undefined);
  assert.equal(weeklyPayload({ accountId: ACCOUNT, model: 'm', effort: 'unknown', requestId: REQUEST }, true), undefined);
  assert.deepEqual(weeklyPayload({ accountId: ACCOUNT, model: 'm', effort: 'low', requestId: REQUEST }, true),
    { accountId: ACCOUNT, model: 'm', effort: 'low', requestId: REQUEST });
});

test('weekly catalog forwards only an explicit nonnegative 32-bit cost rank', async () => {
  const models = [0, 1, -1, 2.5, '1', 2 ** 32, undefined].map((costRank, id) => ({
    id: String(id), name: 'm', costRank, reasoning: { efforts: [{ id: 'low' }] },
  }));
  const bridge = createWeeklyActivation({
    profileId: PROFILE,
    call: async () => ({ authenticated: true, provider: PROVIDER, accounts: [{ id: ACCOUNT, active: true }] }),
    getController: () => ({ resolveAgent() {}, modelCatalog: async () => ({ groups: [{ id: PROVIDER, models }] }) }),
  });
  const result = await bridge.catalog(ACCOUNT, new AbortController().signal);
  assert.deepEqual(result.models.map(entry => entry.costRank), [0, 1, undefined, undefined, undefined, undefined, undefined]);
});

test('DSH keeps the dedicated session across restarts and replaces it when the Host archives it', async t => {
  const root = await mkdtemp(path.join(tmpdir(), 'qm-dsh-activation-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  let current;
  let created = 0;
  let prompts = 0;
  let requestedAccount = ACCOUNT;
  let requestedId = REQUEST;
  let sessionId;
  let archivedSessionIds = [];
  let archiveDuringResolution = false;
  const signal = new AbortController().signal;
  const controller = {
    modelCatalog: async () => ({ groups: [
      { id: PROVIDER, models: [{ id: 'm', name: 'Codex test', reasoning: { efforts: [{ id: 'low' }] } }] },
      { id: 'unrelated', models: [{ id: 'other', name: 'Other', reasoning: { efforts: [{ id: 'low' }] } }] },
    ] }),
    resolveAgent: async id => {
      if (archiveDuringResolution) archivedSessionIds = [id];
      return { agent: { id, model: {
        select: selected => { current = selected; },
        current: () => current,
      } } };
    },
  };
  const call = async (method, payload) => {
    switch (method) {
      case 'codex-subscription/status':
        return { authenticated: true, provider: PROVIDER, accounts: [{ id: requestedAccount, active: true }] };
      case 'session/create':
        created++;
        sessionId = created === 1 ? SESSION : REPLACEMENT;
        return { sessionId };
      case 'session/rename':
        assert.equal(payload.args.request.sessionId, sessionId);
        return {};
      case 'session/list':
        return { items: [{ sessionId, running: false }] };
      case 'session/prompt':
        prompts++;
        assert.deepEqual(current, { provider: PROVIDER, model: 'm', reasoningEffort: 'low' });
        assert.deepEqual(payload.args.request, { requestId: requestedId, sessionId,
          mode: 'queue', content: [{ type: 'text', text: 'hi' }],
        });
        return { accepted: true };
      default:
        assert.fail('Unexpected Host operation: ' + method);
    }
  };
  const options = { root, profileId: PROFILE, getController: () => controller,
    getArchivedSessionIds: () => archivedSessionIds, call, secure: async () => {} };
  const bridge = createWeeklyActivation(options);
  assert.deepEqual(await bridge.catalog(ACCOUNT, signal), {
    profileId: PROFILE, models: [{ id: 'm', label: 'Codex test', efforts: ['low'] }],
  });
  const request = { accountId: ACCOUNT, model: 'm', effort: 'low', requestId: REQUEST };
  requestedAccount = 'other';
  assert.deepEqual(await bridge.activate(request, signal), { status: 'unavailable' });
  assert.equal(created, 0);
  assert.equal(prompts, 0);
  requestedAccount = ACCOUNT;
  assert.deepEqual(await bridge.activate(request, signal), { profileId: PROFILE, sessionId: SESSION, status: 'sent' });
  const restarted = createWeeklyActivation(options);
  requestedId = NEXT_REQUEST;
  assert.deepEqual(await restarted.activate({ ...request, requestId: requestedId }, signal),
    { profileId: PROFILE, sessionId: SESSION, status: 'sent' });
  assert.equal(created, 1);
  assert.equal(prompts, 2);

  archivedSessionIds = undefined;
  assert.deepEqual(await restarted.activate(request, signal), { status: 'unavailable' });
  archivedSessionIds = [SESSION];
  requestedId = REPLACEMENT_REQUEST;
  assert.deepEqual(await restarted.activate({ ...request, requestId: requestedId }, signal),
    { profileId: PROFILE, sessionId: REPLACEMENT, status: 'sent' });
  archiveDuringResolution = true;
  assert.deepEqual(await restarted.activate(request, signal), { status: 'unavailable' });
  assert.deepEqual(await restarted.activate({ ...request, model: 'missing' }, signal), { status: 'modelUnavailable' });
  assert.equal(created, 2);
  assert.equal(prompts, 3);
});

for (const fault of ['modelCatalog', 'resolveAgent', 'rename', 'persistName']) {
  test('activation can recover across ' + fault + ' failure without a late or unnamed prompt', async t => {
    const root = await mkdtemp(path.join(tmpdir(), 'qm-dsh-prepare-'));
    t.after(() => rm(root, { recursive: true, force: true }));
    const abort = new AbortController();
    let release, start;
    const waiting = new Promise(resolve => { release = resolve; });
    const entered = new Promise(resolve => { start = resolve; });
    const request = { accountId: ACCOUNT, model: 'm', effort: 'low', requestId: REQUEST };
    let failed = false, creates = 0, renames = 0, prompts = 0, current;
    async function hang(step) {
      if (!failed && fault === step) {
        failed = true;
        start();
        await waiting;
      }
    }
    const options = {
      root, profileId: PROFILE, getArchivedSessionIds: () => [],
      getController: () => ({
        async modelCatalog() {
          await hang('modelCatalog');
          return { groups: [{ id: PROVIDER, models: [{ id: 'm', name: 'M', reasoning: { efforts: [{ id: 'low' }] } }] }] };
        },
        async resolveAgent(id) {
          await hang('resolveAgent');
          return { agent: { id, model: { select: value => { current = value; }, current: () => current } } };
        },
      }),
      async secure() {
        if (!failed && fault === 'persistName' && renames) { failed = true; throw Error('disk busy'); }
      },
      async call(method) {
        switch (method) {
          case 'codex-subscription/status': return { authenticated: true, provider: PROVIDER, accounts: [{ id: ACCOUNT, active: true }] };
          case 'session/create': creates++; return { sessionId: SESSION };
          case 'session/list': return { items: [{ sessionId: SESSION, running: false }] };
          case 'session/rename':
            renames++;
            if (!failed && fault === 'rename') { failed = true; throw Error('rename failed'); }
            return {};
          case 'session/prompt': prompts++; return { accepted: true };
          default: assert.fail('unexpected call ' + method);
        }
      },
    };
    let bridge = createWeeklyActivation(options);
    const first = bridge.activate(request, abort.signal);
    if (fault === 'modelCatalog' || fault === 'resolveAgent') {
      await entered;
      abort.abort();
      let timer;
      const deadline = new Promise(resolve => { timer = setTimeout(resolve, 1000); });
      try { assert.deepEqual(await Promise.race([first, deadline]), { status: 'unavailable' }); }
      finally { clearTimeout(timer); }
    } else {
      assert.deepEqual(await first, { status: 'unavailable' });
      bridge = createWeeklyActivation(options);
    }
    assert.equal(prompts, 0);
    assert.equal((await bridge.activate(request, new AbortController().signal)).status, 'sent');
    release();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(creates, 1);
    assert.equal(renames, fault === 'rename' || fault === 'persistName' ? 2 : 1);
    assert.equal(prompts, 1);
  });
}
