import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import test from 'node:test';
import { checkSignature, missingScripts, untar } from './verify-release.mjs';

const { publicKey, privateKey } = generateKeyPairSync('ed25519');
const id = Buffer.from('12345678');
const b64 = (text) => Buffer.from(text).toString('base64');
const keyLine = (keyId) => b64(`untrusted comment: key\n${Buffer.concat([Buffer.from('Ed'), keyId, publicKey.export({ format: 'der', type: 'spki' }).subarray(-32)]).toString('base64')}\n`);
function signed(bytes, version) {
  const main = sign(null, createHash('blake2b512').update(bytes).digest(), privateKey);
  const comment = `timestamp:1\tfile:x\tversion:${version}`;
  const global = sign(null, Buffer.concat([main, Buffer.from(comment)]), privateKey);
  return b64(`untrusted comment: s\n${Buffer.concat([Buffer.from('ED'), id, main]).toString('base64')}\ntrusted comment: ${comment}\n${global.toString('base64')}\n`);
}

test('a signature must match the file, the key and the version', () => {
  const file = Buffer.from('program');
  const good = signed(file, '1.2.3');
  checkSignature(file, good, keyLine(id), '1.2.3');
  assert.throws(() => checkSignature(Buffer.from('changed'), good, keyLine(id), '1.2.3'), /does not match/);
  assert.throws(() => checkSignature(file, good, keyLine(Buffer.from('87654321')), '1.2.3'), /another key/);
  assert.throws(() => checkSignature(file, good, keyLine(id), '1.2.4'), /not signed for version/);
  const forged = b64(Buffer.from(good, 'base64').toString().replace('version:1.2.3', 'version:1.2.4'));
  assert.throws(() => checkSignature(file, forged, keyLine(id), '1.2.4'), /comment was changed/);
});

test('a script with other line ends counts as missing', () => {
  const scripts = { 'a.py': Buffer.from('one\ntwo\n'), 'b.js': Buffer.from('x\n') };
  assert.deepEqual(missingScripts(Buffer.from('..one\ntwo\n..x\n'), scripts), []);
  assert.deepEqual(missingScripts(Buffer.from('..one\r\ntwo\r\n..x\n'), scripts), ['a.py']);
});

test('reads the files of a tar', () => {
  const header = Buffer.alloc(512);
  header.write('dir/file', 0);
  header.write('00000000003\0', 124);
  const body = Buffer.alloc(512);
  body.write('abc');
  assert.deepEqual(Object.entries(untar(Buffer.concat([header, body, Buffer.alloc(1024)]))).map(([n, b]) => [n, b.toString()]), [['dir/file', 'abc']]);
});
