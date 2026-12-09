import { beforeAll, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { availabilityCore, phoneCommandAllowed } from '../e2e/availability-core';
import type { Command } from '../protocol/types';

beforeAll(() => {
  const network = readFileSync(new URL('../../../../../crates/henia-core/src/network.rs', import.meta.url), 'utf8');
  const session = [...network.split('pub fn phone_session_may')[1].split('pub fn network_may')[0].matchAll(/Command::(\w+)/g)].map((m) => m[1]).filter((name) => name !== 'ResolvePermission');
  const outer = [...network.split('pub fn network_may')[1].split('Command::SpaceCoreSend')[0].matchAll(/Command::(\w+)/g)].map((m) => m[1]);
  vi.stubGlobal('__PHONE_POLICY__', { session, outer });
});

it('allows the real root ListSpaces response but refuses it inside Office', async () => {
  expect(await availabilityCore(true).request({ type: 'ListSpaces' })).toEqual({ type: 'Spaces', spaces: [] });
  await expect(availabilityCore(true, true).request({ type: 'ListSpaces' })).rejects.toThrow('Not allowed');
});

it.each(['GetTelemetry', 'GetMemory', 'GetEngineSettings'] as const)('keeps %s protected on both paths', async (type) => {
  await expect(availabilityCore(true).request({ type })).rejects.toThrow('Not allowed');
  await expect(availabilityCore(true, true).request({ type })).rejects.toThrow('Not allowed');
});

it('preserves outer Office files and nested session history', async () => {
  const files: Command = { type: 'SpaceFiles', space_id: 'office', project_path: '/project', path: '', read: false };
  expect(phoneCommandAllowed(files)).toBe(true);
  expect(phoneCommandAllowed(files, true)).toBe(false);
  // Manual file editing (a .env with secrets) is a desktop command: a phone never gets it, nested or not.
  const edit: Command = { type: 'SpaceEdit', space_id: 'office', project_path: '/project', action: 'write', path: '.env', data: 'A=1', expected_hash: null, create: false };
  expect(phoneCommandAllowed(edit)).toBe(false);
  expect(phoneCommandAllowed(edit, true)).toBe(false);
  await expect(availabilityCore(true).request(edit)).rejects.toThrow('Not allowed');
  const core = availabilityCore(true, true);
  const { sessions } = await core.request({ type: 'ListSessions' });
  expect((await core.request({ type: 'GetSession', session_id: sessions[0].id })).session.info.id).toBe(sessions[0].id);
});

it('applies nested permissions to wrapped commands and fails closed for malformed data', () => {
  const wrap = (command: Command): Command => ({ type: 'SpaceCoreSend', space_id: 'office', connection_id: 'channel', data: JSON.stringify({ id: 1, command }) });
  expect(phoneCommandAllowed(wrap({ type: 'ListSessions' }))).toBe(true);
  expect(phoneCommandAllowed(wrap({ type: 'ListSpaces' }))).toBe(false);
  expect(phoneCommandAllowed(wrap({ type: 'GetTelemetry' }))).toBe(false);
  expect(phoneCommandAllowed({ type: 'SpaceCoreSend', space_id: 'office', connection_id: 'channel', data: '{' })).toBe(false);
});
