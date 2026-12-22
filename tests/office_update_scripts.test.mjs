import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { posix } from 'node:path';
import vm from 'node:vm';

const root = new URL('../crates/henia-core/src/', import.meta.url);
const connectSource = readFileSync(new URL('space_connect.js', root), 'utf8');
const stageSource = readFileSync(new URL('space_update.js', root), 'utf8');
const origin = 'https://workspace.example.test';
const key = 'A'.repeat(64);
const rustSource = readFileSync(new URL('space_runtime.rs', root), 'utf8');
function pythonEnvelope(name, values) {
  const body = rustSource.slice(rustSource.indexOf(`fn ${name}(`));
  const literal = body.match(/format!\("((?:[^"\\]|\\.)*)"/)[1];
  const template = JSON.parse(`"${literal}"`);
  let index = 0;
  const result = template.replace(/\{\{|\}\}|\{\}/g, value => value === '{{' ? '{' : value === '}}' ? '}' : values[index++]);
  assert.equal(index, values.length);
  return result;
}
const modules = () => ['space_service.py', 'office_update.py', 'space_update.py'].map(file => JSON.stringify(readFileSync(new URL(file, root), 'utf8')));
const descriptor = { schema: 1, manifest_sha256: 'a'.repeat(64), asset_sha256: 'b'.repeat(64), asset_size: 134217728,
  files: Object.fromEntries(['henia-core', 'office_server.py', 'office_bridge.py'].map(name => [name, { sha256: 'c'.repeat(64), size: 134217728 }])),
  compatibility: { schema_policy: 'unchanged', allowed_old_core_sha256: Array(32).fill('d'.repeat(64)) } };
