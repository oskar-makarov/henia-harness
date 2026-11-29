// The renderer inside the artifact frame. It gets one artifact from the window by
// postMessage, draws it, and reports back. It runs with an opaque origin and a policy
// without network, so the artifact reaches neither the app nor the internet.
import type { ArtifactKind } from '../lib/artifacts';
import { wheelZoom } from '../lib/mediaZoom';

type Render = { type: 'render'; kind: ArtifactKind; source: string; theme: 'dark' | 'light' };

const root = document.getElementById('root')!;
const tell = (message: { type: 'ready' } | { type: 'rendered' } | { type: 'error'; message: string }) => parent.postMessage(message, '*');

function installZoom() {
  let scale = 1;
  const body = document.body;
  const baseWidth = body.getBoundingClientRect().width;
  const originalWidth = body.style.width;
  addEventListener('wheel', (event) => {
    if (!event.ctrlKey || !Number.isFinite(event.deltaY)) return;
    event.preventDefault();
    const next = wheelZoom(scale, event.deltaY, event.deltaMode);
    const left = (scrollX + event.clientX) * next / scale - event.clientX;
    const top = (scrollY + event.clientY) * next / scale - event.clientY;
    body.style.width = next === 1 ? originalWidth : `${baseWidth}px`;
    body.style.zoom = String(next);
    scale = next;
    scrollTo(left, top);
  }, { passive: false });
}

function showError(error: unknown) {
  const message = error instanceof Error ? error.message : String(error);
  root.innerHTML = '';
  const pre = document.createElement('pre');
  pre.className = 'err';
  pre.textContent = message;
  root.appendChild(pre);
  tell({ type: 'error', message });
}

async function renderMermaid(source: string, theme: string) {
  const mermaid = (await import('mermaid')).default;
  mermaid.initialize({ startOnLoad: false, theme: theme === 'dark' ? 'dark' : 'default', securityLevel: 'strict' });
  const { svg } = await mermaid.render('artifact', source);
  root.innerHTML = svg;
}

async function renderVega(source: string, theme: string) {
  const spec = JSON.parse(source);
  const embed = (await import('vega-embed')).default;
  await embed(root, spec, { actions: false, theme: theme === 'dark' ? 'dark' : undefined, renderer: 'svg' });
}

async function renderReact(source: string) {
  const [{ transform }, React, ReactDOM, jsxRuntime] = await Promise.all([import('sucrase'), import('react'), import('react-dom/client'), import('react/jsx-runtime')]);
  const { code } = transform(source, { transforms: ['jsx', 'typescript', 'imports'], production: true, jsxRuntime: 'automatic' });
  const modules: Record<string, unknown> = { react: React, 'react-dom': ReactDOM, 'react-dom/client': ReactDOM, 'react/jsx-runtime': jsxRuntime };
  const require = (name: string) => {
    if (name in modules) return modules[name];
    throw new Error(`Only React can be imported in a preview, not "${name}".`);
  };
  const module = { exports: {} as Record<string, unknown> };
  new Function('require', 'module', 'exports', 'React', code)(require, module, module.exports, React);
  const named = Object.values(module.exports).find((v) => typeof v === 'function');
  const Component = (module.exports.default ?? named) as React.ComponentType | undefined;
  if (!Component) throw new Error('The component has no default export.');
  ReactDOM.createRoot(root).render(React.createElement(Component));
}

function renderSvg(source: string) {
  // Parsed as an image document: scripts in it do not run.
  const doc = new DOMParser().parseFromString(source, 'image/svg+xml');
  const svg = doc.documentElement;
  if (svg.nodeName !== 'svg') throw new Error(doc.querySelector('parsererror')?.textContent ?? 'This is not an SVG picture.');
  root.innerHTML = '';
  root.appendChild(document.importNode(svg, true));
}

function renderHtml(source: string) {
  // The page takes the whole frame. Its own scripts run, inside this frame only.
  document.open();
  document.write(source);
  document.close();
}

addEventListener('message', (e: MessageEvent<Render>) => {
  if (e.source !== parent || e.data?.type !== 'render') return;
  const { kind, source, theme } = e.data;
  document.documentElement.dataset.theme = theme;
  document.documentElement.style.colorScheme = theme;
  const work =
    kind === 'html' ? Promise.resolve(renderHtml(source)) : kind === 'svg' ? Promise.resolve(renderSvg(source)) : kind === 'mermaid' ? renderMermaid(source, theme) : kind === 'vega' ? renderVega(source, theme) : renderReact(source);
  work.then(() => { installZoom(); tell({ type: 'rendered' }); }, showError);
});

addEventListener('error', (e) => tell({ type: 'error', message: e.message }));
tell({ type: 'ready' });
