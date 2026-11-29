import { build, preview } from 'vite';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
const network = readFileSync(new URL('../../../../crates/henia-core/src/network.rs', import.meta.url), 'utf8');
const policy = network.split('pub fn phone_session_may')[1].split('pub fn network_may')[0];
const allowed = [...policy.matchAll(/Command::(\w+)/g)].map((m) => m[1]).filter((name) => name !== 'ResolvePermission');
const outer = [...network.split('pub fn network_may')[1].split('Command::SpaceCoreSend')[0].matchAll(/Command::(\w+)/g)].map((m) => m[1]);
if (!allowed.includes('GetLimitsPanel') || allowed.includes('CreateSession') || allowed.includes('SetModel')) throw Error('Unexpected phone policy');
const mode = process.argv.includes('--remote') ? 'remote' : 'production';
const outDir = fileURLToPath(new URL(`../../../../.test-runtime/availability-${mode}`, import.meta.url));
await build({ mode, logLevel: 'error', define: { __PHONE_POLICY__: JSON.stringify({ session: allowed, outer }) }, build: { outDir, emptyOutDir: true, rollupOptions: { input: {
  availability: fileURLToPath(new URL('../src/e2e/availability.html', import.meta.url)), office: fileURLToPath(new URL('../src/e2e/availability-host.html', import.meta.url)),
} } } });
const server = await preview({ mode, logLevel: 'error', build: { outDir }, preview: { host: '127.0.0.1', port: 0, strictPort: false }, plugins: [{ name: 'stop-owned-availability', configurePreviewServer(instance) {
  instance.middlewares.use('/__stop-availability', (_req, res) => { res.end('stopped'); setTimeout(stop, 10); });
} }] });
server.httpServer.ref();
console.log(JSON.stringify({ pid: process.pid, mode, url: `http://127.0.0.1:${server.httpServer.address().port}/src/e2e/availability.html?notasks=1` }));
const stop = async () => { setTimeout(() => process.exit(0), 1000).unref(); server.httpServer.closeAllConnections(); await new Promise((done) => server.httpServer.close(done)); process.exit(0); };
process.on('SIGINT', stop); process.on('SIGTERM', stop);
