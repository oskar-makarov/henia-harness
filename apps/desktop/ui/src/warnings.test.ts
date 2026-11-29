// A CLI agent's own warnings in front of its answer are shown apart from the answer.
import { describe, expect, it } from 'vitest';
import { splitWarnings } from './lib/agentText';

describe('splitWarnings', () => {
  it('takes the warning lines off the front of the answer', () => {
    const text = 'Warning: Exceeded skills context budget. 891 skills were not included.\n\nHi! I am here.';
    expect(splitWarnings(text)).toEqual([['Warning: Exceeded skills context budget. 891 skills were not included.'], 'Hi! I am here.']);
  });

  it('leaves an answer without a warning as it is', () => {
    expect(splitWarnings('Hi!\nWarning: this one is part of the answer.')).toEqual([[], 'Hi!\nWarning: this one is part of the answer.']);
  });
});
