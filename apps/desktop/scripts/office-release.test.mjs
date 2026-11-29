import { test } from 'node:test';
import assert from 'node:assert/strict';
import { gunzipSync } from 'node:zlib';
import { createHash } from 'node:crypto';
import { archive, packageModule, NAMES } from './office-release.mjs';

const files = { 'henia-core': Buffer.from([127, 69, 76, 70, 1, 2, 3]), 'office_server.py': Buffer.from('server\n'), 'office_bridge.py': Buffer.from('bridge\n') };
const compatibility = { allowed_old_core_sha256: ['a'.repeat(64)], schema_policy: 'unchanged' };
test('reproducible USTAR has exactly three regular members and exact file bytes', () => {
  const first = packageModule(files, '0.1.29', compatibility);
  assert.deepEqual(first, packageModule(files, '0.1.29', compatibility));
  const tar = gunzipSync(first.bytes);
  let offset = 0;
  for (const name of NAMES) {
    const header = tar.subarray(offset, offset + 512);
    assert.equal(header.subarray(0, 100).toString().replace(/\0.*$/, ''), name);
    assert.equal(header[156], 48); assert.equal(header.subarray(257, 263).toString(), 'ustar\0');
    assert.equal(Number.parseInt(header.subarray(136, 148).toString(), 8), 0);
    const size = Number.parseInt(header.subarray(124, 136).toString(), 8);
    const body = tar.subarray(offset + 512, offset + 512 + size);
    assert.deepEqual(body, files[name]);
    offset += 512 + Math.ceil(size / 512) * 512;
  }
  assert.equal(tar.length - offset, 1024); assert.ok(tar.subarray(offset).every(byte => byte === 0));
  const manifest = JSON.parse(first.manifest);
  assert.equal(manifest.asset_size, first.bytes.length);
  assert.equal(manifest.asset_sha256, createHash('sha256').update(first.bytes).digest('hex'));
  assert.deepEqual(Object.keys(manifest.files), NAMES);
});
test('rejects additional members, non ELF, invalid version and unproven schema policy', () => {
  assert.throws(() => archive({ ...files, 'secret.txt': Buffer.from('secret') }));
  assert.throws(() => archive({ ...files, 'henia-core': Buffer.from('MZ') }));
  assert.throws(() => packageModule(files, '../0.1.29', compatibility));
  assert.throws(() => packageModule(files, '0.1.29', { ...compatibility, schema_policy: 'migrate' }));
  assert.throws(() => packageModule(files, '0.1.29', { ...compatibility, allowed_old_core_sha256: [] }));
  assert.throws(() => packageModule(files, '0.1.29', { ...compatibility, verified: true }));
});
