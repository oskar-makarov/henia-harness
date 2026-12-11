// Settings of the open project: the project card, the rule files, attached knowledge,
// hooks and the checks before finishing. Response styles are app-wide and live here too,
// as their own section.
import { useCallback, useEffect, useState } from 'react';
import type { Hook } from '@protocol/Hook';
import type { HookEvent } from '@protocol/HookEvent';
import type { HooksView } from '@protocol/HooksView';
import type { QualitySettings } from '@protocol/QualitySettings';
import type { QualityView } from '@protocol/QualityView';
import type { VerifyCommand } from '@protocol/VerifyCommand';
import type { KnowledgeMode } from '@protocol/KnowledgeMode';
import type { KnowledgeView } from '@protocol/KnowledgeView';
import type { ProjectCard } from '@protocol/ProjectCard';
import type { ProjectPromise } from '@protocol/ProjectPromise';
import type { PromiseStatus } from '@protocol/PromiseStatus';
import type { ResponseStyle } from '@protocol/ResponseStyle';
import type { RuleFile } from '@protocol/RuleFile';
import type { SpreadFile } from '@protocol/SpreadFile';
import type { StylesView } from '@protocol/StylesView';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t, type Key } from '../i18n';
import { cx, fmtTokens } from '../lib/format';
import { Icon, Modal } from '../components/ui';
import { DiffLines } from '../components/blocks';
import type { DiffLine } from '../protocol/tools';
import { Page } from './Settings';

const useProject = () => useApp((s) => s.projectPath);

function NoProject() {
  return (
    <div className="empty nest set-empty">
      <span className="ic"><Icon name="folder" /></span>
      <b>{t('settings.needsProject')}</b>
    </div>
  );
}

// ---------- Project card ----------

const LISTS: { key: 'conventions' | 'commands' | 'decisions' | 'prohibitions'; label: Key }[] = [
  { key: 'conventions', label: 'card.conventions' },
  { key: 'commands', label: 'card.commands' },
  { key: 'decisions', label: 'card.decisions' },
  { key: 'prohibitions', label: 'card.prohibitions' },
];

const lines = (text: string) => text.split('\n').map((l) => l.trim()).filter(Boolean);

export function CardPage() {
  const project = useProject();
  const fail = useApp((s) => s.fail);
  const [card, setCard] = useState<ProjectCard | null>(null);
  const [draft, setDraft] = useState(false);
  const [texts, setTexts] = useState<Record<string, string>>({});
  const [saved, setSaved] = useState(false);
  const [spread, setSpread] = useState(false);

  const show = useCallback((c: ProjectCard, isDraft: boolean) => {
    setCard(c);
    setDraft(isDraft);
    setTexts(Object.fromEntries(LISTS.map((l) => [l.key, c[l.key].join('\n')])));
  }, []);
  useEffect(() => {
    if (!project) return;
    transport.request({ type: 'GetProjectCard', project_path: project }).then((r) => {
      const c = r.card ?? r.draft;
      if (c) show(c, !r.card);
    }, fail);
  }, [project, fail, show]);

  if (!project) return <Page title="project.card" note="card.note"><NoProject /></Page>;
  if (!card) return <Page title="project.card" note="card.note"><div className="skel w55" /></Page>;

  const current = (confirmed: boolean): ProjectCard => ({
    ...card,
    ...Object.fromEntries(LISTS.map((l) => [l.key, lines(texts[l.key] ?? '')])),
    confirmed,
  });
  const save = (confirmed: boolean) => {
    const next = current(confirmed);
    transport.request({ type: 'SaveProjectCard', project_path: project, card: next }).then(() => {
      show(next, false);
      setSaved(true);
    }, fail);
  };
  const confirmed = card.confirmed && !draft;

  return (
    <Page
      title="project.card"
      note="card.note"
      actions={
        <button type="button" className="btn btn-secondary" disabled={draft} onClick={() => setSpread(true)}>
          <Icon name="layers" />{t('card.spread')}
        </button>
      }
    >
      <div className={cx('alert', confirmed ? 'ok' : 'warn', 'card-state')} role="status">
        <Icon name={confirmed ? 'check' : 'info'} />
        <span>{draft ? t('card.draft') : confirmed ? t('card.confirmed') : t('card.unconfirmed')}</span>
      </div>
      <label className="field">
        <span className="label">{t('card.description')}</span>
        <textarea className="input" rows={2} value={card.description} placeholder={t('card.descriptionHint')} onChange={(e) => { setCard({ ...card, description: e.target.value }); setSaved(false); }} />
      </label>
      <div className="card-grid">
        {LISTS.map((l) => (
          <label key={l.key} className="field">
            <span className="label">{t(l.label)}</span>
            <textarea className={cx('input', l.key === 'commands' && 'mono')} rows={5} value={texts[l.key] ?? ''} placeholder={t('card.oneLine')} onChange={(e) => { setTexts({ ...texts, [l.key]: e.target.value }); setSaved(false); }} />
          </label>
        ))}
      </div>
      <div className="row gap-2 card-actions">
        {confirmed ? (
          <button type="button" className="btn btn-primary" onClick={() => save(true)}>{t('card.save')}</button>
        ) : (
          <button type="button" className="btn btn-primary" onClick={() => save(true)}><Icon name="check" />{t('card.confirm')}</button>
        )}
        {saved && <span className="xs t3 row gap-1"><Icon name="check" size="sm" />{t('card.saved')}</span>}
      </div>
      <p className="xs t3">{t('card.gaimNote')}</p>
      {spread && <SpreadDialog project={project} onClose={() => setSpread(false)} />}
    </Page>
  );
}

