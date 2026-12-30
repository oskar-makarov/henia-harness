// Screenshots of every screen and state, from the showcase on mock data.
//
//   npm run shots                 every shot, both themes, into ./shots (not in git)
//   npm run shots -- queue tray   only shots whose name contains one of the words
//   SHOT_LOCALE=ar SHOT_OUT=dir SHOT_PHONE=1 npm run shots -- 01 20
//                                 in another language, into another folder, also at phone width
//   SHOT_SCALE=1.5 SHOT_SIZES=1100x720 npm run shots -- settings
//                                 as the desktop app draws them at an interface scale of 150 %
//   SHOT_REMOTE=1 SHOT_SIZES=390x844 npm run shots -- attention
//                                 as the phone app shows them
//   SHOT_BG=aurora npm run shots -- settings
//                                 with that background preset chosen (each theme has its own presets)
//   SHOT_CHECK=1 SHOT_SIZES=1920x1080,1100x720 npm run shots
//                                 also run the layout check of ui_check on every shot, at these
//                                 sizes, into ui-check.json of the output folder
//
// It starts the UI dev server, drives headless Edge (or Chrome) over the DevTools
// protocol with Node's own WebSocket, and writes PNG files. Time is frozen and
// animations are off, so two runs give the same pictures. Set EDGE_PATH to use
// another browser binary.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve, sep } from 'node:path';
import { createConnection, createServer } from 'node:net';

const ROOT = resolve(import.meta.dirname, '..');
const OUT = process.env.SHOT_OUT ? resolve(process.env.SHOT_OUT) : join(ROOT, 'shots');
/** The interface language of every shot (?locale=), English when not set. */
const LOCALE = process.env.SHOT_LOCALE || 'en';
/** Every shot also at phone width, for checking a language on a narrow screen. */
/** The background preset of every shot (`aurora`); a theme that has no such preset keeps the standard look. */
const BG = process.env.SHOT_BG || '';
/** Only this theme (`dark` or `light`) instead of both. */
const THEMES = process.env.SHOT_THEME ? [process.env.SHOT_THEME] : ['dark', 'light'];
const PHONE_TOO = !!process.env.SHOT_PHONE;
/** The layout check of the agent's `ui_check` tool, the same script, run on every shot. */
const CHECK = process.env.SHOT_CHECK ? readFileSync(resolve(ROOT, '../../../crates/henia-core/src/ui_check.js'), 'utf8') : null;
const DETAILS = !!process.env.SHOT_DETAIL;
/** The interface scale (`1.5`): the page drawn as the desktop window's zoom draws it, a smaller CSS viewport on denser pixels. */
const SCALE = Number(process.env.SHOT_SCALE) || 1;
/** Every shot at these sizes instead of its own (`1920x1080,1100x720`). */
const SIZES = process.env.SHOT_SIZES?.split(',').map((s) => { const [width, height] = s.split('x').map(Number); return [`-${width}`, { width, height }]; });
/** A port no one listens on, so a dev server or browser of another checkout is never used by mistake. */
const freePort = () => new Promise((ok, fail) => { const srv = createServer(); srv.on('error', fail); srv.listen(0, '127.0.0.1', () => { const { port } = srv.address(); srv.close(() => ok(port)); }); });
const PORT = await freePort();
let DEBUG_PORT = 0;
let browserControl;
const SHOT_TIMEOUT = 60_000;
const BASE = `http://127.0.0.1:${PORT}/`;
/** 2026-03-12 14:39 local time: clocks and "today" read the same in every run. */
const FROZEN = new Date(2026, 2, 12, 14, 39, 0).getTime();
const WIDE = { width: 1440, height: 900 };
const NARROW = { width: 1100, height: 720 };
/** The owner's screen: shots marked `full` are also taken at this size. */
const FULL = { width: 1920, height: 1080 };
const PHONE = { width: 390, height: 844 };

/**
 * The showcase list. `session` opens a demo session, `view` a screen, `steps` act on
 * the page: wait for a selector, click one (the nth when several match), wait a moment.
 */
/** The support form filled in as a user would. */
const FILL = [{ fill: '#support-name', text: 'Ann Example' }, { fill: '#support-email', text: 'ann@example.test' }, { fill: '#support-message', text: 'Henia stops answering when I open a large project.\nIt happens every time since the last update.' }];

