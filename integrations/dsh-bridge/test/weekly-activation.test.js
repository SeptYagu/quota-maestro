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
