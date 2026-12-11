import { afterEach, expect, it, vi } from 'vitest';
import { WsTransport, type SocketLike } from './ws';
import { t } from '../i18n';

afterEach(() => vi.useRealTimers());

function fixture(open = true) {
  const socket: SocketLike = { readyState: 1, send: vi.fn(), close: vi.fn(), onmessage: null, onclose: null };
  const transport = new WsTransport('', () => socket);
  const receive = (message: unknown) => socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify(message) }));
  const hello = () => receive({ kind: 'hello', protocol_version: 1 });
  if (open) hello();
  return { socket, transport, receive, hello };
}

it('cancels a queued attachment and never sends it when the connection opens', async () => {
  const { transport, socket, hello } = fixture(false);
  const controller = new AbortController();
  const cancelled = transport.request({ type: 'SaveAttachment', session_id: 's', name: 'one.png', data: 'YQ==' }, { signal: controller.signal });
  const rejected = expect(cancelled).rejects.toMatchObject({ name: 'AbortError' });
  controller.abort();
  await rejected;
  hello();
  expect(socket.send).not.toHaveBeenCalled();
  transport.close();
});

it('times out a lost answer and lets the next request complete without accepting a late reply', async () => {
  vi.useFakeTimers();
  const { transport, socket, receive } = fixture();
  const first = transport.request({ type: 'SaveAttachment', session_id: 's', name: 'one.png', data: 'YQ==' }, { timeoutMs: 100 });
  const rejected = expect(first).rejects.toThrow('acknowledge');
  await vi.advanceTimersByTimeAsync(100);
  await rejected;
  const second = transport.request({ type: 'SaveAttachment', session_id: 's', name: 'two.png', data: 'Yg==' }, { timeoutMs: 100 });
  const messages = vi.mocked(socket.send).mock.calls.map(([text]) => JSON.parse(text));
  receive({ kind: 'response', id: messages[0].id, result: { type: 'Attachment', path: '/old' }, error: null });
  receive({ kind: 'response', id: messages[1].id, result: { type: 'Attachment', path: '/new' }, error: null });
  await expect(second).resolves.toEqual({ type: 'Attachment', path: '/new' });
  transport.close();
  expect(vi.getTimerCount()).toBe(0);
});

it('rejects send failures and explicit close instead of leaving uploads pending', async () => {
  const { transport, socket } = fixture();
  vi.mocked(socket.send).mockImplementationOnce(() => { throw new Error('send failed'); });
  await expect(transport.request({ type: 'ListSessions' })).rejects.toThrow('send failed');
  const pending = transport.request({ type: 'ListSessions' });
  const rejected = expect(pending).rejects.toThrow('closed');
  transport.close();
  await rejected;
  await expect(transport.request({ type: 'ListSessions' })).rejects.toThrow('closed');
});

it('bounds the default Hello wait and rejects late messages from the old socket', async () => {
  vi.useFakeTimers();
  const sockets: SocketLike[] = [];
  const transport = new WsTransport('', () => {
    const socket: SocketLike = { readyState: 0, send: vi.fn(), onmessage: null, onclose: null, close: vi.fn(() => socket.onclose?.({ code: 1000 } as CloseEvent)) };
    sockets.push(socket); return socket;
  });
  try {
    await vi.advanceTimersByTimeAsync(14999);
    expect(sockets[0].close).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(251);
    expect(sockets).toHaveLength(2);
    const hello = new MessageEvent('message', { data: JSON.stringify({ kind: 'hello', protocol_version: 1 }) });
    sockets[0].onmessage?.(hello);
    expect(transport.state).not.toBe('open');
    sockets[1].onmessage?.(hello);
    expect(transport.state).toBe('open');
  } finally { transport.close(); }
  expect(vi.getTimerCount()).toBe(0);
});

it('bounds an optional60s Hello deadline without resetting it for intermediate messages', async () => {
  vi.useFakeTimers();
  const socket: SocketLike = { readyState: 0, send: vi.fn(), onmessage: null, onclose: null, close: vi.fn(() => socket.onclose?.({ code: 1000 } as CloseEvent)) };
  const transport = new WsTransport('', () => socket, () => false, 60000);
  try {
    await vi.advanceTimersByTimeAsync(30000);
    socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify({ kind: 'response', id: -1, error: null, result: null }) }));
    await vi.advanceTimersByTimeAsync(29999);
    expect(socket.close).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(socket.close).toHaveBeenCalledTimes(1);
    expect(transport.state).toBe('closed');
  } finally { transport.close(); }
  expect(vi.getTimerCount()).toBe(0);
});

it('says a message cut off by a lost connection was not delivered, also one on its way to Office', async () => {
  const { transport, socket } = fixture();
  const sent = transport.request({ type: 'SendMessage', session_id: 's', text: 'hi' });
  const relayed = transport.request({ type: 'SpaceCoreSend', space_id: 'o', connection_id: 'c', data: JSON.stringify({ id: 1, command: { type: 'SendMessage', session_id: 's', text: 'hi' } }) });
  const other = transport.request({ type: 'ListSessions' });
  const failures = Promise.all([
    expect(sent).rejects.toThrow(t('core.notDelivered')),
    expect(relayed).rejects.toThrow(t('core.notDelivered')),
    expect(other).rejects.toThrow('The connection to the core was lost.'),
  ]);
  socket.onclose?.({ code: 1006 } as CloseEvent);
  await failures;
  transport.close();
});
