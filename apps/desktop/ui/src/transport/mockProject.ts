// The demo's project settings: rule files, the project card, knowledge, hooks and response
// styles, kept in memory like the core keeps them in its store.
import type { Command, ResponseData } from '../protocol/types';
import type { ProjectPromise } from '@protocol/ProjectPromise';
import type { Hook } from '@protocol/Hook';
import type { HooksView } from '@protocol/HooksView';
import type { KnowledgeView } from '@protocol/KnowledgeView';
import type { ProjectCard } from '@protocol/ProjectCard';
import type { ProjectKnowledge } from '@protocol/ProjectKnowledge';
import type { ResponseStyle } from '@protocol/ResponseStyle';
import type { RuleFile } from '@protocol/RuleFile';
import type { SpreadFile } from '@protocol/SpreadFile';
import type { StyleSettings } from '@protocol/StyleSettings';

const rule = (r: Partial<RuleFile> & Pick<RuleFile, 'display' | 'format' | 'preview'>): RuleFile => ({
  path: `C:\\dev\\henia\\${r.display.replace(/\//g, '\\')}`,
  scope: 'project',
  activation: 'always',
  globs: [],
  description: null,
  tokens: Math.ceil(r.preview.length / 4) * 3,
  enabled: true,
  skipped: null,
  ...r,
});

export const DEMO_RULES: RuleFile[] = [
  rule({ display: 'AGENTS.md', format: 'agents', preview: '# henia\nRust workspace and a React interface.\n- Format with cargo fmt, lint with clippy -D warnings.\n- Public protocol types live in crates/henia-protocol and stay backward compatible.' }),
  rule({ display: 'CLAUDE.md', format: 'claude', preview: '@AGENTS.md', skipped: 'imports', tokens: 3 }),
  rule({ display: '.cursor/rules/ui.mdc', format: 'cursor', activation: 'glob', globs: ['apps/desktop/ui/**/*.tsx'], preview: 'Strings only in src/i18n/en.ts. No new permanent buttons: rare actions go to the palette.' }),
  rule({ display: '.cursor/rules/migrations.mdc', format: 'cursor', activation: 'on_request', description: 'Database migrations and the store schema', preview: 'Every migration is additive. Never drop a column in place.' }),
  rule({ display: '.github/copilot-instructions.md', format: 'copilot', preview: 'Prefer small commits with one subject line in English.' }),
  rule({ display: '.github/instructions/rust.instructions.md', format: 'copilot_path', activation: 'glob', globs: ['**/*.rs'], preview: 'Errors are strings written for the model, so it can correct the call.' }),
  rule({ display: '.windsurf/rules/review.md', format: 'windsurf', activation: 'manual', preview: 'When asked for a review, list findings by severity.' }),
  rule({ display: 'crates/henia-core/AGENTS.md', format: 'agents', scope: 'folder', activation: 'glob', globs: ['crates/henia-core/**'], preview: 'The agent loop lives in agent.rs; keep new behaviour in agent_*.rs files.' }),
  rule({ display: '~/.claude/CLAUDE.md', format: 'claude', scope: 'global', path: 'C:\\Users\\ann\\.claude\\CLAUDE.md', preview: 'Answer in English. Never use long dashes.' }),
  rule({ display: 'CONVENTIONS.md', format: 'conventions', preview: 'Same text as AGENTS.md.', skipped: 'duplicate:AGENTS.md' }),
];

const DRAFT: ProjectCard = {
  description: 'Henia is an open desktop harness for AI agents that works with any model and company.',
  conventions: ['Format with cargo fmt, lint with clippy -D warnings.', 'Public protocol types stay backward compatible.', 'Strings only in src/i18n/en.ts.'],
  commands: ['cargo test --workspace', 'npm run typecheck', 'npm test', 'npm run build'],
  decisions: ['Settings live in SQLite, one JSON value per key.'],
  prohibitions: ['No force push and no v* tags.', 'No secrets in the repository.'],
  confirmed: false,
};