/** A plain line diff for the preview: the files are small. */
export function lineDiff(before: string, after: string): DiffLine[] {
  const a = before.replace(/\r\n/g, '\n').split('\n');
  const b = after.replace(/\r\n/g, '\n').split('\n');
  const n = a.length;
  const m = b.length;
  const lcs: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
  for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) lcs[i][j] = a[i] === b[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
  const out: DiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < n || j < m) {
    if (i < n && j < m && a[i] === b[j]) out.push({ t: 'x', old: ++i, new: ++j, text: a[i - 1] });
    else if (i < n && (j >= m || lcs[i + 1][j] >= lcs[i][j + 1])) out.push({ t: 'd', old: ++i, text: a[i - 1] });
    else out.push({ t: 'a', new: ++j, text: b[j - 1] });
  }
  return out;
}

const STATUS_BADGE: Record<SpreadFile['status'], string> = { create: 'ok', update: 'wait', unchanged: '', conflict: 'bad' };

function SpreadDialog({ project, onClose }: { project: string; onClose: () => void }) {
  const fail = useApp((s) => s.fail);
  const [files, setFiles] = useState<SpreadFile[] | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [open, setOpen] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const take = useCallback((list: SpreadFile[]) => {
    setFiles(list);
    setChosen(new Set(list.filter((f) => f.status === 'create' || f.status === 'update').map((f) => f.path)));
    setOpen(list.find((f) => f.status !== 'unchanged')?.path ?? null);
  }, []);
  useEffect(() => {
    transport.request({ type: 'PreviewCardSpread', project_path: project }).then((r) => take(r.files), fail);
  }, [project, fail, take]);
  const write = () => {
    const picked = (files ?? []).filter((f) => chosen.has(f.path)).map((f) => ({ path: f.path, hash: f.hash }));
    transport.request({ type: 'ApplyCardSpread', project_path: project, files: picked }).then((r) => { take(r.files); setDone(true); }, fail);
  };
  return (
    <Modal
      title={t('card.spreadTitle')}
      onClose={onClose}
      footer={
        <>
          {done && <span className="xs t3 row gap-1"><Icon name="check" size="sm" />{t('card.spreadDone')}</span>}
          <span className="grow" />
          <button type="button" className="btn btn-primary btn-sm" disabled={!chosen.size} onClick={write}>{t('card.spreadWrite')}</button>
        </>
      }
    >
      <div className="spread">
        <p className="xs t3">{t('card.spreadNote')}</p>
        {files === null && <div className="skel w55" />}
        {files?.map((f) => {
          const can = f.status === 'create' || f.status === 'update';
          return (
            <div key={f.path} className={cx('spread-f', open === f.path && 'open')}>
              <div className="spread-h">
                <input type="checkbox" aria-label={f.path} checked={chosen.has(f.path)} disabled={!can} onChange={(e) => { const next = new Set(chosen); if (e.target.checked) next.add(f.path); else next.delete(f.path); setChosen(next); }} />
                <button type="button" className="spread-name" aria-expanded={open === f.path} onClick={() => setOpen(open === f.path ? null : f.path)}>
                  <span className="mono trunc">{f.path}</span>
                  <span className={cx('badge sq', STATUS_BADGE[f.status])}>{t(`card.status.${f.status}`)}</span>
                  <Icon name={open === f.path ? 'down' : 'right'} size="xs" />
                </button>
              </div>
              {f.status === 'conflict' && <p className="xs warnc">{t('card.conflictNote')}</p>}
              {open === f.path && f.status !== 'conflict' && <div className="spread-d mono"><DiffLines lines={lineDiff(f.before, f.after)} /></div>}
            </div>
          );
        })}
      </div>
    </Modal>
  );
}

