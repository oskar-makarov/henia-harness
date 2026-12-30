import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { webcrypto } from 'node:crypto';
import crypto from 'node:crypto';
import { deflateSync } from 'node:zlib';

const bootstrap = readFileSync(new URL('../crates/henia-core/src/space_service.py', import.meta.url), 'utf8');
const origin = 'https://workspace.test';
const source = readFileSync(new URL('../crates/henia-core/src/space_connect.js', import.meta.url), 'utf8');
const maintenance = readFileSync(new URL('../crates/henia-core/src/connection_projects.py', import.meta.url), 'utf8');

async function connect(options = {}) {
  const serviceBootstrap = options.bootstrap ?? bootstrap;
  const record = { created: 0, deleted: 0, starts: 0, closed: 0, inspected: 0, removed: [], programError: null };
  const utilities = [...(options.projects ?? [])];
  let project = null, ready = options.healthy !== false;
  const require = name => {
    if (name === 'node:crypto') return crypto;
    if (name === 'node:os') return { homedir: () => '/fixture' };
    if (name === 'node:path') return { join: (...parts) => parts.join('/') };
    if (name === 'node:fs') return { readFileSync: () => {
      if (options.missingKey) throw Object.assign(Error('fixture missing key'), { code: 'ENOENT' });
      return 'a'.repeat(43);
    } };
    if (name === 'node:child_process') return {
      execFileSync(command, args) {
        assert.equal(command, 'tmux');
        assert.deepEqual(Array.from(args).slice(0, 4), ['display-message', '-p', '-t', '%3']);
        return `${options.foreignPane ? 'user-project' : project.name}\t%3\n`;
      },
      spawnSync(command, args) {
        assert.equal(command, '/usr/bin/python3');
        assert.equal(args[0], '-c');
        if (args[1] === maintenance) {
          record.inspected++;
          const plan = options.maintenance ?? { verified: true, current: 'henia-office-service-' + 'a'.repeat(32), retired: [] };
          return { status: 0, stdout: JSON.stringify(plan) };
        }
        assert.equal(args[1], serviceBootstrap);
        assert.equal(args[2], origin);
        record.starts++;
        const state = options.startState ?? 'started';
        if (['started', 'running'].includes(state) && !options.gatewayStillDown) ready = true;
        return { status: 0, stdout: JSON.stringify({ state, error: options.startError, update_version: options.updateVersion, update_error: options.updateError }) };
      },
    };
    throw Error(`Unexpected fixture module ${name}`);
  };
  const context = {
    location: { origin, protocol: 'https:', host: 'workspace.test' },
    crypto: webcrypto, AbortSignal, URL, performance, TextEncoder, TextDecoder, clearTimeout,
    setTimeout: (fn, ms) => setTimeout(fn, options.terminalTimeout ? 10 : ms),
    btoa: value => Buffer.from(value, 'binary').toString('base64'),
    atob: value => Buffer.from(value, 'base64').toString('binary'),
    fetch: async (path, request = {}) => {
      if (String(path).endsWith('/health')) {
        if (!ready) throw new TypeError('Failed to fetch');
        return { ok: true, status: 200, json: async () => ({ service: options.wrongService ? 'other-service' : 'henia-office', protected: true, version: 1 }) };
      }
      if (path === '/api/stands') {
        if (options.platformDown) throw new TypeError('Platform fetch failed');
        return { ok: true, status: 200, json: async () => [{ cport: 41871, url: 'https://bridge.test/' }] };
      }
      if (path === '/api/projects' && request.method === 'POST') {
        record.created++;
        const { name } = JSON.parse(request.body);
        project = { id: 99, name };
        return { ok: true, status: 200, json: async () => project };
      }
      if (path === '/api/projects') return { ok: true, status: 200, json: async () => [...utilities, ...(project ? [project] : [])] };
      if (request.method === 'DELETE') {
        if (options.cleanupFails) throw new TypeError('Platform fetch failed');
        record.deleted++;
        const id = String(path).split('/').at(-1).split('?')[0];
        if (id === '99') project = null;
        else { record.removed.push(id); utilities.splice(utilities.findIndex(p => String(p.id) === id), 1); }
      }
      return { ok: true, status: 204 };
    },
    WebSocket: class {
      constructor() { if (!options.terminalTimeout) queueMicrotask(() => this.onmessage?.({ data: 'own temporary shell $ ' })); }
      send(bytes) {
        const command = new TextDecoder().decode(bytes);
        const program = command.slice(" node -e '".length, -2).replaceAll("'\\''", "'");
        const output = [];
        try {
          vm.runInNewContext(program, { require, Buffer, process: { env: { TMUX_PANE: '%3' }, exitCode: 0 }, console: { log: text => output.push(text) } });
        } catch (error) { record.programError = error; }
        this.onmessage?.({ data: output.join('\n') });
      }
      close() { record.closed++; }
    },
  };
  const script = source.replace('__WORKSPACE_ORIGIN__', JSON.stringify(origin))
    .replace('__UPDATE_READY__', JSON.stringify(options.updateReady ?? false))
    .replace('__RESTART__', JSON.stringify(options.restart ?? null))
    .replace('__SERVICE_BOOTSTRAP__', JSON.stringify(serviceBootstrap))
    .replace('__CONNECTION_PROJECTS__', JSON.stringify(maintenance));
  const result = await vm.runInNewContext(script, context);
  assert.ifError(record.programError);
  return { result, record };
}

