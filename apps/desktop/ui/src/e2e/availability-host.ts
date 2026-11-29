import { availabilityCore } from './availability-core';
import type { ClientMessage } from '../protocol/types';
const core = availabilityCore(import.meta.env.MODE === 'remote', true);
const space = '12345678901234567890123456789012';
const channel = crypto.randomUUID();
const frame = document.createElement('iframe');
frame.style.cssText = 'width:100%;height:100dvh;border:0;display:block';
const params = new URLSearchParams(location.search);
params.set('space', space); params.set('channel', channel);
frame.src = `./availability.html?${params}`;
let connection: string | null = null;
const fileCalls: { path: string; read: boolean }[] = [];
Object.assign(window, { availabilityFiles: fileCalls });
const post = (message: object) => frame.contentWindow!.postMessage({ h: 'henia.space.v1', space_id: space, channel, connection_id: connection, type: 'data', data: JSON.stringify(message) }, location.origin);
core.subscribe((session_id, event) => { if (connection) post({ kind: 'event', session_id, event }); });
addEventListener('message', async (event) => {
  const data = event.data;
  if (event.source !== frame.contentWindow || event.origin !== location.origin || data?.channel !== channel || data?.space_id !== space) return;
  if (data.type === 'open') { connection = data.connection_id; post({ kind: 'hello', protocol_version: 1, core_version: 'fixture' }); }
  if (data.type === 'files') {
    fileCalls.push({ path: data.path, read: data.read });
    const result = data.read ? { scope: 1, data: 'Office Files fixture content' } : { scope: 1, files: [{ name: 'fixture.txt', is_dir: false }] };
    frame.contentWindow!.postMessage({ h: 'henia.space.v1', space_id: space, channel, type: 'files', id: data.id, result }, location.origin);
  }
  if (data.type === 'send') {
    const request = JSON.parse(data.data) as ClientMessage;
    try { post({ kind: 'response', id: request.id, result: await core.request(request.command), error: null }); }
    catch (error) { post({ kind: 'response', id: request.id, result: null, error: String(error) }); }
  }
});
document.body.append(frame);
