import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import './styles/tokens.css';
import './styles/ds.css';
import './styles/app.css';
import './styles/backgrounds.css';
import { followSpaceTheme, prepareSpaceClient, spaceClient, tellSpaceHost } from './lib/spaceClient';
import { startAppearance } from './lib/appearance';
import { followBrowserTheme } from './lib/browserTheme';
import { diagnosticCode, installDiagnostics, recordDiagnostic } from './lib/diagnostics';

const stopDiagnostics = installDiagnostics();
if (import.meta.hot) import.meta.hot.dispose(stopDiagnostics);

if (import.meta.env.MODE === 'remote') {
  document.documentElement.classList.add('remote-page');
  followBrowserTheme();
}

/** The Quick Entry window loads the same page; it runs without the core connection. */
const quick =
  new URLSearchParams(location.search).has('quick') ||
  (globalThis as { __TAURI_INTERNALS__?: { metadata?: { currentWindow?: { label?: string } } } }).__TAURI_INTERNALS__?.metadata?.currentWindow?.label === 'quick';

async function start() {
  recordDiagnostic({ area: 'startup', action: 'context', phase: 'begin' });
  await prepareSpaceClient();
  recordDiagnostic({ area: 'startup', action: 'context', phase: 'end', code: 'ok' });
  const root = createRoot(document.getElementById('root')!);
  if (quick) {
    const { QuickEntry } = await import('./quick/QuickEntry');
    document.documentElement.dataset.theme = 'dark';
    document.documentElement.classList.add('quick-win');
    root.render(<StrictMode><QuickEntry /></StrictMode>);
    return;
  }
  const [{ App }, { useApp }, { begin, useStartup }, { shell }, { remoteClient }, { Gate }, { readScale, zoomWindow }, { followLinks }] = await Promise.all([
    import('./App'),
    import('./state/store'),
    import('./lib/startup'),
    import('./lib/shell'),
    import('./transport'),
    import('./remote/Gate'),
    import('./lib/scale'),
    import('./lib/links'),
  ]);
  // Set the theme and the interface scale before the first paint.
  useStartup.subscribe((state, previous) => {
    if (state.stage === previous.stage && state.error === previous.error && state.done === previous.done) return;
    recordDiagnostic({ area: 'startup', action: state.error ? 'failure' : state.done ? 'ready' : 'stage', phase: 'state', stage: state.stage === 'moving' ? 'core' : state.stage, code: state.error ? diagnosticCode(state.error) : 'ok' });
  });
  followSpaceTheme((theme) => useApp.getState().setTheme(theme, true));
  if (spaceClient) useStartup.subscribe((state) => {
    if (state.error) tellSpaceHost('startup-failed', { error: state.error });
    else if (state.done) tellSpaceHost('ready');
    else tellSpaceHost('startup-stage', { stage: state.stage });
  });
  document.documentElement.dataset.theme = useApp.getState().theme;
  startAppearance();
  followLinks();
  await zoomWindow(readScale()).catch(() => undefined);
  // The desktop window waits hidden: it shows with the app ready, or with the splash screen
  // once the start takes long enough to notice. Shown after the next paint, so never blank.
  begin(() => requestAnimationFrame(() => void shell?.show()));
  root.render(
    <StrictMode>
      {remoteClient && !spaceClient ? <Gate><App /></Gate> : <App />}
    </StrictMode>,
  );
}

void start();
