// Localization without dependencies: a flat dictionary per language with typed keys,
// {name} placeholders, plural forms chosen by Intl.PluralRules, and every number, date,
// price and duration formatted by Intl in the language of the interface.
import { en, type Messages } from './en';
import { ru } from './ru';
import { es } from './es';
import { de } from './de';
import { fr } from './fr';
import { ar } from './ar';
import { zh } from './zh';

export type Key = keyof Messages;
type Vars = Record<string, string | number>;
/** A message with plural forms: the form is chosen by the `count` variable. */
export type Plural = Partial<Record<Intl.LDMLPluralRule, string>> & { other: string };
/**
 * A translation: every key of the English dictionary, a string where English has a string
 * and plural forms where English has them. A missing key fails the typecheck.
 */
export type Dictionary = { [K in Key]: Messages[K] extends string ? string : Plural };

/** The languages of the interface, in the order the language list shows them. */
export const LANGUAGES = ['en', 'ru', 'es', 'de', 'fr', 'ar', 'zh'] as const;

export type Language = (typeof LANGUAGES)[number];

/** Each language in its own name, as the language list shows it whatever the interface language. */
export const LANGUAGE_NAMES: Record<Language, string> = {
  en: 'English',
  ru: 'Русский',
  es: 'Español',
  de: 'Deutsch',
  fr: 'Français',
  ar: 'العربية',
  zh: '简体中文',
};

/** The short mark of each language for the switch in the title bar. */
export const LANGUAGE_CODES: Record<Language, string> = { en: 'EN', ru: 'RU', es: 'ES', de: 'DE', fr: 'FR', ar: 'AR', zh: '中文' };

const DICTIONARIES: Record<Language, Dictionary> = { en, ru, es, de, fr, ar, zh };
const RTL = new Set<Language>(['ar']);
const LOCALE_KEY = 'henia.locale';

/** `system` follows the operating system; `pseudo` stretches every string for layout checks. */
export type LocaleSetting = 'system' | 'pseudo' | Language;
export const LOCALES: LocaleSetting[] = ['system', ...LANGUAGES, 'pseudo'];

export const isLanguage = (code: string): code is Language => (LANGUAGES as readonly string[]).includes(code);

/**
 * The tag Intl formats with. The system tag keeps its region (en-GB dates); Arabic keeps
 * Western digits, like the code, paths and model names around them; Chinese is Simplified.
 */
function intlTag(language: Language, systemTag?: string): string {
  if (language === 'zh') return 'zh-CN';
  const tag = systemTag ?? language;
  return language === 'ar' ? `${tag}-u-nu-latn` : tag;
}

function readSetting(): LocaleSetting {
  try {
    const fromUrl = new URLSearchParams(globalThis.location?.search ?? '').get('locale');
    const saved = fromUrl ?? globalThis.localStorage?.getItem(LOCALE_KEY);
    if (saved && (LOCALES as string[]).includes(saved)) return saved as LocaleSetting;
  } catch {
    // No storage: the system language.
  }
  return 'system';
}

/** The language of the interface: the setting, else the system language, else English. */
function resolve(setting: LocaleSetting): { language: Language; tag: string; messages: Dictionary; pseudo: boolean } {
  if (setting === 'pseudo') return { language: 'en', tag: 'en', messages: en, pseudo: true };
  if (setting !== 'system') return { language: setting, tag: intlTag(setting), messages: DICTIONARIES[setting], pseudo: false };
  for (const tag of globalThis.navigator?.languages ?? []) {
    const base = tag.split('-')[0].toLowerCase();
    if (isLanguage(base)) return { language: base, tag: intlTag(base, tag), messages: DICTIONARIES[base], pseudo: false };
  }
  return { language: 'en', tag: 'en', messages: en, pseudo: false };
}

let setting = readSetting();
let current = resolve(setting);

export const localeSetting = () => setting;
/** The language the interface is shown in. */
export const language = () => current.language;
/** The BCP 47 tag Intl formats with. */
export const localeTag = () => current.tag;
/** Whether the interface reads right to left. */
export const isRtl = () => RTL.has(current.language);

/** The language and direction of the page, so the browser lays it out and hyphenates for it. */
function applyToDocument() {
  const root = globalThis.document?.documentElement;
  if (!root) return;
  root.lang = current.tag.split('-u-')[0];
  root.dir = isRtl() ? 'rtl' : 'ltr';
}
applyToDocument();

