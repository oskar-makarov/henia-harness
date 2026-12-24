// Release steps of Henia, run by .github/workflows/release.yml and by hand with a test key.
//
//   node release.mjs collect  --version 0.2.0 --platform windows-x86_64 --base <server> --out release
//       Finds this platform's builds under target/release/bundle, renames them per platform,
//       signs the portable exe (Windows) with the key in TAURI_SIGNING_PRIVATE_KEY, and
//       writes one entry per build kind: release/<platform>.latest.json, <platform>.portable.json.
//       A macOS disk image is copied too, as Henia_<version>_<platform>.dmg, for people who
//       install by hand: it is uploaded with the build but is in no manifest.
//   node release.mjs manifest --version 0.2.0 --notes-file notes.md --dir release
//       Joins the entries of every platform into release/latest.json and release/portable.json.
//   node release.mjs upload   --base <server> --version 0.2.0 --dir release [--channel stable --manifests]
//       PUTs the build files, or with --manifests the two manifests of the channel, with the
//       token in HENIA_UPDATE_TOKEN. The token and the key are never printed.
//       Files over the part size (HENIA_UPLOAD_PART_SIZE, 50 MiB) go in parts, as the server
//       takes at most 100 MB per request. Any failed file makes the command exit non-zero.
//       Manifests are uploaded only after every file they list answers HEAD with its size.
//
// The files and their names follow infra/update-worker: /v1/files/<version>/<name> for
// builds, /v1/<channel>/latest.json and portable.json for manifests.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';

const ROOT = resolve(import.meta.dirname, '../../..');
const TARGET = process.env.CARGO_TARGET_DIR ?? join(ROOT, 'target');
const BUNDLE = join(TARGET, 'release', 'bundle');
const SAFE_NAME = /^[A-Za-z0-9._-]+$/;

function args() {
  const out = { _: process.argv[2] };
  for (let i = 3; i < process.argv.length; i++) {
    const key = process.argv[i].replace(/^--/, '');
    const next = process.argv[i + 1];
    if (next === undefined || next.startsWith('--')) out[key] = true;
    else out[key] = process.argv[++i];
  }
  return out;
}

function fail(message) {
  console.error(`release: ${message}`);
  process.exit(1);
}

function need(a, ...keys) {
  for (const k of keys) if (!a[k] || a[k] === true) fail(`--${k} is required`);
}

/** Every file under a folder, recursively. */
function files(dir) {
  if (!existsSync(dir)) return [];
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });
}

/** Signs a file with the Tauri signer, bound to the version; returns the base64 signature. */
function sign(file, version) {
  if (!process.env.TAURI_SIGNING_PRIVATE_KEY && !process.env.TAURI_SIGNING_PRIVATE_KEY_PATH) fail('TAURI_SIGNING_PRIVATE_KEY is not set');
  const tauri = join(ROOT, 'apps/desktop/ui/node_modules/@tauri-apps/cli/tauri.js');
  const env = { ...process.env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? '' };
  // The signer prints the signature and the key path, never the key itself; keep its output quiet anyway.
  const r = spawnSync(process.execPath, [tauri, 'signer', 'sign', '--app-version', version, file], { env, stdio: ['ignore', 'ignore', 'pipe'] });
  if (r.status !== 0) fail(`signing ${basename(file)} failed: ${String(r.stderr).split('\n').find((l) => l.trim()) ?? r.status}`);
  return readFileSync(`${file}.sig`, 'utf8').trim();
}

function entry(file, base, version, signature) {
  const name = basename(file);
  if (!SAFE_NAME.test(name)) fail(`unsafe file name ${name}`);
  const bytes = readFileSync(file);
  return {
    file: name,
    url: `${base.replace(/\/$/, '')}/v1/files/${version}/${name}`,
    signature,
    size: bytes.length,
    sha256: createHash('sha256').update(bytes).digest('hex'),
  };
}

/** The updater artifact Tauri built for a platform, and its signature file. */
function updaterArtifact(platform, version) {
  const all = files(BUNDLE);
  const pick = (test) => all.find((f) => test(f) && existsSync(`${f}.sig`));
  if (platform.startsWith('windows')) return pick((f) => /nsis[\\/].*-setup\.exe$/.test(f) && basename(f).includes(`_${version}_`));
  if (platform.startsWith('linux')) return pick((f) => f.endsWith('.AppImage') && basename(f).includes(`_${version}_`));
  return pick((f) => f.endsWith('.app.tar.gz'));
}

