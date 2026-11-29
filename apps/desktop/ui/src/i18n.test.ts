// Every translation has every key, no empty strings, the placeholders of English and all the
// plural forms its language needs; plural forms are chosen by Intl.PluralRules.
import { describe, expect, it } from 'vitest';
import { en } from './i18n/en';
import { fmtAgo, LANGUAGES, setLocale, t, type Key, type Plural } from './i18n';

type Entry = string | Plural;
const files = import.meta.glob<Record<string, Record<string, Entry>>>('./i18n/*.ts', { eager: true });
const dictionaries = Object.entries(files)
  .map(([path, mod]) => {
    const code = path.match(/\/(\w+)\.ts$/)![1];
    return { code, messages: mod[code] };
  })
  // A dictionary exports itself under its language code; index.ts and core.ts do not.
  .filter((d) => d.code !== 'en' && d.messages);

const placeholders = (s: string) => new Set([...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]));
const forms = (e: Entry) => (typeof e === 'string' ? [e] : Object.values(e));
const english = en as Record<string, Entry>;

describe('translations', () => {
  it('cover every language of the list, each in its own file', () => {
    expect(dictionaries.map((d) => d.code).sort()).toEqual(LANGUAGES.filter((l) => l !== 'en').sort());
  });

  for (const { code, messages } of dictionaries) {
    describe(code, () => {
      const categories = new Intl.PluralRules(code).resolvedOptions().pluralCategories;

      it('has exactly the keys of English', () => {
        expect(Object.keys(messages).sort()).toEqual(Object.keys(en).sort());
      });

      it('has no empty strings', () => {
        const empty = Object.entries(messages).filter(([, e]) => forms(e).some((s) => !s.trim()));
        expect(empty.map(([k]) => k)).toEqual([]);
      });

      it('keeps the placeholders of English', () => {
        const wrong: string[] = [];
        for (const [key, e] of Object.entries(messages)) {
          const want = new Set(forms(english[key]).flatMap((s) => [...placeholders(s)]));
          for (const s of forms(e)) {
            const got = placeholders(s);
            // A plural form may say the number in words ("one file"), so {count} may be left out.
            const missing = [...want].filter((p) => !got.has(p) && !(p === 'count' && typeof e !== 'string'));
            const extra = [...got].filter((p) => !want.has(p));
            if (missing.length || extra.length) wrong.push(`${key}: ${s}`);
          }
        }
        expect(wrong).toEqual([]);
      });

      it(`gives every plural message the forms ${code} needs: ${categories.join(', ')}`, () => {
        const wrong: string[] = [];
        for (const [key, e] of Object.entries(messages)) {
          if (typeof english[key] === 'string') {
            if (typeof e !== 'string') wrong.push(`${key}: plural where English has a string`);
            continue;
          }
          if (typeof e === 'string') wrong.push(`${key}: a string where English has plural forms`);
          else for (const c of categories) if (!e[c]) wrong.push(`${key}: no ${c}`);
        }
        expect(wrong).toEqual([]);
      });

      it('keeps product names as they are', () => {
        const names = ['Henia', 'GAIM', 'Claude Code', 'Codex', 'MCP', 'ACP', 'Venice'];
        const lost = Object.keys(english).flatMap((key) =>
          names.filter((n) => JSON.stringify(english[key]).includes(n) && !JSON.stringify(messages[key]).includes(n)).map((n) => `${key}: ${n}`),
        );
        expect(lost).toEqual([]);
      });

      it('uses neither long nor medium dashes', () => {
        const dashed = Object.entries(messages).filter(([, e]) => forms(e).some((s) => /[–—]/.test(s)));
        expect(dashed.map(([k]) => k)).toEqual([]);
      });
    });
  }
});

