import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { probeDshWriter } from './published-dsh-probe-logic.mjs';

if (process.env.GITHUB_ACTIONS !== 'true' || process.env.RUNNER_ENVIRONMENT !== 'github-hosted') {
  throw new Error('This probe requires a fresh GitHub-hosted runner.');
}
const packageDir = process.argv[2];
const observeExclusive = process.argv[3] === '--observe-exclusive';
if (process.argv.length > (observeExclusive ? 4 : 3)) throw new Error('Unexpected probe arguments.');
if (!packageDir || !path.isAbsolute(packageDir) || !path.isAbsolute(process.env.LOCALAPPDATA ?? '')) {
  throw new Error('Invalid isolated probe paths.');
}
const { startBridge } = await import(pathToFileURL(path.join(packageDir, 'index.js')).href);
const connection = {
  createPeer() { return { async dispose() {} }; },
  createSharedFetchHandler() { return { async fetch() { return Response.json({}); } }; },
};
const expected = path.resolve(process.env.LOCALAPPDATA, 'CodexUsageOverlay', 'dsh-bridges');
console.log(await probeDshWriter(startBridge, connection, expected, observeExclusive));
