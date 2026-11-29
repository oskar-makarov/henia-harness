import { MockTransport } from '../transport/mock';
import type { ClientMessage } from '../protocol/types';

// Fixture host для настоящего SpaceSocket/WsTransport в Office iframe.
const core = new MockTransport();
const space = '12345678901234567890123456789012';
const channel = crypto.randomUUID();
const frame = document.createElement('iframe');
frame.style.cssText = 'width:100%;height:100dvh;border:0;display:block';
const params = new URLSearchParams(location.search);
params.set('space', space); params.set('channel', channel);
frame.src = `./slash.html?${params}`;
addEventListener('message', async (event) => {
  const data = event.data;
  if (event.source !== frame.contentWindow || event.origin !== location.origin || data?.channel !== channel || data?.space_id !== space) return;
  const post = (message: object) => frame.contentWindow!.postMessage({ h: 'henia.space.v1', space_id: space, channel, connection_id: data.connection_id, type: 'data', data: JSON.stringify(message) }, location.origin);
  if (data.type === 'open') post({ kind: 'hello', protocol_version: 1, core_version: 'fixture' });
  if (data.type === 'send') {
    const request = JSON.parse(data.data) as ClientMessage;
    try { post({ kind: 'response', id: request.id, result: await core.request(request.command), error: null }); }
    catch (error) { post({ kind: 'response', id: request.id, result: null, error: String(error) }); }
  }
});
document.body.append(frame);