describe('plural forms', () => {
  const files = 'changes.files' as Key;
  const form = (code: string, rule: Intl.LDMLPluralRule, count: number) => {
    const entry = dictionaries.find((d) => d.code === code)!.messages[files] as Plural;
    return entry[rule]!.replace('{count}', new Intl.NumberFormat(code === 'ar' ? 'ar-u-nu-latn' : code).format(count));
  };

  it('picks one, few and many in Russian', () => {
    setLocale('ru');
    expect(t(files, { count: 1 })).toBe(form('ru', 'one', 1));
    expect(t(files, { count: 21 })).toBe(form('ru', 'one', 21));
    expect(t(files, { count: 3 })).toBe(form('ru', 'few', 3));
    expect(t(files, { count: 24 })).toBe(form('ru', 'few', 24));
    expect(t(files, { count: 5 })).toBe(form('ru', 'many', 5));
    expect(t(files, { count: 11 })).toBe(form('ru', 'many', 11));
    expect(new Set([1, 3, 5].map((count) => t(files, { count }).replace(/\d+/, ''))).size).toBe(3);
  });

  it('picks zero, one, two, few, many and other in Arabic', () => {
    setLocale('ar');
    expect(t(files, { count: 0 })).toBe(form('ar', 'zero', 0));
    expect(t(files, { count: 1 })).toBe(form('ar', 'one', 1));
    expect(t(files, { count: 2 })).toBe(form('ar', 'two', 2));
    expect(t(files, { count: 5 })).toBe(form('ar', 'few', 5));
    expect(t(files, { count: 11 })).toBe(form('ar', 'many', 11));
    expect(t(files, { count: 100 })).toBe(form('ar', 'other', 100));
    setLocale('en');
  });
});

describe('messages of the core', () => {
  it('are shown in the language of the interface, with their detail kept as it came', async () => {
    const { coreText } = await import('./i18n/core');
    setLocale('ru');
    expect(coreText('Could not reach the provider: error sending request')).toBe('Не удалось связаться с провайдером: error sending request');
    expect(coreText('The provider returned HTTP 503: Service Unavailable')).toBe('Провайдер вернул HTTP 503: Service Unavailable');
    expect(coreText('Something new the core says')).toBe('Something new the core says');
    setLocale('en');
    expect(coreText('Could not reach the provider: x')).toBe('Could not reach the provider: x');
  });
});

describe('relative time', () => {
  it('reads as words, never as a bare "-3 h"', () => {
    for (const l of ['en', 'ru', 'es', 'de', 'fr', 'ar', 'zh'] as const) {
      setLocale(l);
      expect(fmtAgo(Date.now() - 3 * 3_600_000), l).not.toMatch(/^[-+−]/);
    }
    setLocale('en');
  });
});

describe('the language switch', () => {
  // The store reads the system theme when it loads.
  (globalThis as { matchMedia?: unknown }).matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

  it('shows every language by a short code and in its own name, Settings the same list', async () => {
    const { LANGUAGE_CODES, LANGUAGE_NAMES } = await import('./i18n');
    const { languageOptions } = await import('./components/rows');
    for (const l of LANGUAGES) {
      expect(LANGUAGE_CODES[l]).toBeTruthy();
      expect(LANGUAGE_NAMES[l]).toBeTruthy();
    }
    expect(new Set(Object.values(LANGUAGE_CODES)).size).toBe(LANGUAGES.length);
    // Settings lists the same languages, plus following the system.
    expect(languageOptions().map((o) => o.id)).toEqual(['system', ...LANGUAGES]);
  });

  it('applies at once, Arabic right to left, through the one setting Settings shows', async () => {
    const root: { lang?: string; dir?: string } = {};
    (globalThis as { document?: unknown }).document = { documentElement: root };
    const { useApp } = await import('./state/store');
    const { isRtl, language, localeSetting } = await import('./i18n');
    try {
      const before = useApp.getState().localeVersion;
      useApp.getState().setLanguage('ar');
      expect([localeSetting(), language(), isRtl()]).toEqual(['ar', 'ar', true]);
      expect(root).toEqual({ lang: 'ar', dir: 'rtl' });
      // The window draws every string again, so nothing waits for a restart.
      expect(useApp.getState().localeVersion).toBe(before + 1);
      useApp.getState().setLanguage('de');
      expect([localeSetting(), isRtl(), root.dir, root.lang]).toEqual(['de', false, 'ltr', 'de']);
    } finally {
      useApp.getState().setLanguage('en');
      delete (globalThis as { document?: unknown }).document;
    }
  });
});
