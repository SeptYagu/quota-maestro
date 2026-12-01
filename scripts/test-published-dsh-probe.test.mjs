import test from 'node:test';
import assert from 'node:assert/strict';
import * as fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { probeDshWriter } from './published-dsh-probe-logic.mjs';

test('a successful fixture is checked and disposed for either observation mode', async () => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'qm-dsh-probe-'));
  const record = path.join(root, 'record.json');
  await fs.writeFile(record, '{}', { flag: 'wx' });
  let disposed = 0;
  const start = async () => ({ recordPath: record, async dispose() { disposed += 1; } });
  try {
    assert.match(await probeDshWriter(start, {}, root, true), /^OBSERVED:.*wrote/);
    assert.match(await probeDshWriter(start, {}, root, false), /^PASS:/);
    assert.equal(disposed, 2);
    await assert.rejects(probeDshWriter(start, {}, path.join(root, 'other'), true), /Unexpected/);
    assert.equal(disposed, 3);
  } finally {
    await fs.unlink(record);
    await fs.rmdir(root);
  }
});

test('a failed start is only an observation, while an unlocked control must succeed', async () => {
  const start = async () => { throw new Error('private fixture failure'); };
  const observed = await probeDshWriter(start, {}, os.tmpdir(), true);
  assert.match(observed, /^OBSERVED:.*partial writes are not ruled out/);
  assert.doesNotMatch(observed, /private fixture failure/);
  await assert.rejects(probeDshWriter(start, {}, os.tmpdir(), false), /could not start/);
});
