// Smoke test of the built desktop app.
//
//   node apps/desktop/scripts/smoke.mjs <path to henia or henia.exe>
//
// Starts the app with a fresh data folder (portable mode) and a scripted OpenAI-compatible
// provider, waits until the window is shown and the UI asked for the core, then goes
// through the first run over the core's own protocol: a provider and its key, the models,
// a session with a model, one turn. It also checks that nothing was written outside the
// data folder it was given. On Linux run it under xvfb-run. Exits non-zero on failure.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const exe = resolve(process.argv[2] ?? '');
if (!process.argv[2] || !existsSync(exe)) {
  console.error('usage: node smoke.mjs <path to the built henia executable>');
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(read, what, ms = 60_000) {
  const end = Date.now() + ms;
  for (;;) {
    const value = await read();
    if (value) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(100);
  }
}

// ---------- A provider that answers one model and one reply ----------

const provider = createServer((req, res) => {
  if (req.url.endsWith('/models')) {
    res.setHeader('Content-Type', 'application/json');
    res.end(JSON.stringify({ data: [{ id: 'smoke-model', context_length: 8000, model_spec: { capabilities: { supportsFunctionCalling: true } } }] }));
    return;
  }
  req.resume();
  req.on('end', () => {
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: { content: 'ready' } }] })}\n\n`);
    res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
    res.end('data: [DONE]\n\n');
  });
});
await new Promise((ok) => provider.listen(0, '127.0.0.1', ok));
const providerUrl = `http://127.0.0.1:${provider.address().port}/v1`;

// ---------- The app ----------

// The real path: the app keeps no diagnostics journal when a folder above its data is a link,
// and on macOS the temp folder is under /var, a link to /private/var.
const work = realpathSync(mkdtempSync(join(tmpdir(), 'henia-smoke-')));
const data = join(work, 'data');
const report = join(work, 'report.json');
const app = spawn(exe, [], { env: { ...process.env, HENIA_DATA_DIR: data, HENIA_SMOKE_REPORT: report }, stdio: ['ignore', 'inherit', 'inherit'] });
let exited = null;
app.on('exit', (code) => (exited = code));

/** A minimal protocol client: requests by id, events kept by session. */
function connect(url) {
  const socket = new WebSocket(url);
  let next = 1;
  const waiting = new Map();
  const events = [];
  socket.addEventListener('message', (m) => {
    const msg = JSON.parse(m.data);
    if (msg.kind === 'hello') hello();
    else if (msg.kind === 'response' && waiting.has(msg.id)) {
      const { ok, fail } = waiting.get(msg.id);
      waiting.delete(msg.id);
      if (msg.error !== null) fail(new Error(msg.error));
      else ok(msg.result);
    } else if (msg.kind === 'event') {
      events.push(msg);
    }
  });
  let hello;
  // The core greets first; commands go after the greeting.
  const opened = new Promise((ok, fail) => {
    hello = ok;
    socket.addEventListener('error', () => fail(new Error('cannot connect to the core')), { once: true });
  });
  return {
    opened,
    events,
    request: (command) =>
      new Promise((ok, fail) => {
        const id = next++;
        waiting.set(id, { ok, fail });
        socket.send(JSON.stringify({ id, command }));
      }),
    close: () => socket.close(),
  };
}

