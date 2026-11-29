// Settings, Secrets: named values the agent uses by reference and never sees. A compact
// list with search; values go in through a dialog and never come back to the window.
import { useEffect, useMemo, useState } from 'react';
import type { SecretInfo } from '@protocol/SecretInfo';
import type { SecretInput } from '@protocol/SecretInput';
import type { SecretKind } from '@protocol/SecretKind';
import type { SecretScope } from '@protocol/SecretScope';
import { transport } from '../transport';
import { useApp } from '../state/store';
import { fmtAgo, fmtList, t } from '../i18n';
import { cx } from '../lib/format';
import { fileName } from '../lib/attachments';
import { CopyButton, Icon, IconButton, Modal } from '../components/ui';

export const secretRef = (name: string) => `{{secret:${name}}}`;
const NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;
const split = (text: string) => text.split(',').map((x) => x.trim()).filter(Boolean);

export interface SecretDraft {
  id: string | null;
  name: string;
  description: string;
  scope: SecretScope;
  kind: SecretKind;
  value: string;
  commands: string;
  domains: string;
}

export function draftOf(s: SecretInfo): SecretDraft {
  return { id: s.id, name: s.name, description: s.description, scope: s.scope, kind: s.kind, value: s.kind === 'file' ? (s.file_path ?? '') : '', commands: s.allowed_commands.join(', '), domains: s.allowed_domains.join(', ') };
}

export function emptyDraft(project: string | null, value = '', name = ''): SecretDraft {
  return { id: null, name, description: '', scope: project ? { type: 'project', path: project } : { type: 'global' }, kind: 'text', value, commands: '', domains: '' };
}

function scopeLabel(scope: SecretScope): string {
  return scope.type === 'global' ? t('secrets.global') : t('secrets.inProject', { name: fileName(scope.path) });
}

