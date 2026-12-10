// The UI-free tests of task-done.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';
import './page.ts';

// SPEC-688 GHW-004: the held merge keeps its wait whatever its pull request says: a green, open
// pull request of an achieved goal is not "Done", and the row's second line says what happens.
test('a held merge reads as a wait with its pull request open or its goal achieved', async () => {
  const rows = await (async () => {
    const statusUrl = '/assets/status.js';
    const { taskInfo, activityLine, gateWaitLabel } = await import(statusUrl);
    const pr = { state: 'open', number: 8, checks: 'success' };
    const held = { status: 'running', merge_armed: true, yulius_wait: true, steps: { total: 2, done: 2 }, gate_wait: { tasks: [3, 7], text: 'why' } };
    return ['waiting', 'done'].map((activity) => {
      const row = { ...held, activity };
      const info = taskInfo(row, null, pr);
      const asked = taskInfo({ ...row, needs_you: { action: 'Add a key' } }, null, pr);
      return [info.group, info.label, info.detail, activityLine(row, info), asked.group, gateWaitLabel(null)];
    });
  })();
  const row = ['working', 'Waiting for the gate repair by #3, #7', 'why', 'Its merge stays armed and merges by itself once the gate is green', 'needs', 'Waiting for the gate repair'];
  expect(rows).toEqual([row, row]);
});

// SPEC-712: a task Claude Code stopped retrying after API errors waits for its provider: it reads
// as a wait in the Working group, whatever its pull request's checks say, and says why.
test('a task waiting for its provider reads as a wait nobody acts on', async () => {
  const rows = await (async () => {
    const statusUrl = '/assets/status.js';
    const { taskInfo, activityLine, PROVIDER_WAIT_LINE } = await import(statusUrl);
    const waiting = { status: 'running', activity: 'waiting', yulius_wait: true, goal_unfinished: true, provider_wait: { since: '2026-12-10T20:00:00Z', text: 'Goal paused after 3 automatic retries · the API was unavailable' } };
    return [null, { state: 'open', number: 8, checks: 'failure' }].map((pr) => {
      const info = taskInfo(waiting, null, pr);
      const plain = taskInfo({ ...waiting, provider_wait: null, yulius_wait: false }, null, pr);
      return [info.group, info.label, info.detail, activityLine(waiting, info) === PROVIDER_WAIT_LINE, plain.group];
    });
  })();
  const row = ['working', 'Waiting for the provider', 'Goal paused after 3 automatic retries · the API was unavailable', true, 'needs'];
  expect(rows).toEqual([row, row]);
});

// SPEC-229 (task #215, 2026-10-19): after the host rebooted, idle and finished tasks read
// "Yulius restarted while the agent was working", which was untrue. A finished task now comes
// back Closed (server side); a stopped one says the restart ended its session.
test('a session a restart ended says so without claiming the agent was working', async () => {
  const read = await (async () => {
    const statusUrl = '/assets/status.js';
    const { endedMessage, statusInfo } = await import(statusUrl);
    const lost = endedMessage('stopped_server_lost');
    const closed = statusInfo({ status: 'closed', steps: { done: 8, total: 8 } });
    return { tone: lost.tone, text: lost.text, closed: [closed.label, closed.tone] };
  })();
  expect(read).toEqual({
    tone: 'warn',
    text: 'Yulius restarted, which ended this session. Its branch and changes are safe.',
    closed: ['Closed', 'closed'],
  });
});

// SPEC-268 (task #254, 2026-10-22): a session that ended while its sandbox was at its process or
// memory limit says so instead of "The agent stopped unexpectedly"; the cause comes from the exit
// frame, or after a reload from the run's recorded exit reason.
test('a session that ended at a sandbox limit says which', async () => {
  const read = await (async () => {
    const statusUrl = '/assets/status.js';
    const { endedMessage, limitCause } = await import(statusUrl);
    return {
      pids: endedMessage('stopped_crashed', 'pids').text,
      memory: endedMessage('stopped_killed', 'memory').text,
      plain: endedMessage('stopped_crashed').text,
      cancelled: endedMessage('stopped_cancelled', 'pids').text,
      causes: [
        limitCause('exited code=None signal=Some(6) limit=pids'),
        limitCause('exited code=Some(137) signal=None limit=memory'),
        limitCause('exited code=Some(3) signal=None'),
        limitCause(null),
      ],
    };
  })();
  expect(read).toEqual({
    pids: 'The agent stopped: the sandbox hit its process limit while it ran (too many processes and threads in this project’s tasks at once). Its branch and changes are safe.',
    memory: 'The agent stopped: the sandbox ran out of memory while it ran. Its branch and changes are safe.',
    plain: 'The agent stopped unexpectedly. Its branch and changes are safe.',
    cancelled: 'You stopped this task. Its branch and changes are safe.',
    causes: ['pids', 'memory', null, null],
  });
});