// ---------- Rules ----------

const FORMAT: Record<RuleFile['format'], string> = {
  agents: 'AGENTS.md', claude: 'Claude', gemini: 'Gemini', cursor_legacy: 'Cursor', cursor: 'Cursor', copilot: 'Copilot', copilot_path: 'Copilot',
  windsurf_legacy: 'Windsurf', windsurf: 'Windsurf', cline: 'Cline', roo: 'Roo', conventions: 'Aider', junie: 'Junie',
};

function when(r: RuleFile) {
  if (r.activation === 'glob') return t('rules.when.glob', { globs: r.globs.join(', ') });
  return t(`rules.when.${r.activation}`);
}

function skipped(reason: string) {
  if (reason.startsWith('duplicate:')) return t('rules.skipped.duplicate', { file: reason.slice('duplicate:'.length) });
  const known: Record<string, Key> = { imports: 'rules.skipped.imports', imported: 'rules.skipped.imported', card: 'rules.skipped.card', empty: 'rules.skipped.empty' };
  return known[reason] ? t(known[reason]) : reason;
}

export function RulesPage() {
  const project = useProject();
  const fail = useApp((s) => s.fail);
  const [rules, setRules] = useState<RuleFile[] | null>(null);
  const load = useCallback(() => {
    if (project) transport.request({ type: 'ListRules', project_path: project }).then((r) => setRules(r.rules), fail);
  }, [project, fail]);
  useEffect(load, [load]);
  if (!project) return <Page title="project.rules" note="rules.note"><NoProject /></Page>;
  const toggle = (r: RuleFile) => {
    setRules((list) => list && list.map((x) => (x.path === r.path ? { ...x, enabled: !r.enabled } : x)));
    transport.request({ type: 'SetRuleEnabled', project_path: project, path: r.path, enabled: !r.enabled }).catch((e) => { fail(e); load(); });
  };
  const used = (rules ?? []).filter((r) => r.enabled && !r.skipped && r.activation !== 'manual');
  return (
    <Page title="project.rules" note="rules.note">
      {rules === null ? (
        <div className="skel w55" />
      ) : !rules.length ? (
        <div className="empty nest set-empty"><span className="ic"><Icon name="file" /></span><b>{t('rules.none')}</b><p>{t('rules.noneText')}</p></div>
      ) : (
        <>
          <p className="xs t3">{t('rules.summary', { count: used.length, tokens: fmtTokens(used.reduce((n, r) => n + r.tokens, 0)) })}</p>
          <div className="glist nest rules">
            {rules.map((r) => (
              <details key={r.path} className={cx('rule', (!r.enabled || r.skipped) && 'is-off')}>
                <summary className="gi">
                  <Icon name="right" size="xs" className="chv" />
                  <span className="gi-t">
                    <span className="row gap-1">
                      <span className="mono trunc">{r.display}</span>
                      <span className="badge sq">{FORMAT[r.format]}</span>
                      {r.scope !== 'project' && <span className="badge sq">{t(`rules.scope.${r.scope}`)}</span>}
                    </span>
                    <small className="trunc">{r.skipped ? skipped(r.skipped) : when(r)}{r.description && r.activation === 'on_request' ? `: ${r.description}` : ''}</small>
                  </span>
                  <span className="num t3 xs">{t('rules.tokens', { tokens: fmtTokens(r.tokens) })}</span>
                  <button type="button" role="switch" aria-checked={r.enabled} aria-label={t('rules.use', { file: r.display })} className={cx('sw-t', r.enabled && 'on')} onClick={(e) => { e.preventDefault(); toggle(r); }} />
                </summary>
                <pre className="rule-b mono">{r.preview}</pre>
                {r.activation === 'manual' && <p className="xs t3 rule-n">{t('rules.manualNote')}</p>}
              </details>
            ))}
          </div>
        </>
      )}
    </Page>
  );
}

