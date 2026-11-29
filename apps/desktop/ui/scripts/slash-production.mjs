import { build, preview } from 'vite';
import { fileURLToPath } from 'node:url';
const mode = process.argv.includes('--remote') ? 'remote' : 'production';
const outDir = fileURLToPath(new URL(`../../../../.test-runtime/slash-${mode}`, import.meta.url));
await build({ mode, logLevel: 'error', build: { outDir, emptyOutDir: true, rollupOptions: { input: { slash: fileURLToPath(new URL('../src/e2e/slash.html', import.meta.url)), office: fileURLToPath(new URL('../src/e2e/slash-host.html', import.meta.url)) } } } });
const server = await preview({ mode, logLevel: 'error', build: { outDir }, preview: { host: '127.0.0.1', port: 0, strictPort: false },
  plugins: [{ name: 'stop-owned-slash-fixture', configurePreviewServer(instance) {
    instance.middlewares.use('/__stop-slash-fixture', (_req, res) => { res.end('stopped'); setTimeout(stop, 10); });
  } }],
});
server.httpServer.ref();
console.log(JSON.stringify({ pid: process.pid, mode, url: `http://127.0.0.1:${server.httpServer.address().port}/src/e2e/slash.html?mock=1` }));
const stop = async () => {
  setTimeout(() => process.exit(0), 1000).unref();
  server.httpServer.closeAllConnections();
  await new Promise((done) => server.httpServer.close(done)); process.exit(0);
};
process.on('SIGINT', stop); process.on('SIGTERM', stop);
