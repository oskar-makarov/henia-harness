import { describe, expect, it } from 'vitest';
import { isIgnored, langOf, markOf, visible } from './explorer';

const git = { 'src/a.rs': 'M', 'src/new.rs': '?', 'target/': '!', '.env': '!', 'docs/x.md': 'A' };

describe('explorer marks', () => {
  it('sees ignored paths and everything under an ignored folder', () => {
    expect(isIgnored('target', git)).toBe(true);
    expect(isIgnored('target/debug/app', git)).toBe(true);
    expect(isIgnored('src/a.rs', git)).toBe(false);
  });
  it('gives a folder the strongest mark inside it', () => {
    expect(markOf({ path: 'src', dir: true }, git)).toBe('M');
    expect(markOf({ path: 'docs', dir: true }, git)).toBe('A');
    expect(markOf({ path: 'src/new.rs', dir: false }, git)).toBe('?');
    expect(markOf({ path: 'README.md', dir: false }, git)).toBeNull();
  });
  it('hides dot files and ignored files unless asked', () => {
    expect(visible({ name: '.env', path: '.env', dir: false, hidden: true }, git, false)).toBe(false);
    expect(visible({ name: 'target', path: 'target', dir: true, hidden: false }, git, false)).toBe(false);
    expect(visible({ name: 'target', path: 'target', dir: true, hidden: false }, git, true)).toBe(true);
    expect(langOf('src/main.rs')).toBe('rust');
  });
});
