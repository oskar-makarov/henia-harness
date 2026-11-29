import { build, preview } from 'vite';
import { fileURLToPath } from 'node:url';

// Ctrl+C завершает только этот собственный fixture server.
const output = fileURLToPath(new URL('../../../../.test-runtime/office-docs-production', import.meta.url));
await build({ build: { outDir: output, emptyOutDir: true, rollupOptions: { input: { office: fileURLToPath(new URL('../src/e2e/office-docs.html', import.meta.url)) } } } });
const server = await preview({ build: { outDir: output }, preview: { host: '127.0.0.1', port: 0, strictPort: false } });
console.log(`OFFICE_DOCS_FIXTURE http://127.0.0.1:${server.httpServer.address().port}/src/e2e/office-docs.html`);
const stop = async () => { server.httpServer.closeAllConnections(); await new Promise((done) => server.httpServer.close(done)); process.exit(0); };
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
