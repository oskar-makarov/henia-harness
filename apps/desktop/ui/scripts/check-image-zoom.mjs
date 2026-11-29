import assert from 'node:assert/strict';
import { build, preview } from 'vite';
import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';

const output = resolve('../../../target/image-zoom-production');
const profile = mkdtempSync(join(tmpdir(), 'henia-image-zoom-'));
let server, browser, socket, sequence = 0;
const pending = new Map();
const delay = (ms) => new Promise((done) => setTimeout(done, ms));
async function until(test, label) {
  for (let i = 0; i < 100; i++) { try { const value = await test(); if (value) return value; } catch {} await delay(50); }
  throw Error(`Timed out: ${label}`);
}
const send = (method, params = {}) => new Promise((resolve, reject) => {
  const id = ++sequence;
  const timer = setTimeout(() => { pending.delete(id); reject(Error(`CDP timeout: ${method}`)); }, 10000);
  pending.set(id, { resolve, reject, timer });
  socket.send(JSON.stringify({ id, method, params }));
});
async function evaluate(expression) {
  const result = await send('Runtime.evaluate', { expression, returnByValue: true });
  if (result.exceptionDetails) throw Error(JSON.stringify(result.exceptionDetails));
  return result.result.value;
}
const sample = () => evaluate(`(()=>{const el=document.querySelector('.image-zoom'),img=el.querySelector('img'),a=img.getBoundingClientRect(),b=el.getBoundingClientRect();return {scale:Number(el.dataset.zoom),image:{x:a.x,y:a.y,width:a.width,height:a.height},box:{x:b.x,y:b.y,width:b.width,height:b.height},natural:[img.naturalWidth,img.naturalHeight],window:[innerWidth,innerHeight],body:document.documentElement.scrollWidth}})()`);
async function wheel(point, deltaY) {
  await send('Input.dispatchMouseEvent', { type: 'mouseWheel', ...point, deltaX: 0, deltaY, modifiers: 2 });
  await delay(40);
}
async function click(point, count = 1) {
  await send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', buttons: 1, clickCount: count });
  await send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'left', buttons: 0, clickCount: count });
}
try {
  await build({ build: { outDir: output, emptyOutDir: true, rollupOptions: { input: { zoom: resolve('src/e2e/image-zoom.html') } } } });
  server = await preview({ build: { outDir: output }, preview: { host: '127.0.0.1', port: 0, strictPort: false } });
  browser = spawn(process.env.HENIA_TEST_BROWSER ?? 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--disable-gpu', 'about:blank'], { stdio: 'ignore', windowsHide: true });
  const port = await until(() => readFileSync(join(profile, 'DevToolsActivePort'), 'utf8').split('\n')[0], 'browser');
  const page = await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: 'PUT' }).then((r) => r.json());
  socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((done, fail) => { socket.onopen = done; socket.onerror = fail; });
  socket.onmessage = ({ data }) => {
    const reply = JSON.parse(String(data)), p = pending.get(reply.id);
    if (!p) return;
    clearTimeout(p.timer); pending.delete(reply.id);
    if (reply.error) p.reject(Error(reply.error.message)); else p.resolve(reply.result);
  };
  await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 720, deviceScaleFactor: 1, mobile: false });
  await send('Page.navigate', { url: `http://127.0.0.1:${server.httpServer.address().port}/src/e2e/image-zoom.html?mock` });
  await until(async () => { const s = await sample(); return s.natural[0] === 1600 && s.image.width > 0; }, 'wide image');
  const original = await sample();
  const center = { x: original.box.x + original.box.width / 2, y: original.box.y + original.box.height / 2 };
  for (let i = 0; i < 6; i++) await wheel(center, -120);
  const large = await sample();
  assert.deepEqual(large.box, original.box, 'zoom must never enlarge its viewport');
  assert.equal(large.body, 1100, 'image must not expand the app');
  assert.equal(large.scale, 4);
  assert(Math.abs(large.image.x + large.image.width / 2 - center.x) < 1);
  assert(Math.abs(large.image.y + large.image.height / 2 - center.y) < 1);
  const point = { x: center.x - 100, y: center.y - 50 };
  const fraction = [(point.x - large.image.x) / large.image.width, (point.y - large.image.y) / large.image.height];
  await wheel(point, 120);
  const changed = await sample();
  const error = [changed.image.x + fraction[0] * changed.image.width - point.x, changed.image.y + fraction[1] * changed.image.height - point.y];
  assert(error.every((n) => Math.abs(n) < 1), `anchor drift: ${error}`);
  for (let i = 0; i < 5; i++) {
    await send('Input.dispatchMouseEvent', { type: 'mousePressed', ...center, button: 'left', buttons: 1, clickCount: 1 });
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: original.box.x + original.box.width - 10, y: original.box.y + original.box.height - 10, button: 'left', buttons: 1 });
    await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: original.box.x + original.box.width - 10, y: original.box.y + original.box.height - 10, button: 'left', buttons: 0, clickCount: 1 });
  }
  const panned = await sample();
  assert(Math.abs(panned.image.x - panned.box.x) < 1 && Math.abs(panned.image.y - panned.box.y) < 1, 'drag stops at both image edges');
  await click(center); await click(center, 2);
  await until(async () => (await sample()).scale === 1, 'double click fit');
  await send('Emulation.setDeviceMetricsOverride', { width: 800, height: 600, deviceScaleFactor: 1, mobile: false });
  await until(async () => { const s = await sample(); return s.window[0] === 800 && s.box.width < 800 && s.image.width > 0 && s.image.width <= s.box.width + 1 && s.image.height <= s.box.height + 1; }, 'resize fit');
  const resized = await sample();
  assert(resized.image.width <= resized.box.width + 1 && resized.image.height <= resized.box.height + 1);
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowRight', code: 'ArrowRight', windowsVirtualKeyCode: 39 });
  await until(async () => { const s = await sample(); return s.natural[0] === 900 && s.image.width > 0; }, 'portrait');
  const portrait = await sample();
  assert.equal(portrait.scale, 1); assert(portrait.image.height <= portrait.box.height + 1);
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowRight', code: 'ArrowRight', windowsVirtualKeyCode: 39 });
  await until(async () => { const s = await sample(); return s.natural[0] === 160 && s.image.width > 0; }, 'small image');
  const small = await sample();
  assert.equal(small.image.width, 160, 'fit does not upscale small pictures');
  assert(Math.abs(small.image.x + 80 - small.box.x - small.box.width / 2) < 1);
  console.log(JSON.stringify({ stableViewport: true, cursorAnchorError: error, boundedDrag: true, doubleClickFit: true, resize: true, portrait: true, smallImageNaturalSize: true }));
} finally {
  if (socket?.readyState === 1) await send('Browser.close').catch(() => {});
  socket?.close();
  for (const p of pending.values()) clearTimeout(p.timer);
  if (browser?.pid && browser.exitCode === null) spawnSync('taskkill', ['/PID', String(browser.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
  if (server) { server.httpServer.closeAllConnections(); await new Promise((done) => server.httpServer.close(done)); }
  if (dirname(profile) === tmpdir() && basename(profile).startsWith('henia-image-zoom-')) {
    try { rmSync(profile, { recursive: true, force: true }); } catch { /* The owned browser may still release its files. */ }
  }
}
