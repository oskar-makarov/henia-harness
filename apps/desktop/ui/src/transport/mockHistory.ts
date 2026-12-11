// Branches, rollback, content search and processes for the mock core. It works on the
// mock's own sessions: the same rules as the core, kept short.
import type { Event, ForkTails, Message, OrphanProcess, ProcessInfo, RewindPreview, SearchHit, SearchQuery, SessionInfo, TimedEvent } from '../protocol/types';
import type { Fork } from '@protocol/Fork';

export interface HistorySession {
  info: SessionInfo;
  messages: Message[];
  events: TimedEvent[];
}

interface Tail {
  messages: Message[];
  events: TimedEvent[];
}

interface Record {
  active: number;
  /** `null` at `active`: that branch is the one in the session. */
  tails: (Tail | null)[];
}

const mentions = (e: Event, id: string) =>
  (e.type === 'InputDelivered' && e.message.id === id) || ((e.type === 'MessageStarted' || e.type === 'ToolCallStarted') && e.message_id === id);

const PATCH = `--- a/crates/henia-desktop/src/pty.rs
+++ b/crates/henia-desktop/src/pty.rs
@@ -88,7 +88,6 @@ fn resize_waits_for_the_event() {
     term.resize(120, 40).unwrap();
-    let event = wait_for(&rx, Event::Resized).unwrap();
-    assert_eq!(event.size(), (120, 40));
+    assert_eq!(term.size(), (120, 40));
 }`;

const PATCH_TEST = `--- a/crates/henia-desktop/tests/pty.rs
+++ b/crates/henia-desktop/tests/pty.rs
@@ -12,4 +12,2 @@
-#[test]
-fn resize_is_reported_once() {}
+// flaky on Windows, see #212`;

export class HistoryMock {
  private forks = new Map<string, Map<string, Record>>();
  private running: ProcessInfo[];
  private orphans: OrphanProcess[];

  constructor(private notify: (sessionId: string, e: Event) => void, params: URLSearchParams) {
    const now = Date.now();
    this.running = [
      { pid: 18244, kind: 'browser', label: 'browser', memory_bytes: 412_000_000, processes: 6, started_at: now - 40 * 60_000 },
      { pid: 20112, kind: 'agent', label: 'Claude Code', memory_bytes: 238_000_000, processes: 3, started_at: now - 25 * 60_000 },
      { pid: 20488, kind: 'mcp', label: 'github', memory_bytes: 64_000_000, processes: 2, started_at: now - 24 * 60_000 },
      { pid: 21960, kind: 'terminal', label: 'powershell', memory_bytes: 81_000_000, processes: 2, started_at: now - 9 * 60_000 },
      { pid: 22704, kind: 'command', label: 'shell', memory_bytes: 1_310_000_000, processes: 4, started_at: now - 2 * 60_000, session_id: 'demo-1', ports: [5173] },
      { pid: 23016, kind: 'command', label: 'chrome.exe', memory_bytes: 284_000_000, processes: 5, started_at: now - 60_000, session_id: 'demo-1' },
    ];
    this.orphans = params.has('leftovers')
      ? [
          { pid: 9120, name: 'msedge.exe', memory_bytes: 188_000_000 },
          { pid: 9188, name: 'msedge.exe', memory_bytes: 96_000_000 },
          { pid: 10344, name: 'node.exe', memory_bytes: 142_000_000 },
        ]
      : [];
  }

  private record(sid: string, anchor: string): Record | undefined {
    return this.forks.get(sid)?.get(anchor);
  }

  private save(sid: string, anchor: string, record: Record) {
    if (!this.forks.has(sid)) this.forks.set(sid, new Map());
    this.forks.get(sid)!.set(anchor, record);
  }

  private take(s: HistorySession, index: number): Tail {
    const first = s.messages[index].id;
    const messages = s.messages.splice(index);
    const cut = s.events.findIndex((e) => mentions(e.event, first));
    const events = cut >= 0 ? s.events.splice(cut) : [];
    return { messages, events };
  }

  /** Keeps the messages from `index` on as a branch. */
  fork(s: HistorySession, index: number) {
    const anchor = index > 0 ? s.messages[index - 1].id : '';
    const tail = this.take(s, index);
    const record = this.record(s.info.id, anchor) ?? { active: 0, tails: [] };
    if (!record.tails.length) record.tails.push(tail);
    else record.tails[record.active] = tail;
    record.tails.push(null);
    record.active = record.tails.length - 1;
    this.save(s.info.id, anchor, record);
    this.notify(s.info.id, { type: 'HistoryChanged' });
  }

  /** A demo session that already has a second answer, for the switcher. */
  seed(s: HistorySession, earlier: string) {
    const index = s.messages.findIndex((m) => m.role === 'assistant');
    if (index < 1) return;
    const anchor = s.messages[index - 1].id;
    const at = s.events[s.events.length - 1]?.at ?? Date.now();
    const id = `${s.info.id}-earlier`;
    const message: Message = { id, role: 'assistant', text: earlier, reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false };
    const tail: Tail = { messages: [message], events: [{ at, event: { type: 'MessageStarted', message_id: id } }] };
    this.save(s.info.id, anchor, { active: 1, tails: [tail, null] });
  }