// ---------- Knowledge ----------

const PROMISE_BADGE: Record<PromiseStatus, string> = { unchecked: '', passed: 'ok', failed: 'bad', stale: 'warn' };

export function PromisesPage() {
  const project = useProject();
  const fail = useApp((s) => s.fail);
  const [items, setItems] = useState<ProjectPromise[] | null>(null);
  useEffect(() => {
    if (project) transport.request({ type: 'GetPromises', project_path: project }).then((r) => setItems(r.promises), fail);
  }, [project, fail]);
  if (!project) return <Page title="project.promises" note="promises.note"><NoProject /></Page>;
  if (!items) return <Page title="project.promises" note="promises.note"><div className="skel w55" /></Page>;
  const remove = (id: number) => transport.request({ type: 'DeletePromise', project_path: project, id }).then((r) => setItems(r.promises), fail);
  return (
    <Page title="project.promises" note="promises.note">
      {!items.length ? (
        <div className="empty nest set-empty"><span className="ic"><Icon name="check" /></span><b>{t('promises.none')}</b><p>{t('promises.noneText')}</p></div>
      ) : (
        <div className="glist nest">
          {items.map((p) => (
            <div key={p.id} className="gi kn">
              <span className="tool-ic k-sky"><Icon name="list" /></span>
              <span className="gi-t">
                <span className="wrap-any">{p.text}</span>
                {p.check && <small className="wrap-any">{t('promises.how', { text: p.check })}</small>}
                {p.evidence && <small className="wrap-any">{t('promises.evidence', { text: p.evidence })}</small>}
              </span>
              <span className={cx('badge', PROMISE_BADGE[p.status])}>{t(`promises.status.${p.status}`)}</span>
              <button type="button" className="xbtn" aria-label={t('promises.remove', { text: p.text })} data-tip={t('promises.removeTip')} onClick={() => void remove(p.id)}><Icon name="x" /></button>
            </div>
          ))}
        </div>
      )}
    </Page>
  );
}