function harness({ healthy = false, updateReady = false, startup = { state: 'started' }, stage = false, heldCreate = false, heldTerminal = false, controlledClock = false, restart = null } = {}) {
  const projects = [{ id: 5, name: 'user-project' }], calls = [], python = [], timers = new Set();
  let serial = 0, createdName, state = healthy, socket, releaseCreate, clock = 0;
  const scope = {
    window: {}, location: { origin, protocol: 'https:', host: 'workspace.example.test' }, URL, TextEncoder, TextDecoder, Uint8Array, ArrayBuffer,
    btoa: value => Buffer.from(value, 'binary').toString('base64'), atob: value => Buffer.from(value, 'base64').toString('binary'),
    performance: stage || controlledClock ? { now: () => clock } : performance, AbortSignal,
    setTimeout(fn, ms) { const timer = setTimeout(fn, ms); timers.add(timer); return timer; },
    clearTimeout(timer) { clearTimeout(timer); timers.delete(timer); },
    crypto: { randomUUID: () => `${String(++serial).padStart(8, '0')}-1234-4234-8234-123456789012`, subtle: {
      generateKey: async () => ({ publicKey: {}, privateKey: {} }), exportKey: async () => new Uint8Array([1, 2]), decrypt: async () => new TextEncoder().encode(key),
    } },
    fetch: async (url, options = {}) => {
      const path = String(url), method = options.method ?? 'GET'; calls.push({ method, path });
      if (path === '/api/stands') return { ok: true, status: 200, json: async () => [{ cport: 41871, url: 'https://office.example.test' }] };
      if (path.endsWith('/health')) return { ok: state, status: state ? 200 : 502, json: async () => ({ service: 'henia-office', protected: true, version: 1 }) };
      if (path === '/api/projects' && method === 'GET') return { ok: true, status: 200, json: async () => projects.map(row => ({ ...row })) };
      if (path === '/api/projects' && method === 'POST') {
        if (heldCreate) await new Promise(resolve => { releaseCreate = resolve; });
        createdName = JSON.parse(options.body).name; const row = { id: 12, name: createdName }; projects.push(row);
        return { ok: true, status: 200, json: async () => row };
      }
      if (method === 'DELETE' && path === '/api/projects/12?files=1') { projects.splice(projects.findIndex(row => row.id === 12), 1); return { ok: true, status: 204 }; }
      throw Error('Unexpected fixture request.');
    },
    WebSocket: class {
      constructor() { socket = this; if (!heldTerminal) queueMicrotask(() => this.onmessage?.({ data: 'own shell prompt' })); }
      send(bytes) {
        const command = new TextDecoder().decode(bytes);
        assert.ok(command.startsWith(" node -e '")); assert.ok(command.endsWith("'\r"));
        const program = command.slice(10, -2).replaceAll("'\\''", "'");
        vm.runInNewContext(program, {
          Buffer, process: { env: { TMUX_PANE: '%2' }, exitCode: 0 },
          require(name) {
            if (name === 'node:path') return posix;
            if (name === 'node:os') return { homedir: () => '/home/dev' };
            if (name === 'node:fs') return { readFileSync: path => { assert.equal(path, '/home/dev/.cache/henia-office/connection-key'); return key; } };
            if (name === 'node:crypto') return { constants: { RSA_PKCS1_OAEP_PADDING: 4 }, publicEncrypt: () => Buffer.from('synthetic-cipher') };
            if (name === 'node:child_process') return {
              execFileSync(file, args) { assert.equal(file, 'tmux'); return args.at(-1).replace('#{session_name}', createdName).replace('#{pane_id}', '%2'); },
              spawnSync(file, args, options) {
                if (stage) {
                  assert.equal(file, '/usr/bin/python3'); assert.deepEqual(Array.from(args.slice(0, 2)), ['-B', '-c']);
                  assert.ok(options.timeout <= 110000 && options.timeout >= 3000);
                  assert.equal(Number(args[3]), Math.floor((options.timeout - 1000) / 1000));
                  python.push({ source: args[2], timeout: options.timeout, seconds: Number(args[3]) });
                  return { status: 0, stdout: JSON.stringify(startup) };
                }
                assert.equal(file, '/usr/bin/python3'); assert.equal(args[0], '-c');
                if (args[1] === '# connection projects') return { status: 0, stdout: JSON.stringify({ verified: true, current: 'henia-office-service-' + 'a'.repeat(32), retired: [] }) };
                assert.equal(args.at(-1), origin);
                if (controlledClock && updateReady) assert.ok(options.timeout >= 1000 && options.timeout <= 30000);
                else assert.equal(options.timeout, restart ? 75000 : updateReady ? 30000 : 11000);
                assert.ok(Buffer.byteLength(program) <= 120000);
                python.push(controlledClock ? { source: args[1], timeout: options.timeout } : args[1]); state = true;
                return { status: 0, stdout: JSON.stringify(startup) };
              },
            };
            throw Error('Unexpected fixture module.');
          },
          console: { log: text => queueMicrotask(() => socket.onmessage?.({ data: text })) },
        }, { timeout: 1000 });
      }
      close() { this.closed = true; }
    },
  };
  return { scope, projects, python, calls, advance: ms => { clock += ms; },
    releaseCreate: () => releaseCreate?.(), terminal: () => socket?.onmessage?.({ data: 'own shell prompt' }),
    close: () => { for (const timer of timers) clearTimeout(timer); }, updateReady };
}
function startConnect(options) {
  const fixture = harness(options);
  const bootstrap = pythonEnvelope('bootstrap_source', [...modules(), JSON.stringify(readFileSync(new URL('space_restart.py', root), 'utf8')), JSON.stringify(JSON.stringify(fixture.updateReady || options?.restart ? descriptor : null)), JSON.stringify('0.1.29'), options?.restart ? JSON.stringify(options.restart) : 'None']);
  const script = connectSource.replaceAll('__WORKSPACE_ORIGIN__', JSON.stringify(origin)).replaceAll('__SERVICE_BOOTSTRAP__', JSON.stringify(bootstrap))
    .replaceAll('__UPDATE_READY__', fixture.updateReady ? 'true' : 'false').replaceAll('__RESTART__', JSON.stringify(options?.restart ?? null))
    .replaceAll('__CONNECTION_PROJECTS__', JSON.stringify('# connection projects'));
  return { fixture, result: vm.runInNewContext(script, fixture.scope) };
}
async function connect(options) {
  const { fixture, result } = startConnect(options);
  try { return { result: await result, fixture }; }
  finally { fixture.close(); }
}