const SHOTS = [
  { name: 'h1-header-settings', session: 'demo-5', steps: [{ click: '.win-ctl button:has(use[href="#i-gear"])' }, { wait: '.set-nav' }] },
  { name: 'h2-header-updates', session: 'demo-5', steps: [{ click: '.win-ctl button:has(use[href="#i-gear"])' }, { wait: '.set-nav' }, { click: '.set-nav .nav:has(use[href="#i-down-to"])' }, { wait: '.set-nav .nav.on:has(use[href="#i-down-to"])' }] },
  { name: 'p1-settings-promises', session: 'demo-5', steps: [{ click: '.win-ctl button:has(use[href="#i-gear"])' }, { wait: '.set-nav' }, { click: '.set-group-h', nth: 3 }, { click: '.set-nav .nav:has(use[href="#i-check"])' }, { wait: '.gi.kn .badge' }], full: true },
  { name: '01-onboarding-welcome', view: 'welcome', steps: [{ wait: '.onb-welcome' }], narrow: true },
  { name: '02-onboarding-how-agent-found', view: 'welcome', params: { consent: 'off' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }] },
  { name: '03-onboarding-nothing-found', view: 'welcome', params: { consent: 'off', setup: 'none' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-path' }, { sleep: 600 }] },
  { name: '04-onboarding-cli-agents', view: 'welcome', params: { consent: 'off' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }, { click: '.onb-f .btn-primary' }, { wait: '.onb-agent' }] , narrow: true },
  { name: '05-onboarding-agent-not-signed-in', view: 'welcome', params: { consent: 'off', setup: 'login' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }, { click: '.onb-f .btn-primary' }, { wait: '.onb-agent' }, { click: '.onb-agent .btn-secondary' }, { wait: '.onb-agent .del' }] },
  { name: '05b-onboarding-sign-in-device-code', view: 'welcome', params: { consent: 'off', setup: 'login' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }, { click: '.onb-f .btn-primary' }, { wait: '.onb-signin' }, { click: '.onb-signin .btn-primary', nth: 1 }, { wait: '.signin-code' }], narrow: true },
  { name: '05c-onboarding-sign-in-paste-code', view: 'welcome', params: { consent: 'off', setup: 'login' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }, { click: '.onb-f .btn-primary' }, { wait: '.onb-signin' }, { click: '.onb-signin .btn-primary' }, { wait: '.signin-step input' }, { fill: '.signin-step input', text: 'Wq8xT2pL#state' }] },
  { name: '05d-onboarding-sign-in-prompt', view: 'welcome', params: { consent: 'off', setup: 'login' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }, { click: '.onb-f .btn-primary' }, { wait: '.onb-signin' }, { click: '.onb-f .btn-primary' }, { wait: '.onb-gate' }] },
  { name: '05e-session-agent-sign-in-error', view: 'welcome', storage: { step: 'done', folder: 'C:\\dev\\henia', cli: true, api: false, pathsChosen: true, agentId: 'claude-code' }, params: { consent: 'off', setup: 'login' }, steps: [{ wait: '.onb-summary' }, { click: '.onb-f .btn-primary' }, { wait: '.comp textarea' }, { type: 'Run the tests and fix what fails' }, { wait: '.alert.bad' }, { sleep: 300 }] },
  { name: '06-onboarding-adapter-install-failed', view: 'welcome', params: { consent: 'off', setup: 'adapter' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }, { click: '.onb-f .btn-primary' }, { wait: '.onb-agent-b .btn-primary' }, { click: '.onb-agent-b .btn-primary' }, { wait: '.onb-agent .del' }] },
  { name: '07-onboarding-key-rejected', view: 'welcome', params: { consent: 'off' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }, { click: '.onb-path-h', nth: 0 }, { click: '.onb-path-h', nth: 1 }, { click: '.onb-f .btn-primary' }, { wait: '#setup-key' }, { fill: '#setup-key', text: 'sk-wrong-key-123' }, { wait: '.alert.bad' }] },
  { name: '08-onboarding-500-models', view: 'welcome', params: { consent: 'off' }, steps: [{ wait: '.onb-welcome' }, { click: '.onb-f .btn-primary' }, { wait: '.consent-btns' }, { click: '.consent-btns .btn-secondary' }, { wait: '.onb-found' }, { click: '.onb-path-h', nth: 0 }, { click: '.onb-path-h', nth: 1 }, { click: '.onb-f .btn-primary' }, { wait: '.onb-preset' }, { click: '.onb-preset', nth: 1 }, { fill: '#setup-key', text: 'sk-or-good-key-1234' }, { wait: '.mpick-list' }, { sleep: 500 }] },
  { name: '09-onboarding-defaults', view: 'welcome', storage: { step: 'defaults', cli: true, api: false, pathsChosen: true, agentId: 'claude-code' }, params: { consent: 'off' }, steps: [{ wait: '.onb-mode' }] },
  { name: '10-onboarding-import', view: 'welcome', storage: { step: 'import' }, params: { consent: 'off' }, steps: [{ wait: '.fold-h' }], full: true },
  { name: '10b-onboarding-import-open', view: 'welcome', storage: { step: 'import' }, params: { consent: 'off' }, steps: [{ wait: '.fold-h' }, { click: '.fold-h', nth: 1 }, { wait: '.onb-imp' }], full: true },
  { name: '11-onboarding-import-done', view: 'welcome', storage: { step: 'import' }, params: { consent: 'off' }, steps: [{ wait: '.fold-h' }, { click: '.onb-body .btn-secondary' }, { click: '.fold-h', nth: 0 }, { click: '.fold-h', nth: 1 }, { wait: '.onb-imp .add' }] },
  { name: '12-onboarding-project', view: 'welcome', storage: { step: 'project' }, params: { consent: 'off' }, steps: [{ wait: '.onb-path' }] },
  { name: '13-onboarding-ready', view: 'welcome', storage: { step: 'done', folder: 'C:\\dev\\henia', cli: true, api: false, pathsChosen: true, agentId: 'claude-code' }, params: { consent: 'off' }, steps: [{ wait: '.onb-summary' }] },
  { name: '15-onboarding-consent', view: 'welcome', storage: { step: 'privacy' }, steps: [{ wait: '.onb-consent' }], narrow: true },
  { name: '16-onboarding-consent-list', view: 'welcome', storage: { step: 'privacy' }, steps: [{ wait: '.onb-consent' }, { click: '.consent-see' }, { wait: '.col-item' }, { click: '.col-sum', nth: 4 }, { scroll: '.consent-see' }] },
  { name: '17-onboarding-consent-run-again', view: 'welcome', params: { consent: 'off' }, storage: { step: 'privacy' }, steps: [{ wait: '.onb-consent' }] },
  { name: '18-onboarding-memory', view: 'welcome', params: { consent: 'on' }, storage: { step: 'memory' }, steps: [{ wait: '.mem-card' }] },
  { name: '19-onboarding-memory-connected', view: 'welcome', params: { consent: 'on', memory: 'connected' }, storage: { step: 'memory' }, steps: [{ wait: '.mem-card.on' }] },
  { name: '14-onboarding-resumed-after-restart', storage: { step: 'project' }, params: { consent: 'off' }, steps: [{ wait: '.onb-path' }] },
  { name: '20-session-mid-turn', session: 'demo-1', steps: [{ wait: '.perm' }, { sleep: 400 }], narrow: true },
  { name: '21-tool-cards-expanded', session: 'demo-1', steps: [{ wait: '.perm' }, { click: 'button.tool-h', nth: 0 }, { click: 'button.tool-h', nth: 1 }, { scroll: '.tool.open' }] },
  { name: '21b-agent-actions', session: 'demo-11', steps: [{ wait: '.feed-actions' }, { click: '.feed-actions>summary' }, { sleep: 300 }] },
  { name: '21d-agent-actions-running', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.feed-actions:last-of-type>summary' }, { sleep: 300 }] },
  { name: '21c-agent-action-open', session: 'demo-11', steps: [{ wait: '.feed-actions' }, { click: '.feed-actions>summary' }, { click: 'button.tool-h', nth: 3 }, { sleep: 300 }] },
  { name: '22-permission-request', session: 'demo-1', steps: [{ wait: '.perm' }, { scroll: '.perm' }] },
  { name: '22b-permission-delete', session: 'demo-1', params: { ask: 'delete' }, steps: [{ wait: '.perm-removal' }, { scroll: '.perm' }] },
  { name: '23-queue-send-now', session: 'demo-1', steps: [{ wait: '.perm' }, { type: 'also update the changelog' }, { type: 'and push when green' }] },
  { name: '23a-drop-files', session: 'demo-1', steps: [{ wait: '.perm' }, { dragFiles: true }, { wait: '.drop-hint' }] },
  { name: '24-subagents', session: 'demo-3', steps: [{ wait: '.subs' }, { wait: '.perm' }, { sleep: 300 }] },
  { name: '25-subagent-feed-open', session: 'demo-3', steps: [{ wait: '.subs' }, { click: '.sub-main', nth: 0 }, { sleep: 2500 }] },
  { name: 'm1-messages-folded', session: 'demo-5', steps: [{ wait: '.thread-line' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'm2-message-unfolded', session: 'demo-5', steps: [{ wait: '.msg-fold' }, { click: '.msg-fold' }, { scroll: '.msg-fold' }, { sleep: 300 }] },
  { name: 'm3-answer-with-code', session: 'demo-5', steps: [{ wait: '.msg-a .code' }, { scroll: '.msg-a .code' }, { sleep: 300 }] },
  { name: '26-subsessions-in-list', session: 'demo-5', steps: [{ wait: '.ses.sub' }] },
  { name: '27-limit-wait', session: 'demo-9', steps: [{ wait: '.pause' }, { sleep: 600 }], narrow: true },
  { name: '28-needs-balance', session: 'demo-10', steps: [{ wait: '.pause' }] },
  { name: '29-scheduled-turn', session: 'demo-4', steps: [{ wait: '.msg-tag' }, { scroll: '.msg-tag' }] },
  { name: '30-schedules-panel', session: 'demo-3', steps: [{ wait: '.rp .tab' }, { click: '.rp .tab:has(use[href="#i-clock"])' }, { wait: '.tcard' }] },
  { name: '31-schedule-new', session: 'demo-3', steps: [{ wait: '.comp textarea' }, { click: '.comp-add' }, { click: '.menu .mi:has(use[href="#i-clock"])' }, { wait: '.sched-form' }] },
  { name: '32-panel-plan', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.rp .tab:has(use[href="#i-list"])' }] },
  { name: '33-panel-changes', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.rp .tab:has(use[href="#i-diff"])' }, { wait: '.frow' }] },
  { name: '34-panel-agents', session: 'demo-3', steps: [{ wait: '.subs' }, { click: '.rp .tab:has(use[href="#i-users"])' }, { wait: '.arow' }] },
  { name: '35-panel-terminal', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.rp .tab:has(use[href="#i-term"])' }, { wait: '.term' }] },
  { name: '35a-panel-all-tabs', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.tab-more' }, { wait: '.tab-option' }, { sleep: 200 }] },
  { name: '35b-panel-empty-session', session: 'demo-8', steps: [{ wait: '.rp .tab' }, { sleep: 300 }] },
  { name: '35c-needs-you-opens-the-question', session: 'demo-8', workspace: { activeId: 'demo-8', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: { 'demo-1': 3000 }, terminals: {} }, steps: [{ wait: '.ses[data-sid="demo-1"]' }, { click: '.ses[data-sid="demo-1"]' }, { wait: '.perm' }, { sleep: 600 }] },
  { name: '44-copies-list', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.cp-chip' }, { wait: '.cp-list .srow' }] },
  { name: '45-attempts-compare', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.cp-chip' }, { wait: '.cp-group' }, { click: '.cp-group .btn' }, { wait: '.cmp-col' }, { sleep: 300 }] },
  { name: '46-attempts-conflicts', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.cp-chip' }, { wait: '.cp-group' }, { click: '.cp-group .btn' }, { wait: '.cmp-col' }, { click: '.cmp-col .btn-primary', nth: 1 }, { wait: '.cmp .cp-out' }] },
  { name: '47-attempts-new', session: 'demo-1', steps: [{ wait: '.perm' }, { click: '[aria-label="Choose what runs the new session"]' }, { wait: '.mi' }, { click: '.mi.two:has(use[href="#i-layers"])' }, { wait: '.cp-form' }] },
  { name: 'f1-model-picker', session: 'demo-7', steps: [{ wait: '.comp-bar .pill-select' }, { click: '.comp-bar .pill-select', nth: 0 }, { wait: '.pick .mi' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'f2-model-picker-groups', session: 'demo-7', steps: [{ wait: '.comp-bar .pill-select' }, { click: '.comp-bar .pill-select', nth: 0 }, { wait: '.pick .mi' }, { click: '.pick hr ~ .mi', nth: 2 }, { wait: '.pick .mi[aria-haspopup]' }, { sleep: 300 }], full: true },
  { name: 'f2b-model-picker-provider-open', session: 'demo-7', steps: [{ wait: '.comp-bar .pill-select' }, { click: '.comp-bar .pill-select', nth: 0 }, { wait: '.pick .mi' }, { click: '.pick hr ~ .mi', nth: 2 }, { wait: '.pick .mi[aria-haspopup]' }, { click: '.pick .mi[aria-haspopup]', nth: 1 }, { sleep: 300 }], full: true },
  { name: 'f3-model-picker-search', session: 'demo-7', steps: [{ wait: '.comp-bar .pill-select' }, { click: '.comp-bar .pill-select', nth: 0 }, { wait: '.pick .mi' }, { click: '.pick hr ~ .mi', nth: 2 }, { wait: '.pick-q' }, { fill: '.pick-q', text: 'nova 01' }, { sleep: 300 }], full: true },
  { name: 'f4-engine-menu', session: 'demo-7', steps: [{ wait: '.engine-chip' }, { click: '.engine-chip' }, { wait: '.pick .mi:not(.is-disabled)' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'f5-mode-menu', session: 'demo-7', steps: [{ wait: '.comp-bar .pill-select' }, { click: '.comp-bar .pill-select', nth: 1 }, { wait: '.pick .mi' }, { sleep: 300 }], full: true },
  { name: 'f6-codex-session-context', session: 'demo-16', steps: [{ wait: '.spend-chip' }, { hover: '.spend-chip' }, { wait: '.tip.float' }, { sleep: 200 }], full: true },
  { name: 'f7-agent-options-search', session: 'demo-8', steps: [{ wait: '.comp textarea' }, { click: '.side .btn-secondary.btn-icon' }, { wait: '.pop-menu .mi:nth-of-type(2)' }, { click: '.pop-menu .mi', nth: 1 }, { wait: '.engine-chip' }, { click: '.comp-bar [aria-label="Agent"]' }, { wait: '.pick-q' }, { fill: '.pick-q', text: 'review' }, { sleep: 300 }], full: true },
  { name: 'f7c-engine-switching', session: 'demo-8', params: { slowengine: '1' }, steps: [{ wait: '.comp textarea' }, { click: '.side .btn-secondary.btn-icon' }, { wait: '.pop-menu .mi:nth-of-type(2)' }, { click: '.pop-menu .mi', nth: 1 }, { wait: '.engine-chip' }, { click: '.comp-opts [aria-label="Model"]' }, { wait: '.pick .mi' }, { click: '.pick .mi', nth: 1 }, { wait: '.comp-opts .spin' }, { sleep: 400 }], full: true, narrow: true },
  { name: 'f7b-agent-options-list', session: 'demo-8', steps: [{ wait: '.comp textarea' }, { click: '.side .btn-secondary.btn-icon' }, { wait: '.pop-menu .mi:nth-of-type(2)' }, { click: '.pop-menu .mi', nth: 1 }, { wait: '.engine-chip' }, { click: '.comp-bar [aria-label="Agent"]' }, { wait: '.pick .mi' }, { sleep: 300 }], full: true },
  { name: 'f8-turn-tooltip', session: 'demo-7', steps: [{ wait: '.turn-info' }, { hover: '.turn-info' }, { wait: '.tip.rich' }, { sleep: 200 }], full: true, narrow: true },
  { name: 'f9-tool-no-output', session: 'demo-19', steps: [{ wait: '.tool' }, { scroll: '.tool' }, { sleep: 300 }], full: true },
  { name: 'f10-composer-attach-menu', session: 'demo-1', steps: [{ wait: '.comp-add' }, { click: '.comp-add' }, { wait: '.pick .mi' }, { sleep: 200 }], full: true },
  { name: 'f11-composer-attached', session: 'demo-7', steps: [{ wait: '.comp textarea' }, { paste: 2, into: '.comp textarea' }, { wait: '.attachment-card:not(.busy)' }, { fill: '.comp textarea', text: 'What is wrong on these two screens?' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'sb1-sidebar-folded', session: 'demo-7', steps: [{ wait: '.comp textarea' }, { click: '.sb-toggle button' }, { wait: '.win-body.side-off' }, { sleep: 400 }], full: true, narrow: true },
  { name: 'sb2-sidebar-peek', session: 'demo-7', steps: [{ wait: '.comp textarea' }, { click: '.sb-toggle button' }, { wait: '.side-edge' }, { hover: '.side-edge' }, { wait: '.win-body.side-peek' }, { sleep: 500 }], full: true, narrow: true },
  { name: 'sb3-sidebar-folded-panel', session: 'demo-7', workspace: { activeId: 'demo-7', panelOpen: true, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.comp textarea' }, { keyCode: 'KeyB' }, { wait: '.win-body.side-off' }, { sleep: 400 }], full: true, narrow: true },
  { name: 'sb4-sidebar-shown-again', session: 'demo-7', steps: [{ wait: '.comp textarea' }, { keyCode: 'KeyB' }, { wait: '.win-body.side-off' }, { keyCode: 'KeyB' }, { wait: '.win-body:not(.side-off)' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'f12-composer-folder-chip', session: 'demo-1', steps: [{ wait: '.comp-chip' }, { sleep: 300 }], full: true },
  { name: '49-main-default-clean', session: 'demo-4', workspace: null, steps: [{ wait: '.main-h' }, { sleep: 400 }] },
  { name: 'r1-project-card', session: 'demo-1', view: 'card', steps: [{ wait: '.card-grid' }] },
  { name: 'r2-card-spread', session: 'demo-1', view: 'card', params: { card: 'saved' }, steps: [{ wait: '.card-grid' }, { click: '.scr-h .btn-secondary' }, { wait: '.spread-d' }, { sleep: 300 }] },
  { name: 'r3-project-rules', session: 'demo-1', view: 'rules', steps: [{ wait: '.rules' }, { click: '.rule summary', nth: 2 }, { sleep: 200 }] },
  { name: 'r4-scope-request', session: 'demo-17', steps: [{ wait: '.perm' }, { wait: '.scope-chip' }, { scroll: '.perm' }] },
  { name: 'r5-scope-dialog', session: 'demo-17', steps: [{ wait: '.scope-chip' }, { click: '.scope-chip' }, { wait: '.scope-form' }] },
  { name: 'r6-project-hooks', session: 'demo-1', view: 'hooks', steps: [{ wait: '.hook' }] },
  { name: 'r7-response-styles', session: 'demo-1', view: 'styles', steps: [{ wait: '[role="radiogroup"]' }] },
  { name: 'r8-session-style-menu', session: 'demo-17', steps: [{ wait: '.ses-title' }, { click: '.ses-title' }, { wait: '.mi[role="menuitemradio"]' }] },
  { name: 'r9-project-knowledge', session: 'demo-1', view: 'knowledge', steps: [{ wait: '.gi.kn' }] },
  { name: '48-copies-leftover', session: 'demo-1', params: { orphans: '1' }, steps: [{ wait: '.orphans' }] },
  { name: '40-spend-and-limits', session: 'demo-5', steps: [{ wait: '.spend-chip' }, { click: '.spend-chip' }, { wait: '.spend-pop .stats' }, { sleep: 500 }] },
  { name: '40b-spend-agent', session: 'demo-11', steps: [{ wait: '.spend-chip' }, { click: '.spend-chip' }, { wait: '.spend-pop .stats' }, { sleep: 500 }] },
  { name: '41-error-state', session: 'demo-6', steps: [{ wait: '.alert, .err-card, .msg-err' }] },
  { name: '42-empty-session', session: 'demo-8', steps: [{ wait: '.comp textarea' }, { click: '[aria-label="Choose what runs the new session"]' }, { click: '.pop-menu .mi', nth: 0 }, { wait: '.feed-empty' }] },
  { name: '43-agent-session', session: 'demo-8', steps: [{ wait: '.comp textarea' }, { click: '[aria-label="Choose what runs the new session"]' }, { wait: '.pop-menu .mi:nth-of-type(2)' }, { click: '.pop-menu .mi', nth: 1 }, { wait: '.engine-chip' }] },
  { name: '50-settings-providers', view: 'providers', steps: [{ wait: '.mpick, .mpick-bar' }, { sleep: 800 }] },
  { name: '51-settings-system-prompt', session: 'demo-1', view: 'prompt', steps: [{ wait: '.pe-blk' }] },
  { name: '52f-settings-isolation', session: 'demo-1', view: 'isolation', params: { sandbox: 'on' }, steps: [{ wait: '.set-page .glist' }, { click: '.iso-scope .seg button' }, { sleep: 300 }], full: true, narrow: true },
  { name: '52g-settings-isolation-project', session: 'demo-1', view: 'isolation', params: { sandbox: 'linux' }, steps: [{ wait: '.set-page .glist' }, { sleep: 300 }], full: true, narrow: true },
  { name: '52h-settings-isolation-none', view: 'isolation', params: { sandbox: 'none' }, steps: [{ wait: '.set-page .glist' }, { sleep: 300 }], full: true, narrow: true },
  { name: '52-settings-general', view: 'general', steps: [{ wait: '.set-page .glist' }, { sleep: 500 }] },
  { name: '52c-settings-appearance', view: 'appearance', steps: [{ wait: '.bg-grid' }, { sleep: 300 }], full: true, narrow: true },
  { name: '52d-settings-appearance-spaces', view: 'appearance', params: { spaces: '1' }, steps: [{ wait: '.bg-grid' }, { sleep: 300 }], full: true, narrow: true },
  { name: '52e-settings-appearance-per-space', view: 'appearance', params: { spaces: '1' }, steps: [{ wait: '.glist .gi .sw-t' }, { sleep: 800 }, { click: '.glist .gi .sw-t' }, { sleep: 600 }], full: true, narrow: true },
  { name: '52b-settings-search', view: 'general', steps: [{ wait: '.set-search .pick-q' }, { fill: '.set-search .pick-q', text: 'se' }, { sleep: 300 }] },
  { name: '53-update-ready-sidebar', session: 'demo-1', params: { update: 'ready' }, size: { width: 1920, height: 1080 }, steps: [{ wait: '.nav-update' }] },
  { name: '53d-update-downloading-sidebar', session: 'demo-8', params: { update: 'downloading' }, full: true, narrow: true, steps: [{ wait: '.nav-update .num' }] },
  { name: '53b-update-ready-dialog', session: 'demo-1', params: { update: 'ready' }, size: { width: 1920, height: 1080 }, steps: [{ wait: '.nav-update' }, { click: '.nav-update' }, { wait: '.update-dialog' }, { blur: true }, { sleep: 300 }] },
  { name: '53c-update-ready-dialog-notes', session: 'demo-1', params: { update: 'ready' }, size: { width: 1100, height: 720 }, steps: [{ wait: '.nav-update' }, { click: '.nav-update' }, { wait: '.update-dialog .btn-ghost' }, { click: '.update-dialog .btn-ghost' }, { wait: '.update-notes' }, { blur: true }, { sleep: 300 }] },
  { name: '54-update-settings-downloading', view: 'updates', params: { update: 'downloading' }, steps: [{ wait: '.update-row' }] },
  { name: '55-update-settings-not-writable', view: 'updates', params: { update: 'not_writable' }, steps: [{ wait: '.update-row' }] },
  { name: '56-settings-about', view: 'about', steps: [{ wait: '.set-page .glist' }, { sleep: 300 }] },
  { name: '57-settings-data', view: 'data', steps: [{ wait: '.data-list' }, { wait: '.data-size:not(:empty)' }, { sleep: 300 }] },
  { name: '57-settings-data-clean', view: 'data', steps: [{ wait: '.data-copies .btn-secondary' }, { click: '.data-copies .btn-secondary' }, { wait: '.modal' }, { sleep: 200 }] },
  { name: '57-settings-data-move', view: 'data', params: { datamove: '1' }, steps: [{ wait: '.modal .data-paths' }, { sleep: 200 }] },
  { name: '57-splash-moving', params: { splash: 'moving' }, steps: [{ wait: '.splash-bar.is-known' }] },
  { name: '57-splash-missing', params: { splash: 'missing' }, steps: [{ wait: '.splash-err' }] },
  { name: '57-onboarding-restore', view: 'welcome', params: { restore: '1' }, steps: [{ wait: '.onb-restore' }] },
  { name: '70-settings-engines', view: 'engines', steps: [{ wait: '.onb-agent' }, { sleep: 300 }] },
  { name: '71-settings-model-roles', view: 'providers', steps: [{ wait: '.prow' }, { click: '.split-n > .prow:last-child' }, { wait: '.set-in .glist' }, { sleep: 500 }] },
  { name: '72-settings-defaults', view: 'defaults', steps: [{ wait: '.set-page .glist' }, { sleep: 500 }] },
  { name: '73-settings-permissions', view: 'permissions', steps: [{ wait: '.onb-mode' }, { sleep: 500 }] },
  { name: '74-settings-import', view: 'import', steps: [{ wait: '.fold-h' }, { sleep: 300 }] },
  { name: '75-settings-usage', view: 'usage', steps: [{ wait: '.usage-row' }, { sleep: 300 }] },
  { name: '36-widget-images', session: 'demo-12', steps: [{ wait: '.img-grid .pic' }, { scroll: '.img-grid' }, { sleep: 300 }] },
  { name: '37-widget-viewer', session: 'demo-12', steps: [{ wait: '.img-grid .pic' }, { click: '.img-cell', nth: 0 }, { wait: '.viewer' }, { sleep: 300 }] },
  { name: '38-computer-use-action', session: 'demo-12', steps: [{ wait: '.shot-pic' }, { scroll: '.shot-pic' }, { sleep: 300 }] },
  { name: '39-browser-tab', session: 'demo-12', steps: [{ wait: '.rp' }, { click: '.rp .tab[aria-label="Browser"]' }, { wait: '.rp .btn-secondary' }, { click: '.rp .btn-secondary' }, { wait: '.bp-frame[src]' }, { click: '.bp-ctl button', nth: 1 }, { sleep: 400 }] },
  { name: '90-phone-sessions', phone: true, session: 'demo-1', steps: [{ wait: '.perm' }, { click: '.main-h .m-only button' }, { wait: '.side .ses' }, { sleep: 300 }] },
  { name: '91-phone-approval', phone: true, session: 'demo-1', steps: [{ wait: '.perm' }, { scroll: '.perm' }, { sleep: 300 }] },
  { name: '92-phone-images', phone: true, session: 'demo-12', steps: [{ wait: '.img-grid .pic' }, { scroll: '.img-grid' }, { sleep: 300 }] },
  { name: '93-remote-unencrypted', view: 'remote', steps: [{ wait: '.remote-warn' }, { sleep: 300 }] },
  { name: '94-file-widget', session: 'demo-12', steps: [{ wait: '.img-grid' }, { click: 'button.tool-h', nth: 3 }, { click: 'button.tool-h', nth: 4 }, { scroll: '.file-secret' }, { sleep: 300 }] },
  { name: '74b-settings-permission-rules', view: 'permissions', steps: [{ wait: '.rule-cmd' }, { scroll: '.rule-cmd' }, { sleep: 300 }] },
  { name: '80-connectors', view: 'connectors', steps: [{ wait: '.card' }, { sleep: 300 }] },
  { name: '81-connector-tools', view: 'connectors', steps: [{ wait: '.card' }, { click: '.card-open', nth: 0 }, { wait: '.set-page .seg' }, { sleep: 300 }] },
  { name: '82-connector-failed', view: 'connectors', steps: [{ wait: '.card' }, { click: '.card.is-bad .card-open' }, { wait: '.alert.bad' }, { sleep: 300 }] },
  { name: '83-connector-sign-in', view: 'connectors', steps: [{ wait: '.card' }, { click: '.card-open', nth: 2 }, { wait: '.alert.warn' }, { sleep: 300 }] },
  { name: '84-connector-add', view: 'connectors', steps: [{ wait: '.card' }, { click: '.set-page .scr-h .btn-secondary', nth: 1 }, { wait: '.mcp-form' }, { click: '.mcp-form .onb-try', nth: 3 }, { sleep: 300 }] },
  { name: '85-composer-mcp-insert', session: 'demo-1', steps: [{ wait: '.comp-bar' }, { click: '.comp-add' }, { click: '.menu .mi:has(use[href="#i-plug"])' }, { wait: '.menu .mi' }, { sleep: 600 }] },
  { name: '86-skills', view: 'skills', steps: [{ wait: '.set-page .gi' }, { sleep: 300 }] },
  { name: '87-import-states', view: 'import', steps: [{ wait: '.fold-h' }, { click: '.set-page .scr-b .btn-secondary' }, { click: '.fold-h', nth: 0 }, { wait: '.onb-imp .badge.ok' }, { sleep: 300 }] },
  { name: '76-settings-remote-pairing', view: 'remote', steps: [{ wait: '.set-page .btn-primary' }, { click: '.set-page .btn-primary' }, { wait: '.qr' }, { sleep: 300 }] },
  { name: '95-settings-privacy-off', view: 'privacy', steps: [{ wait: '.set-page .empty' }, { sleep: 300 }] },
  { name: '96-settings-privacy-on', view: 'privacy', params: { consent: 'on' }, steps: [{ wait: '.col-batch' }, { sleep: 300 }] },
  { name: '97-settings-privacy-sent-json', view: 'privacy', params: { consent: 'on' }, steps: [{ wait: '.col-acts' }, { click: '.col-acts .btn-ghost', nth: 0 }, { wait: '.col-batch .col-json' }, { scroll: '.col-acts' }] },
  { name: '98-settings-privacy-list', view: 'privacy', params: { consent: 'on' }, steps: [{ wait: '.col-item' }, { click: '.col-sum', nth: 0 }, { click: '.col-sum', nth: 5 }, { scroll: '.never' }] },
  { name: '99a-settings-memory-off', view: 'memory', steps: [{ wait: '.mem-card' }] },
  { name: '99b-settings-memory-signing-in', view: 'memory', params: { memory: 'signing_in' }, steps: [{ wait: '.mem-card' }] },
  { name: '99c-settings-memory-connected', view: 'memory', params: { memory: 'connected' }, steps: [{ wait: '.mem-card.on' }, { sleep: 300 }] },
  { name: '99d-settings-memory-expired', view: 'memory', params: { memory: 'expired' }, steps: [{ wait: '.mem-card' }] },
  { name: '99e-settings-memory-error', view: 'memory', params: { memory: 'error' }, steps: [{ wait: '.mem-card.is-bad' }] },
  { name: '99f-prompt-memory-block', session: 'demo-1', view: 'prompt', params: { memory: 'connected' }, steps: [{ wait: '.pe-mem' }, { sleep: 300 }] },
  { name: '99g-prompt-memory-block-off', session: 'demo-1', view: 'prompt', params: { memory: 'connected' }, steps: [{ wait: '.pe-mem' }, { click: '.pe-mem .sw-t' }, { wait: '.pe-mem.off' }] },
  { name: '99h-prompt-memory-block-edit', session: 'demo-1', view: 'prompt', params: { memory: 'connected' }, steps: [{ wait: '.pe-mem' }, { click: '.pe-mem .pe-bh .btn-ghost' }, { wait: '.pe-acts' }] },
  { name: '99i-agent-session-memory-tools', session: 'demo-8', params: { memory: 'connected' }, steps: [{ wait: '.comp textarea' }, { click: '[aria-label="Choose what runs the new session"]' }, { wait: '.pop-menu .mi:nth-of-type(2)' }, { click: '.pop-menu .mi', nth: 1 }, { wait: '.mem-chip' }] },
  { name: '88-connectors-memory', view: 'connectors', params: { memory: 'connected' }, steps: [{ wait: '.mem-pointer' }, { sleep: 300 }] },
  { name: 'a1-support-empty', view: 'support', params: { consent: 'on' }, steps: [{ wait: '.support-form' }] },
  { name: 'a2-support-errors', view: 'support', params: { consent: 'on' }, steps: [{ wait: '.support-form' }, { fill: '#support-email', text: 'ann@example' }, { click: '.support-foot .btn-primary' }, { wait: '.hint.err' }] },
  { name: 'a3-support-images', view: 'support', params: { consent: 'on' }, steps: [{ wait: '.support-form' }, ...FILL, { paste: 3 }, { wait: '.support-thumb img' }, { click: '#support-terms' }, { sleep: 400 }] },
  { name: 'a4-support-sent', view: 'support', params: { consent: 'on' }, steps: [{ wait: '.support-form' }, ...FILL, { click: '#support-terms' }, { click: '.support-foot .btn-primary' }, { wait: '.support-done' }] },
  { name: 'a5-support-server-busy', view: 'support', params: { consent: 'on', support: 'too_many' }, steps: [{ wait: '.support-form' }, ...FILL, { click: '#support-terms' }, { click: '.support-foot .btn-primary' }, { wait: '.support-failure' }] },
  { name: 'a7-consent-dialog', view: 'privacy', params: { consent: 'off' }, steps: [{ wait: '.set-page .empty' }, { click: '.set-page .glist .sw-t' }, { wait: '.consent-dialog' }, { click: '.consent-past input' }, { sleep: 300 }, { blur: true }] },
  { name: 'a8-consent-dialog-summary', view: 'privacy', params: { consent: 'off' }, steps: [{ wait: '.set-page .empty' }, { click: '.set-page .glist .sw-t' }, { wait: '.consent-dialog' }, { click: '.consent-past input' }, { click: '.consent-past-see' }, { wait: '.consent-past-body' }, { scroll: '.consent-past-body' }, { blur: true }] },
  { name: 'a9-settings-privacy-consent-dialog', view: 'privacy', params: { consent: 'off' }, steps: [{ wait: '.set-page .empty' }, { click: '.set-page .glist .sw-t' }, { wait: '.consent-dialog' }, { sleep: 300 }, { blur: true }] },
  { name: 'b1-phone-support-empty', phone: true, view: 'support', params: { consent: 'on' }, steps: [{ wait: '.support-form' }] },
  { name: 'b2-phone-support-errors', phone: true, view: 'support', params: { consent: 'on' }, steps: [{ wait: '.support-form' }, { click: '.support-foot .btn-primary' }, { wait: '.hint.err' }] },
  { name: 'b3-phone-support-images', phone: true, view: 'support', params: { consent: 'on' }, steps: [{ wait: '.support-form' }, ...FILL, { paste: 3 }, { wait: '.support-thumb img' }, { scroll: '.support-thumbs' }, { sleep: 400 }] },
  { name: 'b4-phone-support-sent', phone: true, view: 'support', params: { consent: 'on' }, steps: [{ wait: '.support-form' }, ...FILL, { click: '#support-terms' }, { click: '.support-foot .btn-primary' }, { wait: '.support-done' }] },
  { name: 'b6-phone-consent-dialog-summary', phone: true, view: 'privacy', params: { consent: 'off' }, steps: [{ wait: '.set-page .empty' }, { click: '.set-page .glist .sw-t' }, { wait: '.consent-dialog' }, { click: '.consent-past input' }, { click: '.consent-past-see' }, { wait: '.consent-past-body' }, { scroll: '.consent-past-see' }, { blur: true }] },
  { name: 'c1-splash-database', params: { splash: 'database' }, steps: [{ wait: '.splash' }] },
  { name: 'c2-splash-loading', params: { splash: 'load' }, steps: [{ wait: '.splash' }] },
  { name: 'c3-splash-error', params: { splash: 'error' }, steps: [{ wait: '.splash-err' }] },
  { name: 'c4-phone-splash', phone: true, params: { splash: 'services' }, steps: [{ wait: '.splash' }] },
  { name: 'd1-offline-queued', session: 'demo-13', steps: [{ wait: '.pause.off' }, { wait: '.offline-bar' }, { scroll: '.pause.off' }] },
  { name: 'd2-phone-offline-queued', phone: true, session: 'demo-13', steps: [{ wait: '.pause.off' }, { scroll: '.pause.off' }] },
  { name: 'l1-language-switch-open', view: 'welcome', steps: [{ wait: '.onb-welcome' }, { click: '.lang-btn' }, { wait: '.pop-menu .mi' }] },
  { name: 'l2-phone-language-switch-open', phone: true, session: 'demo-1', steps: [{ wait: '.comp textarea' }, { click: '.lang-btn' }, { wait: '.pop-menu .mi' }] },
  { name: 'd1-command-palette', session: 'demo-1', steps: [{ wait: '.comp textarea' }, { key: 'k' }, { wait: '.pal .mi' }, { fill: '.pal-in', text: 'ses' }, { sleep: 300 }] },
  { name: 'd2-slash-autocomplete', session: 'demo-1', steps: [{ wait: '.comp textarea' }, { fill: '.comp textarea', text: '/' }, { wait: '.slash .mi' }] },
  { name: 'd3-artifact-preview', session: 'demo-18', steps: [{ wait: '.pv-open' }, { sleep: 4000 }, { click: '.pv-open', nth: 1 }, { wait: '.pv-frame' }, { sleep: 2500 }] },
  { name: 'd4-artifact-mermaid', session: 'demo-18', steps: [{ wait: '.pv-open' }, { sleep: 4000 }, { click: '.pv-open', nth: 2 }, { wait: '.pv-frame' }, { sleep: 4000 }] },
  { name: 'w1-app-running', session: 'demo-19', steps: [{ wait: '.appcard.off' }, { scroll: '.appcard.off' }, { sleep: 300 }] },
  { name: 'w2-app-in-browser', session: 'demo-19', steps: [{ wait: 'button.appcard' }, { click: 'button.appcard' }, { wait: '.bp-frame[src]' }, { sleep: 400 }] },
  // App eyes: the app as the agent saw it, and the layout check with its problems outlined.
  { name: 'x1-app-view', session: 'demo-19', steps: [{ wait: '.uic .pic' }, { scroll: '.widget.shot' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'x2-ui-check', session: 'demo-19', steps: [{ wait: '.uic .pic' }, { scroll: '.uic' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'x3-ui-check-picked', session: 'demo-19', steps: [{ wait: '.uic .pic' }, { scroll: '.uic' }, { click: '.uic-row', nth: 1 }, { sleep: 300 }], full: true, narrow: true },
  { name: 'x4-ui-check-other-shot', session: 'demo-19', steps: [{ wait: '.uic .pic' }, { scroll: '.uic' }, { click: '.uic-tab', nth: 3 }, { sleep: 300 }], narrow: true },
  { name: 'x5-ui-check-viewer', session: 'demo-19', steps: [{ wait: '.uic .pic' }, { click: '.uic-row', nth: 0 }, { click: '.uic-pic' }, { wait: '.viewer .find-box' }, { sleep: 300 }], full: true },
  { name: 'x6-app-tools-open', session: 'demo-19', steps: [{ wait: '.uic .pic' }, { scroll: '.uic' }, { click: 'button.tool-h', nth: 4 }, { sleep: 300 }], full: true },
  { name: 'd5-mcp-catalog', view: 'connectors', steps: [{ wait: '.scr-h .btn-secondary' }, { click: '.scr-h .btn-secondary', nth: 0 }, { wait: '.cat-card' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'd5b-mcp-catalog-category', view: 'connectors', steps: [{ wait: '.scr-h .btn-secondary' }, { click: '.scr-h .btn-secondary', nth: 0 }, { wait: '.cat-card' }, { click: '.cat-nav .nav', nth: 3 }, { sleep: 300 }], full: true, narrow: true },
  { name: 'd5c-mcp-catalog-search', view: 'connectors', steps: [{ wait: '.scr-h .btn-secondary' }, { click: '.scr-h .btn-secondary', nth: 0 }, { wait: '.cat-card' }, { fill: '.scr-h input[type=search]', text: 'payments' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'd5d-mcp-catalog-sheet', view: 'connectors', steps: [{ wait: '.scr-h .btn-secondary' }, { click: '.scr-h .btn-secondary', nth: 0 }, { wait: '.cat-card' }, { click: '.cat-card .cat-hit', nth: 0 }, { wait: '.cat-sheet' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'd5e-mcp-catalog-setup', view: 'connectors', steps: [{ wait: '.scr-h .btn-secondary' }, { click: '.scr-h .btn-secondary', nth: 0 }, { wait: '.cat-card' }, { fill: '.scr-h input[type=search]', text: 'local git repository' }, { click: '.cat-card .cat-act' }, { wait: '.cat-form' }, { sleep: 300 }], full: true, narrow: true },
  // Hardware: the serial monitor with its plotter, and the cards of the hardware tools.
  { name: 'hw1-serial-monitor', session: 'demo-22', params: { hw: '1' }, workspace: { activeId: 'demo-22', panelOpen: true, panelTab: 'serial', panelWidth: 560, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.ser .plot svg' }, { wait: '.ser-log .sl' }, { sleep: 400 }], full: true, narrow: true },
  { name: 'hw2-camera-card', session: 'demo-22', params: { hw: '1' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.cap-grid .pic' }, { scroll: '.cap-grid' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'hw3-mqtt-card', session: 'demo-22', params: { hw: '1' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.mq-list' }, { scroll: '.mq-list' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'hw4-wokwi-card', session: 'demo-22', params: { hw: '1' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.sim-b .pic' }, { scroll: '.sim-b' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'hw5-serial-and-flash', session: 'demo-22', params: { hw: '1' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.widget.hw .ser-log' }, { click: 'button.tool-h', nth: 2 }, { scroll: '.tool.open' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'hw7-serial-default-width', session: 'demo-22', params: { hw: '1' }, workspace: { activeId: 'demo-22', panelOpen: true, panelTab: 'serial', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.ser .plot svg' }, { wait: '.ser-log .sl' }, { sleep: 1500 }], full: true, narrow: true },
  { name: 'hw6-hardware-question', session: 'demo-22', params: { hw: '1', hwask: '1' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.perm' }, { scroll: '.perm' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'x7-native-app-view', session: 'demo-23', steps: [{ wait: '.uic.native .pic' }, { scroll: '.widget.shot.native' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'x8-native-ui-check', session: 'demo-23', steps: [{ wait: '.uic.native .pic' }, { scroll: '.uic.native' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'x9-native-ui-check-viewer', session: 'demo-23', steps: [{ wait: '.uic.native .pic' }, { click: '.uic.native .uic-row', nth: 0 }, { click: '.uic.native .uic-pic' }, { wait: '.viewer .find-box' }, { sleep: 300 }], full: true },
  { name: 'x10-desktop-window-view', session: 'demo-23', steps: [{ wait: '.uic.native .pic' }, { scroll: '.widget.shot.on-windows' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'd6-quick-entry', params: { quick: '' }, size: { width: 640, height: 196 }, steps: [{ wait: '.quick-in' }, { fill: '.quick-in', text: 'Why does the release build fail on macOS?' }] },
  { name: 'd7-settings-quick-key', view: 'general', steps: [{ wait: '.set-page .glist' }, { sleep: 500 }] },
  { name: 'd8-voice-model-download', session: 'demo-8', steps: [{ wait: '.comp-bar .mic' }, { click: '.comp-bar .mic' }, { wait: '.voice-model' }, { click: '.modal-f .btn-primary' }, { sleep: 1800 }] },
  { name: 'd9-settings-voice', view: 'general', steps: [{ wait: '.voice-set' }, { scroll: '.voice-set' }, { sleep: 400 }] },
  { name: 'e1-user-terminal', session: 'demo-1', steps: [{ wait: '.comp textarea' }, { keyCode: 'Backquote' }, { wait: '.xterm' }, { sleep: 400 }, { termType: 'git status' }, { sleep: 500 }] },
  { name: 'e2-file-explorer', session: 'demo-1', steps: [{ wait: '.rp .tab' }, { click: '.rp .tab[aria-label="Files"]' }, { wait: '.fx-row' }, { click: '[data-path="crates"]' }, { wait: '[data-path="crates/core"]' }, { click: '[data-path="crates/core"]' }, { wait: '[data-path="crates/core/src"]' }, { click: '[data-path="crates/core/src"]' }, { wait: '[data-path="crates/core/src/session"]' }, { click: '[data-path="crates/core/src/session"]' }, { wait: '[data-path="crates/core/src/session/queue.rs"]' }, { click: '[data-path="crates/core/src/session/queue.rs"]' }, { wait: '.fx-code' }, { sleep: 500 }] },
  { name: 'e3-main-screen-first-run', session: 'demo-8', workspace: null, steps: [{ wait: '.comp textarea' }, { sleep: 400 }] },
  { name: 'e4-workspace-restored', workspace: { activeId: 'demo-18', panelOpen: true, panelTab: 'preview', panelWidth: 620, drafts: { 'demo-18': 'Make the cards wider and add a pricing section' }, scroll: {}, terminals: {} }, steps: [{ wait: '.pv-frame' }, { sleep: 2500 }] },
  { name: 'v1-settings-secrets', view: 'secrets', steps: [{ wait: '.secret-list' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'v2-secret-dialog', view: 'secrets', steps: [{ wait: '.secret-list' }, { click: '.scr-h .btn-secondary' }, { wait: '.secret-form' }, { fill: '#secret-name', text: 'RELEASE_TOKEN' }, { fill: '#secret-description', text: 'Uploads update builds' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'v3-secret-first-use', session: 'demo-21', workspace: { activeId: 'demo-21', panelOpen: false, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.perm .perm-secret' }, { scroll: '.perm' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'v4-wait-line', session: 'demo-21', workspace: { activeId: 'demo-21', panelOpen: false, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.perm .perm-secret' }, { click: '.perm-f .btn-secondary' }, { wait: '.wait-line .wait-cancel' }, { scroll: '.wait-line .wait-cancel' }, { sleep: 1200 }], full: true, narrow: true },
  { name: 'v5-composer-save-secret', session: 'demo-8', workspace: { activeId: 'demo-8', panelOpen: false, panelTab: 'plan', panelWidth: 360, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.comp textarea' }, { pasteText: 'ghp_' + 'EXAMPLEexampleEXAMPLEexample00000000' }, { wait: '.comp-secret' }, { sleep: 300 }], full: true, narrow: true },
  { name: '60-tray-menu', session: 'demo-1', tray: true, steps: [{ wait: '.tray-preview' }] },
  { name: '61-tray-menu-update-ready', session: 'demo-1', tray: true, params: { update: 'ready' }, steps: [{ wait: '.tray-preview' }] },
  { name: '44-history-compacted', session: 'demo-14', steps: [{ wait: '.compacted' }, { click: '.compacted-h' }, { wait: '.compacted-b' }, { scroll: '.compacted' }] },
  { name: '47-main-screen-default', session: 'demo-14', workspace: null, steps: [{ wait: '.perm' }, { sleep: 400 }] },
  { name: '48-session-menu', session: 'demo-14', steps: [{ wait: '.perm' }, { click: '.ses-title' }, { wait: '.pop-menu .mi' }] },
  { name: '45-settings-web', view: 'web', steps: [{ wait: '.set-page .glist' }, { click: '.set-page .pill-select' }, { wait: '.pop-menu .mi' }, { click: '.pop-menu .mi', nth: 3 }, { wait: '.web-key' }, { sleep: 300 }] },
  { name: '120-rewind-diff', session: 'demo-4', steps: [{ wait: '.msg-more' }, { scroll: '.msg-u-wrap' }, { click: '.msg-more', nth: 0 }, { wait: '.pop-menu .mi' }, { click: '.pop-menu .mi', nth: 2 }, { wait: '.rewind-files' }, { click: '.rewind-row', nth: 0 }, { wait: '.rewind-file .diff' }, { sleep: 300 }] },
  { name: '121-branch-switcher', session: 'demo-4', steps: [{ wait: '.branch-sw' }, { scroll: '.branch-sw' }, { sleep: 300 }] },
  { name: '122-message-menu', session: 'demo-4', steps: [{ wait: '.msg-more' }, { scroll: '.msg-u-wrap' }, { click: '.msg-more', nth: 0 }, { wait: '.pop-menu .mi' }, { sleep: 200 }] },
  { name: '123-search-content', session: 'demo-8', steps: [{ wait: '.side button[aria-pressed]' }, { click: '.side button[aria-pressed]' }, { fill: '.side .in-wrap input', text: 'permission' }, { wait: '.search-in' }, { click: '.search-in' }, { wait: '.search-hit' }, { sleep: 300 }] },
  { name: '124-settings-processes', view: 'processes', steps: [{ wait: '.proc-list' }, { sleep: 300 }] },
  { name: '125-orphan-processes', session: 'demo-8', params: { leftovers: '1' }, steps: [{ wait: '.proc-orphan-list' }, { sleep: 300 }] },
  { name: '126-main-screen-default', session: 'demo-8', workspace: { activeId: 'demo-8', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.msg-u' }, { sleep: 400 }] },
  // Project groups in the sidebar: two with sessions (one with a nested subsession) and a folded one.
  { name: 'p1-project-groups', session: 'demo-5', params: { groups: '1' }, steps: [{ wait: '.pgrp' }, { sleep: 300 }] },
  { name: 'p2-project-group-menu', session: 'demo-5', params: { groups: '1' }, steps: [{ wait: '.pgrp' }, { click: '.pgrp-more', nth: 1 }, { wait: '.pop-menu .mi' }, { sleep: 200 }] },
  { name: 'p3-move-to-project-menu', session: 'demo-5', params: { groups: '1' }, steps: [{ wait: '.pgrp' }, { context: '.ses[data-sid="demo-14"]' }, { wait: '.pop-menu .mi' }, { sleep: 200 }] },
  { name: 'p4-drag-to-project', session: 'demo-5', params: { groups: '1' }, steps: [{ wait: '.pgrp' }, { drag: '.ses[data-sid="demo-14"]', to: '.pgrp[data-drop="g-work"] .pgrp-t' }, { sleep: 200 }] },
  { name: 'p5-new-project', session: 'demo-5', params: { groups: '1' }, steps: [{ wait: '.pgrp-new' }, { click: '.pgrp-new' }, { wait: '.pgrp-in' }, { fill: '.pgrp-in', text: 'Clients' }, { sleep: 200 }] },
  { name: '46-text-mode-tool-blocks', session: 'demo-14', steps: [{ wait: '.perm' }, { click: 'button.tool-h', nth: 0 }, { click: 'button.tool-h', nth: 1 }, { scroll: '.perm' }] },
  // Engines, limits and money.
  { name: 'g1-relay-continue-on', session: 'demo-9', steps: [{ wait: '.pause' }, { click: '.pause-f .btn-secondary' }, { wait: '.pop-menu .mi' }, { sleep: 400 }] },
  { name: 't1-tasks', view: 'tasks', full: true, narrow: true, steps: [{ wait: '.tcard' }, { sleep: 300 }] },
  { name: 't2-task-history', view: 'tasks', full: true, steps: [{ wait: '.tcard' }, { click: '.task-hist-t', nth: 1 }, { wait: '.task-hist' }, { sleep: 200 }] },
  { name: 't3-task-editor-chain', view: 'tasks', full: true, narrow: true, steps: [{ wait: '.tcard' }, { click: '.tcard[data-task="sch-3"] .srow-a .btn', nth: 2 }, { wait: '.task-chain' }, { sleep: 400 }] },
  { name: 't4-task-from-chat', session: 'demo-3', full: true, steps: [{ wait: '.comp textarea' }, { type: '/loop 2h Check the build. If Codex hits its limit use Claude Code' }, { wait: '.task-chain' }, { sleep: 400 }] },
  { name: 't5-task-times', view: 'tasks', steps: [{ wait: '.tcard' }, { click: '.tcard[data-task="sch-4"] .srow-a .btn', nth: 2 }, { wait: '.task-days' }, { click: '.task-more summary' }, { sleep: 300 }] },
  { name: 't6-chain-feed-line', session: 'demo-20', full: true, narrow: true, steps: [{ wait: '.compacted' }, { sleep: 300 }] },
  { name: 't7-rename-header', session: 'demo-3', full: true, steps: [{ wait: '.ses-title' }, { click: '.ses-title' }, { wait: '.pop-menu .mi' }, { click: '.pop-menu .mi:has(use[href="#i-pencil"])' }, { wait: '.title-head' }, { sleep: 200 }] },
  { name: 't8-rename-sidebar', session: 'demo-3', steps: [{ wait: '.ses' }, { context: '.ses[data-sid="demo-8"]' }, { wait: '[role="menuitem"]' }, { click: '[role="menuitem"]', nth: 1 }, { wait: '.title-side' }, { sleep: 200 }] },
  { name: 'sd1-session-row-menu', session: 'demo-3', full: true, steps: [{ wait: '.ses' }, { context: '.ses[data-sid="demo-5"]' }, { wait: '[data-act="delete"]' }, { sleep: 200 }] },
  { name: 'sd2-delete-confirm-subsession', session: 'demo-3', full: true, narrow: true, steps: [{ wait: '.ses' }, { context: '.ses[data-sid="demo-5"]' }, { wait: '[data-act="delete"]' }, { click: '[data-act="delete"]' }, { wait: '.del-facts' }, { sleep: 200 }] },
  { name: 'sd3-delete-confirm-unmerged', session: 'demo-1', full: true, narrow: true, steps: [{ wait: '.ses-title' }, { click: '.ses-title' }, { wait: '[data-act="delete"]' }, { click: '[data-act="delete"]' }, { wait: '.del-copies' }, { sleep: 200 }] },
  { name: 'sd4-delete-undo-toast', session: 'demo-3', full: true, narrow: true, steps: [{ wait: '.ses' }, { context: '.ses[data-sid="demo-8"]' }, { wait: '[data-act="delete"]' }, { click: '[data-act="delete"]' }, { wait: '.modal-f .btn-danger:not(:disabled)' }, { click: '.modal-f .btn-danger' }, { wait: '.undo-toast' }, { sleep: 200 }] },
  { name: 'sd5-archive-view', session: 'demo-3', full: true, narrow: true, steps: [{ wait: '.ses' }, { context: '.ses[data-sid="demo-8"]' }, { wait: '[data-act="archive"]' }, { click: '[data-act="archive"]' }, { wait: '.undo-toast' }, { context: '.ses[data-sid="demo-5"]' }, { wait: '[data-act="archive"]' }, { click: '[data-act="archive"]' }, { wait: '[data-act="archive-open"]' }, { click: '[data-act="archive-open"]' }, { wait: '.arch-row' }, { sleep: 200 }] },
  { name: 'sd6-archive-nothing-found', session: 'demo-3', steps: [{ wait: '.ses' }, { context: '.ses[data-sid="demo-8"]' }, { wait: '[data-act="archive"]' }, { click: '[data-act="archive"]' }, { wait: '[data-act="archive-open"]' }, { click: '[data-act="archive-open"]' }, { wait: '.arch .input' }, { fill: '.arch .input', text: 'zebra' }, { wait: '.arch-empty' }, { sleep: 200 }] },
  { name: 't9-tasks-empty', view: 'tasks', params: { notasks: '1' }, narrow: true, steps: [{ wait: '.empty' }, { sleep: 200 }] },
  { name: 't11-task-events', view: 'tasks', full: true, narrow: true, steps: [{ wait: '.tcard' }, { click: '.tcard[data-task="sch-8"] .task-hook .btn' }, { wait: '.task-hook-b' }, { click: '.tcard[data-task="sch-6"] .task-b > .task-hist-t' }, { scroll: '.tcard[data-task="sch-8"] .task-hook-a' }, { sleep: 300 }] },
  { name: 't12-task-event-editor', view: 'tasks', full: true, narrow: true, steps: [{ wait: '.tcard' }, { click: '.tcard[data-task="sch-6"] .srow-a .btn', nth: 2 }, { wait: '.task-events' }, { sleep: 400 }] },
  ...['sign-in', 'connect', 'updating', 'waiting', 'failed', 'ready'].map((step) => ({ name: `office-${step}`, session: 'demo-3', params: { office: step }, steps: [{ wait: '.space-switch' }, { click: '.space-choice' }, { wait: '[role=menuitemradio]' }, { click: '[role=menuitemradio]', nth: 1 }, { wait: '.space-switch > .btn + .btn' }, { click: '.space-switch > .btn + .btn' }, { wait: '.space-status' }, { sleep: 300 }] })),
  { name: 'ssh1-new-server', session: 'demo-3', params: { ssh: 'new' }, full: true, narrow: true, steps: [{ wait: '.space-switch' }, { click: '.space-switch > .btn' }, { wait: '.modal select' }, { choose: '.modal select', value: 'ssh' }, { wait: '#ssh-host' }, { fill: '#ssh-host', text: 'build-box' }, { click: '.ssh-host > .btn' }, { wait: '.alert.ok' }, { sleep: 300 }] },
  { name: 'ssh2-unknown-key', session: 'demo-3', params: { ssh: 'new' }, full: true, narrow: true, steps: [{ wait: '.space-switch' }, { click: '.space-switch > .btn' }, { wait: '.modal select' }, { choose: '.modal select', value: 'ssh' }, { wait: '#ssh-host' }, { fill: '#ssh-host', text: 'staging' }, { click: '.ssh-host > .btn' }, { wait: '.alert.warn' }, { sleep: 300 }] },
  { name: 'ssh3-changed-key', session: 'demo-3', params: { ssh: 'new' }, narrow: true, steps: [{ wait: '.space-switch' }, { click: '.space-switch > .btn' }, { wait: '.modal select' }, { choose: '.modal select', value: 'ssh' }, { wait: '#ssh-host' }, { fill: '#ssh-host', text: 'old-box' }, { click: '.ssh-host > .btn' }, { wait: '.modal .alert.bad' }, { sleep: 300 }] },
  { name: 'ssh4-install', session: 'demo-3', params: { ssh: 'new' }, full: true, narrow: true, steps: [{ wait: '.space-switch' }, { click: '.space-choice' }, { wait: '[role=menuitemradio]' }, { click: '[role=menuitemradio]', nth: 1 }, { wait: '.space-setup .btn-primary' }, { click: '.space-setup .btn-primary' }, { wait: '.ssh-state' }, { sleep: 400 }] },
  { name: 'ssh5-server', session: 'demo-3', params: { ssh: '1' }, full: true, narrow: true, steps: [{ wait: '.space-switch' }, { click: '.space-choice' }, { wait: '[role=menuitemradio]' }, { click: '[role=menuitemradio]', nth: 1 }, { wait: '.space-setup .btn-primary' }, { click: '.space-setup .btn-primary' }, { wait: '.ssh-state' }, { sleep: 400 }] },
  { name: 'ssh6-busy', session: 'demo-3', params: { ssh: 'busy' }, narrow: true, steps: [{ wait: '.space-switch' }, { click: '.space-choice' }, { wait: '[role=menuitemradio]' }, { click: '[role=menuitemradio]', nth: 1 }, { wait: '.space-setup .btn-primary' }, { click: '.space-setup .btn-primary' }, { wait: '.ssh-state' }, { sleep: 400 }, { click: '.ssh-acts .btn-ghost' }, { wait: '.ssh .alert.warn' }, { sleep: 300 }] },
  { name: 'ssh7-remove', session: 'demo-3', params: { ssh: '1' }, full: true, narrow: true, steps: [{ wait: '.space-switch' }, { click: '.space-choice' }, { wait: '[role=menuitemradio]' }, { click: '[role=menuitemradio]', nth: 1 }, { wait: '.space-setup .btn-primary' }, { click: '.space-setup .btn-primary' }, { wait: '.ssh-state' }, { sleep: 400 }, { click: '.ssh-end .btn' }, { wait: '.ssh-end .alert' }, { scroll: '.ssh-end .alert' }, { sleep: 300 }] },
  { name: 't10-tasks-panel', session: 'demo-20', steps: [{ wait: '.rp .tab' }, { click: '.rp .tab:has(use[href="#i-clock"])' }, { wait: '.tcard' }, { sleep: 200 }] },
  { name: 'mq1-merge-queue', session: 'demo-1', full: true, narrow: true, steps: [{ wait: '.perm' }, { click: '.cp-chip' }, { wait: '.mq-item[data-state="conflict"]' }, { scroll: '.mq' }, { sleep: 300 }] },
  { name: 'mq2-merge-resolve-myself', session: 'demo-1', full: true, narrow: true, steps: [{ wait: '.perm' }, { click: '.cp-chip' }, { wait: '.mq-item[data-state="conflict"]' }, { click: '.mq-item[data-state="conflict"] .cp-out .btn', nth: 1 }, { wait: '.fx-conf' }, { click: '.fx-conf-files .chip' }, { wait: '.fx-code' }, { sleep: 300 }] },
  { name: 'mq3-merge-failed-log', session: 'demo-1', full: true, steps: [{ wait: '.perm' }, { click: '.cp-chip' }, { wait: '.mq-item[data-state="failed"]' }, { click: '.mq-item[data-state="failed"] .srow-a .btn', nth: 0 }, { click: '.mq-item[data-state="failed"] details summary' }, { scroll: '.mq-item[data-state="failed"] .mq-log' }, { sleep: 300 }] },
  // The four core commands the window shows since 0.1.43.
  { name: 'hu1-copy-diff', session: 'demo-1', full: true, narrow: true, steps: [{ wait: '.perm' }, { click: '.cp-chip' }, { wait: '.cp-list .srow' }, { click: '.cp-item .srow-a button:has(use[href="#i-diff"])' }, { wait: '.cp-diff-lines' }, { sleep: 300 }] },
  { name: 'hu2-copy-diff-still-working', session: 'demo-1', params: { copybusy: '' }, full: true, narrow: true, steps: [{ wait: '.perm' }, { click: '.cp-chip' }, { wait: '.cp-list .srow' }, { click: '.cp-item .srow-a button:has(use[href="#i-diff"])' }, { wait: '.cp-diff .alert' }, { sleep: 300 }] },
  { name: 'hu3-session-auto-continue', session: 'demo-1', full: true, narrow: true, steps: [{ wait: '.ses-title' }, { click: '.ses-title' }, { wait: '[data-act="auto-continue-null"]' }, { click: '[data-act="auto-continue-false"]' }, { sleep: 200 }, { click: '.ses-title' }, { wait: '[data-act="auto-continue-false"][aria-checked="true"]' }, { scroll: '[data-act="auto-continue-null"]' }, { sleep: 200 }] },
  { name: 'hu4-compare-history', session: 'demo-2', full: true, narrow: true, steps: [{ wait: '.comp textarea' }, { fill: '.comp textarea', text: '/compare' }, { wait: '[role=option]' }, { click: '[role=option]' }, { wait: '.cmp-tabs' }, { click: '.cmp-tabs button', nth: 1 }, { wait: '.cmp-hist-row' }, { sleep: 200 }] },
  { name: 'hu5-compare-history-open', session: 'demo-2', full: true, narrow: true, steps: [{ wait: '.comp textarea' }, { fill: '.comp textarea', text: '/compare' }, { wait: '[role=option]' }, { click: '[role=option]' }, { wait: '.cmp-tabs' }, { click: '.cmp-tabs button', nth: 1 }, { wait: '.cmp-hist-row' }, { click: '.cmp-hist-row', nth: 0 }, { wait: '.cmp-col' }, { sleep: 300 }] },
  { name: 'hu6-agent-types', view: 'defaults', full: true, narrow: true, steps: [{ wait: '.type-row' }, { scroll: '.type-foot' }, { sleep: 300 }] },
  { name: 'hu7-agent-type-new', view: 'defaults', full: true, narrow: true, steps: [{ wait: '.type-row' }, { click: '.type-foot .btn' }, { wait: '.type-ed' }, { fill: '.type-ed input.mono', text: 'tester' }, { fill: '.type-ed textarea', text: 'Write tests for the code that changed and run them. Report what fails.' }, { sleep: 300 }] },
  { name: 'hu8-agent-type-builtin', view: 'defaults', full: true, narrow: true, steps: [{ wait: '.type-row' }, { click: '.type-row button' }, { wait: '.type-ed-note' }, { sleep: 300 }] },
  { name: 'hu9-agent-type-error', view: 'defaults', full: true, narrow: true, steps: [{ wait: '.type-row' }, { click: '.type-foot .btn' }, { wait: '.type-ed' }, { fill: '.type-ed input.mono', text: 'explore' }, { click: '.type-ed .modal-f .btn-primary' }, { wait: '.type-ed .alert' }, { sleep: 300 }] },
  { name: 'bud1-budget-session', session: 'demo-1', full: true, narrow: true, steps: [{ wait: '.perm' }, { click: '.ses-title' }, { wait: '.pop-menu .mi' }, { click: '.pop-menu .mi[data-act="budget"]' }, { wait: '.bud-line' }, { sleep: 300 }] },
  { name: 'bud2-budget-settings', view: 'relay', full: true, narrow: true, steps: [{ wait: '.bud-rules' }, { scroll: '.bud-rules' }, { sleep: 300 }] },
  { name: 'bud3-budget-feed-line', session: 'demo-20', full: true, narrow: true, steps: [{ wait: '.bud-notice' }, { scroll: '.bud-notice' }, { sleep: 300 }] },
  { name: 'bud4-budget-question', session: 'demo-1', params: { ask: 'budget' }, full: true, narrow: true, steps: [{ wait: '.perm' }, { scroll: '.perm' }, { sleep: 300 }] },
  { name: 'mq4-merge-question', session: 'demo-1', params: { ask: 'merge' }, full: true, narrow: true, steps: [{ wait: '.perm' }, { scroll: '.perm' }, { sleep: 300 }] },
  { name: 'g2-relay-handoff', session: 'demo-16', steps: [{ wait: '.compacted' }, { click: '.compacted-h', nth: 0 }, { wait: '.compacted-b' }, { scroll: '.compacted' }, { sleep: 300 }] },
  { name: 'g3-limits-panel-forecast', session: 'demo-16', steps: [{ wait: '.comp textarea' }, { click: '.ses-title' }, { wait: '.pop-menu .mi' }, { click: '.pop-menu .mi[data-act="limits"]' }, { wait: '.lim-e' }, { sleep: 400 }] },
  { name: 'g4-cache-savings', view: 'relay', steps: [{ wait: '.lim-saved' }, { sleep: 400 }] },
  { name: 'g5-roles', view: 'relay', steps: [{ wait: '.lim-e' }, { scroll: '.roles-list' }, { sleep: 400 }] },
  { name: 'g6-review-verdict', session: 'demo-16', steps: [{ wait: '.review' }, { click: '.review .compacted-h' }, { wait: '.review .compacted-b' }, { scroll: '.review' }, { sleep: 300 }] },
  { name: 'g7-compare-models', session: 'demo-2', steps: [{ wait: '.comp textarea' }, { fill: '.comp textarea', text: '/compare' }, { wait: '[role=option]' }, { click: '[role=option]' }, { wait: '.modal textarea' }, { fill: '.modal textarea', text: 'How should the session runner store its events so nothing is lost on a crash?' }, { click: '.cmp-pick input', nth: 0 }, { click: '.cmp-pick input', nth: 2 }, { click: '.cmp-pick input', nth: 3 }, { click: '.modal-f .btn-primary' }, { wait: '.cmp-col' }, { sleep: 3000 }] },
  { name: 'g8-research', session: 'demo-2', steps: [{ wait: '.comp textarea' }, { fill: '.comp textarea', text: '/research' }, { wait: '[role=option]' }, { click: '[role=option]' }, { wait: '.modal textarea' }, { fill: '.modal textarea', text: 'Which prompt caching rules do OpenRouter and Venice apply to Claude models?' }, { sleep: 300 }] },
  { name: 'g9-main-screen-default', session: 'demo-16', workspace: null, steps: [{ wait: '.comp textarea' }, { sleep: 400 }] },  // Quality: the visual comparison with its slider and diff, the app's log and its badge, the
  // checks before finishing, the board in the panel and the project's settings.
  { name: 'q1-visual-compare', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.vis-cmp .vis-slider .pic' }, { scroll: '.vis-cmp' }, { sleep: 400 }], full: true, narrow: true },
  { name: 'q2-visual-diff', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.vis-cmp .vis-slider .pic' }, { scroll: '.vis-cmp' }, { click: '.vis-cmp .seg button', nth: 1 }, { wait: '.vis-cmp .vis-one .pic' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'q3-visual-region-picked', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.vis-cmp .vis-slider .pic' }, { scroll: '.vis-cmp' }, { click: '.vis-cmp .uic-row', nth: 1 }, { sleep: 300 }], narrow: true },
  { name: 'q4-visual-baseline', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.vis-base .vis-one .pic' }, { scroll: '.vis-base' }, { click: '.vis-base .uic-tab', nth: 1 }, { sleep: 300 }], narrow: true },
  { name: 'q5-app-log', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.alog .alog-row' }, { click: '.alog .alog-row', nth: 1 }, { scroll: '.alog' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'q6-gate-failed', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.gateline' }, { click: '.gateline > .live', nth: 0 }, { wait: '.gate-b' }, { scroll: '.gate-b' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'q7-evidence-line', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { scroll: '.turn-ev' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qc-evidence-passed', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev' }, { wait: '.ev-shot img' }, { scroll: '.ev-card' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qd-evidence-lines', session: 'demo-24', workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qe-evidence-unverified', session: 'demo-24', workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev', nth: 1 }, { wait: '.ev-card' }, { scroll: '.ev-card' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qf-evidence-failed', session: 'demo-24', workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev', nth: 2 }, { click: 'button.ev-row' }, { wait: '.ev-card pre' }, { scroll: '.ev-card' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qg-evidence-old', session: 'demo-24', workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev', nth: 0 }, { wait: '.ev-card' }, { scroll: '.ev-card' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qh-evidence-screens', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev', nth: 0 }, { wait: '.ev-card' }, { click: '.ev-card button.ev-row', nth: 1 }, { wait: '.ev-card .vis-cmp .vis-slider .pic' }, { scroll: '.ev-card' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'pr1-pull-request', session: 'demo-24', workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.pr-chip' }, { click: '.pr-chip' }, { wait: '.pr-remark' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'pr2-pull-request-new', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.ses-title' }, { click: '.ses-title' }, { wait: '.pop-menu [data-act="pull"]' }, { click: '.pop-menu [data-act="pull"]' }, { wait: '.pr-body' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'pr3-pull-request-signed-out', session: 'demo-22', params: { pull: 'signed_out' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.ses-title' }, { click: '.ses-title' }, { wait: '.pop-menu [data-act="pull"]' }, { click: '.pop-menu [data-act="pull"]' }, { wait: '.pr-cmd' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'pr4-pull-request-push', session: 'demo-24', workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.pr-chip' }, { click: '.pr-chip' }, { wait: '.pr-remark' }, { click: '.pr .btn:has(use[href="#i-up"])' }, { wait: '.pr-files' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'pr5-pull-request-running', session: 'demo-24', params: { pull: 'running' }, workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.pr-chip' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'pr6-pull-request-from-card', session: 'demo-24', params: { pull: 'passed' }, workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev' }, { wait: '.ev-card' }, { scroll: '.ev-foot' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'pr7-pull-request-menu', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.ses-title' }, { click: '.ses-title' }, { wait: '.pop-menu [data-act="pull"]' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'pr8-pull-request-panel', session: 'demo-24', workspace: { activeId: 'demo-24', panelOpen: true, panelTab: 'changes', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.pr-chip' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qi-opinion-ask', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev' }, { wait: '.op-go' }, { scroll: '.op-ask' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qj-opinion-pick', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev' }, { wait: '.op-go' }, { scroll: '.op-ask' }, { click: '.op-ask .btn-icon' }, { wait: '.pick' }, { sleep: 300 }] },
  { name: 'qk-opinion-running', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev' }, { wait: '.op-go' }, { click: '.op-go' }, { wait: '.op .spin' }, { scroll: '.op' }] },
  { name: 'ql-opinion-changes', session: 'demo-24', workspace: { activeId: 'demo-24', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev', nth: 1 }, { wait: '.op-list' }, { scroll: '.op' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qm-opinion-nobody', session: 'demo-22', params: { reviewers: 'none' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.turn-ev' }, { click: '.turn-ev' }, { wait: '.op-none' }, { scroll: '.op-none' }, { sleep: 300 }] },
  { name: 'qn-attention-entry', session: 'demo-22', params: { attention: '' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.attn-entry' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qs-attention-phone-list', session: 'demo-22', params: { attention: '' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, phone: true, steps: [{ wait: '.main-h .m-only .btn' }, { click: '.main-h .m-only .btn' }, { wait: '.attn-entry' }, { sleep: 300 }] },
  { name: 'qo-attention-queue', session: 'demo-22', params: { attention: '' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ click: '.attn-entry' }, { wait: '.attn .perm-removal' }, { sleep: 1200 }], full: true, narrow: true },
  { name: 'qp-attention-below', session: 'demo-22', params: { attention: '' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ click: '.attn-entry' }, { wait: '.attn .perm-removal' }, { sleep: 900 }, { scroll: '.attn-all' }, { sleep: 300 }] },
  { name: 'qr-attention-settled', session: 'demo-22', params: { attention: '' }, workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ click: '.attn-entry' }, { wait: '.attn .perm-removal' }, { sleep: 900 }, { click: '.attn .ask-options .btn' }, { wait: '.attn .settled' }, { scroll: '.attn .settled' }, { sleep: 300 }] },
  { name: 'q8-logs-badge', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.widget.shot .logs-badge' }, { scroll: '.widget.shot' }, { sleep: 300 }], narrow: true },
  { name: 'q9-logs-badge-open', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: false, panelTab: 'plan', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.widget.shot .logs-badge' }, { click: '.widget.shot .logs-badge' }, { wait: '.alog-modal .alog-row' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qa-board', session: 'demo-22', workspace: { activeId: 'demo-22', panelOpen: true, panelTab: 'board', panelWidth: null, drafts: {}, scroll: {}, terminals: {} }, steps: [{ wait: '.rp-board .board-claim' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'qb-settings-quality', session: 'demo-22', view: 'quality', steps: [{ wait: '.sw-t' }, { sleep: 300 }], full: true, narrow: true },
  { name: 'L1-skills-empty', view: 'skills', params: { setup: 'none' }, full: true, narrow: true, steps: [{ wait: '.set-empty' }, { sleep: 200 }] },
  { name: 'L2-prompt-agent-session', session: 'demo-20', view: 'prompt', full: true, narrow: true, steps: [{ wait: '.agent-prompt' }, { sleep: 300 }] },
  { name: 'L3-prompt-codex-session', session: 'demo-16', view: 'prompt', params: { memory: 'connected' }, full: true, steps: [{ wait: '.agent-prompt' }, { sleep: 300 }] },
  { name: 'L4-memory-usage', view: 'memory', params: { memory: 'connected', memusage: 'normal' }, full: true, narrow: true, steps: [{ wait: '.mem-usage' }] },
  { name: 'L5-memory-near-limit', view: 'memory', params: { memory: 'connected', memusage: 'near' }, full: true, narrow: true, steps: [{ wait: '.mem-usage.is-near' }] },
  { name: 'L6-memory-full', view: 'memory', params: { memory: 'connected', memusage: 'full' }, full: true, narrow: true, steps: [{ wait: '.mem-usage.is-full' }] },
  { name: 'L7-memory-unlimited', view: 'memory', params: { memory: 'connected', memusage: 'unlimited' }, full: true, steps: [{ wait: '.mem-usage' }] },
  { name: 'L8-memory-near-feed-line', session: 'demo-8', params: { memory: 'connected', memusage: 'near' }, full: true, narrow: true, steps: [{ wait: '.mem-notice' }, { scroll: '.mem-notice' }, { sleep: 300 }] },
];

const edgePath = () =>
  [process.env.EDGE_PATH, 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe', 'C:/Program Files/Microsoft/Edge/Application/msedge.exe', '/usr/bin/microsoft-edge', '/usr/bin/google-chrome', '/usr/bin/chromium'].find((p) => p && existsSync(p));

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function deadline(work, ms, message) {
  let timer;
  try { return await Promise.race([work, new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(message)), ms); })]); }
  finally { clearTimeout(timer); }
}

async function until(test, what, ms = 30_000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await test().catch(() => false)) return;
    await sleep(200);
  }
  throw new Error(`Timed out waiting for ${what}`);
}

/** A minimal DevTools protocol client over one WebSocket. */
function devtools(url) {
  const ws = new WebSocket(url);
  let id = 0;
  const pending = new Map();
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve: ok, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message));
      else ok(msg.result);
    }
  };
  const open = new Promise((ok) => (ws.onopen = ok));
  return {
    open,
    send: (method, params = {}) =>
      new Promise((ok, reject) => {
        pending.set(++id, { resolve: ok, reject });
        ws.send(JSON.stringify({ id, method, params }));
      }),
    close: () => ws.close(),
  };
}

/** Runs in the page before anything else: frozen time, no animations, the theme. */
const setup = (theme, storage, workspace) => `(() => {
  const start = performance.now();
  const RealDate = Date;
  class FrozenDate extends RealDate {
    constructor(...a) { if (a.length) super(...a); else super(${FROZEN} + (performance.now() - start)); }
    static now() { return ${FROZEN} + (performance.now() - start); }
  }
  globalThis.Date = FrozenDate;
  try { localStorage.setItem('henia.theme', JSON.stringify('${theme}')); ${BG ? `localStorage.setItem('henia.bg.${theme}', JSON.stringify('${BG}'));` : ''} localStorage.removeItem('henia.setup'); localStorage.removeItem('henia.appearance.sync'); localStorage.removeItem('henia.workspace.main'); localStorage.removeItem('henia.sidebarOff'); ${workspace ? `localStorage.setItem('henia.workspace.main', ${JSON.stringify(JSON.stringify(workspace))});` : ''} localStorage.removeItem('henia.support.contact'); localStorage.setItem('henia.uiScale', '${SCALE}'); ${storage ? `localStorage.setItem('henia.setup', ${JSON.stringify(JSON.stringify(storage))});` : ''} } catch {}
  document.addEventListener('DOMContentLoaded', () => {
    const s = document.createElement('style');
    s.textContent = '*,*::before,*::after{animation-duration:0s!important;animation-iteration-count:1!important;transition:none!important;caret-color:transparent!important}';
    document.head.appendChild(s);
  });
})();`;

/** Helpers the steps call in the page. */
const helpers = `window.__shot = {
  wait: async (sel, ms = 20000) => { const end = Date.now() + ms; while (Date.now() < end) { if (document.querySelector(sel)) return true; await new Promise((r) => setTimeout(r, 100)); } throw new Error('missing ' + sel); },
  click: (sel, nth = 0) => { const el = document.querySelectorAll(sel)[nth]; if (!el) throw new Error('missing ' + sel); el.click(); return true; },
  scroll: (sel) => { const el = document.querySelector(sel); if (el) el.scrollIntoView({ block: 'center' }); return true; },
  fill: (sel, text) => { const el = document.querySelector(sel); const set = Object.getOwnPropertyDescriptor(el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype, 'value').set; set.call(el, text); el.dispatchEvent(new Event('input', { bubbles: true })); return true; },
  type: (text) => { const ta = document.querySelector('.comp textarea'); const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set; set.call(ta, text); ta.dispatchEvent(new Event('input', { bubbles: true })); ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); return true; },
  blur: () => { document.activeElement?.blur(); return true; },
  pasteText: (text) => { const ta = document.querySelector('.comp textarea'); ta.focus(); const dt = new DataTransfer(); dt.setData('text/plain', text); ta.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true })); const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set; set.call(ta, 'Publish with this token: ' + text); ta.dispatchEvent(new Event('input', { bubbles: true })); return true; },
  hover: (sel, nth = 0) => { const el = document.querySelectorAll(sel)[nth]; if (!el) throw new Error('missing ' + sel); el.scrollIntoView({ block: 'center' }); el.dispatchEvent(new PointerEvent('pointerover', { bubbles: true })); return true; },
  context: (sel) => { const el = document.querySelector(sel); if (!el) throw new Error('missing ' + sel); const r = el.getBoundingClientRect(); el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 })); return true; },
  drag: (sel, to) => {
    const a = document.querySelector(sel), b = document.querySelector(to);
    if (!a || !b) throw new Error('missing ' + (a ? to : sel));
    const p = a.getBoundingClientRect(), q = b.getBoundingClientRect();
    const at = (r) => ({ clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 });
    a.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0, pointerId: 1, ...at(p) }));
    window.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, pointerId: 1, ...at(q) }));
    return true;
  },
  paste: async (n, into) => {
    const dt = new DataTransfer();
    const hues = [212, 28, 152, 280, 0];
    for (let i = 0; i < n; i++) {
      const c = document.createElement('canvas'); c.width = 640; c.height = 400;
      const g = c.getContext('2d');
      g.fillStyle = 'hsl(' + hues[i] + ' 45% 30%)'; g.fillRect(0, 0, 640, 400);
      g.fillStyle = 'hsl(' + hues[i] + ' 50% 70%)'; g.fillRect(40, 40, 560, 56); g.fillRect(40, 130, 360, 26); g.fillRect(40, 176, 420, 26); g.fillRect(40, 222, 300, 26);
      const blob = await new Promise((ok) => c.toBlob(ok, 'image/png'));
      dt.items.add(new File([blob], 'screenshot-' + (i + 1) + '.png', { type: 'image/png' }));
    }
    (into ? document.querySelector(into) : document).dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true }));
    return true;
  },
  view: async (view) => { const url = performance.getEntriesByType('resource').map((e) => e.name).find((n) => n.includes('/src/state/store.ts')); (await import(url)).useApp.getState().setView(view); return true; },
};`;

async function shoot(page, shot, theme, size) {
  const { width, height } = size;
  await page.send('Emulation.setDeviceMetricsOverride', { width: Math.round(width / SCALE), height: Math.round(height / SCALE), deviceScaleFactor: SCALE, mobile: false });
  await page.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: theme }] });
  const { identifier } = await page.send('Page.addScriptToEvaluateOnNewDocument', { source: setup(theme, shot.storage, shot.workspace === undefined ? { panelOpen: true } : shot.workspace) });
  const params = new URLSearchParams({ mock: '', shot: '' });
  if (shot.session) params.set('session', shot.session);
  if (shot.tray) params.set('tray', '');
  if (LOCALE) params.set('locale', LOCALE);
  for (const [k, v] of Object.entries(shot.params ?? {})) params.set(k, v);
  await page.send('Page.navigate', { url: `${BASE}?${params.toString().replace(/=(&|$)/g, '$1')}` });
  const evaluate = async (expression) => {
    const r = await page.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  };
  await until(() => evaluate('!!document.querySelector(".win, .quick")'), 'the app');
  await evaluate(helpers);
  await evaluate('window.__shot.wait(".comp textarea, .onb, .settings, .quick")');
  if (shot.view) await evaluate(`window.__shot.view(${JSON.stringify(shot.view)})`);
  for (const step of shot.steps ?? []) {
    if (step.wait) await evaluate(`window.__shot.wait(${JSON.stringify(step.wait)})`);
    if (step.click) await evaluate(`window.__shot.click(${JSON.stringify(step.click)}, ${step.nth ?? 0})`);
    if (step.scroll) await evaluate(`window.__shot.scroll(${JSON.stringify(step.scroll)})`);
    if (step.type) await evaluate(`window.__shot.type(${JSON.stringify(step.type)})`);
    if (step.blur) await evaluate('window.__shot.blur()');
      else if (step.hover) await evaluate(`window.__shot.hover(${JSON.stringify(step.hover)}, ${step.nth ?? 0})`);
    if (step.context) await evaluate(`window.__shot.context(${JSON.stringify(step.context)})`);
    if (step.drag) await evaluate(`window.__shot.drag(${JSON.stringify(step.drag)}, ${JSON.stringify(step.to)})`);
    if (step.paste) await evaluate(`window.__shot.paste(${step.paste}, ${JSON.stringify(step.into ?? null)})`);
    if (step.pasteText) await evaluate(`window.__shot.pasteText(${JSON.stringify(step.pasteText)})`);
    if (step.choose) await evaluate(`(() => { const el = document.querySelector(${JSON.stringify(step.choose)}); Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(el, ${JSON.stringify(step.value)}); el.dispatchEvent(new Event('change', { bubbles: true })); })()`);
    if (step.fill) await evaluate(`window.__shot.fill(${JSON.stringify(step.fill)}, ${JSON.stringify(step.text)})`);
    if (step.dragFiles) await evaluate(`(() => { const data = new DataTransfer(); data.items.add(new File(['x'], 'notes.txt')); document.querySelector('.main').dispatchEvent(new DragEvent('dragenter', { dataTransfer: data, bubbles: true, cancelable: true })); })()`);
    if (step.keyCode) await evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { code: ${JSON.stringify(step.keyCode)}, ctrlKey: true, bubbles: true }))`);
    if (step.termType) await evaluate(`(() => { const ta = document.querySelector('.xterm-helper-textarea'); ta.focus(); const dt = new DataTransfer(); dt.setData('text/plain', ${JSON.stringify(step.termType)} + String.fromCharCode(13)); ta.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true })); return true; })()`);
    if (step.key) await evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: ${JSON.stringify(step.key)}, ctrlKey: true, bubbles: true }))`);
    await sleep(step.sleep ?? 250);
  }
  await sleep(300);
  const { data } = await page.send('Page.captureScreenshot', { format: 'png' });
  let findings = CHECK ? (await evaluate(`(${CHECK})({})`)).findings : null;
  if (findings && DETAILS) findings = await evaluate(`(${((items) => items.map((finding) => {
    const element = document.querySelector(finding.selector);
    if (!element) return finding;
    const style = getComputedStyle(element), ancestors = [];
    for (let parent = element; parent && ancestors.length < 8; parent = parent.parentElement) {
      const css = getComputedStyle(parent);
      ancestors.push({ tag: parent.tagName, class: parent.getAttribute('class'), background: css.backgroundColor, image: css.backgroundImage.slice(0, 120), opacity: css.opacity, overflowX: css.overflowX, overflowY: css.overflowY, clientWidth: parent.clientWidth, scrollWidth: parent.scrollWidth });
    }
    return { ...finding, detail: { text: element.textContent?.trim().slice(0, 120), color: style.color, fontSize: style.fontSize, opacity: style.opacity, disabled: !!element.closest(':disabled,[aria-disabled="true"],[inert]'), ancestors } };
  })).toString()})(${JSON.stringify(findings)})`);
  await page.send('Page.removeScriptToEvaluateOnNewDocument', { identifier });
  return { png: Buffer.from(data, 'base64'), findings };
}

/**
 * Ends a process with everything it started. On Windows a process is a tree and killing the
 * first one leaves the rest running, so the whole tree goes with taskkill.
 */
function killTree(child) {
  if (!child.pid || child.exitCode !== null || child.signalCode !== null) return;
  if (process.platform === 'win32') spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
  else child.kill('SIGKILL');
}

/** A refused connection confirms closure; an unresponsive listener does not. */
function browserEndpointClosed() {
  return new Promise((done, fail) => {
    const socket = createConnection({ host: '127.0.0.1', port: DEBUG_PORT });
    const finish = (error, closed) => { socket.destroy(); if (error) fail(error); else done(closed); };
    socket.once('connect', () => finish(null, false));
    socket.once('error', (error) => error.code === 'ECONNREFUSED' ? finish(null, true) : finish(error));
    socket.setTimeout(500, () => finish(new Error('Owned browser endpoint timed out')));
  });
}

/** Asks the browser to quit over the DevTools protocol, so it closes its own processes. */
async function closeBrowser() {
  if (!browserControl) return false;
  try {
    await deadline(browserControl.send('Browser.close'), 2000, 'Browser close timed out').catch(() => undefined);
  } finally { browserControl.close(); }
  try {
    await until(browserEndpointClosed, 'the owned browser to close', 5000);
    return true;
  } catch { return false; }
}

async function main() {
  const filter = process.argv.slice(2);
  const list = SHOTS.filter((s) => !filter.length || filter.some((f) => s.name.includes(f)));
  const browser = edgePath();
  if (!browser) throw new Error('No Edge or Chrome found. Set EDGE_PATH to the browser binary.');
  mkdirSync(OUT, { recursive: true });

  const vite = spawn(process.execPath, [join(ROOT, 'node_modules/vite/bin/vite.js'), '--port', String(PORT), '--strictPort', '--host', '127.0.0.1', ...(process.env.SHOT_REMOTE ? ['--mode', 'remote'] : [])], { cwd: ROOT, stdio: 'ignore' });
  const profile = mkdtempSync(join(tmpdir(), 'henia-shots-'));
  const edge = spawn(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--hide-scrollbars=false', '--no-first-run', '--disable-gpu', 'about:blank'], { stdio: 'ignore' });
  let cleaning;
  const cleanup = () => cleaning ??= (async () => {
    const closed = (child) => child.exitCode !== null || child.signalCode !== null ? Promise.resolve() : new Promise((done) => child.once('exit', done));
    const browserClosed = await closeBrowser();
    const rootsClosed = Promise.all([closed(edge), closed(vite)]);
    killTree(edge); killTree(vite);
    let rootsReaped = true;
    try { await deadline(rootsClosed, 5000, 'Owned roots did not exit'); } catch { rootsReaped = false; }
    if (!browserClosed || !rootsReaped) {
      console.error('cleanup failed; preserved owned browser profile', profile);
      process.exitCode = 1;
      return;
    }
    try {
      const expected = resolve(profile);
      if (!expected.startsWith(resolve(tmpdir()) + sep) || realpathSync(profile).toLowerCase() !== expected.toLowerCase()) throw new Error('Profile boundary changed');
      rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
      console.log('cleanup ok', JSON.stringify({ browserPort: DEBUG_PORT, browserClosed, rootsReaped, profileRemoved: !existsSync(profile) }));
    } catch {
      console.error('could not remove the owned browser profile', profile);
      process.exitCode = 1;
    }
  })();
  // An interrupted run takes its browser and server with it, not only a finished one.
  process.once('exit', () => { killTree(edge); killTree(vite); });
  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK']) process.once(signal, () => { void cleanup().finally(() => process.exit(130)); });
  let failed = 0;
  const report = [];
  try {
    await until(() => fetch(BASE).then((r) => r.ok), 'the dev server');
    let browserPath;
    await until(async () => {
      const active = join(profile, 'DevToolsActivePort');
      if (!existsSync(active)) return false;
      const [port, path] = readFileSync(active, 'utf8').trim().split(/\r?\n/);
      if (!/^\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535 || !/^\/devtools\/browser\/[a-zA-Z0-9-]+$/.test(path ?? '')) return false;
      DEBUG_PORT = Number(port); browserPath = path;
      return true;
    }, 'the owned browser endpoint');
    browserControl = devtools(`ws://127.0.0.1:${DEBUG_PORT}${browserPath}`);
    await deadline(browserControl.open, 5000, 'Owned browser did not connect');
    const target = await (await fetch(`http://127.0.0.1:${DEBUG_PORT}/json/new?about:blank`, { method: 'PUT' })).json();
    const page = devtools(target.webSocketDebuggerUrl);
    await page.open;
    await page.send('Page.enable');
    await page.send('Runtime.enable');
    for (const shot of list) {
      for (const theme of THEMES) {
        for (const [suffix, size] of shot.size ? [['', shot.size]] : shot.phone ? [['', PHONE]] : SIZES ?? [['', WIDE], ...(shot.full ? [['-1920', FULL]] : []), ...(shot.narrow ? [['-narrow', NARROW]] : []), ...(PHONE_TOO ? [['-phone', PHONE]] : [])]) {
          const file = join(OUT, `${shot.name}${suffix}-${theme}.png`);
          try {
            // A shot that hangs fails alone after a minute instead of holding up the rest.
            const { png, findings } = await deadline(shoot(page, shot, theme, size), SHOT_TIMEOUT, `no picture after ${SHOT_TIMEOUT / 1000} s`);
            writeFileSync(file, png);
            console.log('ok  ', file, findings ? `${findings.length} problems` : '');
            if (findings) report.push({ shot: shot.name, theme, width: size.width, height: size.height, file, findings });
          } catch (error) {
            failed++;
            console.log('FAIL', file, error.message);
          }
        }
      }
    }
    page.close();
    if (CHECK) writeFileSync(join(OUT, 'ui-check.json'), JSON.stringify(report, null, 1));
  } finally {
    await cleanup();
  }
  if (failed) {
    console.log(`${failed} shots failed`);
    process.exitCode = 1;
  }
}

await main();