export function setLocale(next: LocaleSetting) {
  setting = next;
  current = resolve(next);
  applyToDocument();
  try {
    localStorage.setItem(LOCALE_KEY, next);
  } catch {
    // The choice lasts for this run only.
  }
}

// ---------- Pseudo locale ----------

const ACCENTS: Record<string, string> = { a: 'á', e: 'é', i: 'í', o: 'ö', u: 'ü', y: 'ý', A: 'Á', E: 'É', I: 'Í', O: 'Ö', U: 'Ü', c: 'ç', n: 'ñ', s: 'š' };

/** Accented letters and 40% more length, placeholders kept, so overflow shows up early. */
function pseudo(text: string): string {
  const accented = text.replace(/\{[^}]+\}|[a-zA-Z]/g, (m) => (m.length > 1 ? m : (ACCENTS[m] ?? m)));
  const pad = Math.ceil(text.replace(/\{[^}]+\}/g, '').length * 0.4);
  return `${accented} ${'ﾟ·'.repeat(Math.ceil(pad / 2)).slice(0, pad)}`;
}

// ---------- Messages ----------

const plurals = new Map<string, Intl.PluralRules>();
function pluralRule(tag: string) {
  let rule = plurals.get(tag);
  if (!rule) plurals.set(tag, (rule = new Intl.PluralRules(tag)));
  return rule;
}

/** The message for `key` with its variables filled in. */
export function t(key: Key, vars?: Vars): string {
  // A key not translated yet reads in English rather than breaking the window.
  const entry = (current.messages[key] ?? en[key]) as string | Plural;
  let text: string;
  if (typeof entry === 'string') text = entry;
  else {
    const count = Number(vars?.count ?? 0);
    text = entry[pluralRule(current.tag).select(count)] ?? entry.other;
  }
  if (current.pseudo) text = pseudo(text);
  if (!vars) return text;
  return text.replace(/\{(\w+)\}/g, (m, name: string) => {
    const v = vars[name];
    return v === undefined ? m : typeof v === 'number' ? fmtNumber(v) : v;
  });
}

// ---------- Formatting ----------

const cache = new Map<string, Intl.NumberFormat | Intl.DateTimeFormat | Intl.RelativeTimeFormat>();
function cached<T extends Intl.NumberFormat | Intl.DateTimeFormat | Intl.RelativeTimeFormat>(kind: string, make: (tag: string) => T): T {
  const id = `${kind}|${current.tag}`;
  let f = cache.get(id) as T | undefined;
  if (!f) cache.set(id, (f = make(current.tag)));
  return f;
}

export const fmtNumber = (n: number) => cached('n', (tag) => new Intl.NumberFormat(tag)).format(n);

/** A whole percentage as the locale writes it: "80%" in English, "80 %" in French. */
export const fmtPercent = (p: number) => cached('pct', (tag) => new Intl.NumberFormat(tag, { style: 'percent', maximumFractionDigits: 0 })).format(p / 100);

/** One digit after the decimal mark of the locale: "1.5" in English, "1,5" in German. */
export const fmtDecimal = (n: number) => cached('d1', (tag) => new Intl.NumberFormat(tag, { minimumFractionDigits: 1, maximumFractionDigits: 1 })).format(n);

/** 54100 -> "54.1K" in English, by the locale in others. */
export const fmtTokens = (n: number) => cached('tok', (tag) => new Intl.NumberFormat(tag, { notation: 'compact', maximumFractionDigits: 1 })).format(n);

/** Money in US dollars, as providers price in dollars. Small sums keep three digits. */
export function fmtCost(usd: number): string {
  const digits = usd !== 0 && Math.abs(usd) < 0.1 ? 3 : 2;
  return cached(`usd${digits}`, (tag) => new Intl.NumberFormat(tag, { style: 'currency', currency: 'USD', currencyDisplay: 'narrowSymbol', minimumFractionDigits: digits, maximumFractionDigits: digits })).format(usd);
}

const sameDay = (a: number, b: number) => new Date(a).toDateString() === new Date(b).toDateString();
export const isToday = (at: number) => sameDay(at, Date.now());

