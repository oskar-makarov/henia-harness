// Helpers of the manual file editor: which files hold variables whose values stay hidden,
// and how a line of such a file splits into its name and value. Pure; nothing is stored.

/** `.env`, `.env.production`, `app.env`: the files whose values are hidden until clicked. */
export const isEnvFile = (path: string): boolean => {
  const name = (path.split('/').pop() ?? '').toLowerCase();
  return name === '.env' || name.startsWith('.env.') || name.endsWith('.env');
};

export interface EnvLine { prefix: string; key: string; value: string }

const ASSIGNMENT = /^(\s*(?:export\s+)?)([A-Za-z_][A-Za-z0-9_.-]*)\s*=(.*)$/;

/** A `NAME=value` line (optionally with `export`); comments and blank lines give null. */
export const parseEnvLine = (line: string): EnvLine | null => {
  const m = ASSIGNMENT.exec(line);
  return m ? { prefix: m[1], key: m[2], value: m[3] } : null;
};

/** The server's reply for a stale file: the user must read it again before saving. */
export const isStaleError = (error: unknown): boolean => /read it again/i.test(String(error));