let failed = false;
try {
  const r = await until(() => {
    if (exited !== null) throw new Error(`the app exited with ${exited}`);
    try {
      const value = JSON.parse(readFileSync(report, 'utf8'));
      return value.window && value.ui && value;
    } catch {
      return null;
    }
  }, 'the window and the UI');
  console.log('ok   the window is shown and the UI connected to the core');

  const core = connect(r.endpoint);
  await core.opened;
  const presets = await core.request({ type: 'ListProviderPresets' });
  if (!presets.presets?.length) throw new Error('no provider presets');
  const { provider: saved } = await core.request({ type: 'SaveProvider', provider: { id: null, name: 'Smoke', kind: 'openai_compatible', base_url: providerUrl, api_key: 'smoke-key', role: 'chat' } });
  const test = await core.request({ type: 'TestProvider', provider_id: saved.id });
  if (!test.ok) throw new Error(`the provider check failed: ${test.message}`);
  const { models } = await core.request({ type: 'ListModels', provider_id: saved.id });
  if (!models.some((m) => m.id === 'smoke-model')) throw new Error('the model list is missing smoke-model');
  console.log('ok   first run: provider connected, models listed');

  const project = mkdtempSync(join(work, 'project-'));
  const { session } = await core.request({ type: 'CreateSession', project_path: project });
  const id = session.info.id;
  await core.request({ type: 'SetModel', session_id: id, provider_id: saved.id, model: 'smoke-model' });
  await core.request({ type: 'SendMessage', session_id: id, text: 'Reply with the single word: ready.' });
  const end = await until(() => core.events.find((e) => e.session_id === id && e.event?.type === 'TurnFinished'), 'the end of the turn');
  if (end.event.reason !== 'finished') throw new Error(`the turn ended with ${end.event.reason}`);
  console.log('ok   one turn ran to the end');
  core.close();

  const readJournal = () => {
    const dir = join(data, 'diagnostics');
    if (!existsSync(dir)) return null;
    const files = readdirSync(dir).filter(name => /^harness.*\.jsonl$/.test(name));
    const text = files.map(name => readFileSync(join(dir, name), 'utf8')).join('');
    const entries = text.trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
    return { text, entries, files: files.length, sent: entries.some(entry => entry.name === 'SendMessage' && entry.phase === 'end'), startup: entries.some(entry => entry.ui?.area === 'startup') };
  };
  const journal = await until(() => {
    const now = readJournal();
    return now?.sent && now.startup && now;
  }, 'local harness diagnostics', 5000).catch(error => {
    // Counts only, never the records themselves.
    const now = readJournal();
    if (!now) throw new Error(`${error.message}: the app made no diagnostics folder, so its journal is off`);
    const count = (test) => now.entries.filter(test).length;
    const dropped = now.entries.reduce((sum, entry) => sum + (entry.dropped ?? 0) + (entry.ui?.dropped ?? 0), 0);
    throw new Error(`${error.message}: end of SendMessage ${now.sent ? 'found' : 'MISSING'}, startup from the UI ${now.startup ? 'found' : 'MISSING'} (${now.files} files, ${now.entries.length} records, ${count(entry => entry.ui)} from the UI, ${dropped} dropped)`);
  });
  for (const secret of ['smoke-key', providerUrl, r.endpoint, 'Reply with the single word: ready.']) {
    if (journal.text.includes(secret)) throw new Error('private fixture content leaked into diagnostics');
  }
  if (!journal.entries.every(entry => entry.pid === app.pid && typeof entry.core_version === 'string' && Number.isSafeInteger(entry.ordinal))) throw new Error('diagnostic process/version/order metadata missing');
  console.log('ok   local harness journal records actions without fixture secrets or messages');

  const kept = readdirSync(data);
  if (!kept.length) throw new Error('nothing was written to the data folder');
  console.log(`ok   data stays in the given folder: ${kept.join(', ')}`);
} catch (error) {
  failed = true;
  console.error('FAIL', error.message);
} finally {
  // On Windows the webview runs in child processes: the whole tree goes.
  if (process.platform === 'win32') spawnSync('taskkill', ['/PID', String(app.pid), '/T', '/F'], { stdio: 'ignore' });
  else app.kill();
  await Promise.race([new Promise((ok) => app.once('exit', ok)), sleep(5000)]);
  provider.close();
  // The webview may hold files a moment after the app is gone.
  try {
    rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  } catch (error) {
    console.log(`note the temp folder stays: ${error.message}`);
  }
}
process.exit(failed ? 1 : 0);
