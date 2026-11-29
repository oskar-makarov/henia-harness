import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFile, spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdirSync, mkdtempSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

function fixture(run) {
  const dir = mkdtempSync(join(tmpdir(), 'henia-release-notes-'));
  try {
    writeFileSync(join(dir, 'test.exe'), 'fixture');
    for (const kind of ['latest', 'portable']) writeFileSync(join(dir, `windows-x86_64.${kind}.json`), JSON.stringify({ platform: 'windows-x86_64', file: 'test.exe', url: 'https://example.com/test.exe', signature: 'fixture', size: 7, sha256: 'fixture' }));
    run(dir, (...args) => spawnSync(process.execPath, [fileURLToPath(new URL('./release.mjs', import.meta.url)), 'manifest', '--version', '0.1.5', '--dir', dir, ...args], { encoding: 'utf8' }));
  } finally { rmSync(dir, { recursive: true, force: true }); }
}

test('both manifests use the same English release notes', () => fixture((dir, manifest) => {
  const file = join(dir, 'notes.md'), notes = 'Open attachments and browse all session images.';
  writeFileSync(file, notes);
  assert.equal(manifest('--notes-file', file).status, 0);
  for (const kind of ['latest', 'portable']) assert.equal(JSON.parse(readFileSync(join(dir, `${kind}.json`), 'utf8')).notes, notes);
}));

test('missing or empty release notes fail instead of publishing blank notes', () => fixture((dir, manifest) => {
  assert.notEqual(manifest('--notes-file', join(dir, 'missing.md')).status, 0);
  const empty = join(dir, 'empty.md'); writeFileSync(empty, '   ');
  assert.notEqual(manifest('--notes-file', empty).status, 0);
}));

test('the versioned release notes are used by default', () => fixture((dir, manifest) => {
  assert.equal(manifest().status, 0);
  const expected = readFileSync(new URL('../../../docs/releases/0.1.5.md', import.meta.url), 'utf8').trim();
  assert.equal(JSON.parse(readFileSync(join(dir, 'latest.json'), 'utf8')).notes, expected);
}));

test('collect refuses signed installers and AppImages left over from another version', () => fixture((dir) => {
  for (const [platform, folder, filename] of [['windows-x86_64', 'nsis', 'Henia_0.1.1_x64-setup.exe'], ['linux-x86_64', 'appimage', 'Henia_0.1.1_amd64.AppImage']]) {
    const bundle = join(dir, 'release', 'bundle', folder);
    mkdirSync(bundle, { recursive: true });
    writeFileSync(join(bundle, filename), 'old build');
    writeFileSync(join(bundle, `${filename}.sig`), 'old signature');
    const result = spawnSync(process.execPath, [fileURLToPath(new URL('./release.mjs', import.meta.url)), 'collect', '--version', '0.1.7', '--platform', platform, '--base', 'https://example.test', '--out', join(dir, 'out')], { encoding: 'utf8', env: { ...process.env, CARGO_TARGET_DIR: dir, TAURI_SIGNING_PRIVATE_KEY: '', TAURI_SIGNING_PRIVATE_KEY_PATH: '' } });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /no signed updater artifact/);
  }
}));

// A stand-in for infra/update-worker: write-once files, PUT or multipart, HEAD, and manifests.
function fakeServer({ refuse = () => 0 } = {}) {
  const files = new Map(), uploads = new Map(), log = [];
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, 'http://x');
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const body = Buffer.concat(chunks);
    log.push(`${req.method} ${url.pathname}${url.search}`);
    const answer = (status, data) => { res.writeHead(status, data ? { 'content-type': 'application/json' } : {}); res.end(data ? JSON.stringify(data) : undefined); };
    if (req.method === 'HEAD') {
      if (!files.has(url.pathname)) return answer(404);
      res.writeHead(200, { 'content-length': files.get(url.pathname).length }); return res.end();
    }
    if (req.headers.authorization !== 'Bearer test-token') return answer(401);
    const refused = refuse(req.method, url);
    if (refused) return answer(refused);
    const id = url.searchParams.get('uploadId');
    if (req.method === 'POST' && url.searchParams.has('uploads')) {
      if (files.has(url.pathname)) return answer(409);
      const uploadId = `u${log.length}`; uploads.set(uploadId, new Map()); return answer(201, { uploadId });
    }
    if (req.method === 'PUT' && id) { const n = Number(url.searchParams.get('partNumber')); uploads.get(id).set(n, body); return answer(200, { partNumber: n, etag: `e${n}` }); }
    if (req.method === 'POST' && id) {
      const { parts } = JSON.parse(body); files.set(url.pathname, Buffer.concat(parts.map((p) => uploads.get(id).get(p.partNumber)))); uploads.delete(id); return answer(201);
    }
    if (req.method === 'DELETE' && id) { uploads.delete(id); return answer(204); }
    if (req.method === 'PUT') {
      // The request size limit, scaled down for build files.
      if (body.length > 20 && url.pathname.startsWith('/v1/files/')) return answer(413);
      if (files.has(url.pathname) && !url.pathname.endsWith('.json')) return answer(409);
      files.set(url.pathname, body); return answer(201);
    }
    answer(405);
  });
  return new Promise((done) => server.listen(0, '127.0.0.1', () => done({ base: `http://127.0.0.1:${server.address().port}`, files, uploads, log, close: () => server.close() })));
}