const BUILTIN: ResponseStyle[] = [
  { id: 'concise', name: '', instructions: 'Answer briefly. Give the result first, then only what the user needs to act on it.' },
  { id: 'detailed', name: '', instructions: 'Answer in full. Say what you did and why, which alternatives you weighed and how to check the result.' },
  { id: 'teaching', name: '', instructions: 'Teach while you work. Explain the idea behind each step in plain words.' },
];

const START = '<!-- henia:card -->';
const END = '<!-- /henia:card -->';

function markdown(card: ProjectCard) {
  const parts = ['# Project card'];
  if (card.description) parts.push(card.description);
  const lists: [string, string[]][] = [['Conventions', card.conventions], ['Commands', card.commands], ['Decisions', card.decisions], ['Prohibitions', card.prohibitions]];
  for (const [title, list] of lists) if (list.length) parts.push(`${title}:\n${list.map((l) => `- ${l}`).join('\n')}`);
  return parts.join('\n\n');
}

export class ProjectMock {
  private card: ProjectCard | null = null;
  private off = new Set<string>();
  private knowledge: ProjectKnowledge = { items: [{ path: 'docs/architecture.md', mode: 'pinned' }, { path: 'docs/commands.md', mode: 'on_demand' }], token_limit: 8000 };
  private hooks: Hook[] = [{ event: 'after_edit', command: 'cargo fmt', timeout_secs: 60, matcher: null, enabled: true }];
  private trusted = false;
  private styles: StyleSettings = { default: 'concise', custom: [{ id: 'reviewer', name: 'Strict reviewer', instructions: 'Point out risks first. Be direct.' }] };
  /** What the demo's files hold, for the spread preview. */
  private files: Record<string, string> = {
    'AGENTS.md': '# henia\n\nRust workspace and a React interface.\n- Format with cargo fmt, lint with clippy -D warnings.\n',
    'CLAUDE.md': '@AGENTS.md\n',
  };

  constructor(params: URLSearchParams) {
    if (params.get('card') === 'saved') this.card = { ...DRAFT, confirmed: true };
  }

  private rules(): RuleFile[] {
    return DEMO_RULES.map((r) => ({ ...r, enabled: !this.off.has(r.path) }));
  }

  private knowledgeView(): KnowledgeView {
    const tokens: Record<string, number> = { 'docs/architecture.md': 2140, 'docs/commands.md': 960 };
    const entries = this.knowledge.items.map((i) => ({ path: i.path, mode: i.mode, tokens: tokens[i.path] ?? 410, missing: false, cut: false }));
    return { knowledge: this.knowledge, entries, pinned_tokens: entries.filter((e) => e.mode === 'pinned').reduce((n, e) => n + e.tokens, 0) };
  }

  private hooksView(): HooksView {
    return {
      settings: this.hooks,
      file: [{ event: 'turn_end', command: 'cargo test --workspace', timeout_secs: 600, matcher: null, enabled: true }],
      file_path: 'C:\\dev\\henia\\.henia\\hooks.json',
      file_hash: 'demo',
      file_error: null,
      trusted: this.trusted,
      presets: [
        { id: 'format', hook: { event: 'after_edit', command: 'cargo fmt', timeout_secs: 60, matcher: null, enabled: true } },
        { id: 'tests', hook: { event: 'turn_end', command: 'cargo test', timeout_secs: 600, matcher: null, enabled: true } },
      ],
    };
  }