export function KnowledgePage() {
  const project = useProject();
  const fail = useApp((s) => s.fail);
  const [view, setView] = useState<KnowledgeView | null>(null);
  const [path, setPath] = useState('');
  useEffect(() => {
    if (project) transport.request({ type: 'GetKnowledge', project_path: project }).then((r) => setView(r.knowledge), fail);
  }, [project, fail]);
  if (!project) return <Page title="project.knowledge" note="knowledge.note"><NoProject /></Page>;
  if (!view) return <Page title="project.knowledge" note="knowledge.note"><div className="skel w55" /></Page>;
  const save = (knowledge: KnowledgeView['knowledge']) => transport.request({ type: 'SetKnowledge', project_path: project, knowledge }).then((r) => setView(r.knowledge), fail);
  const k = view.knowledge;
  const add = () => {
    if (!path.trim()) return;
    void save({ ...k, items: [...k.items, { path: path.trim(), mode: 'pinned' }] });
    setPath('');
  };
  return (
    <Page title="project.knowledge" note="knowledge.note">
      <div className="row gap-2">
        <span className="in-wrap grow"><Icon name="file" /><input className="input mono" aria-label={t('knowledge.path')} value={path} placeholder={t('knowledge.pathHint')} onChange={(e) => setPath(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && add()} /></span>
        <button type="button" className="btn btn-secondary" disabled={!path.trim()} onClick={add}><Icon name="plus" />{t('knowledge.add')}</button>
      </div>
      {!view.entries.length ? (
        <div className="empty nest set-empty"><span className="ic"><Icon name="layers" /></span><b>{t('knowledge.none')}</b><p>{t('knowledge.noneText')}</p></div>
      ) : (
        <div className="glist nest">
          {view.entries.map((e, i) => (
            <div key={e.path} className={cx('gi kn', e.missing && 'is-off')}>
              <span className="tool-ic k-sky"><Icon name={e.path.includes('.') ? 'file' : 'folder'} /></span>
              <span className="gi-t">
                <span className="mono trunc">{e.path}</span>
                <small>{e.missing ? t('knowledge.missing') : `${t('rules.tokens', { tokens: fmtTokens(e.tokens) })}${e.cut ? ` · ${t('knowledge.cut')}` : ''}`}</small>
              </span>
              <select className="input sel-sm" aria-label={e.path} value={e.mode} onChange={(ev) => void save({ ...k, items: k.items.map((it, j) => (j === i ? { ...it, mode: ev.target.value as KnowledgeMode } : it)) })}>
                <option value="pinned">{t('knowledge.mode.pinned')}</option>
                <option value="on_demand">{t('knowledge.mode.on_demand')}</option>
              </select>
              <button type="button" className="xbtn" aria-label={t('knowledge.remove', { path: e.path })} data-tip={t('knowledge.remove', { path: e.path })} onClick={() => void save({ ...k, items: k.items.filter((_, j) => j !== i) })}><Icon name="x" /></button>
            </div>
          ))}
        </div>
      )}
      <label className="field">
        <span className="label">{t('knowledge.limit')}</span>
        <input className="input num w-num" inputMode="numeric" value={k.token_limit} onChange={(e) => setView({ ...view, knowledge: { ...k, token_limit: Number(e.target.value.replace(/\D/g, '')) || 0 } })} onBlur={() => void save(k)} />
        <small className="t3">{t('knowledge.used', { used: fmtTokens(view.pinned_tokens), limit: fmtTokens(k.token_limit) })}</small>
      </label>
    </Page>
  );
}

// ---------- Hooks ----------

/** Anything but printable ASCII and a line break is shown by its code: an allowlist, so no
 * look-alike or invisible character of any script can hide in a command. */
const hidden = (n: number) => !(n === 10 || (n >= 0x20 && n <= 0x7e));

/** A command with every hidden character shown by its code, so nothing in it hides. */
export const visible = (command: string) =>
  [...command]
    .map((c) => {
      const n = c.codePointAt(0)!;
      return hidden(n) ? `<U+${n.toString(16).toUpperCase().padStart(4, '0')}>` : c;
    })
    .join('');

/** How a hook names the edited file: always through the environment, never pasted in. */
const ENV_FILE = globalThis.navigator?.userAgent.includes('Windows') ? '$env:HENIA_FILE' : '"$HENIA_FILE"';

const EVENTS: HookEvent[] = ['before_tool', 'after_edit', 'before_commit', 'turn_end'];
const blank = (): Hook => ({ event: 'after_edit', command: '', timeout_secs: 60, matcher: null, enabled: true });

export function HooksPage() {
  const project = useProject();
  const fail = useApp((s) => s.fail);
  const [view, setView] = useState<HooksView | null>(null);
  const [hooks, setHooks] = useState<Hook[]>([]);
  const [dirty, setDirty] = useState(false);
  const take = useCallback((v: HooksView) => { setView(v); setHooks(v.settings); setDirty(false); }, []);
  useEffect(() => {
    if (project) transport.request({ type: 'GetHooks', project_path: project }).then((r) => take(r.hooks), fail);
  }, [project, fail, take]);
  if (!project) return <Page title="project.hooks" note="hooks.note"><NoProject /></Page>;
  if (!view) return <Page title="project.hooks" note="hooks.note"><div className="skel w55" /></Page>;
  const edit = (i: number, change: Partial<Hook>) => { setHooks(hooks.map((h, j) => (j === i ? { ...h, ...change } : h))); setDirty(true); };
  const save = () => transport.request({ type: 'SaveHooks', project_path: project, hooks }).then((r) => take(r.hooks), fail);
  const trust = (trusted: boolean) => transport.request({ type: 'TrustProjectHooks', project_path: project, trusted, hash: view.file_hash }).then((r) => take(r.hooks), fail);
  return (
    <Page
      title="project.hooks"
      note="hooks.note"
      actions={<button type="button" className="btn btn-primary" disabled={!dirty} onClick={() => void save()}>{t('hooks.save')}</button>}
    >
      <div className="caps glist-h">{t('hooks.mine')}</div>
      {!hooks.length && <p className="xs t3">{t('hooks.none')}</p>}
      {hooks.map((h, i) => (
        <div key={i} className="hook nest">
          <select className="input sel-sm" aria-label={t('hooks.event')} value={h.event} onChange={(e) => edit(i, { event: e.target.value as HookEvent })}>
            {EVENTS.map((ev) => <option key={ev} value={ev}>{t(`hooks.event.${ev}`)}</option>)}
          </select>
          <input className="input mono grow" aria-label={t('hooks.command')} value={h.command} placeholder={t('hooks.commandHint')} onChange={(e) => edit(i, { command: e.target.value })} />
          {h.event === 'before_tool' && <input className="input mono w-matcher" aria-label={t('hooks.matcher')} value={h.matcher ?? ''} placeholder={t('hooks.matcherHint')} onChange={(e) => edit(i, { matcher: e.target.value || null })} />}
          <input className="input num w-num" aria-label={t('hooks.timeout')} data-tip={t('hooks.timeout')} inputMode="numeric" value={h.timeout_secs} onChange={(e) => edit(i, { timeout_secs: Number(e.target.value.replace(/\D/g, '')) || 1 })} />
          <button type="button" role="switch" aria-checked={h.enabled} aria-label={h.command} className={cx('sw-t', h.enabled && 'on')} onClick={() => edit(i, { enabled: !h.enabled })} />
          <button type="button" className="xbtn" aria-label={t('hooks.remove')} data-tip={t('hooks.remove')} onClick={() => { setHooks(hooks.filter((_, j) => j !== i)); setDirty(true); }}><Icon name="x" /></button>
        </div>
      ))}
      <div className="row gap-2 wrap">
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => { setHooks([...hooks, blank()]); setDirty(true); }}><Icon name="plus" size="sm" />{t('hooks.add')}</button>
        {view.presets.map((p) => (
          <button key={p.id} type="button" className="btn btn-ghost btn-sm" onClick={() => { setHooks([...hooks, p.hook]); setDirty(true); }}>
            <Icon name="plus" size="sm" />{t(p.id === 'format' ? 'hooks.preset.format' : 'hooks.preset.tests')}<span className="mono t3">{p.hook.command}</span>
          </button>
        ))}
      </div>
      <p className="xs t3">{t('hooks.placeholder', { file: ENV_FILE })}</p>
      <div className="caps glist-h">{t('hooks.fileTitle')}</div>
      {view.file_error && <div className="alert bad">{view.file_error}</div>}
      {!view.file.length && !view.file_error ? (
        <p className="xs t3">{t('hooks.fileNone')}</p>
      ) : (
        <>
          <div className="glist nest">
            {view.file.map((h, i) => (
              <div key={i} className="gi">
                <span className="tool-ic k-sea"><Icon name="term" /></span>
                {/* Every character of a command from the repository is shown before it can be trusted. */}
                <span className="gi-t">
                  <pre className="hook-cmd mono">{visible(h.command)}</pre>
                  <small>{t(`hooks.event.${h.event}`)} · {t('hooks.timeout')}: {h.timeout_secs}{h.matcher ? ` · ${t('hooks.matcher')}: ${h.matcher}` : ''}</small>
                </span>
              </div>
            ))}
          </div>
          <div className={cx('alert', view.trusted ? 'ok' : 'warn')}>
            <Icon name={view.trusted ? 'check' : 'shield'} />
            <span className="grow">{view.trusted ? t('hooks.trusted') : t('hooks.untrusted')}</span>
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => void trust(!view.trusted)}>{view.trusted ? t('hooks.distrust') : t('hooks.trust')}</button>
          </div>
        </>
      )}
    </Page>
  );
}