// Asynchronous: spawnSync would block the fake server running in this same process.
function release(args, env = {}) {
  return new Promise((done) => execFile(process.execPath, [fileURLToPath(new URL('./release.mjs', import.meta.url)), ...args], { env: { ...process.env, HENIA_UPDATE_TOKEN: 'test-token', HENIA_UPLOAD_PART_SIZE: '8', ...env } }, (err, stdout, stderr) => done({ status: err ? err.code : 0, stdout, stderr })));
}

const BIG = 'a large build of 30 bytes!!!!!';

async function releaseDir(base, run) {
  const dir = mkdtempSync(join(tmpdir(), 'henia-release-upload-'));
  try {
    const add = (platform, file, content) => {
      writeFileSync(join(dir, file), content);
      writeFileSync(join(dir, `${platform}.latest.json`), JSON.stringify({ platform, file, url: `${base}/v1/files/0.9.0/${file}`, signature: 's', size: Buffer.byteLength(content), sha256: 'x' }));
    };
    add('linux-x86_64', 'Henia_0.9.0_linux-x86_64.AppImage', BIG);
    add('windows-x86_64', 'Henia_0.9.0_windows-x86_64.exe', 'small');
    const notes = join(dir, 'notes.md');
    writeFileSync(notes, 'Notes.');
    assert.equal((await release(['manifest', '--version', '0.9.0', '--dir', dir, '--notes-file', notes])).status, 0);
    await run(dir);
  } finally { rmSync(dir, { recursive: true, force: true }); }
}

async function withServer(options, run) {
  const server = await fakeServer(options);
  try { await releaseDir(server.base, (dir) => run(server, dir)); } finally { server.close(); }
}

const LINUX = '/v1/files/0.9.0/Henia_0.9.0_linux-x86_64.AppImage';
const WINDOWS = '/v1/files/0.9.0/Henia_0.9.0_windows-x86_64.exe';

test('upload sends files over the part size in parts and small ones whole', () => withServer({}, async (server, dir) => {
  const files = ['upload', '--base', server.base, '--version', '0.9.0', '--dir', dir];
  const r = await release(files);
  assert.equal(r.status, 0, r.stderr);
  assert.equal(String(server.files.get(LINUX)), BIG);
  assert.equal(String(server.files.get(WINDOWS)), 'small');
  assert.equal(server.log.filter((l) => l.includes('partNumber=')).length, 4);
  assert.ok(server.log.includes(`PUT ${WINDOWS}`));
  // Again: both are already there, which is not a failure.
  assert.equal((await release(files)).status, 0);
  // Then the manifests, whose files are all in place.
  const m = await release([...files, '--channel', 'stable', '--manifests']);
  assert.equal(m.status, 0, m.stderr);
  assert.ok(server.files.has('/v1/stable/latest.json'));
}));

test('upload exits non-zero when any file fails, after trying the others', () => withServer({}, async (server, dir) => {
  // Without parts the large file meets the request size limit, as the 0.1.42 AppImage did.
  const r = await release(['upload', '--base', server.base, '--version', '0.9.0', '--dir', dir], { HENIA_UPLOAD_PART_SIZE: '100' });
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /Henia_0\.9\.0_linux-x86_64\.AppImage: answered 413/);
  assert.ok(server.files.has(WINDOWS));
}));

test('upload exits non-zero when the server does not answer', () => withServer({}, async (server, dir) => {
  server.close();
  const r = await release(['upload', '--base', server.base, '--version', '0.9.0', '--dir', dir]);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /upload failed/);
}));

test('a failed part drops the multipart upload and fails the command', () => withServer({ refuse: (method, url) => (url.searchParams.get('partNumber') === '2' ? 500 : 0) }, async (server, dir) => {
  const r = await release(['upload', '--base', server.base, '--version', '0.9.0', '--dir', dir]);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /AppImage: part 2 answered 500/);
  // Three attempts, then the upload is dropped.
  assert.equal(server.log.filter((l) => l.includes('partNumber=2')).length, 3);
  assert.ok(server.log.some((l) => l.startsWith(`DELETE ${LINUX}?uploadId=`)));
  assert.equal(server.uploads.size, 0);
  assert.ok(!server.files.has(LINUX));
}));

test('manifests are not uploaded while a file they list is missing or differs', () => withServer({}, async (server, dir) => {
  const manifests = () => release(['upload', '--base', server.base, '--version', '0.9.0', '--dir', dir, '--channel', 'stable', '--manifests']);
  server.files.set(WINDOWS, Buffer.from('small'));
  let r = await manifests();
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /linux-x86_64: Henia_0\.9\.0_linux-x86_64\.AppImage answered 404/);
  server.files.set(LINUX, Buffer.from('truncated'));
  r = await manifests();
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /is 9 bytes on the server, 30 here/);
  assert.ok(!server.log.some((l) => l.startsWith('PUT /v1/stable/')));
}));