function collect(a) {
  need(a, 'version', 'platform', 'base', 'out');
  mkdirSync(a.out, { recursive: true });
  const built = updaterArtifact(a.platform, a.version);
  if (!built) fail(`no signed updater artifact for ${a.platform} under ${BUNDLE}`);
  // One name per platform: two macOS builds would otherwise both be Henia.app.tar.gz.
  const ext = built.endsWith('.app.tar.gz') ? '.app.tar.gz' : built.slice(built.lastIndexOf('.'));
  const name = `Henia_${a.version}_${a.platform}${ext}`;
  copyFileSync(built, join(a.out, name));
  // Signed again, bound to the version like the portable exe: the app refuses a signature without it.
  const installed = entry(join(a.out, name), a.base, a.version, sign(join(a.out, name), a.version));
  const extras = [];
  const dmg = a.platform.startsWith('darwin') && files(BUNDLE).find((f) => f.endsWith('.dmg') && basename(f).includes(`_${a.version}_`));
  if (dmg) {
    const dmgName = `Henia_${a.version}_${a.platform}.dmg`;
    copyFileSync(dmg, join(a.out, dmgName));
    extras.push(dmgName);
    console.log(`disk image: ${dmgName}`);
  }
  writeFileSync(join(a.out, `${a.platform}.latest.json`), JSON.stringify({ platform: a.platform, ...installed, extras }, null, 2));
  console.log(`installed: ${name}`);
  if (a.platform.startsWith('windows')) {
    const exe = join(TARGET, 'release', 'henia.exe');
    if (!existsSync(exe)) fail(`no portable exe at ${exe}`);
    const portableName = `henia_${a.version}_${a.platform}_portable.exe`;
    const portable = join(a.out, portableName);
    copyFileSync(exe, portable);
    const signature = sign(portable, a.version);
    writeFileSync(join(a.out, `${a.platform}.portable.json`), JSON.stringify({ platform: a.platform, ...entry(portable, a.base, a.version, signature) }, null, 2));
    console.log(`portable: ${portableName}`);
  }
}

function manifest(a) {
  need(a, 'version', 'dir');
  const notesFile = a['notes-file'] ?? join(ROOT, 'docs', 'releases', `${a.version}.md`);
  if (!existsSync(notesFile)) fail(`English release notes are required: ${notesFile}`);
  const notes = readFileSync(notesFile, 'utf8').trim();
  if (!notes) fail('English release notes must not be empty');
  const pub_date = new Date().toISOString();
  for (const kind of ['latest', 'portable']) {
    const parts = readdirSync(a.dir).filter((f) => f.endsWith(`.${kind}.json`));
    if (!parts.length) {
      if (kind === 'latest') fail('no platform entries to join');
      continue;
    }
    const platforms = {};
    for (const p of parts) {
      const e = JSON.parse(readFileSync(join(a.dir, p), 'utf8'));
      if (!existsSync(join(a.dir, e.file))) fail(`${e.file} is listed but missing`);
      // Installed builds use Tauri's static format; portable ones also carry size and checksum.
      platforms[e.platform] = kind === 'latest' ? { url: e.url, signature: e.signature } : { url: e.url, signature: e.signature, size: e.size, sha256: e.sha256 };
    }
    writeFileSync(join(a.dir, `${kind}.json`), JSON.stringify({ version: a.version, notes, pub_date, platforms }, null, 2));
    console.log(`${kind}.json: ${Object.keys(platforms).join(', ')}`);
  }
}

/** `fetch` that tries again when the connection breaks. An answer of the server, good or bad, is final. */
async function reach(url, options) {
  for (let left = 5; ; left--) {
    try {
      return await fetch(url, options);
    } catch (error) {
      if (!left) throw error;
      await new Promise((r) => setTimeout(r, 1000));
    }
  }
}

async function put(url, body, token) {
  const r = await reach(url, { method: 'PUT', body, headers: { Authorization: `Bearer ${token}` } });
  return r.status;
}

// Below Cloudflare's 100 MB (decimal) request limit, and at least R2's 5 MiB minimum part.
const PART_SIZE = Number(process.env.HENIA_UPLOAD_PART_SIZE) || 50 * 1024 * 1024;