// ---------- Checks before finishing ----------

const SOURCE: Record<VerifyCommand['source'], Key> = { file: 'quality.source.file', card: 'quality.source.card', detected: 'quality.source.detected' };

function Toggle({ icon, cat, on, label, note, disabled, onChange }: { icon: string; cat: string; on: boolean; label: Key; note: Key; disabled?: boolean; onChange: (on: boolean) => void }) {
  return (
    <div className={cx('gi', disabled && 'is-off')}>
      <span className={cx('tool-ic', cat)}><Icon name={icon} /></span>
      <span className="gi-t"><span className="trunc">{t(label)}</span><small>{t(note)}</small></span>
      <button type="button" role="switch" aria-checked={on} aria-label={t(label)} disabled={disabled} className={cx('sw-t', on && 'on')} onClick={() => onChange(!on)} />
    </div>
  );
}

export function QualityPage() {
  const project = useProject();
  const fail = useApp((s) => s.fail);
  const [view, setView] = useState<QualityView | null>(null);
  useEffect(() => {
    if (project) transport.request({ type: 'GetQuality', project_path: project }).then((r) => setView(r.quality), fail);
  }, [project, fail]);
  if (!project) return <Page title="project.quality" note="quality.note"><NoProject /></Page>;
  if (!view) return <Page title="project.quality" note="quality.note"><div className="skel w55" /></Page>;
  const s = view.settings;
  const save = (change: Partial<QualitySettings>) => {
    const settings = { ...s, ...change };
    setView({ ...view, settings });
    transport.request({ type: 'SaveQuality', project_path: project, settings }).then((r) => setView(r.quality), fail);
  };
  const trust = (trusted: boolean) => transport.request({ type: 'TrustVerifyFile', project_path: project, trusted, hash: view.file_hash }).then((r) => setView(r.quality), fail);
  const off = !s.gate;
  return (
    <Page title="project.quality" note="quality.note">
      <div className="glist nest">
        <Toggle icon="check" cat="k-moss" on={s.gate} label="quality.gate" note="quality.gateNote" onChange={(gate) => save({ gate })} />
        <div className={cx('gi', off && 'is-off')}>
          <span className="tool-ic k-acc"><Icon name="repeat" /></span>
          <span className="gi-t"><span className="trunc">{t('quality.attempts')}</span><small>{t('quality.attemptsNote')}</small></span>
          <div className="seg" role="group" aria-label={t('quality.attempts')}>
            {[1, 2, 3].map((n) => (
              <button key={n} type="button" disabled={off} className={cx('num', s.max_attempts === n && 'on')} aria-pressed={s.max_attempts === n} onClick={() => save({ max_attempts: n })}>{n}</button>
            ))}
          </div>
        </div>
        <Toggle icon="term" cat="k-sea" on={s.commands} disabled={off} label="quality.commands" note="quality.commandsNote" onChange={(commands) => save({ commands })} />
        <Toggle icon="grid" cat="k-moss" on={s.ui} disabled={off} label="quality.ui" note="quality.uiNote" onChange={(ui) => save({ ui })} />
        <Toggle icon="compare" cat="k-sky" on={s.visual} disabled={off} label="quality.visual" note="quality.visualNote" onChange={(visual) => save({ visual })} />
      </div>
      <p className="xs t3 glist-note">{t('quality.gateCost')}</p>
      <div className="caps glist-h">{t('quality.found')}</div>
      {view.commands.length === 0 ? (
        <p className="xs t3">{t('quality.none')}</p>
      ) : (
        <div className="glist nest">
          {view.commands.map((c, i) => (
            <div key={i} className="gi">
              <span className="tool-ic k-sea"><Icon name="term" /></span>
              <span className="gi-t">
                <pre className="hook-cmd mono">{visible(c.command)}</pre>
                <small>{t(SOURCE[c.source])}{c.cwd ? ` · ${c.cwd}` : ''}</small>
              </span>
            </div>
          ))}
        </div>
      )}
      <p className="xs t3">{t('quality.scope')}</p>
      <div className="caps glist-h">{t('quality.fileTitle')}</div>
      {view.file_error && <div className="alert bad">{view.file_error}</div>}
      {view.file_hash ? (
        <div className={cx('alert', view.trusted ? 'ok' : 'warn')}>
          <Icon name={view.trusted ? 'check' : 'shield'} />
          <span className="grow">{t(view.trusted ? 'quality.trusted' : 'quality.untrusted')}</span>
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => void trust(!view.trusted)}>{t(view.trusted ? 'hooks.distrust' : 'quality.trust')}</button>
        </div>
      ) : (
        <p className="xs t3">{t('quality.fileNone')}</p>
      )}
      <div className="caps glist-h">{t('quality.visualTitle')}</div>
      <div className="glist nest">
        <Toggle icon="folder" cat="k-plum" on={s.baselines_in_repo} label="quality.inRepo" note="quality.inRepoNote" onChange={(baselines_in_repo) => save({ baselines_in_repo })} />
      </div>
      <p className="xs t3">{t('quality.baselines', { count: view.baselines })}</p>
    </Page>
  );
}

