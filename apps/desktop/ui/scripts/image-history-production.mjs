import { build, preview } from 'vite';
import { fileURLToPath } from 'node:url';
import { readFileSync } from 'node:fs';
const csp = JSON.parse(readFileSync(new URL('../../src-tauri/tauri.conf.json', import.meta.url), 'utf8')).app.security.csp;
const outDir = fileURLToPath(new URL('../../../../.test-runtime/image-history-production', import.meta.url));
await build({ logLevel: 'error', build: { outDir, emptyOutDir: true, rollupOptions: { input: { images: fileURLToPath(new URL('../src/e2e/image-history.html', import.meta.url)) } } } });
const server = await preview({ logLevel: 'error', build: { outDir }, preview: { host: '127.0.0.1', port: 0, strictPort: false, headers: { 'Content-Security-Policy': csp } },
  plugins: [{ name: 'stop-owned-image-fixture', configurePreviewServer(instance) {
    instance.middlewares.use('/__stop-image-fixture', (_req, res) => { res.end('stopped'); setTimeout(stop, 10); });
  } }],
});
server.httpServer.ref();
console.log(JSON.stringify({ pid: process.pid, url: `http://127.0.0.1:${server.httpServer.address().port}/src/e2e/image-history.html?mock=1` }));
const stop = async () => {
  setTimeout(() => process.exit(0), 1000).unref();
  server.httpServer.closeAllConnections();
  await new Promise((done) => server.httpServer.close(done)); process.exit(0);
};
process.on('SIGINT', stop); process.on('SIGTERM', stop);