/** One file in parts (infra/update-worker multipart). Returns the final status; drops the upload on failure. */
async function putParts(url, bytes, token) {
  const auth = { Authorization: `Bearer ${token}` };
  const started = await reach(`${url}?uploads`, { method: 'POST', headers: auth });
  if (started.status !== 201) return started.status;
  const { uploadId } = await started.json();
  const at = `${url}?uploadId=${encodeURIComponent(uploadId)}`;
  try {
    const parts = [];
    for (let n = 1, offset = 0; offset < bytes.length; n++, offset += PART_SIZE) {
      const chunk = bytes.subarray(offset, offset + PART_SIZE);
      let r;
      for (let attempt = 1; attempt <= 3; attempt++) {
        r = await reach(`${at}&partNumber=${n}`, { method: 'PUT', body: chunk, headers: auth }).catch(() => null);
        if (r?.ok) break;
      }
      if (!r?.ok) throw new Error(`part ${n} answered ${r?.status ?? 'no response'}`);
      parts.push(await r.json());
      console.log(`  part ${n}/${Math.ceil(bytes.length / PART_SIZE)}`);
    }
    const done = await reach(at, { method: 'POST', body: JSON.stringify({ parts }), headers: { ...auth, 'content-type': 'application/json' } });
    if (done.status !== 201) throw Object.assign(new Error(`completing answered ${done.status}`), { status: done.status });
    return done.status;
  } catch (e) {
    await reach(at, { method: 'DELETE', headers: auth }).catch(() => {});
    if (e.status) return e.status;
    throw e;
  }
}

/** Every file a manifest points to must be on the server, with the size built here. */
async function checkListed(a, manifestFile) {
  const sizes = {};
  for (const f of readdirSync(a.dir).filter((f) => /\.(latest|portable)\.json$/.test(f))) {
    const e = JSON.parse(readFileSync(join(a.dir, f), 'utf8'));
    if (e.file && e.size != null) sizes[e.file] = e.size;
  }
  const problems = [];
  const { platforms = {} } = JSON.parse(readFileSync(manifestFile, 'utf8'));
  for (const [platform, { url }] of Object.entries(platforms)) {
    const name = basename(new URL(url).pathname);
    const r = await reach(url, { method: 'HEAD' }).catch(() => null);
    if (!r) problems.push(`${platform}: ${name} did not answer`);
    else if (r.status !== 200) problems.push(`${platform}: ${name} answered ${r.status}`);
    else if (sizes[name] != null && Number(r.headers.get('content-length')) !== sizes[name]) {
      problems.push(`${platform}: ${name} is ${r.headers.get('content-length')} bytes on the server, ${sizes[name]} here`);
    }
  }
  return problems;
}

async function upload(a) {
  need(a, 'base', 'version', 'dir');
  const token = process.env.HENIA_UPDATE_TOKEN;
  if (!token) fail('HENIA_UPDATE_TOKEN is not set');
  const base = a.base.replace(/\/$/, '');
  if (a.manifests) {
    need(a, 'channel');
    if (!['stable', 'beta'].includes(a.channel)) fail(`unknown channel ${a.channel}`);
    const kinds = ['latest', 'portable'].filter((kind) => existsSync(join(a.dir, `${kind}.json`)));
    // All checked before any is sent: a manifest must never point at a file that is not there.
    const problems = [];
    for (const kind of kinds) problems.push(...(await checkListed(a, join(a.dir, `${kind}.json`))).map((p) => `${kind}.json ${p}`));
    if (problems.length) fail(`manifests not uploaded, files missing on the server:\n  ${problems.join('\n  ')}`);
    for (const kind of kinds) {
      const status = await put(`${base}/v1/${a.channel}/${kind}.json`, readFileSync(join(a.dir, `${kind}.json`)), token).catch(() => 0);
      if (status < 200 || status > 299) fail(`${kind}.json upload answered ${status || 'no response'}`);
      console.log(`uploaded ${a.channel}/${kind}.json`);
    }
    return;
  }
  const entries = readdirSync(a.dir).filter((f) => /\.(latest|portable)\.json$/.test(f)).map((f) => JSON.parse(readFileSync(join(a.dir, f), 'utf8')));
  const failed = [];
  for (const e of entries) {
    for (const name of [e.file, ...(e.extras ?? [])]) {
      const url = `${base}/v1/files/${a.version}/${name}`;
      const bytes = readFileSync(join(a.dir, name));
      let status;
      try {
        status = bytes.length > PART_SIZE ? await putParts(url, bytes, token) : await put(url, bytes, token);
      } catch (err) {
        failed.push(`${name}: ${err.message}`);
        continue;
      }
      // Files are written once: 409 means this exact release step ran before.
      if (status === 409) console.log(`already there: ${name}`);
      else if (status < 200 || status > 299) failed.push(`${name}: answered ${status}`);
      else console.log(`uploaded ${name}`);
    }
  }
  if (failed.length) fail(`upload failed:\n  ${failed.join('\n  ')}`);
}

const a = args();
const commands = { collect, manifest, upload };
if (!commands[a._]) fail('use collect, manifest or upload');
await commands[a._](a);
