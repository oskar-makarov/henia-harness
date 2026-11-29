// /export and the palette's export: the open session as Markdown or HTML.
import { useApp } from '../state/store';
import { fmtCost, fmtNumber, isRtl, language, localeTag, t } from '../i18n';
import { register } from './commands';
import { fileName, imagePaths, markdownHtml, toHtml, toMarkdown, type ExportFormat, type ExportWords } from './export';
import { transport } from '../transport';
import type { ForkTails } from '../protocol/types';
import { imageUrl } from './files';
import { saveText } from './save';
import { localControlsAvailable } from './availability';

const words = (): ExportWords => ({
  user: t('export.user'),
  assistant: t('app.name'),
  tools: t('export.tools'),
  project: t('export.project'),
  models: t('export.models'),
  created: t('export.created'),
  exported: t('export.exported'),
  tokensIn: t('export.tokensIn'),
  tokensOut: t('export.tokensOut'),
  cost: t('export.cost'),
  turns: t('export.turns'),
  error: t('export.error'),
  thinking: t('feed.thoughtProcess'),
  output: t('export.output'),
  image: t('export.image'),
  generator: t('export.generator'),
});

const fmtDate = (at: number) => new Date(at).toLocaleString(localeTag());

/** The branches that are not shown, as Markdown: the user's and the model's words. */
export function otherBranches(forks: ForkTails[]): string {
  const parts: string[] = [];
  forks.forEach((fork, f) => {
    fork.tails.forEach((tail, i) => {
      if (i === fork.active) return;
      parts.push(`### ${t('export.branch', { fork: f + 1, n: i + 1, count: fork.tails.length })}`);
      for (const m of tail) {
        if (m.role === 'tool' || !m.text.trim()) continue;
        parts.push(`**${m.role === 'user' ? t('export.user') : t('app.name')}:**\n\n${m.text.trim()}`);
      }
    });
  });
  return parts.length ? `## ${t('export.otherBranches')}\n\n${parts.join('\n\n')}\n` : '';
}

/** Saves the session as a file; true once written. Only the branch shown, unless `all`. */
export async function exportSession(sessionId: string, format: ExportFormat, all = false): Promise<boolean> {
  if (all && !localControlsAvailable()) {
    useApp.getState().fail(t('general.unsupported'));
    return false;
  }
  const state = useApp.getState().sessions[sessionId];
  if (!state) return false;
  const images = new Map<string, string>();
  await Promise.all(
    imagePaths(state).map(async (p) => {
      const url = await imageUrl(p);
      if (url) images.set(p, url);
    }),
  );
  const input = { state, words: words(), images, fmtDate, fmtNumber, fmtCost, now: Date.now(), lang: language(), dir: isRtl() ? ('rtl' as const) : ('ltr' as const) };
  let text = format === 'md' ? toMarkdown(input) : toHtml(input);
  if (all) {
    const { forks } = await transport.request({ type: 'GetBranches', session_id: sessionId });
    const more = otherBranches(forks);
    if (more) text = format === 'md' ? `${text}\n${more}` : text.replace('</body>', `<section class="branches">${markdownHtml(more)}</section></body>`);
  }
  return saveText(fileName(state.summary.title, format), text, format === 'md' ? 'text/markdown' : 'text/html');
}

const run = (format: ExportFormat, all = false) => async () => {
  const id = useApp.getState().activeId;
  if (id) await exportSession(id, format, all);
};
const hasBranches = () => {
  const s = useApp.getState();
  return localControlsAvailable() && !!s.activeId && (s.sessions[s.activeId]?.forks.length ?? 0) > 0;
};

export function installExport() {
  register({
    id: 'session.export',
    title: () => t('cmd.export'),
    group: 'actions',
    icon: 'down-to',
    slash: 'export',
    slashArgs: () => localControlsAvailable() ? 'md | html [all]' : 'md | html',
    keywords: () => t('cmd.exportKeywords'),
    when: () => useApp.getState().view === 'session' && !!useApp.getState().activeId,
    children: () => [
      { id: 'export:md', title: () => t('export.asMarkdown'), group: 'actions', icon: 'file', run: run('md') },
      { id: 'export:html', title: () => t('export.asHtml'), group: 'actions', icon: 'globe', run: run('html') },
      ...(hasBranches() ? [
        { id: 'export:md-all', title: () => t('export.asMarkdownAll'), group: 'actions', icon: 'branch', run: run('md', true) },
        { id: 'export:html-all', title: () => t('export.asHtmlAll'), group: 'actions', icon: 'branch', run: run('html', true) },
      ] : []),
    ],
    run: (arg) => run(/^h/i.test(arg) ? 'html' : 'md', /\ball\b/i.test(arg))(),
  });
}
