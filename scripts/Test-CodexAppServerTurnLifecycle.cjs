// Exercise the installed Codex App Server with an isolated profile and loopback model.
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once, EventEmitter } = require('node:events');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { createInterface } = require('node:readline');

const cli = process.argv[2];
if (!cli || !path.isAbsolute(cli) || !fs.statSync(cli, { throwIfNoEntry: false })?.isFile()) {
    console.error('Usage: node scripts/Test-CodexAppServerTurnLifecycle.cjs <absolute Codex executable path>');
    process.exit(1);
}
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'quota-maestro-turn-lifecycle-'));
const cwd = path.join(root, 'workspace');
const home = path.join(root, 'codex-home');
for (const directory of [cwd, home, path.join(root, 'appdata'), path.join(root, 'localappdata')]) {
    fs.mkdirSync(directory);
}
const requests = [];
const events = [];
const observed = new EventEmitter();
let allowCompletion = false;
function sse(response, type, payload) {
    response.write('event: ' + type + '\ndata: ' + JSON.stringify({ type, ...payload }) + '\n\n');
}
const server = http.createServer(async (request, response) => {
    if (request.method === 'GET' && request.url === '/v1/models') {
        response.writeHead(200, { 'content-type': 'application/json' });
        response.end(JSON.stringify({ object: 'list', data: [{ id: 'fixture-model', object: 'model' }] }));
        return;
    }
    if (request.method !== 'POST' || request.url !== '/v1/responses') {
        response.writeHead(404).end();
        return;
    }
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks).toString());
    requests.push({ model: body.model, effort: body.reasoning?.effort, input: body.input });
    const id = 'local-response-' + requests.length;
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    sse(response, 'response.created', { response: { id } });
    observed.emit('update');
    if (!allowCompletion) return;
    sse(response, 'response.output_item.done', { item: {
        type: 'message', role: 'assistant', id: 'local-assistant',
        content: [{ type: 'output_text', text: 'mock completed' }]
    } });
    sse(response, 'response.completed', { response: { id, usage: {
        input_tokens: 0, input_tokens_details: null, output_tokens: 0,
        output_tokens_details: null, total_tokens: 0
    } } });
    response.end();
});
server.on('connect', (_request, socket) => socket.destroy());

function until(predicate, label, timeoutMs = 12000) {
    return new Promise((resolve, reject) => {
        const settle = () => {
            const found = predicate();
            if (!found) return;
            clearTimeout(timer);
            observed.off('update', settle);
            resolve(found);
        };
        const timer = setTimeout(() => {
            observed.off('update', settle);
            reject(new Error(label + ' did not arrive'));
        }, timeoutMs);
        observed.on('update', settle);
        settle();
    });
}