// Ровно программа из space_runtime.rs: с манифестом на 32 прежних ядра и служебными проектами.
const production = restart => {
  const rust = readFileSync(new URL('../crates/henia-core/src/space_runtime.rs', import.meta.url), 'utf8');
  const literal = rust.slice(rust.indexOf('fn bootstrap_source(')).match(/format!\(\s*"((?:[^"\\]|\\.)*)"/)[1];
  const file = { sha256: 'c'.repeat(64), size: 134217728 };
  const trust = { schema: 1, manifest_sha256: 'a'.repeat(64), asset_sha256: 'b'.repeat(64), asset_size: 134217728,
    files: { 'henia-core': file, 'office_server.py': file, 'office_bridge.py': file },
    compatibility: { schema_policy: 'unchanged', allowed_old_core_sha256: Array(32).fill('d'.repeat(64)) } };
  const values = [...['space_service.py', 'office_update.py', 'space_update.py', 'space_restart.py'].map(name => JSON.stringify(readFileSync(new URL('../crates/henia-core/src/' + name, import.meta.url), 'utf8'))),
    JSON.stringify(JSON.stringify(trust)), '"0.1.100"', restart];
  const program = JSON.parse(`"${literal}"`).replace(/\{\{|\}\}|\{\}/g, v => v === '{{' ? '{' : v === '}}' ? '}' : values.shift());
  // The same one command as fn packed() makes.
  return `import base64,zlib;exec(zlib.decompress(base64.b64decode('${deflateSync(program.replaceAll('\\r\\n', '\\n'), { level: 9 }).toString('base64')}')))`;
};

test('Полный production bootstrap с инспектором помещается в лимит терминала', async () => {
  const projects = Array.from({ length: 32 }, (_, i) => ({ id: 100 + i, name: 'henia-office-service-' + String(i).padStart(32, '0') }));
  const { result, record } = await connect({ healthy: true, restart: 'idle', updateReady: true, bootstrap: production("'idle'"), projects });
  assert.equal(result.token, 'a'.repeat(43), result.error);
  assert.equal(record.starts, 1);
});

test('Неудачная уборка терминала не скрывает причину отказа', async () => {
  const { result } = await connect({ healthy: true, restart: 'idle', updateReady: true, startState: 'error', startError: 'module_busy', cleanupFails: true });
  assert.match(result.error, /\(MODULE_BUSY\)/);
});

test('Недоступный bridge проверяется в собственном терминале и запускается до encrypted pairing', async () => {
  const { result, record } = await connect({ healthy: false });
  assert.equal(result.token, 'a'.repeat(43), result.error);
  assert.equal(result.url, 'https://bridge.test/');
  assert.equal(record.starts, 1);
  assert.equal(record.created, 1);
  assert.equal(record.deleted, 1);
  assert.equal(record.closed, 1);
});

test('Работающий bridge не запускается повторно', async () => {
  const { result, record } = await connect();
  assert.equal(result.token, 'a'.repeat(43), result.error);
  assert.equal(record.starts, 0);
  assert.equal(record.deleted, 1);
});