  private spread(): SpreadFile[] {
    const body = `${START}\n${markdown(this.card!)}\n${END}`;
    return ['AGENTS.md', 'CLAUDE.md', '.cursor/rules/henia.mdc', '.github/copilot-instructions.md'].map((path) => {
      const before = this.files[path] ?? '';
      if (!before) {
        const after = path.endsWith('.mdc') ? `---\ndescription: Project card kept by Henia\nalwaysApply: true\n---\n${body}\n` : `${body}\n`;
        return { path, status: 'create' as const, before, after, hash: '' };
      }
      const at = before.indexOf(START);
      if (at >= 0) {
        const end = before.indexOf(END) + END.length;
        const after = before.slice(0, at) + body + before.slice(end);
        return { path, status: after === before ? ('unchanged' as const) : ('update' as const), before, after, hash: path };
      }
      return { path, status: 'update' as const, before, after: `${before.trimEnd()}\n\n${body}\n`, hash: path };
    });
  }

  private promises: ProjectPromise[] = [
    { id: 1, text: 'Every screen that loads data shows a loader.', check: 'Open each screen on a slow network.', status: 'passed', evidence: 'Opened 12 screens, each showed the loader.', commit: '3f2a9c1d', checked_at: 1_760_000_000_000 },
    { id: 2, text: 'The phone keyboard never covers an input field, including the fields at the very bottom of long forms and dialogs.', check: 'npm run test:phone', status: 'stale', evidence: 'The test passed at 375x812.', commit: '1b7e004a', checked_at: 1_759_000_000_000 },
    { id: 3, text: 'The scroll journal commit never goes to the public repository.', check: null, status: 'unchecked', evidence: null, commit: null, checked_at: null },
    { id: 4, text: 'The build has no warnings.', check: 'npm run build', status: 'failed', evidence: '2 warnings about unused variables.', commit: '3f2a9c1d', checked_at: 1_760_000_000_000 },
  ];

  handle(cmd: Command): ResponseData | null {
    switch (cmd.type) {
      case 'ListRules':
        return { type: 'Rules', rules: this.rules() };
      case 'SetRuleEnabled':
        if (cmd.enabled) this.off.delete(cmd.path);
        else this.off.add(cmd.path);
        return { type: 'Ok' };
      case 'GetProjectCard':
        return { type: 'ProjectCard', card: this.card, draft: this.card ? null : DRAFT };
      case 'SaveProjectCard':
        this.card = cmd.card;
        return { type: 'Ok' };
      case 'AddCardDecision': {
        const card = this.card ?? { ...DRAFT };
        if (!card.decisions.includes(cmd.text)) card.decisions = [...card.decisions, cmd.text];
        this.card = card;
        return { type: 'ProjectCard', card, draft: null };
      }
      case 'PreviewCardSpread':
        if (!this.card) throw new Error('Save the project card first.');
        return { type: 'CardSpread', files: this.spread() };
      case 'ApplyCardSpread':
        for (const f of this.spread()) if (cmd.files.some((x) => x.path === f.path)) this.files[f.path] = f.after;
        return { type: 'CardSpread', files: this.spread() };
      case 'GetPromises':
        return { type: 'Promises', promises: this.promises };
      case 'DeletePromise':
        this.promises = this.promises.filter((p) => p.id !== cmd.id);
        return { type: 'Promises', promises: this.promises };
      case 'GetKnowledge':
        return { type: 'Knowledge', knowledge: this.knowledgeView() };
      case 'SetKnowledge':
        this.knowledge = cmd.knowledge;
        return { type: 'Knowledge', knowledge: this.knowledgeView() };
      case 'GetHooks':
        return { type: 'Hooks', hooks: this.hooksView() };
      case 'SaveHooks':
        this.hooks = cmd.hooks.filter((h) => h.command.trim());
        return { type: 'Hooks', hooks: this.hooksView() };
      case 'TrustProjectHooks':
        this.trusted = cmd.trusted;
        return { type: 'Hooks', hooks: this.hooksView() };
      case 'GetStyles':
        return { type: 'Styles', styles: { settings: this.styles, builtin: BUILTIN } };
      case 'SetStyles':
        this.styles = cmd.settings;
        return { type: 'Styles', styles: { settings: this.styles, builtin: BUILTIN } };
      default:
        return null;
    }
  }
}
