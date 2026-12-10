// The UI-free tests of times.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('each group says what its time measures, in words', async () => {
  const read = await (async () => {
    const timeUrl = '/assets/tasktime.js';
    const statusUrl = '/assets/status.js';
    const { taskTime, span, ago } = await import(timeUrl);
    const { taskInfo } = await import(statusUrl);
    const now = Date.parse('2026-10-13T15:30:00Z');
    const before = (ms: number) => new Date(now - ms).toISOString();
    const MIN = 60_000;
    const HOUR = 60 * MIN;
    const base = { created_at: before(9 * HOUR), updated_at: before(MIN), steps: { done: 0, total: 0 } };
    const time = (task: Record<string, unknown>, pr: unknown = null) => taskTime({ ...base, ...task }, taskInfo({ ...base, ...task }, null, pr), now).text;
    return {
      // Woken by its own background work a minute ago, but working since 13:16.
      working: time({ status: 'running', activity: 'working', state_since: before(MIN), working_since: before(2 * HOUR + 14 * MIN) }),
      // Idle with a background shell: still Working, the same stretch.
      shell: time({ status: 'running', activity: 'waiting', state_since: before(5 * MIN), working_since: before(3 * HOUR), background_shells: 1, background_shells_since: before(5 * MIN) }),
      // Stopped with steps open: waiting for you; with nothing open it answered (SPEC-429).
      waiting: time({ status: 'running', activity: 'waiting', state_since: before(12 * MIN), steps: { done: 1, total: 3 } }),
      answered: time({ status: 'running', activity: 'waiting', state_since: before(12 * MIN) }),
      asks: time({ status: 'running', activity: 'needs_attention', state_since: before(90 * 1000) }),
      done: time({ status: 'running', activity: 'done', state_since: before(3 * HOUR + 40 * MIN) }),
      queued: time({ status: 'queued', state_since: before(7 * HOUR) }),
      chained: time({ status: 'chained', state_since: before(2 * HOUR), after: { number: 4 } }),
      paused: time({ status: 'waiting_capacity', state_since: before(5 * MIN) }),
      // Written and waiting to be started, by a person or at its time (SPEC-105).
      prepared: time({ status: 'prepared', state_since: before(3 * HOUR) }),
      scheduled: time({ status: 'prepared', start_at: before(-HOUR), state_since: before(HOUR) }),
      review: time({ status: 'running', activity: 'waiting', state_since: before(3 * MIN) }, { number: 9, state: 'open', checks: 'pending' }),
      stopped: time({ status: 'stopped_cancelled', state_since: before(50 * HOUR) }),
      closed: time({ status: 'closed', state_since: before(5 * HOUR) }),
      failed: time({ status: 'failed_spawn_error', state_since: before(20 * MIN) }),
      // An older server without the state's time: its last change.
      older: time({ status: 'running', activity: 'waiting', steps: { done: 1, total: 3 } }),
      spans: [0, 59_999, MIN, 59 * MIN, HOUR, 80 * MIN, 24 * HOUR, 27 * HOUR, 15 * 24 * HOUR].map(span),
      agos: [10_000, 5 * MIN, 3 * HOUR + 59 * MIN, 50 * HOUR].map(ago),
    };
  })();
  expect(read).toEqual({
    working: 'working 2h 14m',
    shell: 'working 3h',
    waiting: 'waiting 12m',
    answered: 'answered 12m ago',
    asks: 'waiting 1m',
    done: 'done 3h ago',
    queued: 'queued 7h',
    chained: 'queued 2h',
    paused: 'paused 5m',
    prepared: 'prepared 3h',
    scheduled: 'prepared 1h',
    review: 'in review 3m',
    stopped: 'stopped 2d ago',
    closed: 'closed 5h ago',
    failed: 'failed 20m ago',
    older: 'waiting 1m',
    spans: ['<1m', '<1m', '1m', '59m', '1h', '1h 20m', '1d', '1d 3h', '2w'],
    agos: ['just now', '5m ago', '3h ago', '2d ago'],
  });
});