/** Adds or changes a secret. The stored value is never shown: an empty field keeps it. */
export function SecretDialog({ start, onDone, onClose }: { start: SecretDraft; onDone: (secrets: SecretInfo[], saved: string) => void; onClose: () => void }) {
  const fail = useApp((s) => s.fail);
  const project = useApp((s) => s.projectPath);
  const [d, setD] = useState(start);
  const [busy, setBusy] = useState(false);
  const set = (p: Partial<SecretDraft>) => setD((x) => ({ ...x, ...p }));
  const editing = d.id !== null;
  const name = d.name.trim();
  const badName = name !== '' && !NAME.test(name);
  const short = d.kind === 'text' && d.value !== '' && d.value.length < 6;
  const kindChanged = editing && start.kind !== d.kind;
  const needsValue = !editing || kindChanged || (d.kind === 'file' && !d.value.trim());
  const ready = name && !badName && !short && (!needsValue || d.value.trim());
  // A project secret of another project keeps its project; this one is offered beside "all".
  const projectPath = d.scope.type === 'project' ? d.scope.path : project;
  const save = async () => {
    setBusy(true);
    const input: SecretInput = {
      id: d.id,
      name,
      description: d.description,
      scope: d.scope,
      kind: d.kind,
      value: d.value ? (d.kind === 'file' ? d.value.trim() : d.value) : null,
      allowed_commands: split(d.commands),
      allowed_domains: split(d.domains),
    };
    try {
      const { secrets } = await transport.request({ type: 'SaveSecret', secret: input });
      onDone(secrets, name);
    } catch (error) {
      fail(error);
    }
    setBusy(false);
  };
  return (
    <Modal
      title={editing ? t('secrets.editTitle', { name: start.name }) : t('secrets.addTitle')}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>{t('secrets.cancel')}</button>
          <button type="button" className="btn btn-primary btn-sm" disabled={!ready || busy} onClick={() => void save()}>{busy && <span className="spin" />}{t(editing ? 'secrets.save' : 'secrets.create')}</button>
        </>
      }
    >
      <div className="form secret-form">
        <label className="field">
            <span className="label">{t('secrets.name')}</span>
            <input id="secret-name" className={cx('input mono', badName && 'is-error')} value={d.name} autoFocus={!editing} spellCheck={false} placeholder={t('secrets.namePh')} onChange={(e) => set({ name: e.target.value })} />
            <span className={cx('hint', badName && 'del')}>{badName ? t('secrets.badName') : t('secrets.nameHint')}</span>
          </label>
        <div className="field">
            <span className="label">{t('secrets.scope')}</span>
            <div className="seg" role="group" aria-label={t('secrets.scope')}>
              {projectPath && (
                <button type="button" className={cx(d.scope.type === 'project' && 'on')} aria-pressed={d.scope.type === 'project'} onClick={() => set({ scope: { type: 'project', path: projectPath } })}>{t('secrets.inProject', { name: fileName(projectPath) })}</button>
              )}
              <button type="button" className={cx(d.scope.type === 'global' && 'on')} aria-pressed={d.scope.type === 'global'} onClick={() => set({ scope: { type: 'global' } })}>{t('secrets.global')}</button>
            </div>
        </div>
        <label className="field">
          <span className="label">{t('secrets.description')}</span>
          <input id="secret-description" className="input" value={d.description} placeholder={t('secrets.descriptionPh')} onChange={(e) => set({ description: e.target.value })} />
        </label>
        <div className="field">
          <div className="seg" role="group" aria-label={t('secrets.kind')}>
            {(['text', 'file'] as const).map((k) => (
              <button key={k} type="button" className={cx(d.kind === k && 'on')} aria-pressed={d.kind === k} onClick={() => set({ kind: k, value: k === start.kind && editing ? start.value : '' })}>
                <Icon name={k === 'text' ? 'key' : 'file'} size="sm" />{t(`secrets.kind.${k}`)}
              </button>
            ))}
          </div>
        </div>
        {d.kind === 'text' ? (
          <label className="field">
            <span className="label">{t('secrets.value')}</span>
            <input className={cx('input', d.value && 'mono', short && 'is-error')} type="password" autoComplete="off" spellCheck={false} value={d.value} autoFocus={editing} placeholder={editing && !kindChanged ? t('secrets.valueKept') : t('secrets.valuePh')} onChange={(e) => set({ value: e.target.value })} />
            <span className={cx('hint', short && 'del')}>{short ? t('secrets.tooShort') : t('secrets.stored')}</span>
          </label>
        ) : (
          <label className="field">
            <span className="label">{t('secrets.path')}</span>
            <input className={cx('input', d.value && 'mono')} dir={d.value ? 'ltr' : undefined} value={d.value} spellCheck={false} placeholder={t('secrets.pathPh')} onChange={(e) => set({ value: e.target.value })} />
            <span className="hint">{t('secrets.pathNote')}</span>
          </label>
        )}
        <div className="grid g2">
          <label className="field">
            <span className="label">{t('secrets.commands')}</span>
            <input className="input mono" value={d.commands} spellCheck={false} placeholder={t('secrets.commandsPh')} onChange={(e) => set({ commands: e.target.value })} />
          </label>
          <label className="field">
            <span className="label">{t('secrets.domains')}</span>
            <input className="input mono" value={d.domains} spellCheck={false} placeholder={t('secrets.domainsPh')} onChange={(e) => set({ domains: e.target.value })} />
          </label>
        </div>
        <span className="hint">{t('secrets.limitsNote')}</span>
        {name && !badName && (
          <p className="xs t2 secret-ref">
            {t('secrets.usage', { ref: '\u0000' }).split('\u0000').map((part, i) => (i ? [<code key="ref" className="mono" dir="ltr">{secretRef(name)}</code>, part] : part))}
          </p>
        )}
      </div>
    </Modal>
  );
}

