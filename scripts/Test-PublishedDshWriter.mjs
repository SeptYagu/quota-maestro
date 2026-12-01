import { stat } from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

if (process.env.GITHUB_ACTIONS !== 'true' || process.env.RUNNER_ENVIRONMENT !== 'github-hosted') {
  throw new Error('This probe requires a fresh GitHub-hosted runner.');
}
const packageDir = process.argv[2];
if (!packageDir || !path.isAbsolute(packageDir) || !path.isAbsolute(process.env.LOCALAPPDATA ?? '')) {
  throw new Error('Invalid isolated probe paths.');
}
const { startBridge } = await import(pathToFileURL(path.join(packageDir, 'index.js')).href);
const connection = {
  createPeer() { return { async dispose() {} }; },
  createSharedFetchHandler() { return { async fetch() { return Response.json({}); } }; },
};
let bridge;
try {
  bridge = await startBridge({ connection, profileLabel: 'Synthetic probe' });
  const expected = path.resolve(process.env.LOCALAPPDATA, 'CodexUsageOverlay', 'dsh-bridges');
  if (path.resolve(path.dirname(bridge.recordPath)).toLowerCase() !== expected.toLowerCase()) {
    throw new Error('Unexpected DSH discovery directory.');
  }
  if (!(await stat(bridge.recordPath)).isFile()) throw new Error('DSH record was not written.');
  console.log('PASS: historical DSH companion wrote a discovery record in the old root');
} finally {
  if (bridge) await bridge.dispose();
}
