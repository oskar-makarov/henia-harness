// Skills: short instructions the agent loads when a task needs them, from Henia, the
// project or imported from other agents.
import { onCard } from '../lib/card';
import { useCallback, useEffect, useState } from 'react';
import type { Skill } from '@protocol/Skill';
import type { SkillSource } from '@protocol/SkillSource';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t, type Key } from '../i18n';
import { cx, fmtTokens } from '../lib/format';
import { Icon } from '../components/ui';

const SOURCES: { id: SkillSource; title: Key; note: Key; icon: string; cat: string }[] = [
  { id: 'project', title: 'skills.project', note: 'skills.projectNote', icon: 'folder', cat: 'k-sea' },
  { id: 'henia', title: 'skills.henia', note: 'skills.heniaNote', icon: 'layers', cat: 'k-acc' },
  { id: 'imported', title: 'skills.imported', note: 'skills.importedNote', icon: 'import', cat: 'k-plum' },
  { id: 'external', title: 'skills.external', note: 'skills.externalNote', icon: 'term', cat: 'k-sea' },
];

export function Skills() {
  const fail = useApp((s) => s.fail);
  const project = useApp((s) => s.projectPath);
  const setView = useApp((s) => s.setView);
  const [skills, setSkills] = useState<Skill[] | null>(null);
  const [q, setQ] = useState('');
  const load = useCallback(() => {
    transport.request({ type: 'ListSkills', project_path: project }).then((r) => setSkills(r.skills), (e) => { setSkills([]); fail(e); });
  }, [project, fail]);
  useEffect(load, [load]);

  const toggle = (s: Skill) => {
    setSkills((list) => list && list.map((x) => (x.id === s.id ? { ...x, enabled: !s.enabled } : x)));
    transport.request({ type: 'SetSkillEnabled', skill_id: s.id, enabled: !s.enabled }).catch((e) => {
      fail(e);
      load();
    });
  };
  const match = (s: Skill) => !q || `${s.name} ${s.description}`.toLowerCase().includes(q.toLowerCase());
  const shown = (skills ?? []).filter(match);
  const on = (skills ?? []).filter((s) => s.enabled);

  return (
    <div className="stackg set-page">
      <div className="scr-h island nest">
        <div className="grow trunc-box"><h4 className="trunc">{t('nav.skills')}</h4><p className="trunc">{t('skills.note')}</p></div>
        <span className="in-wrap w-search"><Icon name="search" /><input className="input" value={q} aria-label={t('skills.search')} placeholder={t('skills.search')} onChange={(e) => setQ(e.target.value)} /></span>
        <button type="button" className="btn btn-secondary" onClick={() => setView('import')}><Icon name="import" />{t('skills.import')}</button>
      </div>
      <div className="scr-b island nest inset scroll">
        <div className="set-in">
          {skills === null ? (
            <div className="skel w55" />
          ) : !skills.length ? (
            <div className="empty nest set-empty">
              <span className="ic"><Icon name="layers" /></span>
              <b>{t('skills.none')}</b>
              <p>{t('skills.noneText')}</p>
              <button type="button" className="btn btn-secondary btn-sm" onClick={() => setView('import')}><Icon name="import" size="sm" />{t('skills.import')}</button>
            </div>
          ) : (
            <>
              <p className="xs t3">{t('skills.on', { count: on.length })}</p>
              {SOURCES.map((src) => {
                const list = shown.filter((s) => s.source === src.id);
                if (!list.length) return null;
                return (
                  <div key={src.id}>
                    <div className="caps glist-h">{t(src.title)}</div>
                    <div className="glist nest">
                      {list.map((s) => (
                        <div key={s.id} className={cx('gi clk', !s.enabled && 'is-off')} onClick={onCard(() => toggle(s))}>
                          <span className={cx('tool-ic', src.cat)}><Icon name={src.icon} /></span>
                          <span className="gi-t">
                            <span className="row gap-1"><span className="med trunc">{s.name}</span>{s.imported_from && <span className="badge sq">{t('mcp.from', { source: s.imported_from })}</span>}</span>
                            <small className="trunc">{s.description}</small>
                            <small className="mono trunc">{s.source === 'external' ? s.path : t('skills.meta', { tokens: fmtTokens(s.tokens), files: s.files, path: s.path })}</small>
                          </span>
                          <button type="button" role="switch" aria-checked={s.enabled} aria-label={t('skills.use', { name: s.name })} className={cx('sw-t', s.enabled && 'on')} onClick={() => toggle(s)} />
                        </div>
                      ))}
                    </div>
                    <p className="xs t3 glist-note">{t(src.note)}</p>
                  </div>
                );
              })}
              {!shown.length && <p className="xs t3">{t('skills.nothingFound')}</p>}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
