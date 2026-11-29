// Pasted text that looks like a credential, and a name for it as a secret.

const KNOWN: { re: RegExp; name: string }[] = [
  { re: /^-----BEGIN [A-Z ]*PRIVATE KEY-----/, name: 'PRIVATE_KEY' },
  { re: /^(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{40,})$/, name: 'GITHUB_TOKEN' },
  { re: /^glpat-[A-Za-z0-9_-]{20,}$/, name: 'GITLAB_TOKEN' },
  { re: /^sk-ant-[A-Za-z0-9_-]{20,}$/, name: 'ANTHROPIC_API_KEY' },
  { re: /^sk-(proj-)?[A-Za-z0-9_-]{20,}$/, name: 'OPENAI_API_KEY' },
  { re: /^xox[abprs]-[A-Za-z0-9-]{10,}$/, name: 'SLACK_TOKEN' },
  { re: /^AKIA[0-9A-Z]{16}$/, name: 'AWS_ACCESS_KEY_ID' },
  { re: /^AIza[0-9A-Za-z_-]{35}$/, name: 'GOOGLE_API_KEY' },
  { re: /^npm_[A-Za-z0-9]{36}$/, name: 'NPM_TOKEN' },
  { re: /^eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}$/, name: 'JWT' },
];

/** The secret name for a pasted credential, or `null` when the text does not look like one. */
export function credentialName(text: string): string | null {
  const value = text.trim();
  if (value.length < 20 || value.length > 20_000) return null;
  const known = KNOWN.find((k) => k.re.test(value));
  if (known) return known.name;
  // One long word of letters and digits mixed, as random tokens are: not a path, a URL or prose.
  if (/\s/.test(value) || value.length < 32 || /^(https?:|[a-z]:\\|\/)/i.test(value)) return null;
  if (!/^[A-Za-z0-9_\-.+/=]+$/.test(value)) return null;
  const kinds = [/[a-z]/, /[A-Z]/, /\d/].filter((r) => r.test(value)).length;
  return kinds === 3 ? 'API_KEY' : null;
}