test('healthy legacy connection does not invoke bootstrap and deletes only its own project', async () => {
  const { result, fixture } = await connect({ healthy: true });
  assert.equal(result.token, key); assert.equal(result.update_version, undefined); assert.equal(fixture.python.length, 0);
  assert.deepEqual(fixture.projects, [{ id: 5, name: 'user-project' }]);
});
test('actual generated Node recovery program carries bounded verified bootstrap and public update version', async () => {
  const { result, fixture } = await connect({ updateReady: true, startup: { state: 'started', update_version: '0.1.29' } });
  assert.equal(result.token, key); assert.equal(result.update_version, '0.1.29'); assert.equal(fixture.python.length, 1);
  assert.ok(fixture.python[0].includes('def bootstrap_update')); assert.ok(!fixture.python[0].includes(key));
  assert.deepEqual(fixture.projects, [{ id: 5, name: 'user-project' }]);
});
test('a prepared update replaces a healthy running module and leaves only the user projects', async () => {
  for (const restart of ['idle', 'force']) {
    const { result, fixture } = await connect({ healthy: true, updateReady: true, restart, startup: { state: 'started', update_version: '0.1.29' } });
    assert.equal(result.token, key, result.error); assert.equal(result.update_version, '0.1.29'); assert.equal(fixture.python.length, 1);
    assert.ok(fixture.python[0].includes(`restart="${restart}"`));
    assert.deepEqual(fixture.projects, [{ id: 5, name: 'user-project' }]);
  }
});
test('a module where people work reports it and is left alone', async () => {
  const { result, fixture } = await connect({ healthy: true, updateReady: true, restart: 'idle', startup: { state: 'error', error: 'module_busy' } });
  assert.match(result.error, /\(MODULE_BUSY\)/);
  assert.deepEqual(fixture.projects, [{ id: 5, name: 'user-project' }]);
});
test('unready recovery is visible and preserves user projects', async () => {
  const { result, fixture } = await connect({ startup: { state: 'starting' } });
  assert.match(result.error, /STARTING/); assert.equal(result.token, undefined);
  assert.deepEqual(fixture.projects, [{ id: 5, name: 'user-project' }]);
});

test('late recovery terminal gets only the remaining connect work budget', async () => {
  const { fixture: f, result } = startConnect({ updateReady: true, heldTerminal: true, controlledClock: true });
  try {
    for (let n = 0; n < 20; n++) await new Promise(resolve => setImmediate(resolve));
    f.advance(20000); f.terminal();
    assert.equal((await result).token, key); assert.equal(f.python[0].timeout, 13000);
    assert.deepEqual(f.projects, [{ id: 5, name: 'user-project' }]);
  } finally { f.close(); }
});

test('expired recovery terminal never dispatches Python and still cleans its project', async () => {
  const { fixture: f, result } = startConnect({ updateReady: true, heldTerminal: true, controlledClock: true });
  try {
    for (let n = 0; n < 20; n++) await new Promise(resolve => setImmediate(resolve));
    f.advance(36000); f.terminal();
    assert.match((await result).error, /timed out/); assert.equal(f.python.length, 0);
    assert.deepEqual(f.projects, [{ id: 5, name: 'user-project' }]);
  } finally { f.close(); }
});
test('cancel on the same page proves no project was created; a lost page never invents cleanup', async () => {
  const fixture = harness(); fixture.scope.crypto.randomUUID = () => 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
  const run = action => vm.runInNewContext(stageSource.replaceAll('__WORKSPACE_ORIGIN__', JSON.stringify(origin)).replaceAll('__UPDATE_ACTION__', JSON.stringify(action)), fixture.scope);
  try {
    const id = 'b'.repeat(32), probe = await run({ kind: 'probe', id });
    const same = await run({ kind: 'cancel', id, page: probe.page }); assert.equal(same.cleaned, true);
    const lost = await run({ kind: 'cancel', id, page: 'c'.repeat(32) }); assert.equal(lost.cleaned, false); assert.equal(lost.cleanup_required, true);
    assert.equal(fixture.calls.length, 0);
  } finally { fixture.close(); }
});

function stageFixture(options = {}) {
  const fixture = harness({ stage: true, startup: { state: 'staged', stage_id: 'd'.repeat(32) }, ...options });
  const id = 'b'.repeat(32);
  const run = action => vm.runInNewContext(stageSource.replaceAll('__WORKSPACE_ORIGIN__', JSON.stringify(origin))
    .replaceAll('__UPDATE_ACTION__', JSON.stringify({ id, ...action })), fixture.scope);
  return { ...fixture, id, run, async flush() { for (let n = 0; n < 20; n++) await new Promise(resolve => setImmediate(resolve)); } };
}