async function main() {
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const base = 'http://127.0.0.1:' + server.address().port;
    fs.writeFileSync(path.join(home, 'config.toml'), [
        'model = "fixture-model"', 'approval_policy = "never"', 'sandbox_mode = "read-only"',
        'model_provider = "local_fixture"', 'web_search = "disabled"', '',
        '[model_providers.local_fixture]', 'name = "Loopback fixture"',
        'base_url = "' + base + '/v1"', 'wire_api = "responses"',
        'request_max_retries = 0', 'stream_max_retries = 0', ''
    ].join('\n'));
    const env = {};
    for (const name of ['Path', 'SystemRoot', 'windir', 'ComSpec', 'PATHEXT', 'TEMP', 'TMP', 'SystemDrive']) {
        if (process.env[name]) env[name] = process.env[name];
    }
    Object.assign(env, {
        CODEX_HOME: home, CODEX_APP_SERVER_DISABLE_MANAGED_CONFIG: '1',
        USERPROFILE: root, APPDATA: path.join(root, 'appdata'), LOCALAPPDATA: path.join(root, 'localappdata'),
        HTTP_PROXY: base, HTTPS_PROXY: base, ALL_PROXY: base, NO_PROXY: '127.0.0.1,localhost',
        OTEL_SDK_DISABLED: 'true', RUST_LOG: 'warn',
    });
    const child = spawn(cli, ['app-server', '--stdio'], { cwd, env, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
    const lines = createInterface({ input: child.stdout });
    const childErrors = [];
    child.once('error', error => childErrors.push(error.message));
    child.stderr.on('data', data => childErrors.push(data.toString()));
    lines.on('line', line => {
        try {
            events.push(JSON.parse(line));
        } catch {
            return;
        }
        observed.emit('update');
    });
    const send = (value) => child.stdin.write(JSON.stringify(value) + '\n');
    let requestId = 0;
    const rpc = async (method, params, expectedError = false) => {
        const id = ++requestId;
        send({ id, method, params });
        const reply = await until(() => events.find(e => e.id === id && ('result' in e || 'error' in e)), method);
        if (expectedError) {
            assert.ok(reply.error, method + ' was expected to be rejected');
            return reply.error;
        }
        if (reply.error) throw new Error(method + ': ' + JSON.stringify(reply.error));
        return reply.result;
    };
    try {
        await rpc('initialize', { clientInfo: { name: 'quota-maestro-loopback', title: 'QuotaMaestro loopback', version: '0.0.0' } });
        send({ method: 'initialized', params: {} });
        const { thread } = await rpc('thread/start', { ephemeral: true, cwd, sandbox: 'read-only', approvalPolicy: 'never' });
        assert.ok(thread.ephemeral && thread.id);
        const threadId = thread.id;
        const notification = (method, turnId, status) => until(() => events.find(e =>
            e.method === method && e.params?.threadId === threadId &&
            e.params?.turn?.id === turnId && (!status || e.params.turn.status === status)
        ), method + ' ' + (status || ''));
        const status = async () => (await rpc('thread/read', { threadId, includeTurns: false })).thread.status.type;
        const start = (text) => rpc('turn/start', { threadId, input: [{ type: 'text', text }] });
        const first = await start('isolated first turn');
        await notification('turn/started', first.turn.id);
        await until(() => requests.length === 1, 'first loopback request');
        assert.equal(await status(), 'active');
        await rpc('turn/interrupt', { threadId, turnId: first.turn.id });
        await notification('turn/completed', first.turn.id, 'interrupted');
        assert.equal(await status(), 'idle');
        await rpc('turn/interrupt', { threadId, turnId: first.turn.id }, true);
        allowCompletion = true;
        const secondModel = 'gpt-5.4-mini';
        const secondEffort = 'low';
        const secondPrompt = '/fixture-literal';
        const second = await rpc('turn/start', {
            threadId,
            input: [{ type: 'text', text: secondPrompt }],
            model: secondModel,
            effort: secondEffort,
        });
        assert.notEqual(second.turn.id, first.turn.id);
        await notification('turn/started', second.turn.id);
        await notification('turn/completed', second.turn.id, 'completed');
        assert.equal(await status(), 'idle');
        assert.equal(requests.length, 2);
        assert.equal(requests[0].model, 'fixture-model');
        assert.equal(requests[1].model, secondModel);
        assert.equal(requests[1].effort, secondEffort);
        assert.ok(requests[1].input.some(item =>
            item.type === 'message' && item.role === 'user' &&
            item.content.some(part => part.type === 'input_text' && part.text === secondPrompt)
        ), 'provider did not receive the exact user text');
        const proof = {
            isolated: true, usedProvider: 'local_fixture', providerRequests: requests.length,
            firstTurn: 'interrupted', secondTurn: 'completed', oldTurnRejectedWhileIdle: true,
            sameThread: true, distinctTurns: true, returnedIdle: true,
            modelOverrideHonored: true, effortOverrideHonored: true, literalUserTextHonored: true
        };
        fs.writeFileSync(path.join(root, 'proof.json'), JSON.stringify(proof, null, 2));
        console.log(JSON.stringify(proof));
        console.log('Sanitized evidence: ' + path.join(root, 'proof.json'));
    } catch (error) {
        console.error(error.message);
        console.error('Observed events: ' + JSON.stringify(events.filter(e => e.method).map(e => ({
            method: e.method, status: e.params?.turn?.status || e.params?.status?.type
        }))));
        console.error('Local provider requests: ' + requests.length);
        console.error(childErrors.join('').slice(-2500));
        process.exitCode = 1;
    } finally {
        lines.close();
        child.stdin.end();
        const timer = setTimeout(() => child.kill(), 1200);
        timer.unref();
    }
}
main().catch(error => { console.error(error); process.exitCode = 1; }).finally(() => {
    server.closeAllConnections();
    server.close();
});
