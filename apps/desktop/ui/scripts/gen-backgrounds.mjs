// Writes src/styles/backgrounds.css from src/lib/backgrounds.ts: npm run gen:backgrounds
// (node --experimental-strip-types, the source has no imports).
import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { renderCss } from '../src/lib/backgrounds.ts';

writeFileSync(resolve(import.meta.dirname, '../src/styles/backgrounds.css'), renderCss());
console.log('src/styles/backgrounds.css written');