function Row({ s, onEdit, onDelete }: { s: SecretInfo; onEdit: () => void; onDelete: () => void }) {
  const limits = [...s.allowed_commands, ...s.allowed_domains];
  const meta = [
    scopeLabel(s.scope),
    s.kind === 'file' ? t('secrets.fileKind') : null,
    limits.length ? t('secrets.onlyIn', { list: fmtList(limits, false) }) : null,
    s.last_used_at ? t('secrets.usedAgo', { when: fmtAgo(s.last_used_at) }) : t('secrets.neverUsed'),
  ].filter(Boolean);
  return (
    <div className="gi secret-row" role="row">
      <span className={cx('tool-ic', s.kind === 'file' ? 'k-plum' : 'k-clay')}><Icon name={s.kind === 'file' ? 'file' : 'key'} /></span>
      <span className="gi-t" role="cell">
        <span className="secret-name">
          <span className="mono trunc">{s.name}</span>
          {s.description && <span className="t3 trunc secret-desc">{s.description}</span>}
        </span>
        <small className="trunc">{meta.join(' · ')}</small>
      </span>
      <span className="val" role="cell">
        {!s.has_value && <span className="badge sq bad">{t('secrets.missing')}</span>}
        <CopyButton text={secretRef(s.name)} />
        <IconButton small label={t('secrets.edit', { name: s.name })} icon="pencil" onClick={onEdit} />
        <IconButton small label={t('secrets.delete', { name: s.name })} icon="trash" onClick={onDelete} />
      </span>
    </div>
  );
}

export function Secrets() {
  const fail = useApp((s) => s.fail);
  const project = useApp((s) => s.projectPath);
  const [list, setList] = useState<SecretInfo[] | null>(null);
  const [q, setQ] = useState('');
  const [form, setForm] = useState<SecretDraft | null>(null);
  const [removing, setRemoving] = useState<SecretInfo | null>(null);
  useEffect(() => {
    transport.request({ type: 'ListSecrets' }).then((r) => setList(r.secrets), () => setList([]));
  }, []);
  const shown = useMemo(() => {
    const needle = q.trim().toLowerCase();
    return (list ?? []).filter((s) => !needle || s.name.toLowerCase().includes(needle) || s.description.toLowerCase().includes(needle));
  }, [list, q]);
  const remove = async (s: SecretInfo) => {
    try {
      setList((await transport.request({ type: 'DeleteSecret', id: s.id })).secrets);
    } catch (e) {
      fail(e);
    }
    setRemoving(null);
  };
  return (
    <div className="stackg set-page">
      <div className="scr-h island nest">
        <div className="grow trunc-box"><h4 className="trunc">{t('settings.secrets')}</h4><p className="trunc">{t('secrets.note')}</p></div>
        <span className="in-wrap w-search"><Icon name="search" /><input className="input" value={q} aria-label={t('secrets.search')} placeholder={t('secrets.search')} onChange={(e) => setQ(e.target.value)} /></span>
        <button type="button" className="btn btn-secondary" onClick={() => setForm(emptyDraft(project))}><Icon name="plus" />{t('secrets.add')}</button>
      </div>
      <div className="scr-b island nest inset scroll">
        <div className="set-in">
          {list === null ? (
            <div className="skel w55" />
          ) : shown.length ? (
            <div className="glist secret-list" role="table" aria-label={t('settings.secrets')}>
              {shown.map((s) => <Row key={s.id} s={s} onEdit={() => setForm(draftOf(s))} onDelete={() => setRemoving(s)} />)}
            </div>
          ) : (
            <div className="empty nest set-empty">
              <span className="ic"><Icon name="key" /></span>
              <b>{t(q ? 'secrets.nothingFound' : 'secrets.none')}</b>
              <p>{t(q ? 'secrets.nothingFoundText' : 'secrets.noneText')}</p>
              {!q && <button type="button" className="btn btn-secondary btn-sm" onClick={() => setForm(emptyDraft(project))}><Icon name="plus" size="sm" />{t('secrets.add')}</button>}
            </div>
          )}
        </div>
      </div>
      {form && (
        <SecretDialog
          start={form}
          onClose={() => setForm(null)}
          onDone={(secrets) => {
            setList(secrets);
            setForm(null);
          }}
        />
      )}
      {removing && (
        <Modal
          title={t('secrets.deleteTitle', { name: removing.name })}
          onClose={() => setRemoving(null)}
          footer={
            <>
              <button type="button" className="btn btn-ghost btn-sm" onClick={() => setRemoving(null)}>{t('secrets.cancel')}</button>
              <button type="button" className="btn btn-danger btn-sm" onClick={() => void remove(removing)}>{t('secrets.deleteConfirm')}</button>
            </>
          }
        >
          <p className="sm">{t('secrets.deleteText')}</p>
        </Modal>
      )}
    </div>
  );
}
