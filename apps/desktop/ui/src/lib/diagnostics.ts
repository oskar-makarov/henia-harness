// Local diagnostics only. This module must not depend on the core transport.
const enums = {
  area: ['ui', 'startup', 'transport', 'office'],
  action: ['start', 'ready', 'connect', 'open', 'close', 'request', 'response', 'abort', 'timeout', 'failure', 'retry', 'context', 'load', 'stage', 'click', 'change', 'navigation', 'shutdown'],
  phase: ['begin', 'end', 'state'], scope: ['desktop', 'office', 'quick'],
  operation: ['other', 'office_open', 'office_refresh', 'office_runtime_open', 'office_core_send', 'office_history', 'session_list', 'session_read'],
  stage: ['core', 'database', 'sessions', 'services', 'server', 'connect', 'load', 'ready'],
  code: ['ok', 'error', 'timeout', 'connection_lost', 'auth', 'policy', 'script', 'io', 'protocol', 'aborted', 'other'],
  target: ['button', 'input', 'textarea', 'select', 'link', 'other'],
} as const;
type Choice<K extends keyof typeof enums> = (typeof enums)[K][number];
export interface DiagnosticEntry {
  area: Choice<'area'>; action: Choice<'action'>; phase: Choice<'phase'>;
  scope?: Choice<'scope'>; operation?: Choice<'operation'>; stage?: Choice<'stage'>;
  code?: Choice<'code'>; target?: Choice<'target'>;
  request_id?: number; channel?: string; space_id?: string; connection_id?: string;
  elapsed_ms?: number; bytes?: number; close_code?: number; dropped?: number;
}
const numbers = { request_id: [0, 0xffffffff], elapsed_ms: [0, 86400000], bytes: [0, 50331648], close_code: [1000, 4999], dropped: [0, 0xffffffff] } as const;
const uuid = /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i;
const hex = /^[a-f0-9]{32}$/i;
export function validDiagnosticEntry(value: unknown): value is DiagnosticEntry {
  try {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
    const record = value as Record<string, unknown>;
    if (!record.area || !record.action || !record.phase) return false;
    for (const [key, v] of Object.entries(record)) {
      if (v === undefined) continue;
      if (key in enums) { if (!(enums[key as keyof typeof enums] as readonly unknown[]).includes(v)) return false; }
      else if (key in numbers) { const [min, max] = numbers[key as keyof typeof numbers]; if (typeof v !== 'number' || !Number.isInteger(v) || v < min || v > max) return false; }
      else if (key === 'channel' || key === 'connection_id') { if (typeof v !== 'string' || !uuid.test(v)) return false; }
      else if (key === 'space_id') { if (typeof v !== 'string' || !hex.test(v)) return false; }
      else return false;
    }
    return JSON.stringify(record).length <= 1024;
  } catch { return false; }
}