export const fmtClock = (at: number) => cached('clock', (tag) => new Intl.DateTimeFormat(tag, { hour: '2-digit', minute: '2-digit' })).format(at);
/** The time with seconds, for lines of a serial port or messages. */
export const fmtSeconds = (at: number) => cached('seconds', (tag) => new Intl.DateTimeFormat(tag, { hour: '2-digit', minute: '2-digit', second: '2-digit' })).format(at);
export const fmtDay = (at: number) => cached('day', (tag) => new Intl.DateTimeFormat(tag, { month: 'short', day: 'numeric' })).format(at);
export const fmtMessageTime = (at: number) => cached('messageTime', (tag) => new Intl.DateTimeFormat(tag, { dateStyle: 'medium', timeStyle: 'short' })).format(at);

/** The time today, the weekday within a week, else the date. */
export function fmtWhen(at: number): string {
  if (isToday(at)) return fmtClock(at);
  if (Date.now() - at < 7 * 86_400_000) return cached('wd', (tag) => new Intl.DateTimeFormat(tag, { weekday: 'short' })).format(at);
  return fmtDay(at);
}

/**
 * Relative time, narrow where the language words it ("3h ago", "vor 3 Std."). French and a
 * few others write narrow past times as a bare "-3 h", so they get the short style instead.
 */
function relative(): Intl.RelativeTimeFormat {
  return cached('rel', (tag) => {
    const narrow = new Intl.RelativeTimeFormat(tag, { numeric: 'auto', style: 'narrow' });
    return /^[-+−]/.test(narrow.format(-3, 'hour')) ? new Intl.RelativeTimeFormat(tag, { numeric: 'auto', style: 'short' }) : narrow;
  });
}

/** "a, b and c" (all) or "a, b or c" (any), in the locale. */
export function fmtList(items: string[], all = true): string {
  return new Intl.ListFormat(current.tag, { type: all ? 'conjunction' : 'disjunction' }).format(items);
}

/** "now", "12 min. ago" and so on, in the locale. */
export function fmtAgo(at: number): string {
  const minutes = Math.round((at - Date.now()) / 60_000);
  if (minutes > -1) return t('time.now');
  const rtf = relative();
  if (Math.abs(minutes) < 60) return rtf.format(minutes, 'minute');
  return Math.abs(minutes) < 48 * 60 ? rtf.format(Math.round(minutes / 60), 'hour') : rtf.format(Math.round(minutes / 1440), 'day');
}

/** "4.2 s", "2 min 14 s": Intl.DurationFormat where the runtime has it, else unit formats. */
export function fmtDuration(ms: number): string {
  const total = Math.max(0, ms / 1000);
  const seconds = total < 10 ? Math.round(total * 10) / 10 : Math.round(total);
  const values: ['day' | 'hour' | 'minute' | 'second', number][] = [
    ['day', Math.floor(seconds / 86400)], ['hour', Math.floor(seconds / 3600) % 24],
    ['minute', Math.floor(seconds / 60) % 60], ['second', seconds % 60],
  ];
  return values.filter(([, value]) => value > 0).map(([unit, value]) => cached(`u${unit}`, (tag) => new Intl.NumberFormat(tag, { style: 'unit', unit, unitDisplay: 'narrow', maximumFractionDigits: 1 })).format(value)).join(' ') || cached('usecond', (tag) => new Intl.NumberFormat(tag, { style: 'unit', unit: 'second', unitDisplay: 'narrow' })).format(0);
}

/** A wait until a moment, for limit resets: "in 2 hr". */
export function fmtIn(at: number): string {
  const minutes = Math.round((at - Date.now()) / 60_000);
  const rtf = relative();
  if (Math.abs(minutes) < 60) return rtf.format(minutes, 'minute');
  if (Math.abs(minutes) < 48 * 60) return rtf.format(Math.round(minutes / 60), 'hour');
  return rtf.format(Math.round(minutes / 1440), 'day');
}

/** A length of time for waits and intervals: "1 hr 12 min", "40 min", "35 s". */
export function fmtSpan(ms: number): string {
  const unit = (u: 'hour' | 'minute' | 'second', v: number) => cached(`s${u}`, (tag) => new Intl.NumberFormat(tag, { style: 'unit', unit: u, unitDisplay: 'short' })).format(v);
  const minutes = Math.round(Math.max(0, ms) / 60_000);
  if (minutes < 1) return unit('second', Math.max(0, Math.round(ms / 1000)));
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (!h) return unit('minute', m);
  return m ? `${unit('hour', h)} ${unit('minute', m)}` : unit('hour', h);
}
