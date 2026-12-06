import assert from 'node:assert/strict';
import { mkdtemp } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { createWeeklyActivation, weeklyPayload } from '../weekly-activation.js';

const ACCOUNT = 'test-account';
const PROFILE = 'e'.repeat(64);
const SESSION = 'session-9e69463d-899f-43f1-a93e-5048740efc14';
const REQUEST = '31dcb94a-fecb-4536-8ccc-609225a79567';
const PROVIDER = 'openai-codex';

test('weekly activation accepts an account and one fixed prompt operation', () => {
  assert.equal(weeklyPayload({ accountId: ACCOUNT, sessionId: SESSION, model: 'm', effort: 'low', requestId: REQUEST }, true), undefined);
  assert.equal(weeklyPayload({ accountId: ACCOUNT, prompt: 'hi' }, false), undefined);
  assert.equal(weeklyPayload({ accountId: ACCOUNT, model: 'm', effort: 'unknown', requestId: REQUEST }, true), undefined);
  assert.deepEqual(weeklyPayload({ accountId: ACCOUNT, model: 'm', effort: 'low', requestId: REQUEST }, true),
    { accountId: ACCOUNT, model: 'm', effort: 'low', requestId: REQUEST });
});

test('DSH keeps the dedicated session across bridge restarts and selects the model only inside it', async () => {
  const root = await mkdtemp(path.join(tmpdir(), 'qm-dsh-activation-'));
  let current;
  let created = 0;
  let prompts = 0;
  let requestedAccount = ACCOUNT;
  const signal = new AbortController().signal;
  const controller = {
    modelCatalog: async () => ({ groups: [
      { id: PROVIDER, models: [{ id: 'm', name: 'Codex test', reasoning: { efforts: [{ id: 'low' }] } }] },
      { id: 'unrelated', models: [{ id: 'other', name: 'Other', reasoning: { efforts: [{ id: 'low' }] } }] },
    ] }),
    resolveAgent: async id => ({ agent: { id, model: {
      select: selected => { current = selected; },
      current: () => current,
    } } }),
  };
  const call = async (method, payload) => {
    switch (method) {
      case 'codex-subscription/status':
        return { authenticated: true, provider: PROVIDER, accounts: [{ id: requestedAccount, active: true }] };
      case 'session/create':
        created++;
        return { sessionId: SESSION };
      case 'session/rename':
        assert.equal(payload.args.request.sessionId, SESSION);
        return {};
      case 'session/list':
        return { items: [{ sessionId: SESSION, running: false }] };
      case 'session/prompt':
        prompts++;
        assert.deepEqual(current, { provider: PROVIDER, model: 'm', reasoningEffort: 'low' });
        assert.deepEqual(payload.args.request, { requestId: REQUEST, sessionId: SESSION,
          mode: 'queue', content: [{ type: 'text', text: 'hi' }],
        });
        return { accepted: true };
      default:
        assert.fail('Unexpected Host operation: ' + method);
    }
  };
  const options = { root, profileId: PROFILE, getController: () => controller, call, secure: async () => {} };
  const bridge = createWeeklyActivation(options);
  assert.deepEqual(await bridge.catalog(ACCOUNT, signal), {
    profileId: PROFILE, models: [{ id: 'm', label: 'Codex test', efforts: ['low'] }],
  });
  const request = { accountId: ACCOUNT, model: 'm', effort: 'low', requestId: REQUEST };
  assert.deepEqual(await bridge.activate(request, signal), { profileId: PROFILE, sessionId: SESSION, status: 'sent' });
  const restarted = createWeeklyActivation(options);
  assert.deepEqual(await restarted.activate(request, signal), { profileId: PROFILE, sessionId: SESSION, status: 'sent' });
  requestedAccount = 'other';
  assert.deepEqual(await restarted.activate(request, signal), { status: 'modelUnavailable' });
  assert.equal(created, 1);
  assert.equal(prompts, 2);
});
