import { describe, expect, it } from 'vitest';
import type { OwnerQuestion } from '@protocol/OwnerQuestion';
import { emptySession, reduce } from './reducer';
import { MAIN_SESSION } from '../transport/scenarios';
import { describeCall } from '../protocol/tools';
import { sameKey } from '../remote/push';
import type { SessionInfo } from '../protocol/types';

const info = { ...MAIN_SESSION, id: 's', title: 'S', state: 'idle', updated_at: 1, created_at: 1 } as unknown as SessionInfo;
const question: OwnerQuestion = { id: 'q', call_id: 'c', question: 'Which?', options: ['a'], wait: false, created_at: 1 };

describe('questions of the agent', () => {
  it('keeps one card per question until it is closed', () => {
    let state = reduce(emptySession(info), { type: 'QuestionAsked', question }, 1);
    state = reduce(state, { type: 'QuestionAsked', question: { ...question, draft: 'a' } }, 2);
    expect(state.questions).toEqual([{ ...question, draft: 'a' }]);
    state = reduce(state, { type: 'QuestionClosed', question_id: 'q' }, 3);
    expect(state.questions).toEqual([]);
  });

  it('shows the question as the title of the tool call', () => {
    expect(describeCall('ask_owner', '{"question":"Which?"}').title).toBe('Which?');
  });

  it('subscribes again when the computer has another key', () => {
    const key = Uint8Array.of(4, 1, 2);
    expect(sameKey(key.slice().buffer, key)).toBe(true);
    expect(sameKey(Uint8Array.of(4, 1, 3).buffer, key)).toBe(false);
    expect(sameKey(null, key)).toBe(false);
  });
});
