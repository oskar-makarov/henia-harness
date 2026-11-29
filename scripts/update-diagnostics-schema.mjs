// Список разрешённых имён берётся только из штатных protocol bindings.
import { readFileSync, writeFileSync } from 'node:fs';
const root = new URL('../', import.meta.url);
const path = new URL('diagnostics/schema.json', root);
const schema = JSON.parse(readFileSync(path, 'utf8'));
const names = [...new Set(['Command', 'Event'].flatMap(name =>
  [...readFileSync(new URL(`crates/henia-protocol/bindings/${name}.ts`, root), 'utf8').matchAll(/\btype"?\s*:\s*"([A-Za-z0-9_]+)"/g)].map(match => match[1]),
))].sort();
if (names.length < 100) throw new Error('Не найдены сгенерированные protocol names');
if (process.argv.includes('--check')) {
  if (JSON.stringify(names) !== JSON.stringify(schema.names)) throw new Error('Обновите diagnostics/schema.json после генерации bindings');
} else {
  schema.names = names;
  writeFileSync(path, `${JSON.stringify(schema, null, 2)}\n`);
}
