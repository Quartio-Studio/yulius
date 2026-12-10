// The UI-free tests of instance-move.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

// MVB-033: the stepper says where a move is for every phase the command names: all of it done
// once the move is, and no step in progress for a phase that is not a move's (an abort).
test('the phases of a move are told for every phase the command names', async () => {
  const told = await (async () => {
    const { phaseStates } = await import('/assets/instancemove.js' as string) as { phaseStates(phase: string): string[] };
    return ['Plan', 'Prepare', 'Copy', 'Cutover', 'Finish', 'done', 'Abort', 'aborted'].map((phase) => `${phase}: ${phaseStates(phase).join(' ')}`);
  })();
  expect(told).toEqual([
    'Plan: current next next next next',
    'Prepare: done current next next next',
    'Copy: done done current next next',
    'Cutover: done done done current next',
    'Finish: done done done done current',
    'done: done done done done done',
    'Abort: next next next next next',
    'aborted: next next next next next',
  ]);
});