// SPEC-483 GRP-001 to GRP-003 (findings W2, D8): the sidebar's rule and its counters agree with
// the server's (`AttentionFacts::group`): a paused run is Working whatever it waited for; the
// onboarding task a pending sandbox waits for is counted in line; an armed merge keeps even an
// achieved goal out of Done.
test('a paused task, a waiting onboarding task and an armed merge are counted as the server counts them', async () => {
  const read = await (async () => {
    const statusUrl = '/assets/status.js';
    const { counter, taskInfo } = await import(statusUrl);
    const of = (task: Record<string, unknown>, pr: unknown = null) => {
      const info = taskInfo(task, null, pr);
      return [info.label, info.group, counter(task, info)];
    };
    const pause = { by: 'person', pending: false };
    const pr = { number: 7, state: 'open', checks: 'success' };
    return {
      pausedAttention: of({ status: 'running', activity: 'needs_attention', pause }),
      pausedHeld: of({ status: 'running', activity: 'waiting', pause, held_prompt: { text: 'x' } }),
      onboarding: of({ status: 'closed', not_started: true, awaits_start_onboarding: true }),
      armedGoal: of({ status: 'running', activity: 'done', yulius_wait: true, merge_armed: true }),
      armedGoalPr: of({ status: 'running', activity: 'done', yulius_wait: true, merge_armed: true }, pr),
      failedTrain: of({ status: 'running', activity: 'done', candidate_pending: true }, pr),
      failedTrainBeforeGit: of({ status: 'running', activity: 'done', candidate_pending: true }),
      failedTrainRedPr: of({ status: 'running', activity: 'done', candidate_pending: true }, { ...pr, checks: 'failure' }),
      failedTrainParked: of({ status: 'parked', activity: 'done', candidate_pending: true }, pr),
      achieved: of({ status: 'running', activity: 'done' }, pr),
    };
  })();
  expect(read).toEqual({
    pausedAttention: ['Paused', 'working', 'working'],
    pausedHeld: ['Paused', 'working', 'working'],
    onboarding: ['Waits for Start onboarding', 'working', 'queued'],
    armedGoal: ['Waiting for checks or merge', 'working', 'working'],
    armedGoalPr: ['Waiting for checks or merge', 'working', 'working'],
    failedTrain: ['Waiting for checks or merge', 'working', 'working'],
    failedTrainBeforeGit: ['Waiting for checks or merge', 'working', 'working'],
    failedTrainRedPr: ['Waiting for checks or merge', 'working', 'working'],
    failedTrainParked: ['Done · PR #7 · parked', 'done', null],
    achieved: ['Done · PR #7', 'done', null],
  });
});

