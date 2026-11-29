import { MockTransport } from '../transport/mock';
import type { Command, Transport } from '../protocol/types';
import { expectAnswer } from '../protocol/types';

// Список извлекается build script из неизменённого network.rs.
declare const __PHONE_POLICY__: { session: string[]; outer: string[] };
export function phoneCommandAllowed(command: Command, nested = false): boolean {
  if (!nested && command.type === 'SpaceCoreSend') {
    try { return new TextEncoder().encode(command.data).length <= 48 << 20 && phoneCommandAllowed(JSON.parse(command.data).command, true); }
    catch { return false; }
  }
  if (command.type === 'ResolvePermission') return ['AllowOnce', 'Deny'].includes(command.decision.type);
  return __PHONE_POLICY__.session.includes(command.type) || (!nested && __PHONE_POLICY__.outer.includes(command.type));
}
export function availabilityCore(phone: boolean, nested = false): Transport {
  const core = new MockTransport(0.01);
  const request: Transport['request'] = async (command) => {
    if (phone && !phoneCommandAllowed(command, nested)) throw new Error(`Not allowed from the network: ${command.type}`);
    if (command.type === 'ReadMedia' && command.path.endsWith('/fixture.txt')) {
      const bytes = new TextEncoder().encode('Document preview fixture content');
      const chunk = bytes.slice(command.offset, command.offset + command.length);
      return expectAnswer(command, { type: 'MediaData', data: btoa(String.fromCharCode(...chunk)), mime: 'text/plain', total_size: bytes.length });
    }
    return core.request(command);
  };
  return { request, subscribe: core.subscribe.bind(core), onState: core.onState.bind(core) };
}
export type Operation = { command: Command; outcome: 'pending' | 'ok' | 'denied' | 'error' };
