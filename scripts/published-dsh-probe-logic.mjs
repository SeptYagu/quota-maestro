import { stat } from 'node:fs/promises';
import path from 'node:path';

// Diagnostic only: a failed start is an observation, never proof of a barrier.
export async function probeDshWriter(startBridge, connection, expectedDirectory, observeExclusive) {
  let bridge;
  try {
    try {
      bridge = await startBridge({ connection, profileLabel: 'Synthetic probe' });
    } catch {
      if (!observeExclusive) throw new Error('Historical DSH companion could not start on the fixture.');
      return 'OBSERVED: historical DSH companion startup failed under the exclusive old-root handle; partial writes are not ruled out';
    }
    if (path.resolve(path.dirname(bridge.recordPath)).toLowerCase() !== path.resolve(expectedDirectory).toLowerCase()) {
      throw new Error('Unexpected DSH discovery directory.');
    }
    if (!(await stat(bridge.recordPath)).isFile()) throw new Error('DSH record was not written.');
    return observeExclusive
      ? 'OBSERVED: historical DSH companion wrote a discovery record under the exclusive old-root handle'
      : 'PASS: historical DSH companion wrote a discovery record in the old root';
  } finally {
    if (bridge) await bridge.dispose();
  }
}