// SPEC-491 DON-003, DON-004, DON-006 (14 November 2026: #465 read Done with 28/28 steps, a spec
// that said in-progress, and a green pull request that conflicted with `dev`): the sidebar's rule
// agrees with the server's (`AttentionFacts::group`, `PullSignal::from_wire`). A pull request that
// conflicts with its base is not tested; a spec that does not say done is work left, however
// complete the plan reads and whatever the pull request says; an achieved goal stays Done.
test('a conflicting pull request and a spec that does not say done keep a task out of Done', async () => {
  const read = await (async () => {
    const statusUrl = '/assets/status.js';
    const { counter, taskInfo } = await import(statusUrl);
    const of = (task: Record<string, unknown>, pr: unknown = null) => {
      const info = taskInfo(task, null, pr);
      return [info.label, info.group, counter(task, info), info.detail ?? null];
    };
    const idle = { status: 'running', activity: 'waiting', steps: { total: 28, done: 28 } };
    const open = { number: 7, state: 'open', base: 'dev' };
    const tested = { ...open, checks: 'success' };
    const merged = { number: 7, state: 'merged', base: 'dev', checks: 'none' };
    const conflicting = { ...tested, conflicts: true };
    const why = 'Every step is finished, but its spec does not say done: work it declared is left.';
    return {
      why,
      tested: of(idle, tested),
      conflicting: of(idle, conflicting),
      conflictingNoChecks: of(idle, { ...open, checks: 'none', conflicts: true }),
      conflictingRunning: of(idle, { ...open, checks: 'pending', conflicts: true }),
      conflictingFailing: of(idle, { ...open, checks: 'failure', conflicts: true }),
      conflictingGoal: of({ ...idle, activity: 'done' }, conflicting),
      conflictingOpenPlan: of({ ...idle, steps: { total: 28, done: 27 } }, conflicting),
      specTested: of({ ...idle, spec_unfinished: true }, tested),
      specMerged: of({ ...idle, spec_unfinished: true }, merged),
      specNoPull: of({ ...idle, spec_unfinished: true }),
      specWaits: of({ ...idle, spec_unfinished: true, yulius_wait: true }, merged),
      specGoal: of({ ...idle, activity: 'done', spec_unfinished: true }, merged),
      specDone: of(idle, merged),
    };
  })();
  const turn = ['Your turn', 'needs', 'needs', read.why];
  expect(read).toEqual({
    why: read.why,
    tested: ['Done · PR #7', 'done', null, null],
    conflicting: ['In review · PR #7 · conflicts with dev', 'working', 'working', null],
    conflictingNoChecks: ['In review · PR #7 · conflicts with dev', 'working', 'working', null],
    conflictingRunning: ['In review · PR #7 · checks running', 'working', 'working', null],
    conflictingFailing: ['PR #7 · checks failing', 'needs', 'needs', null],
    conflictingGoal: ['Done · PR #7', 'done', null, null],
    conflictingOpenPlan: ['Your turn', 'needs', 'needs', null],
    specTested: turn,
    specMerged: turn,
    specNoPull: turn,
    specWaits: ['Waiting for checks or merge', 'working', 'working', 'Waits for its checks or merge; goes on by itself'],
    // An achieved goal is Done whatever its plan and spec say, as with open steps.
    specGoal: ['Done', 'done', null, null],
    specDone: ['Done · PR #7 merged', 'done', null, null],
  });
});

test('a stopped turn shows its staging wait until the outcome arrives', async () => {
  const rows = await (async () => {
    const statusUrl = '/assets/status.js';
    const { taskInfo, activityLine } = await import(statusUrl);
    const task = { activity: 'waiting', steps: { total: 2, done: 1 }, staging_wait: 'Waiting for the merged revision’s full suite' };
    const pr = { state: 'merged', number: 8 };
    return ['running', 'parked'].map(status => {
      const row = { ...task, status };
      const info = taskInfo(row, null, pr);
      const held = taskInfo({ ...row, held_prompt: { text: 'choose' } }, null, pr);
      return [info.group, activityLine(row, info), held.group,
        taskInfo({ ...row, staging_wait: null }, null, pr).group];
    });
  })();
  const row = ['working', 'Waiting for the merged revision’s full suite', 'needs', 'needs'];
  expect(rows).toEqual([row, ['needs', 'Parked to free its session · resumes when you write to it', 'needs', 'needs']]);
});

test('a parked detail supplies and clears the staging wait in the shared list', async () => {
  const observed = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const task = { id: 't1', sandbox_id: 's1', status: 'parked', activity: 'waiting', parked_needs_you: false };
    const store = createStore({ get: async () => [task] });
    await store.loadTasks('s1');
    const wait = 'Waiting for staging to deploy and verify';
    store.beginParkedDetail(task)({ ...task, staging_wait: wait });
    const pending = store.findTask('t1').staging_wait ?? null;
    store.beginParkedDetail(task)({ ...task, parked_needs_you: true });
    const answered = store.findTask('t1').staging_wait ?? null;
    store.stopEvents();
    return [pending, answered];
  })();
  expect(observed).toEqual(['Waiting for staging to deploy and verify', null]);
});

// SPEC-702 FB-001 (#677's shape): a blocked step a person decided to leave undone is no work
// left: an idle task with only that step open is not in Needs you, yet the count still shows it
// open and says why; the same step blocked without the decision keeps its card.
test('a step left undone by a decision raises no card and stays counted', async () => {
  const read = await (async () => {
    const statusUrl = '/assets/status.js';
    const { taskInfo, planOpen, decidedLabel } = await import(statusUrl);
    const idle = { status: 'running', activity: 'waiting', steps: { total: 12, done: 11, decided: 1 } };
    const blocked = { ...idle, steps: { total: 12, done: 11 } };
    return {
      decided: [planOpen(idle), taskInfo(idle, null, null).group, decidedLabel(idle.steps)],
      blocked: [planOpen(blocked), taskInfo(blocked, null, null).group, decidedLabel(blocked.steps)],
    };
  })();
  expect(read).toEqual({
    decided: [false, 'done', '1 left by a decision'],
    blocked: [true, 'needs', ''],
  });
});