  switch(s: HistorySession, anchor: string, index: number) {
    const record = this.record(s.info.id, anchor);
    if (!record || index >= record.tails.length) throw new Error('There is no such branch.');
    if (index === record.active) return;
    const start = anchor ? s.messages.findIndex((m) => m.id === anchor) + 1 : 0;
    const shown = start < s.messages.length ? this.take(s, start) : null;
    const chosen = record.tails[index] ?? { messages: [], events: [] };
    record.tails[index] = null;
    if (shown) record.tails[record.active] = shown;
    else {
      record.tails.splice(record.active, 1);
      if (index > record.active) index -= 1;
    }
    s.messages.push(...chosen.messages);
    s.events.push(...chosen.events);
    record.active = index;
    this.notify(s.info.id, { type: 'HistoryChanged' });
  }

  forksOf(s: HistorySession): Fork[] {
    const out: Fork[] = [];
    const anchors = ['', ...s.messages.map((m) => m.id)];
    anchors.forEach((anchor, i) => {
      const r = this.record(s.info.id, anchor);
      if (r && r.tails.length > 1) out.push({ anchor, active: r.active, count: r.tails.length, first_id: s.messages[i]?.id ?? '' });
    });
    return out;
  }

  tails(s: HistorySession): ForkTails[] {
    const anchors = ['', ...s.messages.map((m) => m.id)];
    return anchors.flatMap((anchor, i) => {
      const r = this.record(s.info.id, anchor);
      if (!r || r.tails.length < 2) return [];
      return [{ anchor, active: r.active, tails: r.tails.map((t) => (t ? t.messages : s.messages.slice(i))) }];
    });
  }

  preview(s: HistorySession, messageId: string): RewindPreview {
    const index = s.messages.findIndex((m) => m.id === messageId);
    if (index < 0 || s.messages[index].role !== 'user') throw new Error('Roll back to one of your own messages.');
    const edits = s.messages.slice(index).some((m) => m.tool_calls.length > 0) || s.info.id === 'demo-4';
    return {
      message_id: messageId,
      messages: s.messages.length - index,
      files: edits
        ? [
            { path: 'crates/henia-desktop/src/pty.rs', change: 'modified', added: 2, removed: 1, diff: PATCH, changed_by_hand: false, too_large: false },
            { path: 'crates/henia-desktop/tests/pty.rs', change: 'modified', added: 2, removed: 1, diff: PATCH_TEST, changed_by_hand: true, too_large: false },
            { path: 'crates/henia-desktop/tests/resize_helper.rs', change: 'deleted', added: 0, removed: 14, diff: '', changed_by_hand: false, too_large: false },
          ]
        : [],
    };
  }

  search(sessions: HistorySession[], query: SearchQuery): SearchHit[] {
    const words = query.text.toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) return [];
    const hits: SearchHit[] = [];
    for (const s of sessions) {
      if (query.project_path && s.info.project_path !== query.project_path) continue;
      if (query.engine === 'henia' && s.info.engine.kind !== 'henia') continue;
      if (query.engine && query.engine !== 'henia' && s.info.engine.agent_id !== query.engine) continue;
      for (const m of s.messages) {
        const text = [m.text, ...m.tool_calls.map((c) => `${c.name} ${c.arguments}`), m.tool_result && 'text' in m.tool_result ? String(m.tool_result.text) : ''].join(' ');
        const lower = text.toLowerCase();
        if (!words.every((w) => lower.includes(w))) continue;
        const at = lower.indexOf(words[0]);
        const start = Math.max(0, at - 60);
        const snippet = `${start > 0 ? '…' : ''}${text.slice(start, at)}\u0001${text.slice(at, at + words[0].length)}\u0002${text.slice(at + words[0].length, at + 120)}…`;
        hits.push({ session_id: s.info.id, title: s.info.title, project_path: s.info.project_path, engine: s.info.engine.kind === 'agent' ? (s.info.engine.agent_name ?? '') : 'Henia', message_id: m.id, call_id: m.tool_call_id, role: m.role, snippet: snippet.replace(/\s+/g, ' '), at: s.info.updated_at });
      }
    }
    return hits.slice(0, query.limit ?? 50);
  }

  processes(): ProcessInfo[] {
    return this.running;
  }

  stop(pid: number): ProcessInfo[] {
    if (!this.running.some((p) => p.pid === pid)) throw new Error('Henia did not start this process.');
    this.running = this.running.filter((p) => p.pid !== pid);
    return this.running;
  }

  cleanSession(session: string): ProcessInfo[] {
    this.running = this.running.filter((p) => p.session_id !== session);
    return this.running;
  }

  leftovers(): OrphanProcess[] {
    return this.orphans;
  }

  stopLeftovers(): OrphanProcess[] {
    this.orphans = [];
    return this.orphans;
  }
}