export function diagnosticCode(error: unknown): Choice<'code'> {
  try {
    const name = error instanceof Error ? error.name : '';
    if (name === 'AbortError') return 'aborted';
    if (name === 'TimeoutError') return 'timeout';
    if (name === 'SyntaxError') return 'protocol';
    const text = (error instanceof Error ? error.message : typeof error === 'string' ? error : '').slice(0, 512).toLowerCase();
    if (/timed out|timeout|acknowledge.*time/.test(text)) return 'timeout';
    if (/connection.*(lost|closed|restart)|disconnected/.test(text)) return 'connection_lost';
    if (/unauthoriz|forbidden|connection key/.test(text)) return 'auth';
    return 'other';
  } catch { return 'other'; }
}
export function diagnosticOperation(type: string): Choice<'operation'> {
  switch (type) {
    case 'OpenSpace': return 'office_open'; case 'RefreshSpace': return 'office_refresh';
    case 'OpenSpaceRuntime': return 'office_runtime_open'; case 'SpaceCoreSend': return 'office_core_send';
    case 'ListSpaceSessions': return 'office_history'; case 'ListSessions': return 'session_list';
    case 'GetSession': case 'GetSessionPage': return 'session_read'; default: return 'other';
  }
}
function context() {
  if (typeof window === 'undefined' || typeof location === 'undefined') return null;
  const params = new URLSearchParams(location.search), channel = params.get('channel'), space = params.get('space');
  if (window.parent !== window && uuid.test(channel ?? '') && hex.test(space ?? '')) {
    try { if ('__TAURI_INTERNALS__' in window.parent) return { scope: 'office' as const, channel: channel!, space_id: space! }; } catch { /* No cross-origin diagnostic relay. */ }
    return null;
  }
  if ('__TAURI_INTERNALS__' in window) return { scope: params.has('quick') ? 'quick' as const : 'desktop' as const };
  return null;
}
const buffer: DiagnosticEntry[] = [];
let timer: ReturnType<typeof setTimeout> | undefined, ackTimer: ReturnType<typeof setTimeout> | undefined;
let inFlight = false, stopped = false, unconfirmed = 0, nextAttempt = 0;
function schedule() {
  if (stopped || timer !== undefined || inFlight || !buffer.length) return;
  timer = setTimeout(() => { timer = undefined; void flush(); }, Math.max(0, nextAttempt - Date.now()));
}
async function flush() {
  const own = context();
  if (stopped || inFlight || !own || !buffer.length) return;
  inFlight = true;
  const entries = buffer.splice(0, 32), lost = unconfirmed;
  unconfirmed = 0;
  if (lost) entries[0] = { ...entries[0], dropped: Math.min(0xffffffff, lost) };
  try {
    if (own.scope === 'office') {
      parent.postMessage({ h: 'henia.space.v1', space_id: own.space_id, channel: own.channel, type: 'diagnostics', entries }, location.origin === 'null' ? '*' : location.origin);
    } else {
      await Promise.race([
        import('@tauri-apps/api/core').then(({ invoke }) => invoke('record_diagnostics', { entries })),
        new Promise((_, reject) => { ackTimer = setTimeout(() => reject(new Error('Diagnostic sink unavailable')), 2000); }),
      ]);
    }
  } catch {
    // Unconfirmed delivery is counted; failed batches are never replayed.
    unconfirmed += lost + entries.length + buffer.length;
    buffer.length = 0;
    nextAttempt = Date.now() + 5000;
  } finally {
    if (ackTimer !== undefined) clearTimeout(ackTimer);
    ackTimer = undefined; inFlight = false; schedule();
  }
}
function enqueue(entry: DiagnosticEntry) {
  if (stopped || !validDiagnosticEntry(entry)) return;
  if (buffer.length >= 256) { unconfirmed++; return; }
  buffer.push(entry); schedule();
}
export function recordDiagnostic(entry: DiagnosticEntry) {
  const own = context();
  if (own) enqueue({ ...entry, ...own });
}
/** Called only after the host checks the frame source, origin and channel. */
export function relayOfficeDiagnostics(entries: unknown, space_id: string, channel: string): boolean {
  const own = context();
  if (!own || own.scope === 'office' || !hex.test(space_id) || !uuid.test(channel) || !Array.isArray(entries) || entries.length > 32 || !entries.every(validDiagnosticEntry)) return false;
  for (const entry of entries) enqueue({ ...entry, scope: 'office', space_id, channel });
  return true;
}
/** Installs metadata-only browser action/error hooks and returns their teardown. */
export function installDiagnostics() {
  if (!context()) return () => {};
  const target = (event: Event): Choice<'target'> => {
    if (typeof Element === 'undefined' || !(event.target instanceof Element)) return 'other';
    const tag = event.target.closest('button,input,textarea,select,a')?.tagName.toLowerCase();
    return tag === 'a' ? 'link' : tag === 'button' || tag === 'input' || tag === 'textarea' || tag === 'select' ? tag : 'other';
  };
  const click = (event: Event) => recordDiagnostic({ area: 'ui', action: 'click', phase: 'state', target: target(event) });
  const change = (event: Event) => recordDiagnostic({ area: 'ui', action: 'change', phase: 'state', target: target(event) });
  const error = (event: ErrorEvent) => recordDiagnostic({ area: 'ui', action: 'failure', phase: 'state', code: diagnosticCode(event.error) });
  const rejection = (event: PromiseRejectionEvent) => recordDiagnostic({ area: 'ui', action: 'failure', phase: 'state', code: diagnosticCode(event.reason) });
  document.addEventListener('click', click, true); document.addEventListener('change', change, true);
  addEventListener('error', error); addEventListener('unhandledrejection', rejection);
  recordDiagnostic({ area: 'ui', action: 'start', phase: 'begin' });
  return () => {
    document.removeEventListener('click', click, true); document.removeEventListener('change', change, true);
    removeEventListener('error', error); removeEventListener('unhandledrejection', rejection);
    stopped = true; buffer.length = 0;
    if (timer !== undefined) clearTimeout(timer);
    if (ackTimer !== undefined) clearTimeout(ackTimer);
    timer = undefined; ackTimer = undefined;
  };
}
