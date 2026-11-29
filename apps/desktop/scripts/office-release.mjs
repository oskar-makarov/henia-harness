// Подписанный продуктовый модуль. Приватные исходники и пользовательские данные не упаковываются.
import { createHash } from 'node:crypto';
import { lstatSync, readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
import { spawnSync } from 'node:child_process';

const ROOT = resolve(import.meta.dirname, '../../..');
const MAX = 128 * 1024 * 1024;
export const NAMES = ['henia-core', 'office_server.py', 'office_bridge.py'];
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const sha = value => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
const version = value => typeof value === 'string' && /^(0|[1-9]\d{0,5})\.(0|[1-9]\d{0,5})\.(0|[1-9]\d{0,5})$/.test(value);

function octal(header, offset, length, number) {
  const value = number.toString(8).padStart(length - 1, '0') + '\0';
  if (value.length !== length) throw Error('Archive field overflow.');
  header.write(value, offset, length, 'ascii');
}
export function archive(files) {
  if (Object.keys(files).sort().join() !== [...NAMES].sort().join()) throw Error('Exactly three product files are required.');
  let total = 0;
  const chunks = [];
  for (const name of NAMES) {
    const body = files[name];
    if (!Buffer.isBuffer(body) || !body.length || (total += body.length) > MAX) throw Error('Invalid product file size.');
    if (name !== 'henia-core' && body.length > 1024 * 1024) throw Error('Python module is too large.');
    if (name === 'henia-core' && !body.subarray(0, 4).equals(Buffer.from([127, 69, 76, 70]))) throw Error('The Office binary must be ELF.');
    const header = Buffer.alloc(512);
    header.write(name, 0, 100, 'ascii');
    octal(header, 100, 8, name === 'henia-core' ? 0o700 : 0o600);
    octal(header, 108, 8, 0); octal(header, 116, 8, 0);
    octal(header, 124, 12, body.length); octal(header, 136, 12, 0);
    header.fill(32, 148, 156); header[156] = 48;
    header.write('ustar\0', 257, 6, 'ascii'); header.write('00', 263, 2, 'ascii');
    const checksum = header.reduce((sum, n) => sum + n, 0);
    header.write(checksum.toString(8).padStart(6, '0') + '\0 ', 148, 8, 'ascii');
    chunks.push(header, body, Buffer.alloc((512 - body.length % 512) % 512));
  }
  const bytes = gzipSync(Buffer.concat([...chunks, Buffer.alloc(1024)]), { level: 9 });
  if (bytes.length > MAX) throw Error('Compressed Office package is too large.');
  return bytes;
}

export function packageModule(files, release, compatibility) {
  if (!version(release)) throw Error('Invalid release version.');
  if (!compatibility || Object.keys(compatibility).sort().join() !== 'allowed_old_core_sha256,schema_policy' ||
      compatibility.schema_policy !== 'unchanged' || !Array.isArray(compatibility.allowed_old_core_sha256) ||
      !compatibility.allowed_old_core_sha256.length || compatibility.allowed_old_core_sha256.length > 32 ||
      !compatibility.allowed_old_core_sha256.every(sha)) throw Error('Verified predecessor compatibility is required.');
  const bytes = archive(files);
  const manifest = {
    schema: 1, version: release, platform: 'linux-x86_64', origin: 'https://updates.henia.site',
    asset_sha256: hash(bytes), asset_size: bytes.length,
    files: Object.fromEntries(NAMES.map(name => [name, { sha256: hash(files[name]), size: files[name].length }])),
    compatibility,
  };
  return { bytes, manifest: Buffer.from(JSON.stringify(manifest) + '\n') };
}

function regular(path) {
  const absolute = resolve(path);
  for (let current = absolute; ; current = dirname(current)) {
    const stat = lstatSync(current);
    if (stat.isSymbolicLink()) throw Error('Product paths must not contain links.');
    if (dirname(current) === current) break;
  }
  const stat = lstatSync(absolute);
  if (!stat.isFile() || stat.nlink !== 1 || stat.size < 1 || stat.size > MAX) throw Error('Invalid regular product file.');
  return readFileSync(absolute);
}
function sign(file, release) {
  if (!process.env.TAURI_SIGNING_PRIVATE_KEY && !process.env.TAURI_SIGNING_PRIVATE_KEY_PATH) throw Error('Release signing key is not provisioned.');
  const tauri = join(ROOT, 'apps/desktop/ui/node_modules/@tauri-apps/cli/tauri.js');
  const result = spawnSync(process.execPath, [tauri, 'signer', 'sign', '--app-version', release, file], {
    env: { ...process.env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? '' },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  if (result.status !== 0) throw Error(`Signing ${basename(file)} failed.`);
  return readFileSync(`${file}.sig`, 'utf8').trim();
}

export function collect(args) {
  for (const name of ['version', 'core', 'server', 'bridge', 'compatibility', 'out']) if (typeof args[name] !== 'string') throw Error(`--${name} is required.`);
  const files = Object.fromEntries(NAMES.map((name, index) => [name, regular(args[['core', 'server', 'bridge'][index]])]));
  const result = packageModule(files, args.version, JSON.parse(regular(args.compatibility).toString('utf8')));
  mkdirSync(args.out, { recursive: true });
  const payload = join(args.out, 'office-runtime-linux-x86_64.tar.gz');
  const manifest = join(args.out, 'office-runtime-linux-x86_64.json');
  writeFileSync(payload, result.bytes, { flag: 'wx' });
  writeFileSync(manifest, result.manifest, { flag: 'wx' });
  sign(manifest, args.version);
  sign(payload, args.version);
  return { version: args.version, bytes: result.bytes.length, sha256: hash(result.bytes), manifest_sha256: hash(result.manifest) };
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const args = {};
    for (let i = 2; i < process.argv.length; i += 2) {
      if (!process.argv[i].startsWith('--') || !process.argv[i + 1]) throw Error('Expected --name value.');
      args[process.argv[i].slice(2)] = process.argv[i + 1];
    }
    console.log(JSON.stringify(collect(args)));
  } catch (error) { console.error(error.message); process.exitCode = 1; }
}
