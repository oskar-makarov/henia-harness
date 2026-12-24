import { describe, expect, it, vi } from 'vitest';

vi.mock('../transport', () => ({ remoteClient: false, isDesktop: false, transport: { request: vi.fn(), subscribe: vi.fn(), onState: vi.fn() } }));
vi.mock('../state/store', () => ({ useApp: vi.fn() }));
const { looksDenied, withoutNote } = await import('./sandbox');

describe('a command that failed on the isolation', () => {
  it('is known by the words of the system and of common tools', () => {
    for (const out of ['sh: 1: cannot create /x: Permission denied', 'Отказано в доступе.', "Error: EPERM: operation not permitted, open 'C:\\x'", "Access to the path 'C:\\x' is denied."]) {
      expect(looksDenied(out)).toBe(true);
    }
    expect(looksDenied('error: test failed')).toBe(false);
  });

  it('is shown without the note written for the model', () => {
    expect(withoutNote('no\n[Henia: the isolation of commands is on. They can write only to the project.]')).toBe('no');
    expect(withoutNote('[Henia: other]')).toBe('[Henia: other]');
  });
});
