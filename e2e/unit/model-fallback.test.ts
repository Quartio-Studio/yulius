// The UI-free tests of model-fallback.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('the model the pool places a task with, and which subscription takes it (SPEC-482)', async () => {
  const got = await (async () => {
    const [usage, actions, models] = await Promise.all(['/assets/usage.js', '/assets/actions.js', '/assets/models.js'].map((url) => import(url)));
    const ahead = new Date(Date.now() + 3600e3).toISOString();
    const past = new Date(Date.now() - 3600e3).toISOString();
    const w = (used: number, resets_at = ahead) => ({ used_percent: used, resets_at, window_minutes: 10080 });
    const fableOut = { status: 'limited', usage: { primary: w(10), secondary: w(20), weekly_fable: w(100) } };
    const room = { status: 'ok', usage: { primary: w(40), secondary: w(12) } };
    const full = { status: 'limited', usage: { primary: w(100), weekly_fable: w(100) } };
    const bothOut = { status: 'limited', usage: { primary: w(10), weekly_fable: w(100), weekly_opus: w(99) } };
    const fable = { model: 'claude-fable-5-2' };
    return {
      fallback: [models.fallbackOf('claude-fable-5-2'), models.fallbackOf('claude-fable-5-1'), models.fallbackOf('claude-opus-5-5'), models.fallbackOf('claude-sonnet-5-5'), models.fallbackOf(null)],
      // No model: the default one, Opus 5.5, which a pool out of Fable runs as its own.
      defaultTask: usage.placingModel([fableOut, fableOut], null),
      allOut: usage.placingModel([fableOut, fableOut], 'claude-fable-5-2'),
      oneRuns: usage.placingModel([fableOut, room], 'claude-fable-5-2'),
      // A window past its reset is a new window: Fable runs again.
      reset: usage.placingModel([{ status: 'limited', usage: { weekly_fable: w(100, past) } }], 'claude-fable-5-2'),
      neither: usage.placingModel([full, bothOut], 'claude-fable-5-2'),
      needsSignIn: usage.placingModel([{ ...fableOut, status: 'relogin' }], 'claude-fable-5-2'),
      reported: usage.placingModel([{ status: 'limited', usage: { limit_reached: true, limit_resets_at: null, weekly_fable: w(100) } }], 'claude-fable-5-2'),
      // The default model has no fallback: out of Opus everywhere, a default task waits.
      noFallback: usage.placingModel([{ status: 'ok', usage: { weekly_opus: w(100) } }], null),
      // "Run #N on…": with Fable used up everywhere, a subscription with room takes the task.
      movedInFallback: actions.cannotTake(fableOut, fable, [fableOut, fableOut]),
      movedWhileOneRunsFable: actions.cannotTake(fableOut, fable, [fableOut, room]),
      movedOntoOneOutOfBoth: actions.cannotTake(bothOut, fable, [fableOut, bothOut]),
      judgedAlone: actions.cannotTake(fableOut, fable),
    };
  })();
  expect(got).toEqual({
    fallback: ['claude-opus-5-5', 'claude-opus-5-5', null, null, null],
    defaultTask: 'claude-opus-5-5',
    allOut: 'claude-opus-5-5',
    oneRuns: 'claude-fable-5-2',
    reset: 'claude-fable-5-2',
    neither: 'claude-fable-5-2',
    needsSignIn: 'claude-fable-5-2',
    reported: 'claude-fable-5-2',
    noFallback: 'claude-opus-5-5',
    movedInFallback: null,
    movedWhileOneRunsFable: 'At its usage limit',
    movedOntoOneOutOfBoth: null,
    judgedAlone: 'At its usage limit',
  });
});