test('a reloaded page recovers a job without a project id and deletes only its own leftover', async () => {
  const f = stageFixture();
  try {
    assert.equal((await f.run({ kind: 'recover', project: null })).cleaned, true);
    assert.ok(f.calls.every(call => call.method === 'GET'));
    const other = { id: 7, name: 'henia-update-' + 'e'.repeat(32) };
    f.projects.push(other, { id: 12, name: 'henia-update-' + f.id });
    assert.equal((await f.run({ kind: 'recover', project: null })).cleaned, true);
    assert.deepEqual(f.projects, [{ id: 5, name: 'user-project' }, other]);
  } finally { f.close(); }
});

test('recover never races a job that is still creating its project', async () => {
  const f = stageFixture({ heldCreate: true });
  try {
    const { page } = await f.run({ kind: 'probe' });
    await f.run({ kind: 'start', page, program: 'synthetic stage helper' }); await f.flush();
    assert.equal((await f.run({ kind: 'recover', project: null })).cleaned, false);
    const cancellation = f.run({ kind: 'cancel', page }); f.releaseCreate(); await cancellation;
  } finally { f.close(); }
});

test('recover keeps the record when the project list cannot be read', async () => {
  const f = stageFixture();
  try {
    f.scope.fetch = async () => ({ ok: false, status: 401, json: async () => ({}) });
    await assert.rejects(f.run({ kind: 'recover', project: null }), /update_platform/);
  } finally { f.close(); }
});

test('stage executes the actual generated bounded program and cleans only the owned project', async () => {
  const f = stageFixture();
  try {
    const { page } = await f.run({ kind: 'probe' });
    const program = pythonEnvelope('update_program', [...modules(), JSON.stringify(JSON.stringify(descriptor)), JSON.stringify('0.1.29'), JSON.stringify(f.id), JSON.stringify(origin), JSON.stringify('https://updates.henia.site/v1/files/0.1.29/office-runtime-linux-x86_64.tar.gz')]);
    assert.ok(Buffer.byteLength(program) <= 98304);
    await f.run({ kind: 'start', page, program }); await f.flush();
    const result = await f.run({ kind: 'poll' });
    assert.equal(result.state, 'staged'); assert.equal(result.cleaned, true); assert.equal(result.done, true);
    assert.equal(f.python.length, 1); assert.equal(f.python[0].source, program);
    assert.deepEqual(f.projects, [{ id: 5, name: 'user-project' }]);
  } finally { f.close(); }
});

test('stage timeout budget includes project and terminal preparation', async () => {
  const f = stageFixture({ heldTerminal: true });
  try {
    const { page } = await f.run({ kind: 'probe' });
    await f.run({ kind: 'start', page, program: 'synthetic stage helper' }); await f.flush();
    f.advance(50000); f.terminal(); await f.flush();
    assert.equal(f.python[0]?.timeout, 66000); assert.equal(f.python[0]?.seconds, 65);
    assert.equal((await f.run({ kind: 'poll' })).cleaned, true);
  } finally { f.close(); }
});

test('cancel during project creation waits for its identity and cleans without dispatching Python', async () => {
  const f = stageFixture({ heldCreate: true });
  try {
    const { page } = await f.run({ kind: 'probe' });
    await f.run({ kind: 'start', page, program: 'synthetic stage helper' }); await f.flush();
    const cancellation = f.run({ kind: 'cancel', page });
    f.releaseCreate(); const result = await cancellation;
    assert.equal(result.cleaned, true); assert.equal(result.done, true); assert.equal(f.python.length, 0);
    assert.deepEqual(f.projects, [{ id: 5, name: 'user-project' }]);
  } finally { f.close(); }
});

test('expired stage preparation never dispatches a fresh Python budget', async () => {
  const f = stageFixture({ heldTerminal: true });
  try {
    const { page } = await f.run({ kind: 'probe' });
    await f.run({ kind: 'start', page, program: 'synthetic stage helper' }); await f.flush();
    f.advance(117000); f.terminal(); await f.flush();
    const result = await f.run({ kind: 'poll' });
    assert.equal(result.state, 'error'); assert.equal(result.cleaned, true); assert.equal(f.python.length, 0);
  } finally { f.close(); }
});
