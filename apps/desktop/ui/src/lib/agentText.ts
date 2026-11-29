/** A warning line a CLI agent prints in front of its answer, with the blank lines after it. */
const WARNING = /^warning:[^\n]*(?:\n+|$)/i;

/** CLI agents print their own warnings ("Warning: ...") in front of the answer: shown apart. */
export function splitWarnings(text: string): [string[], string] {
  const warnings: string[] = [];
  let rest = text;
  for (let m = WARNING.exec(rest); m && m[0].length; m = WARNING.exec(rest)) {
    warnings.push(m[0].trim());
    rest = rest.slice(m[0].length);
  }
  return [warnings, rest];
}
