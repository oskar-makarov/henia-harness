// Checks the finished files of a release, not the sources, before the manifest is uploaded.
//
//   node verify-release.mjs --version 0.2.0 --dir target/publish-0.2.0 \
//        --office target/office-0.2.0/out --previous-office target/office-0.1.9/out \
//        [--ref <release commit>] [--no-run] [--wsl Ubuntu-24.04]
//
// Every platform must be there, signed with the updater key and bound to the version. The
// scripts Henia runs on other machines must sit in each program byte for byte (0.1.65 went out
// with other line ends in the Windows build, and the Office module could not update). The
// Office package must accept the core of the previous release. The Windows program from the
// installer goes through smoke.mjs, and so does the AppImage with --wsl. Nothing is installed.
import { createHash, createPublicKey, verify } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';

const ROOT = resolve(import.meta.dirname, '../../..');
const PLATFORMS = ['windows-x86_64', 'linux-x86_64', 'darwin-aarch64', 'darwin-x86_64'];
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/** Checks a Tauri (minisign) signature and that it is bound to the version. Throws when it is not good. */
export function checkSignature(bytes, signature, pubkey, version) {
  const key = Buffer.from(Buffer.from(pubkey, 'base64').toString().split('\n')[1], 'base64');
  const [, main, comment, global] = Buffer.from(signature, 'base64').toString().split('\n');
  const sig = Buffer.from(main, 'base64');
  if (!sig.subarray(2, 10).equals(key.subarray(2, 10))) throw Error('signed with another key');
  const publicKey = createPublicKey({ key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), key.subarray(10)]), format: 'der', type: 'spki' });
  const signed = sig.subarray(0, 2).toString() === 'ED' ? createHash('blake2b512').update(bytes).digest() : bytes;
  if (!verify(null, signed, publicKey, sig.subarray(10))) throw Error('the signature does not match the file');
  const trusted = comment.replace(/^trusted comment: /, '').replace(/\r$/, '');
  if (!verify(null, Buffer.concat([sig.subarray(10), Buffer.from(trusted)]), publicKey, Buffer.from(global, 'base64'))) throw Error('the signed comment was changed');
  if (!trusted.split('\t').includes(`version:${version}`)) throw Error(`not signed for version ${version}`);
}