test('Подготовленный модуль проверяется и сообщает применённую версию перед pairing', async () => {
  const { result, record } = await connect({ healthy: false, updateReady: true, updateVersion: '0.1.36' });
  assert.equal(result.token, 'a'.repeat(43), result.error);
  assert.equal(result.update_version, '0.1.36');
  assert.equal(record.starts, 1);
  assert.equal(record.deleted, 1);
  assert.equal(record.closed, 1);
});

test('Наличие пакета обновления не перезапускает уже работающий bridge', async () => {
  const { result, record } = await connect({ updateReady: true });
  assert.equal(result.token, 'a'.repeat(43), result.error);
  assert.equal(result.update_version, undefined);
  assert.equal(record.starts, 0);
  assert.equal(record.deleted, 1);
  assert.equal(record.closed, 1);
});

test('Чужой terminal pane не используется для запуска', async () => {
  const { result, record } = await connect({ healthy: false, foreignPane: true });
  assert.match(result.error, /TERMINAL_OWNER/);
  assert.equal(record.starts, 0);
  assert.equal(record.deleted, 1);
});

test('Отсутствующие настройки и незавершённый запуск оставляют понятную ошибку и cleanup', async () => {
  for (const value of [{ startState: 'error', startError: 'config_missing' }, { startState: 'starting' }]) {
    const { result, record } = await connect({ healthy: false, ...value });
    assert.match(result.error, /CONFIG_MISSING|STARTING/);
    assert.equal(record.starts, 1);
    assert.equal(record.deleted, 1);
  }
});

test('Живой local bridge при недоступной публикации не помечается подключённым', async () => {
  const { result, record } = await connect({ healthy: false, startState: 'running', gatewayStillDown: true });
  assert.match(result.error, /published port is still unavailable/);
  assert.equal(record.starts, 1);
  assert.equal(record.deleted, 1);
});

test('Неподходящий опубликованный сервис не запускает recovery', async () => {
  const { result, record } = await connect({ wrongService: true });
  assert.match(result.error, /not a supported protected Office bridge/);
  assert.equal(record.created, 0);
  assert.equal(record.starts, 0);
});

test('Ошибка API платформы не выдаётся за остановленную службу', async () => {
  const { result, record } = await connect({ platformDown: true });
  assert.match(result.error, /platform did not answer while checking published ports/);
  assert.equal(record.created, 0);
});

test('Ошибка ключа и timeout закрывают terminal, возможный service host сохраняется', async () => {
  for (const value of [{ missingKey: true }, { healthy: false, missingKey: true }, { terminalTimeout: true }]) {
    const { result, record } = await connect(value);
    assert.match(result.error, /key could not be read|terminal timed out/);
    assert.equal(record.deleted, value.healthy === false && value.missingKey ? 0 : 1);
    assert.equal(record.closed, 1);
  }
});

test('Удаляются только подтверждённые старые утилиты, текущий host и обычные проекты сохраняются', async () => {
  const current = 'henia-office-service-' + 'a'.repeat(32), retired = 'henia-office-service-' + 'b'.repeat(32);
  const { result, record } = await connect({ projects: [{ id: 1, name: current }, { id: 2, name: retired }, { id: 3, name: 'work-project' }],
    maintenance: { verified: true, current, retired: [current, retired, 'work-project', 'henia-office-service-unknown'] } });
  assert.equal(result.token, 'a'.repeat(43), result.error);
  assert.deepEqual(record.removed, ['2']);
  assert.equal(record.inspected, 1);
  assert.equal(record.starts, 0);
});

test('Неподтверждённое владение не удаляет старые утилиты и не мешает живому подключению', async () => {
  const old = 'henia-office-service-' + 'b'.repeat(32);
  const { result, record } = await connect({ projects: [{ id: 2, name: old }], maintenance: { verified: false, retired: [old] } });
  assert.equal(result.token, 'a'.repeat(43), result.error);
  assert.deepEqual(record.removed, []);
  assert.equal(record.deleted, 1);
  assert.equal(record.starts, 0);
});

test('reports why the prepared module was not installed and keeps the connection to the old one', async () => {
  const { result, record } = await connect({ healthy: false, updateError: 'stage_capacity' });
  assert.equal(result.error, undefined);
  assert.equal(result.update_error, 'STAGE_CAPACITY');
  assert.equal(result.update_version, undefined);
  assert.equal(record.starts, 1);
});