// ---------- Response styles ----------

/** A built-in style by its id, else the user's own name. */
export function styleName(s: ResponseStyle) {
  const builtin: Record<string, Key> = { concise: 'styles.concise', detailed: 'styles.detailed', teaching: 'styles.teaching' };
  return builtin[s.id] ? t(builtin[s.id]) : s.name || s.id;
}

export function StylesPage() {
  const fail = useApp((s) => s.fail);
  const [view, setView] = useState<StylesView | null>(null);
  const [dirty, setDirty] = useState(false);
  useEffect(() => {
    transport.request({ type: 'GetStyles' }).then((r) => setView(r.styles), fail);
  }, [fail]);
  if (!view) return <Page title="project.styles" note="styles.note"><div className="skel w55" /></Page>;
  const settings = view.settings;
  const set = (next: StylesView['settings'], save = false) => {
    setView({ ...view, settings: next });
    if (save) transport.request({ type: 'SetStyles', settings: next }).then((r) => { setView(r.styles); setDirty(false); }, fail);
    else setDirty(true);
  };
  const all = [...view.builtin, ...settings.custom];
  return (
    <Page
      title="project.styles"
      note="styles.note"
      actions={<button type="button" className="btn btn-primary" disabled={!dirty} onClick={() => set(settings, true)}>{t('styles.save')}</button>}
    >
      <div className="caps glist-h">{t('styles.default')}</div>
      <div className="glist nest" role="radiogroup" aria-label={t('styles.default')}>
        {[null, ...all].map((s) => {
          const id = s?.id ?? null;
          const on = settings.default === id;
          return (
            <button key={id ?? 'none'} type="button" role="radio" aria-checked={on} className={cx('gi clk', on && 'is-sel')} onClick={() => set({ ...settings, default: id }, true)}>
              <span className={cx('cb radio', on && 'on')} aria-hidden="true" />
              <span className="gi-t"><span className="trunc">{s ? styleName(s) : t('styles.none')}</span><small className="trunc">{s ? s.instructions : t('styles.noneNote')}</small></span>
            </button>
          );
        })}
      </div>
      <div className="caps glist-h">{t('styles.mine')}</div>
      {settings.custom.map((s, i) => (
        <div key={i} className="style-ed nest">
          <input className="input" aria-label={t('styles.name')} value={s.name} placeholder={t('styles.nameHint')} onChange={(e) => set({ ...settings, custom: settings.custom.map((x, j) => (j === i ? { ...x, name: e.target.value } : x)) })} />
          <textarea className="input" rows={2} aria-label={t('styles.instructions')} value={s.instructions} placeholder={t('styles.instructionsHint')} onChange={(e) => set({ ...settings, custom: settings.custom.map((x, j) => (j === i ? { ...x, instructions: e.target.value } : x)) })} />
          <button type="button" className="xbtn" aria-label={t('styles.remove')} data-tip={t('styles.remove')} onClick={() => set({ ...settings, default: settings.default === s.id ? null : settings.default, custom: settings.custom.filter((_, j) => j !== i) })}><Icon name="x" /></button>
        </div>
      ))}
      <button type="button" className="btn btn-ghost btn-sm" onClick={() => set({ ...settings, custom: [...settings.custom, { id: `style-${Date.now().toString(36)}`, name: '', instructions: '' }] })}>
        <Icon name="plus" size="sm" />{t('styles.add')}
      </button>
    </Page>
  );
}