/** The files of an uncompressed tar, by name. */
export function untar(bytes) {
  const out = {};
  for (let at = 0; at + 512 <= bytes.length && bytes[at];) {
    const text = (from, size) => bytes.subarray(at + from, at + from + size).toString().split('\0')[0];
    const size = parseInt(text(124, 12).trim() || '0', 8);
    const prefix = text(345, 155);
    out[(prefix ? `${prefix}/` : '') + text(0, 100)] = bytes.subarray(at + 512, at + 512 + size);
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return out;
}

/** The names of the scripts that are not in the program byte for byte. */
export const missingScripts = (program, scripts) => Object.keys(scripts).filter((name) => !program.includes(scripts[name]));

function run(program, args, options = {}) {
  const r = spawnSync(program, args, { cwd: ROOT, maxBuffer: 1 << 28, ...options });
  if (r.status !== 0) throw Error(`${program} failed: ${String(r.stderr ?? '').trim().split('\n').at(-1) || (r.error?.message ?? r.status)}`);
  return r.stdout;
}

/** The scripts the core carries inside, as the release commit has them. */
function embedded(ref) {
  const source = run('git', ['grep', '-hE', 'include_str!', ref, '--', 'crates/henia-core/src']).toString();
  const names = [...new Set([...source.matchAll(/include_str!\(\s*"([\w.-]+\.(?:py|js))"/g)].map((m) => m[1]))];
  if (!names.length) throw Error('no embedded scripts found in the sources');
  return Object.fromEntries(names.map((name) => [name, run('git', ['show', `${ref}:crates/henia-core/src/${name}`])]));
}

function main(a) {
  for (const name of ['version', 'dir', 'office', 'previous-office']) if (!a[name]) throw Error(`--${name} is required`);
  const ref = a.ref ?? 'HEAD';
  const json = (path) => JSON.parse(readFileSync(path, 'utf8'));
  const { version: sourceVersion, plugins } = JSON.parse(run('git', ['show', `${ref}:apps/desktop/src-tauri/tauri.conf.json`]).toString());
  const pubkey = plugins.updater.pubkey;
  const scripts = embedded(ref);
  const work = mkdtempSync(join(tmpdir(), 'henia-verify-'));
  const problems = [];
  const step = (name, check) => {
    try {
      const note = check();
      console.log(`ok   ${name}${note ? `: ${note}` : ''}`);
    } catch (error) {
      problems.push(name);
      console.error(`FAIL ${name}: ${error.message}`);
    }
  };
  const carries = (program) => {
    const missing = missingScripts(program, scripts);
    if (missing.length) throw Error(`changed or missing inside: ${missing.join(', ')}`);
    if (!program.includes(a.version)) throw Error(`version ${a.version} is not in the program`);
    return `${Object.keys(scripts).length} scripts intact`;
  };
  const smoke = (exe) => {
    const r = spawnSync(process.execPath, [join(import.meta.dirname, 'smoke.mjs'), exe], { encoding: 'utf8', timeout: 180_000 });
    if (r.status !== 0) throw Error((r.stdout + r.stderr).trim().split('\n').at(-1));
  };

  try {
    step('the release commit has this version', () => {
      if (sourceVersion !== a.version) throw Error(`${ref} is ${sourceVersion}`);
    });
    const entries = [...PLATFORMS.map((p) => `${p}.latest.json`), 'windows-x86_64.portable.json'];
    for (const name of entries) {
      step(name.replace('.json', ''), () => {
        const e = json(join(a.dir, name));
        const bytes = readFileSync(join(a.dir, e.file));
        if (bytes.length !== e.size || sha256(bytes) !== e.sha256) throw Error('size or checksum differs from its entry');
        if (!e.url.endsWith(`/v1/files/${a.version}/${e.file}`)) throw Error('the address names another version');
        checkSignature(bytes, e.signature, pubkey, a.version);
        for (const extra of e.extras ?? []) if (!statSync(join(a.dir, extra)).size) throw Error(`${extra} is empty`);
        return 'signature, checksum and address';
      });
    }
    const file = (name) => join(a.dir, json(join(a.dir, name)).file);

    step('Windows portable program', () => carries(readFileSync(file('windows-x86_64.portable.json'))));
    const installed = join(work, 'windows');
    step('Windows program inside the installer', () => {
      run('7z', ['x', '-y', `-o${installed}`, resolve(file('windows-x86_64.latest.json')), 'henia.exe'], { shell: process.platform === 'win32' });
      return carries(readFileSync(join(installed, 'henia.exe')));
    });
    if (!a['no-run'] && process.platform === 'win32') step('Windows program starts and finishes a turn', () => smoke(join(installed, 'henia.exe')));

    for (const [platform, cpu] of [['darwin-aarch64', 0x0100000c], ['darwin-x86_64', 0x01000007]]) {
      step(`${platform} program`, () => {
        const program = untar(gunzipSync(readFileSync(file(`${platform}.latest.json`))))['Henia.app/Contents/MacOS/henia'];
        if (!program) throw Error('no program in the archive');
        if (program.readUInt32LE(0) !== 0xfeedfacf || program.readUInt32LE(4) !== cpu) throw Error('built for another processor');
        return carries(program);
      });
    }

    if (a.wsl) {
      const linux = (path) => run('wsl', ['-d', a.wsl, '-u', 'root', '--', 'wslpath', '-a', resolve(path).replaceAll('\\', '/')]).toString().trim();
      const shell = (script, args) => run('wsl', ['-d', a.wsl, '-u', 'root', '--', 'bash', '-s', '--', ...args], { input: script, timeout: 240_000 });
      const folder = `/tmp/henia-verify-${process.pid}`;
      step('Linux program inside the AppImage', () => {
        shell('set -e\nmkdir "$2"; cd "$2"; cp "$1" app; chmod +x app; ./app --appimage-extract > /dev/null; cp squashfs-root/usr/bin/henia "$3"', [linux(file('linux-x86_64.latest.json')), folder, `${linux(work)}/henia-linux`]);
        return carries(readFileSync(join(work, 'henia-linux')));
      });
      if (!a['no-run']) step('Linux program starts and finishes a turn', () => { shell('node "$1" "$2/squashfs-root/AppRun" >&2', [linux(join(import.meta.dirname, 'smoke.mjs')), folder]); });
      shell('rm -rf "$1"', [folder]);
    } else {
      console.log('skip Linux program: pass --wsl <distribution>');
    }

    step('Office package', () => {
      const name = 'office-runtime-linux-x86_64';
      const read = (n) => readFileSync(join(a.office, n));
      const manifest = json(join(a.office, `${name}.json`));
      const archive = read(`${name}.tar.gz`);
      for (const n of [`${name}.json`, `${name}.tar.gz`]) checkSignature(read(n), read(`${n}.sig`).toString().trim(), pubkey, a.version);
      if (manifest.version !== a.version || manifest.asset_sha256 !== sha256(archive)) throw Error('the manifest describes another package');
      const members = untar(gunzipSync(archive));
      for (const [n, { sha256: expected }] of Object.entries(manifest.files)) if (!members[n] || sha256(members[n]) !== expected) throw Error(`${n} differs from the manifest`);
      for (const n of ['office_server.py', 'office_bridge.py']) if (!members[n].equals(run('git', ['show', `${ref}:crates/henia-core/src/${n}`]))) throw Error(`${n} is not the one of the release commit`);
      if (!members['henia-core'].includes(a.version)) throw Error(`the core is not ${a.version}`);
      const previous = json(join(a['previous-office'], `${name}.json`));
      if (!manifest.compatibility.allowed_old_core_sha256.includes(previous.files['henia-core'].sha256)) throw Error(`it would refuse to replace ${previous.version}`);
      return `replaces ${previous.version}`;
    });
  } finally {
    if (existsSync(work)) rmSync(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
  }
  if (problems.length) throw Error(`${problems.length} checks failed, do not publish: ${problems.join('; ')}`);
  console.log(`Henia ${a.version}: the finished files are good.`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = {};
  for (let i = 2; i < process.argv.length; i++) {
    const key = process.argv[i].replace(/^--/, '');
    args[key] = process.argv[i + 1] && !process.argv[i + 1].startsWith('--') ? process.argv[++i] : true;
  }
  try {
    main(args);
  } catch (error) {
    console.error(`verify: ${error.message}`);
    process.exitCode = 1;
  }
}
