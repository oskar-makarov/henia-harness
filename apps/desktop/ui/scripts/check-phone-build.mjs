// Run after build:remote. Exercise the minified app, since CSS optimization can change specificity.
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';

const port = 5218, debug = 9464;
const profile = mkdtempSync(join(tmpdir(), 'henia-phone-'));
const preview = spawn(process.execPath, ['node_modules/vite/bin/vite.js', 'preview', '--mode', 'remote', '--port', String(port), '--strictPort', '--host', '127.0.0.1'], { stdio: 'ignore', windowsHide: true });
const edge = spawn('C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', ['--headless=new', `--remote-debugging-port=${debug}`, `--user-data-dir=${profile}`, '--no-first-run', '--disable-gpu', 'about:blank'], { stdio: 'ignore', windowsHide: true });
const delay = (ms) => new Promise((r) => setTimeout(r, ms));
let ws, id = 0;
const pending = new Map();
const send = (method, params = {}) => new Promise((resolve, reject) => { pending.set(++id, { resolve, reject }); ws.send(JSON.stringify({ id, method, params })); });
async function evaluate(expression) {
  const result = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
  if (result.exceptionDetails) throw Error(JSON.stringify(result.exceptionDetails));
  return result.result.value;
}
async function until(test) {
  for (let i = 0; i < 100; i++) { try { if (await test()) return; } catch {} await delay(100); }
  throw Error('Timed out waiting for the built phone app.');
}
async function click(selector) {
  const point = await evaluate(`(()=>{const e=document.querySelector(${JSON.stringify(selector)});if(!e)throw Error('Missing '+${JSON.stringify(selector)});e.scrollIntoView({block:'nearest'});const r=e.getBoundingClientRect();const x=r.x+r.width/2,y=r.y+r.height/2;if(!e.contains(document.elementFromPoint(x,y)))throw Error('Covered '+${JSON.stringify(selector)});return {x,y};})()`);
  await send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', clickCount: 1 });
  await send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'left', clickCount: 1 });
  await delay(100);
}
const out = resolve('../../../target/phone-build');
mkdirSync(out, { recursive: true });
try {
  await until(() => fetch(`http://127.0.0.1:${port}`).then((r) => r.ok));
  await until(() => fetch(`http://127.0.0.1:${debug}/json/version`).then((r) => r.ok));
  const target = await (await fetch(`http://127.0.0.1:${debug}/json/new?about:blank`, { method: 'PUT' })).json();
  ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r) => { ws.onopen = r; });
  ws.onmessage = (e) => { const r = JSON.parse(e.data), p = pending.get(r.id); if (p) { pending.delete(r.id); r.error ? p.reject(Error(r.error.message)) : p.resolve(r.result); } };
  await send('Page.enable');
  for (const [width, height] of [[320, 568], [390, 844], [430, 932], [390, 360], [844, 390]]) {
    await send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: true });
    await send('Page.navigate', { url: `http://127.0.0.1:${port}/?mock` });
    await until(() => evaluate(`!!document.querySelector('.comp textarea') && !document.querySelector('.splash')`));
    await delay(200);
    await evaluate(`(()=>{
      const assert=(v,s)=>{if(!v)throw Error(s)};
      const main=document.querySelector('.main').getBoundingClientRect();
      if(innerWidth<=640)assert(main.width>=innerWidth-24,'chat does not fill the phone width');
      assert(!document.querySelector('.rp'),'desktop panel covers phone');
      for(const e of document.querySelectorAll('.win-bar button,.main-h button,.comp-bar button,.comp-opts button,.comp textarea')){
        const r=e.getBoundingClientRect();if(!r.width||!r.height)continue;
        assert(r.left>=0&&r.right<=innerWidth+1&&r.top>=0&&r.bottom<=innerHeight+1,'control outside viewport: '+(e.getAttribute('aria-label')||e.textContent));
        if(!e.disabled)assert(e.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)),'control covered: '+e.textContent);
        if(innerWidth<=640&&e.closest('.win-bar'))assert(r.width>=44&&r.height>=44,'header touch target too small');
      }
      assert(getComputedStyle(document.querySelector('.comp-add')).display!=='none','attachment button hidden');
      return true;
    })()`);
    if (width <= 640) {
      await click('.main-h .m-only button');
      await click('.proj');
      await evaluate(`(()=>{const m=document.querySelector('.pop-menu'),r=m.getBoundingClientRect();if(r.left<0||r.right>innerWidth||r.bottom>innerHeight)throw Error('project menu offscreen');const label=m.querySelector('.project-option .trunc');label.textContent='very-long-project-name-'.repeat(20);if(m.scrollWidth>m.clientWidth+1)throw Error('project menu horizontal overflow');return true;})()`);
      await click('.project-option .mi');
      await click('.main-h .m-only button');
      const previous = await evaluate(`document.querySelector('.ses-title h3').textContent`);
      await click('.side button.ses:not(.on)');
      await until(() => evaluate(`document.querySelector('.ses-title h3').textContent!==${JSON.stringify(previous)}`));
    }
    const shot = await send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(out, `${width}x${height}.png`), Buffer.from(shot.data, 'base64'));
    console.log(JSON.stringify({ width, height, fullWidth: true, controlsVisible: true, navigation: true }));
  }
  await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 1, mobile: true });
  await send('Page.navigate', { url: `http://127.0.0.1:${port}/?mock` });
  await until(() => evaluate(`!!document.querySelector('.comp input[type=file]')`));
  await evaluate(`(()=>{const d=new DataTransfer();d.items.add(new File([Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jXioAAAAASUVORK5CYII='),c=>c.charCodeAt(0))],'phone.png',{type:'image/png'}));const input=document.querySelector('.comp input[type=file]');input.files=d.files;input.dispatchEvent(new Event('change',{bubbles:true}));return true;})()`);
  await until(() => evaluate(`!!document.querySelector('.comp-chips .attachment-preview:not(:disabled)')`));
  await click('.comp-chips .attachment-preview');
  await until(() => evaluate(`!!document.querySelector('.viewer')`));
  await send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Escape', windowsVirtualKeyCode: 27 });
  await send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Escape', windowsVirtualKeyCode: 27 });
  await click('.comp textarea');
  await send('Input.insertText', { text: 'Phone build regression message' });
  await until(() => evaluate(`!document.querySelector('.comp .rt .btn-primary').disabled`));
  await click('.comp .rt .btn-primary');
  await until(() => evaluate(`document.querySelector('.feed').textContent.includes('Phone build regression message')||document.querySelector('.queue')?.textContent.includes('Phone build regression message')`));
  console.log(JSON.stringify({ attachment: true, gallery: true, sendOrQueue: true }));
  for (const theme of ['light', 'dark']) {
    await evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`);
    await until(() => evaluate(`document.querySelector('meta[name="theme-color"]').content===getComputedStyle(document.body).backgroundColor`));
    await evaluate(`(()=>{
      if(!document.querySelector('meta[name="viewport"]').content.includes('viewport-fit=cover'))throw Error('Missing iOS viewport coverage');
      if(document.querySelector('meta[name="apple-mobile-web-app-status-bar-style"]').content!=='black')throw Error('Missing opaque PWA status bar');
      if(getComputedStyle(document.documentElement).colorScheme!==document.documentElement.dataset.theme)throw Error('Browser color scheme mismatch');
      return true;
    })()`);
    const shot = await send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(out, `theme-${theme}.png`), Buffer.from(shot.data, 'base64'));
    console.log(JSON.stringify({ theme, browserChromeMatchesCanvas: true, viewportFit: true }));
  }
  await send('Page.navigate', { url: `http://127.0.0.1:${port}/?mock&gate=welcome&ios&locale=en` });
  await until(() => evaluate(`!!document.querySelector('.gate-card form')`));
  const gate = await evaluate(`(()=>{const f=document.querySelector('.gate-card form'),input=f.querySelector('input').getBoundingClientRect(),button=f.querySelector('button').getBoundingClientRect();if(button.top-input.bottom<8)throw Error('Pairing URL/button gap missing');if(input.left<0||input.right>innerWidth||button.bottom>innerHeight)throw Error('Pairing form outside viewport');if(![...document.querySelectorAll('.gate-card button')].some(e=>e.textContent.includes('Restore saved access')))throw Error('Recovery entry missing');return{gap:button.top-input.bottom,recoveryAvailable:true};})()`);
  writeFileSync(join(out, 'gate-welcome.png'), Buffer.from((await send('Page.captureScreenshot', { format: 'png' })).data, 'base64'));
  console.log(JSON.stringify({ pairingForm: gate }));
  await send('Emulation.setDeviceMetricsOverride', { width: 320, height: 568, deviceScaleFactor: 1, mobile: true });
  await evaluate(`(()=>{const gate=document.querySelector('.gate'),card=document.querySelector('.gate-card');gate.scrollTop=0;if(card.getBoundingClientRect().top<0)throw Error('Pairing heading clipped');gate.querySelector('form button').scrollIntoView({block:'nearest'});const r=gate.querySelector('form button').getBoundingClientRect();if(r.bottom>innerHeight||r.top<0)throw Error('Pairing button unreachable on short phone');return true;})()`);
  console.log(JSON.stringify({ shortPhonePairingScrollable: true }));
  // A phone has no room for the message ticks: they are for a tablet.
  await send('Emulation.setDeviceMetricsOverride', { width: 820, height: 1180, deviceScaleFactor: 1, mobile: true });
  await send('Page.navigate', { url: `http://127.0.0.1:${port}/?mock&perf=100` });
  await until(() => evaluate(`!!document.querySelector('.comp textarea')`));
  await until(() => evaluate(`!!document.querySelector('[data-sid="demo-99"]')`));
  if (await evaluate(`!document.querySelector('[data-sid="demo-99"]').checkVisibility()`)) await click('.main-h .m-only button');
  await click('[data-sid="demo-99"]');
  await until(() => evaluate(`document.querySelectorAll('.message-nav-list button').length===50&&document.querySelector('.feed').scrollTop>100`));
  await evaluate(`(()=>{const e=document.querySelector('.message-nav-list [aria-current]'),r=e.getBoundingClientRect(),box=e.parentElement.getBoundingClientRect();if(r.top<box.top-1||r.bottom>box.bottom+1)throw Error('Active marker is hidden in long navigation');document.querySelector('.message-nav-list').scrollTop=0;return true;})()`);
  const bottom = await evaluate(`document.querySelector('.feed').scrollTop`);
  await click('.message-nav-list button:first-child');
  await until(() => evaluate(`document.querySelector('.feed').scrollTop<${bottom}-100`));
  await evaluate(`(()=>{if(document.querySelectorAll('.message-time').length<100)throw Error('Message dates missing in long transcript');return true;})()`);
  writeFileSync(join(out, 'message-navigation.png'), Buffer.from((await send('Page.captureScreenshot', { format: 'png' })).data, 'base64'));
  console.log(JSON.stringify({ tabletMessageNavigation: true, sentMessages: 50, activeMarkerVisible: true, jumpsToHistory: true, messageDates: true }));
} finally {
  if (ws?.readyState === 1) await send('Browser.close').catch(() => {});
  ws?.close();
  for (const process of [preview, edge]) if (process.pid && process.exitCode === null) spawnSync('taskkill', ['/PID', String(process.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
  if (dirname(profile) === tmpdir() && basename(profile).startsWith('henia-phone-')) try { rmSync(profile, { recursive: true, force: true }); } catch { /* Windows can release the test profile later. */ }
}
