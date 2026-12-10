// The UI-free tests of parked.e2e.ts: they import web modules and check what those return.

import { beforeEach, test } from 'node:test';
import { expect } from 'e2e';

// store.js keeps its caches in the page's storage, pauses while the page is hidden and reads
// again when it is shown or focused: a visible page's worth of them, with storage emptied before
// each test as a new page's is.
class PageStorage {
  getItem(key: string) { return Object.hasOwn(this, key) ? (this as Record<string, string>)[key] : null; }
  setItem(key: string, value: unknown) { (this as Record<string, string>)[key] = String(value); }
  removeItem(key: string) { delete (this as Record<string, string>)[key]; }
}
const listeners = { addEventListener() {}, removeEventListener() {} };
const page = globalThis as Record<string, unknown>;
page.document = { hidden: false, ...listeners };
beforeEach(() => { page.window = { localStorage: new PageStorage(), ...listeners }; });

test('a parked task reads as it did, marked parked, and resumes from its menu', async () => {
  const read = await (async () => {
    const statusUrl = '/assets/status.js';
    const { taskInfo, activityLine, taskActions, isLive, endedMessage, statusInfo } = await import(statusUrl);
    const parked = { status: 'parked', activity: 'done', steps: { done: 3, total: 3 }, owner: { login: 'me' } };
    const asked = { status: 'parked', activity: 'waiting', steps: { done: 1, total: 3 }, owner: { login: 'me' } };
    const withRequest = { ...asked, needs_you: { action: 'Choose the `colour`', problem: 'Two options' } };
    // Shells and a `yulius wait` cannot run without a session: a stale count does not make it Working.
    const stale = { ...parked, background_shells: 2, yulius_wait: true };
    const merged = { status: 'parked', activity: 'waiting', steps: { done: 3, total: 3 } };
    const info = (task: Record<string, unknown>, pr: unknown = null) => {
      const shown = taskInfo(task, null, pr);
      return [shown.label, shown.group];
    };
    // Nothing of a parked task goes on by itself: what keeps a running agent busy is a person's
    // (review round 1, M2), and never Working.
    const open = (checks: string, conflicts = false) => ({ number: 7, state: 'open', checks, conflicts });
    const prs = [open('pending'), open('error'), open('success', true), open('failure'), open('success'), { number: 7, state: 'merged', checks: 'success' }];
    const groups = [merged, { ...merged, activity: 'done' }, asked].flatMap((task) => prs.map((pr) => taskInfo(task, null, pr).group));
    const acts = taskActions(parked, 'write', null, 'me');
    return {
      done: info(parked),
      unfinishedDone: info({ ...asked, activity: 'done' }),
      yourTurn: info(asked),
      noPullOverview: info({ ...parked, parked_needs_you: true }),
      plainParkedStatus: statusInfo({ ...parked, parked_needs_you: true }).group,
      staleGreenOverview: info({ ...parked, parked_needs_you: true }, open('success')),
      staleRedOverview: info({ ...merged, parked_needs_you: false, parked_pr: { number: 7, open: true } }, open('failure')),
      discoveredRed: info({ ...merged, parked_needs_you: false }, open('failure')),
      request: info({ ...withRequest, parked_needs_you: false }, open('success')),
      stale: info(stale),
      merged: info(merged, { number: 7, state: 'merged', checks: 'success' }),
      checksRunning: info(merged, open('pending')),
      conflict: info(merged, open('success', true)),
      ciError: info(merged, open('error')),
      achievedRunning: info({ ...merged, activity: 'done' }, open('pending')),
      neverWorking: groups.every((group) => group === 'needs' || group === 'done'),
      // Its idle run's facts, as the server sends them for a parked task (review round 3, W1).
      specLeft: info({ ...merged, spec_unfinished: true }, { number: 7, state: 'open', checks: 'success' }),
      goalLeft: info({ ...merged, goal_unfinished: true }, open('success')),
      line: activityLine(parked),
      live: isLive('parked'),
      actions: { continue: acts.continue, stop: acts.stop, archive: acts.archive, delete: acts.delete, move: acts.move },
      someoneElses: taskActions(parked, 'write', null, 'other').continue,
      message: endedMessage('parked'),
      // A status with no activity (the Dashboard's Outcomes bucket) reads Parked, not Running.
      bucket: [statusInfo({ status: 'parked', activity: null }).label, statusInfo({ status: 'parked', activity: null }).group],
    };
  })();
  expect(read).toEqual({
    done: ['Done · parked', 'done'],
    unfinishedDone: ['Your turn · parked', 'needs'],
    yourTurn: ['Your turn · parked', 'needs'],
    noPullOverview: ['Your turn · parked', 'needs'],
    plainParkedStatus: 'needs',
    staleGreenOverview: ['Your turn · parked', 'needs'],
    staleRedOverview: ['PR #7 · checks failing · parked', 'needs'],
    discoveredRed: ['PR #7 · checks failing · parked', 'needs'],
    request: ['Needs you: Choose the colour · parked', 'needs'],
    stale: ['Done · parked', 'done'],
    merged: ['Done · PR #7 merged · parked', 'done'],
    checksRunning: ['In review · PR #7 · checks running · parked', 'needs'],
    conflict: ['In review · PR #7 · conflicts with its base · parked', 'needs'],
    ciError: ['In review · PR #7 · CI could not run (not the code) · parked', 'needs'],
    achievedRunning: ['Done · PR #7 · parked', 'done'],
    neverWorking: true,
    specLeft: ['Your turn · parked', 'needs'],
    goalLeft: ['Your turn · parked', 'needs'],
    line: 'Parked to free its session · resumes when you write to it',
    live: false,
    // It resumes where it ran (a move would be refused), and a stop stops it.
    actions: { continue: true, stop: true, archive: true, delete: true, move: false },
    someoneElses: false,
    message: {
      tone: 'info',
      text: 'Yulius parked this idle session to free its place and memory. Resume it, or write to it, and it goes on in the same session with its history.',
      resume: true,
    },
    bucket: ['Parked', 'needs'],
  });
});

// SPEC-512 PRK-007: a queued task says what it waits for; a supertask's hold keeps its own line.
test('a queued task says what it waits for', async () => {
  const read = await (async () => {
    const statusUrl = '/assets/status.js';
    const { taskInfo, activityLine } = await import(statusUrl);
    const full = { status: 'queued', queue_reason: 'Waiting for a free session: 8 of 8 in use' };
    const held = { status: 'queued', held_by: [3], queue_reason: null };
    // The server's sentence for a hold (SPEC-689 QWT-004) is shown as it is.
    const told = { status: 'queued', held_by: [3], queue_reason: 'Queued after supertask #3, which runs alone in this project. #3 is working. It starts when #3 is done, parked, stopped or closed.' };
    const plain = { status: 'queued' };
    return {
      full: [activityLine(full), taskInfo(full, null, null).detail],
      held: activityLine(held),
      told: [activityLine(told), taskInfo(told, null, null).label, taskInfo(told, null, null).detail],
      plain: activityLine(plain),
    };
  })();
  expect(read).toEqual({
    full: ['Waiting for a free session: 8 of 8 in use', 'Waiting for a free session: 8 of 8 in use'],
    held: 'It starts once #3 is done: a supertask runs alone in this project.',
    told: [
      'Queued after supertask #3, which runs alone in this project. #3 is working. It starts when #3 is done, parked, stopped or closed.',
      'Queued after supertask #3',
      'Queued after supertask #3, which runs alone in this project. #3 is working. It starts when #3 is done, parked, stopped or closed.',
    ],
    plain: 'Queued',
  });
});

test('a failed overlapping cold read does not discard the successful task list', async () => {
  const results = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const sid = 'cold-list';
    const seen = [];
    for (const lateSuccess of [false, true]) {
      let release!: () => void, fail!: (e: Error) => void;
      const good = new Promise<void>(resolve => { release = resolve; });
      const bad = new Promise<void>((_, reject) => { fail = reject; });
      let calls = 0;
      const store = createStore({ get: async () => {
        if (++calls === 1) await good; else await bad;
        return [{ id: 'p', sandbox_id: sid, status: 'parked', parked_needs_you: false }];
      } });
      const first = store.loadTasks(sid);
      const second = store.loadTasks(sid);
      const finished = Promise.allSettled([first, second]);
      if (lateSuccess) { fail(new Error('unavailable')); await second.catch(() => {}); release(); }
      else { release(); await first; fail(new Error('unavailable')); }
      seen.push((await finished).map(r => r.status), store.findTask('p')?.status ?? null, Boolean(store.tasksError(sid)));
      store.stopEvents();
    }
    return seen;
  })();
  expect(results).toEqual([['fulfilled', 'rejected'], 'parked', false, ['fulfilled', 'rejected'], 'parked', false]);
});

test('the latest successful full list wins when the older parked snapshot arrives last', async () => {
  const result = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    let calls = 0;
    const store = createStore({ get: async () => {
      const first = ++calls === 1;
      if (first) await held;
      return [{ id: 'p', sandbox_id: 'cold', status: first ? 'parked' : 'running' }];
    } });
    const older = store.loadTasks('cold');
    await store.loadTasks('cold');
    release();
    const rows = await older;
    store.stopEvents();
    return [rows.get('p').status, store.findTask('p').status];
  })();
  expect(result).toEqual(['running', 'running']);
});

test('a superseded list failure keeps the newer result while an isolated refresh reports its error', async () => {
  const seen = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    let reject!: (error: Error) => void;
    const held = new Promise<void>((_, no) => { reject = no; });
    let calls = 0;
    const store = createStore({ get: async () => {
      if (++calls === 1) await held;
      if (calls > 2) throw new Error('refresh unavailable');
      return [{ id: 'p', sandbox_id: 's', status: 'parked' }];
    } });
    const older = store.loadTasks('s');
    await store.loadTasks('s');
    reject(new Error('older read failed'));
    const rows = await older;
    const superseded = [rows.get('p')?.status, Boolean(store.tasksError('s'))];
    let failed = false;
    try { await store.loadTasks('s'); } catch { failed = true; }
    const isolated = [failed, store.tasksError('s')?.message, store.findTask('p').status];
    store.stopEvents();
    return [superseded, isolated];
  })();
  expect(seen).toEqual([['parked', false], [true, 'refresh unavailable', 'parked']]);
});

test('the PR watch refreshes the parked group in both directions', async () => {
  const groups = await (async () => {
    const storeModule = '/assets/store.js';
    const statusModule = '/assets/status.js';
    const { createStore } = await import(storeModule);
    const { taskInfo } = await import(statusModule);
    const sid = 'fixture';
    const id = 't-parked';
    const task = { id, sandbox_id: sid, activity: 'waiting', status: 'parked', steps: { total: 2, done: 2 } };
    let fails = false;
    let unavailable = false;
    let overviewUnavailable = false;
    let newerEvent = false;
    let tick = () => {};
    const store = createStore({
      get: async (path: string) => {
        if (path.endsWith('/git')) {
          if (overviewUnavailable) throw new Error('overview temporarily unavailable');
          return { tasks: [{ task_id: id, pr: { number: 7, state: 'open', checks: fails ? 'failure' : 'success' } }] };
        }
        if (path.includes('/tasks?')) {
          if (unavailable) throw new Error('summary temporarily unavailable');
          if (newerEvent) store.upsertTask({ ...task, parked_needs_you: true });
          return [{ ...task, parked_pr: { number: 7, open: true }, parked_needs_you: fails }, { ...task, id: 'answered', parked_needs_you: false }];
        }
        return [];
      },
    }, { clock: { now: () => 50_000, setInterval: (fn: () => void) => { tick = fn; return 1; }, clearInterval() {}, clearTimeout() {} } });
    // The two sources notify independently. Sample after both synchronous fake
    // replies have drained, including the release of each in-flight request.
    const settled = () => new Promise<void>(resolve => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    const group = (taskId = id) => taskInfo(store.state.tasks.get(sid).get(taskId), null, store.pullsOf(sid).get(taskId)).group;
    await store.loadTasks(sid);
    const stop = store.watchPulls(sid);
    await settled();
    const seen = [[group(), group('answered')]];
    for (const [red, failure, event] of [
      [true, false, false], [false, false, false],
      [true, true, false], [false, false, false], [false, false, true],
    ]) {
      fails = red;
      unavailable = failure;
      newerEvent = event;
      tick();
      await settled();
      seen.push([group(), group('answered')]);
    }
    // The overview may fail independently of the task summaries. Wait for the
    // mock fetch promises to settle before sampling the next browser turn.
    newerEvent = false;
    overviewUnavailable = true;
    for (const red of [false, true]) {
      fails = red;
      tick();
      await settled();
      seen.push([group(), group('answered')]);
    }
    stop();
    store.stopEvents();
    return seen;
  })();
  expect(groups).toEqual([
    ['done', 'done'], ['needs', 'done'], ['done', 'done'],
    ['needs', 'done'], ['done', 'done'], ['needs', 'done'],
    ['done', 'done'], ['needs', 'done'],
  ]);
});

test('parked status refreshes while the Git overview is held or incomplete', async () => {
  const groups = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const sid = 'cold-overview';
    const task = { sandbox_id: sid, status: 'parked', activity: 'done' };
    let needs = false;
    let unavailable = false;
    let release!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    let tick = () => {};
    const store = createStore({
      get: async (path: string) => {
        if (path.endsWith('/git')) { await held; return { tasks: [] }; }
        if (!path.includes('/tasks?')) return [];
        if (unavailable) throw new Error('task summary unavailable');
        return [{ ...task, id: 'pr', parked_pr: { number: 42, open: true }, parked_needs_you: needs },
          { ...task, id: 'answer', parked_needs_you: false }];
      },
    }, { pullGapMs: 0, clock: { now: () => 50_000, setInterval: (fn: () => void) => { tick = fn; return 1; }, clearInterval() {}, clearTimeout() {} } });
    const settled = () => new Promise<void>((resolve) => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    const state = () => ['pr', 'answer'].map(id => store.state.tasks.get(sid).get(id).parked_needs_you);
    await store.loadTasks(sid);
    needs = true;
    const stop = store.watchPulls(sid);
    await settled();
    const seen = [state()];
    // A later poll and a fresh event each recheck status before the same
    // held overview finishes. The snapshot can change more than once.
    needs = false;
    tick();
    await settled();
    seen.push(state());
    needs = true;
    store.handleEvent({ type: 'pulls.updated', sandbox_id: sid });
    await settled();
    seen.push(state());
    release();
    await settled();
    needs = false;
    for (const fails of [false, true, false]) {
      unavailable = fails;
      tick();
      await settled();
      seen.push(state());
    }
    stop();
    store.stopEvents();
    return seen;
  })();
  expect(groups).toEqual([[true, false], [false, false], [true, false], [false, false], [true, false], [false, false]]);
});

test('a held parked summary leaves Git rows readable and refreshes a newly parked task', async () => {
  const result = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const sid = 'held-summary';
    const task = { id: 'pr', sandbox_id: sid, status: 'parked', activity: 'waiting' };
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    const turn = () => new Promise<void>(resolve => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    let summaryReads = 0;
    let gitUpdates = 0;
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) return { tasks: [] };
      if (!path.includes('/tasks?')) return [];
      summaryReads++;
      if (summaryReads === 1) return [{ ...task, status: 'running' }];
      await held;
      return [{ ...task, steps: { total: 7, done: 5 }, parked_pr: { number: 73, open: true }, parked_needs_you: true }];
    } }, { pullGapMs: 0 });
    await store.loadTasks(sid);
    store.upsertTask(task); // A lifecycle event can arrive without the list's verified facts.
    const off = store.on('pulls', () => { gitUpdates++; });
    const stop = store.watchPulls(sid);
    await turn();
    store.handleEvent({ type: 'pulls.updated', sandbox_id: sid });
    store.handleEvent({ type: 'pulls.updated', sandbox_id: sid });
    await turn();
    const whileHeld = { summaryReads, gitVisible: gitUpdates > 0 };
    release();
    await turn();
    off();
    stop();
    store.stopEvents();
    const refreshed = store.state.tasks.get(sid).get(task.id);
    return { whileHeld, summaryReads, needs: refreshed.parked_needs_you ?? null, steps: refreshed.steps ?? null };
  })();
  expect(result).toEqual({ whileHeld: { summaryReads: 2, gitVisible: true }, summaryReads: 3, needs: true, steps: { total: 7, done: 5 } });
});

test('failed parked verification accounts for open replacement PRs in either response order', async () => {
  const groups = await (async () => {
    const storeUrl = '/assets/store.js', statusUrl = '/assets/status.js';
    const { createStore } = await import(storeUrl);
    const { taskInfo } = await import(statusUrl);
    const seen = [];
    const settled = () => new Promise<void>(resolve => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    for (const gitFirst of [true, false]) {
      const sid = 'replacement';
      const row = { id: 'pr', sandbox_id: sid, status: 'parked', activity: 'done', parked_needs_you: false, parked_pr: { number: 7, open: false } };
      let release!: () => void;
      const held = new Promise<void>(resolve => { release = resolve; });
      let unavailable = false;
      let tick = () => {};
      const store = createStore({ get: async (path: string) => {
        if (path.endsWith('/git')) {
          if (!gitFirst) await held;
          return { tasks: [{ task_id: row.id, pr: { number: 8, state: 'open', checks: 'success' } }] };
        }
        if (!path.includes('/tasks?')) return [];
        if (unavailable) { if (gitFirst) await held; throw new Error('summary unavailable'); }
        return [row];
      } }, { pullGapMs: 0, clock: { now: () => 50_000, setInterval: (fn: () => void) => { tick = fn; return 1; }, clearInterval() {}, clearTimeout() {} } });
      await store.loadTasks(sid);
      unavailable = true;
      const stop = store.watchPulls(sid);
      await settled();
      const rename = () => store.upsertTask({ id: row.id, sandbox_id: sid, status: 'parked', activity: 'done', title: 'Renamed' });
      if (!gitFirst) rename(); // The list failed before Git discovered the replacement.
      release();
      await settled();
      const group = () => taskInfo(store.findTask(row.id), null, store.pullsOf(sid).get(row.id)).group;
      seen.push(group());
      if (gitFirst) rename();
      seen.push(group(), store.findTask(row.id).parked_pr?.number ?? null);
      await settled();
      unavailable = false;
      tick();
      await settled();
      seen.push(group());
      stop();
      store.stopEvents();
    }
    return seen;
  })();
  expect(groups).toEqual(['needs', 'needs', 8, 'done', 'needs', 'needs', 8, 'done']);
});

test('parked reads keep their three-second gap while Git is held', async () => {
  const starts = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const sid = 'busy';
    let now = 50_000;
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    const starts: number[] = [];
    const timers = new Map<number, { at: number; fn: () => void }>();
    let timer = 0;
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) { await held; return { tasks: [] }; }
      if (!path.includes('/tasks?')) return [];
      starts.push(now);
      return [{ id: 'pr', sandbox_id: sid, status: 'parked', parked_needs_you: true }];
    } }, { clock: { now: () => now, setInterval: () => 1, clearInterval() {},
      setTimeout(fn: () => void, ms: number) { timers.set(++timer, { fn, at: now + ms }); return timer; },
      clearTimeout(id: number) { timers.delete(id); },
    } });
    const settled = () => new Promise<void>(resolve => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    await store.loadTasks(sid);
    starts.length = 0;
    const stop = store.watchPulls(sid);
    await settled();
    for (const at of [53_000, 53_100, 53_200, 53_300]) {
      now = at;
      store.handleEvent({ type: 'pulls.updated', sandbox_id: sid });
      await settled();
    }
    now = 56_000;
    for (const [id, job] of [...timers]) if (job.at <= now) { timers.delete(id); job.fn(); }
    await settled();
    stop();
    release();
    store.stopEvents();
    return starts;
  })();
  expect(starts).toEqual([50_000, 53_000, 56_000]);
});

test('a replacement list tells parked task views about changed rows once', async () => {
  const notifications = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    let needs = false;
    const row = { id: 'p', sandbox_id: 's', status: 'parked' };
    const store = createStore({ get: async () => [{ ...row, parked_needs_you: needs }] });
    await store.loadTasks('s');
    const seen: boolean[] = [];
    const off = store.on('task', (t: { parked_needs_you: boolean }) => seen.push(t.parked_needs_you));
    needs = true;
    await store.loadTasks('s');
    await store.loadTasks('s');
    off();
    store.stopEvents();
    return seen;
  })();
  expect(notifications).toEqual([true]);
});

test('verified recovery supersedes an interim fallback from a held Git read', async () => {
  const result = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const sid = 'race';
    const row = { id: 'p', sandbox_id: sid, status: 'parked', activity: 'done', parked_needs_you: false };
    let gitReady!: () => void, summaryReady!: () => void;
    const git = new Promise<void>(resolve => { gitReady = resolve; });
    const summary = new Promise<void>(resolve => { summaryReady = resolve; });
    const settled = () => new Promise<void>(resolve => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    let reads = 0;
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) {
        await git;
        return { tasks: [{ task_id: row.id, pr: { number: 8, state: 'open', checks: 'success' } }] };
      }
      if (!path.includes('/tasks?')) return [];
      reads++;
      if (reads === 1) return [{ ...row, parked_pr: { number: 7, open: false } }];
      if (reads === 2) throw new Error('verification unavailable');
      await summary;
      return [{ ...row, parked_pr: { number: 8, open: true } }];
    } }, { pullGapMs: 0 });
    await store.loadTasks(sid);
    const stop = store.watchPulls(sid);
    await settled();
    store.handleEvent({ type: 'pulls.updated', sandbox_id: sid });
    await settled();
    gitReady();
    await settled();
    const fallback = store.findTask(row.id).parked_needs_you;
    summaryReady();
    await settled();
    const verified = store.findTask(row.id);
    stop();
    store.stopEvents();
    return [fallback, verified.parked_needs_you, verified.parked_pr.number];
  })();
  expect(result).toEqual([true, false, 8]);
});

test('a parked lifecycle event preserves a known open PR until its status is verified again', async () => {
  const seen = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const sid = 'unverified-event';
    const task = { id: 'p', sandbox_id: sid, status: 'parked', activity: 'done' };
    const verified = { ...task, parked_needs_you: true, parked_pr: { number: 8, open: true } };
    const store = createStore({ get: async (path: string) => path.includes('/tasks?') ? [verified] : { tasks: [] } });
    await store.loadTasks(sid);
    store.upsertTask({ ...task, title: 'Renamed' });
    const interim = store.findTask(task.id);
    verified.parked_needs_you = false;
    await store.loadTasks(sid);
    const current = store.findTask(task.id);
    store.stopEvents();
    return [interim.parked_needs_you ?? null, interim.parked_pr?.number ?? null, current.parked_needs_you];
  })();
  expect(seen).toEqual([true, 8, false]);
});

test('entering Parked from Running verifies an open PR even with a green Git chip', async () => {
  const result = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const task = { id: 'p', sandbox_id: 's', status: 'running', activity: 'done' };
    let row = task;
    let reads = 0;
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) return { tasks: [{ task_id: task.id, pr: { number: 8, state: 'open', checks: 'success' } }] };
      if (!path.includes('/tasks?')) return [];
      if (++reads > 1) await held;
      return [{ ...row, parked_needs_you: false, parked_pr: { number: 8, open: true } }];
    } }, { pullGapMs: 0 });
    await store.loadTasks('s');
    const git = new Promise<void>(resolve => { const off = store.on('pulls', () => { off(); resolve(); }); });
    const stop = store.watchPulls('s');
    await git;
    row = { ...task, status: 'parked' };
    store.upsertTask(row);
    const interim = store.findTask(task.id).parked_needs_you ?? null;
    release();
    await new Promise<void>(resolve => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    const confirmed = store.findTask(task.id).parked_needs_you ?? null;
    stop();
    store.stopEvents();
    return [interim, confirmed, reads];
  })();
  expect(result).toEqual([true, false, 2]);
});

test('a held list reconciles parked resumes, same-second Undo, and irreversible removal', async () => {
  const observed = await (async () => {
    const storeUrl = '/assets/store.js', actionsUrl = '/assets/actions.js';
    const { createStore } = await import(storeUrl);
    const { archiveTask, archiveAll } = await import(actionsUrl);
    const results = [];
    for (const action of ['resume', 'archive', 'undo', 'single-restored', 'bulk-restored', 'delete']) {
      const original = { id: 'p', number: 1, sandbox_id: 's', status: 'parked', activity: 'done', archived: false, updated_at: '2026-11-20T04:52:00Z' };
      let latest = original;
      let reads = 0;
      let release!: () => void;
      const held = new Promise<void>(resolve => { release = resolve; });
      let deleted = false;
      const api = { get: async () => {
        const snapshot = latest;
        if (++reads === 2) await held;
        return snapshot.archived || deleted && reads > 2 ? [] : [snapshot];
      }, post: async () => original };
      const store = createStore(api);
      const ctx = { api, store, route: () => null };
      await store.loadTasks('s');
      const read = store.loadTasks('s');
      if (action === 'resume') {
        latest = { ...original, status: 'running' };
        store.upsertTask(latest);
      } else if (action === 'archive' || action === 'undo') {
        latest = { ...original, archived: true };
        store.upsertTask(latest);
        if (action === 'undo') latest = original; // A restore commits before the browser receives its SSE.
      } else if (action === 'single-restored') {
        await archiveTask(ctx, original); // POST rereads an already restored task.
      } else if (action === 'bulk-restored') {
        await archiveAll(ctx, [original], 'task');
      } else {
        deleted = true;
        store.removeTask(original.id);
        store.upsertTask(original); // A delayed response from before permanent deletion.
      }
      const interim = store.findTask(original.id)?.status ?? null;
      release();
      await read;
      results.push([interim, store.findTask(original.id)?.status ?? null, reads <= 3]);
      store.stopEvents();
    }
    return results;
  })();
  expect(observed).toEqual([
    ['running', 'running', true], [null, null, true], [null, 'parked', true],
    ['parked', 'parked', true], ['parked', 'parked', true], [null, null, true],
  ]);
});

test('a cold parked snapshot cannot undo a resume and a parked watch preserves an unrelated live update', async () => {
  const seen = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const parked = { sandbox_id: 's', id: 'p', status: 'parked' };
    const live = { sandbox_id: 's', id: 'r', status: 'running', title: 'Before' };
    let rows = [parked, live];
    let release!: () => void;
    let held = new Promise<void>(resolve => { release = resolve; });
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) return { tasks: [] };
      const snapshot = rows;
      await held;
      return snapshot;
    } });
    const cold = store.loadTasks('s');
    rows = [{ ...parked, status: 'running' }, live];
    store.upsertTask(rows[0]);
    release();
    await cold;
    const resumed = store.findTask('p').status;
    rows = [parked, live];
    await store.loadTasks('s');
    held = new Promise<void>(resolve => { release = resolve; });
    const stop = store.watchPulls('s');
    store.upsertTask({ ...live, title: 'After' });
    const completed = new Promise<void>(resolve => { const off = store.on('tasks', () => { off(); resolve(); }); });
    release();
    await completed;
    stop();
    store.stopEvents();
    return [resumed, store.findTask('r').title];
  })();
  expect(seen).toEqual(['running', 'After']);
});

test('a newer failed watch keeps an open PR unverified after an older list succeeds', async () => {
  for (const failureFirst of [false, true]) {
    const result = await (async (failureFirst) => {
      const url = '/assets/store.js';
      const { createStore } = await import(url);
      const parked = { sandbox_id: 's', id: 'p', status: 'parked', parked_needs_you: false, parked_pr: { number: 42, open: true } };
      let release!: () => void, fail!: (error: Error) => void;
      const older = new Promise<void>(resolve => { release = resolve; });
      const newer = new Promise<void>((_, reject) => { fail = reject; });
      let reads = 0;
      const store = createStore({ get: async (path: string) => {
        if (path.endsWith('/git')) return { tasks: [] };
        if (++reads === 2) await older;
        else if (reads === 3) await newer;
        return [{ ...parked }];
      } });
      await store.loadTasks('s');
      const explicit = store.loadTasks('s');
      const stop = store.watchPulls('s');
      if (!failureFirst) { release(); await explicit; }
      fail(new Error('verification unavailable'));
      await new Promise<void>(resolve => {
        const channel = new MessageChannel();
        channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
        channel.port2.postMessage(null);
      });
      if (failureFirst) { release(); await explicit; }
      stop();
      return store.findTask('p').parked_needs_you;
    })(failureFirst);
    expect(result).toBe(true);
  }
});

test('a task-list confirmation keeps a live sibling update received during its second read', async () => {
  const result = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    let parked = { sandbox_id: 's', id: 'p', status: 'parked' };
    const live = { sandbox_id: 's', id: 'r', status: 'running', title: 'Before' };
    let first!: () => void, second!: () => void, started!: () => void;
    const initial = new Promise<void>(resolve => { first = resolve; });
    const confirm = new Promise<void>(resolve => { second = resolve; });
    const confirming = new Promise<void>(resolve => { started = resolve; });
    let calls = 0;
    const store = createStore({ get: async () => {
      const rows = [parked, live];
      if (++calls === 2) await initial;
      else if (calls === 3) { started(); await confirm; }
      return rows;
    } });
    await store.loadTasks('s');
    const read = store.loadTasks('s');
    parked = { ...parked, status: 'running' };
    store.upsertTask(parked);
    first();
    await confirming;
    store.upsertTask({ ...live, title: 'After' });
    second();
    await read;
    return [store.findTask('p').status, store.findTask('r').title, calls];
  })();
  expect(result).toEqual(['running', 'After', 3]);
});

test('a successful archive confirmation outranks a concurrent list that began before Undo', async () => {
  const results = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const seen = [];
    for (const order of ['list-first', 'confirm-first', 'confirm-fails']) {
      const original = { sandbox_id: 's', id: 'p', status: 'parked', archived: false };
      const restored = { ...original, status: 'closed' };
      let row = original;
      const release: (() => void)[] = [];
      let started!: () => void;
      const confirmation = new Promise<void>(resolve => { started = resolve; });
      let calls = 0;
      const store = createStore({ get: async () => {
        const snapshot = row.archived ? [] : [row];
        const n = ++calls;
        if (n > 1) {
          if (n === 4) started();
          await new Promise<void>(resolve => { release[n] = resolve; });
        }
        if (n === 4 && order === 'confirm-fails') throw new Error('confirmation failed');
        return snapshot;
      } });
      await store.loadTasks('s');
      const first = store.loadTasks('s');
      row = { ...restored, archived: true };
      store.upsertTask(row);
      const concurrent = store.loadTasks('s');
      row = restored;
      release[2]();
      await confirmation;
      if (order === 'confirm-first') { release[4](); await first; release[3](); }
      else { release[3](); await concurrent; release[4](); }
      await Promise.all([first, concurrent]);
      seen.push(store.findTask('p')?.status ?? null, calls);
    }
    return seen;
  })();
  expect(results).toEqual(['closed', 4, 'closed', 4, null, 4]);
});

test('a cold parked rename retains an open PR from the first list when confirmation fails', async () => {
  const seen = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const task = { sandbox_id: 's', id: 'p', status: 'parked', activity: 'done' };
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    let calls = 0;
    const store = createStore({ get: async () => {
      if (++calls > 1) throw new Error('confirmation unavailable');
      await held;
      return [{ ...task, parked_needs_you: true, parked_pr: { number: 42, open: true } }];
    } });
    const read = store.loadTasks('s');
    store.upsertTask({ ...task, title: 'Renamed' });
    release();
    await read;
    const row = store.findTask('p');
    return [row.title, row.parked_needs_you ?? null, row.parked_pr?.number ?? null];
  })();
  expect(seen).toEqual(['Renamed', true, 42]);
});

test('a cold list remembers a PR change until it learns whether parked rows need verification', async () => {
  const result = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const seen = [];
    const turn = () => new Promise<void>(resolve => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    for (const status of ['parked', 'running']) {
      let release!: () => void, verify!: () => void;
      const first = new Promise<void>(resolve => { release = resolve; });
      const second = new Promise<void>(resolve => { verify = resolve; });
      let calls = 0, red = false;
      const store = createStore({ get: async (path: string) => {
        if (path.endsWith('/git')) return { tasks: [{ task_id: 'p', pr: { number: 42, state: 'open', checks: red ? 'failure' : 'success' } }] };
        const row = { id: 'p', sandbox_id: 's', status, parked_needs_you: red, parked_pr: { number: 42, open: true } };
        await (++calls === 1 ? first : second);
        return [row];
      } }, { pullGapMs: 0 });
      const stop = store.watchPulls('s');
      const list = store.loadTasks('s');
      await turn();
      red = true;
      store.handleEvent({ type: 'pulls.updated', sandbox_id: 's' });
      await turn();
      release();
      await list;
      const waiting = store.findTask('p').parked_needs_you;
      verify();
      await turn();
      seen.push([waiting, store.findTask('p').parked_needs_you, calls]);
      stop();
      store.stopEvents();
    }
    return seen;
  })();
  expect(result).toEqual([[true, true, 2], [false, false, 1]]);
});

test('replaying a parked rename preserves a replacement PR discovered while the watch was held', async () => {
  const result = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const base = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done' };
    let gitReady!: () => void, firstReady!: () => void, nextReady!: () => void;
    const git = new Promise<void>(resolve => { gitReady = resolve; });
    const first = new Promise<void>(resolve => { firstReady = resolve; });
    const next = new Promise<void>(resolve => { nextReady = resolve; });
    const turn = () => new Promise<void>(resolve => {
      const channel = new MessageChannel();
      channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
      channel.port2.postMessage(null);
    });
    let calls = 0;
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) {
        await git;
        return { tasks: [{ task_id: 'p', pr: { number: 8, state: 'open', checks: 'success' } }] };
      }
      if (++calls === 2) await first; else if (calls === 3) await next;
      return [{ ...base, parked_pr: { number: 7, open: false }, parked_needs_you: false }];
    } }, { pullGapMs: 0 });
    await store.loadTasks('s');
    const stop = store.watchPulls('s');
    store.upsertTask({ ...base, title: 'Renamed' });
    gitReady();
    await turn();
    const row = () => { const t = store.findTask('p'); return [t.title, t.parked_needs_you ?? null, t.parked_pr?.number ?? null]; };
    const before = row();
    firstReady();
    await turn();
    const during = row();
    nextReady();
    await turn();
    stop();
    return [before, during, calls];
  })();
  expect(result).toEqual([['Renamed', true, 8], ['Renamed', true, 8], 3]);
});

test('an Undo received during archive confirmation survives a competing empty list in both orders', async () => {
  const results = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const seen = [];
    for (const finish of [[3, 4], [4, 3]]) {
      let row = { sandbox_id: 's', id: 'p', status: 'parked', archived: false };
      const release: (() => void)[] = [];
      let started!: () => void;
      const confirm = new Promise<void>(resolve => { started = resolve; });
      let calls = 0;
      const store = createStore({ get: async () => {
        const snapshot = row.archived ? [] : [row];
        const n = ++calls;
        if (n === 3) started();
        if (n > 1 && n <= 4) await new Promise<void>(resolve => { release[n] = resolve; });
        return snapshot;
      } });
      await store.loadTasks('s');
      const first = store.loadTasks('s');
      row = { ...row, status: 'closed', archived: true };
      store.upsertTask(row);
      release[2]();
      await confirm;
      const competing = store.loadTasks('s');
      row = { ...row, archived: false };
      store.upsertTask(row);
      for (const n of finish) {
        release[n]();
        await (n === 3 ? first : competing);
      }
      seen.push(store.findTask('p')?.status ?? null);
    }
    return seen;
  })();
  expect(results).toEqual(['closed', 'closed']);
});

test('an open replacement discovered after a failed watch updates an already waiting parked row', async () => {
  const result = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    let reads = 0, release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    const row = { id: 'p', sandbox_id: 's', status: 'parked', parked_needs_you: false, parked_pr: { number: 7, open: true } };
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) {
        await held;
        return { tasks: [{ task_id: 'p', pr: { number: 8, state: 'open', checks: 'success' } }] };
      }
      if (++reads === 1) return [row];
      throw new Error('verification unavailable');
    } });
    await store.loadTasks('s');
    const fallback = new Promise<void>(resolve => { const off = store.on('task', () => { off(); resolve(); }); });
    const git = new Promise<void>(resolve => { const off = store.on('pulls', () => { off(); resolve(); }); });
    const stop = store.watchPulls('s');
    await fallback;
    const first = store.findTask('p').parked_pr.number;
    release();
    await git;
    const latest = store.findTask('p');
    stop();
    return [first, latest.parked_needs_you, latest.parked_pr.number, reads];
  })();
  expect(result).toEqual([7, true, 8, 2]);
});

test('a parked rename preserves a verified Needs you without a PR until a healthy list arrives', async () => {
  const seen = await (async () => {
    const url = '/assets/store.js', statusUrl = '/assets/status.js';
    const { createStore } = await import(url);
    const { taskInfo } = await import(statusUrl);
    const results = [];
    for (const cold of [true, false]) {
      let release!: () => void;
      const held = new Promise<void>(resolve => { release = resolve; });
      let calls = 0;
      const raw = { sandbox_id: 's', id: 'p', status: 'parked', activity: 'done', title: 'Renamed' };
      const store = createStore({ get: async (path: string) => {
        if (path.endsWith('/git')) return { tasks: [] };
        if (++calls === 1) {
          if (cold) await held;
          return [{ ...raw, title: 'Before', parked_needs_you: true }];
        }
        if (calls === 2) throw new Error('verifier unavailable');
        return [{ ...raw, parked_needs_you: false }];
      } });
      const first = store.loadTasks('s');
      if (!cold) await first;
      store.upsertTask(raw);
      release();
      await first;
      let stop;
      if (!cold) {
        stop = store.watchPulls('s');
        await new Promise<void>(resolve => {
          const channel = new MessageChannel();
          channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
          channel.port2.postMessage(null);
        });
      }
      const pending = store.findTask('p');
      await store.loadTasks('s');
      results.push([pending.title, taskInfo(pending).group, taskInfo(store.findTask('p')).group]);
      stop?.();
      store.stopEvents();
    }
    return results;
  })();
  expect(seen).toEqual([['Renamed', 'needs', 'done'], ['Renamed', 'needs', 'done']]);
});

test('an older healthy detail cannot clear an unchanged Needs you after a newer parked watch fails', async () => {
  const facts = await (async () => {
    const url = '/assets/store.js';
    const { createStore } = await import(url);
    const task = { id: 'p', sandbox_id: 's', status: 'parked', parked_pr: { number: 42, open: true }, parked_needs_you: true };
    let reads = 0;
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) return { tasks: [] };
      if (++reads > 1) throw new Error('verification unavailable');
      return [task];
    } });
    await store.loadTasks('s');
    const older = store.beginParkedDetail();
    await store.loadTasks('s', true);
    const accepted = older({ ...task, parked_needs_you: false });
    return [accepted.parked_needs_you, store.findTask('p').parked_needs_you];
  })();
  expect(facts).toEqual([true, true]);
});

test('a parked detail and a person’s decision keep their order across a held list and rename', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const initial = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: false };
    let hold = false;
    const held = Promise.withResolvers<void>();
    const store = createStore({ get: async () => {
      if (hold) await held.promise;
      return [initial];
    } });
    await store.loadTasks('s');
    hold = true;
    const list = store.loadTasks('s', true);
    const rename = { ...initial, title: 'Renamed', parked_needs_you: true };
    store.upsertTask(rename);
    store.beginParkedDetail()({ ...rename, parked_needs_you: false });
    held.resolve();
    await list;
    const recovered = store.findTask('p');
    const older = store.beginParkedDetail();
    store.upsertTask({ ...rename, needs_you: { action: 'Choose a version' } });
    const accepted = older(initial);
    return [recovered.title, recovered.parked_needs_you, accepted.needs_you?.action, store.findTask('p').needs_you?.action];
  })();
  expect(seen).toEqual(['Renamed', false, 'Choose a version', 'Choose a version']);
});

test('a parked detail without a verified group preserves Needs you until verification succeeds', async () => {
  const groups = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const row = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done' };
    const store = createStore({ get: async () => [{ ...row, parked_needs_you: true }] });
    await store.loadTasks('s');
    const partial = store.beginParkedDetail()(row);
    const waiting = store.findTask('p').parked_needs_you;
    store.beginParkedDetail()({ ...row, parked_needs_you: false });
    return [partial.parked_needs_you ?? null, waiting ?? null, store.findTask('p').parked_needs_you];
  })();
  expect(groups).toEqual([true, true, false]);
});

test('a held Done list preserves later parked evidence when verification is unavailable', async () => {
  const states = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    const row = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: true };
    for (const [partial, discoverPr] of [[false, false], [true, false], [false, true], [true, true]]) {
      const gate = Promise.withResolvers<void>();
      let reads = 0;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [row];
        if (reads === 2) { await gate.promise; return [{ ...row, parked_needs_you: false, parked_pr: discoverPr ? { number: 42, open: true } : undefined }]; }
        throw new Error('verification unavailable');
      } });
      await store.loadTasks('s');
      const stale = store.loadTasks('s', partial);
      if (discoverPr) store.upsertTask({ ...row, title: 'Renamed' });
      store.beginParkedDetail()({ ...row, parked_needs_you: partial ? undefined : true });
      if (!partial) await store.loadTasks('s', true);
      gate.resolve();
      await stale;
      const latest = store.findTask('p');
      results.push([latest.parked_needs_you, latest.parked_pr?.number ?? null]);
    }
    return results;
  })();
  expect(states).toEqual([[true, null], [true, null], [true, 42], [true, 42]]);
});

test('an older parked update stays conservative after the watch and list confirmation both fail', async () => {
  const states = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const row = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: false, parked_pr: { number: 42, open: true } };
    const gate = Promise.withResolvers<void>();
    let reads = 0;
    const store = createStore({ get: async () => {
      if (++reads === 1) return [row];
      if (reads === 2) { await gate.promise; return [row]; }
      throw new Error('verification unavailable');
    } });
    await store.loadTasks('s');
    const heldList = store.loadTasks('s');
    store.upsertTask({ ...row, title: 'Renamed before the watch' });
    await store.loadTasks('s', true);
    const before = store.findTask('p').parked_needs_you;
    gate.resolve();
    await heldList;
    const after = store.findTask('p');
    return [before, after.parked_needs_you, after.title, reads];
  })();
  expect(states).toEqual([true, true, 'Renamed before the watch', 4]);
});

test('a newer failed watch keeps an open PR discovered by the terminal under Needs you', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const parked = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: false };
    let reads = 0;
    const store = createStore({ get: async () => {
      if (++reads > 1) throw new Error('status unavailable');
      return [parked];
    } });
    await store.loadTasks('s');
    const detail = store.beginParkedDetail();
    await store.loadTasks('s', true);
    const accepted = detail({ ...parked, parked_pr: { number: 42, open: true } });
    const row = store.findTask('p');
    return [accepted.parked_needs_you, row.parked_needs_you, row.parked_pr?.number];
  })();
  expect(seen).toEqual([true, true, 42]);
});

test('a held detail can identify an open PR after a newer parked rename fails verification', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const initial = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: false };
    let reads = 0;
    const store = createStore({ get: async () => {
      if (++reads > 1) throw new Error('watch unavailable');
      return [initial];
    } });
    await store.loadTasks('s');
    const held = store.beginParkedDetail();
    store.upsertTask({ ...initial, title: 'Renamed', parked_needs_you: undefined, needs_you: { action: 'Choose a version' } });
    await store.loadTasks('s', true);
    const older = { ...initial, parked_pr: { number: 42, open: true }, parked_needs_you: true };
    const accepted = held(older);
    const row = store.findTask('p');
    const beforeHealthy = store.beginParkedDetail();
    store.upsertTask({ ...initial, title: 'Verified' });
    const healthy = beforeHealthy(older);
    return [row.title, row.needs_you?.action, row.parked_needs_you ?? null, row.parked_pr?.number ?? null,
      accepted.parked_needs_you ?? null, accepted.parked_pr?.number ?? null, healthy.parked_needs_you, healthy.parked_pr?.number ?? null];
  })();
  expect(seen).toEqual(['Renamed', 'Choose a version', true, 42, true, 42, false, null]);
});

test('parked verification preserves the observed replacement PR while the Git chip keeps its own identity', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const parked = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: false };
    const results = [];
    for (const gitFirst of [true, false]) {
      let reads = 0;
      const store = createStore({ get: async (path: string) => {
        if (path.endsWith('/git')) return { tasks: [{ task_id: 'p', pr: { number: 41, state: 'open', checks: 'success' } }] };
        if (++reads > 1) throw new Error('verification unavailable');
        return [parked];
      } });
      await store.loadTasks('s');
      const overview = new Promise<void>(resolve => { const off = store.on('pulls', () => { off(); resolve(); }); });
      let detail = gitFirst ? undefined : store.beginParkedDetail();
      const stop = store.watchPulls('s');
      await overview;
      detail ??= store.beginParkedDetail();
      await store.loadTasks('s', true);
      const observed = detail({ ...parked, parked_pr: { number: 42, open: true } });
      const row = store.findTask('p');
      results.push([row.parked_needs_you, observed.parked_pr?.number, row.parked_pr?.number, store.pullsOf('s').get('p').number]);
      stop();
    }
    return results;
  })();
  expect(seen).toEqual([[true, 42, 42, 41], [true, 41, 41, 41]]);
});

test('a failed watch cannot reopen a PR that a newer parked list verified closed', async () => {
  const states = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const row = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: false };
    const seen = [];
    for (const rename of [false, true]) {
      let calls = 0;
      const store = createStore({ get: async () => {
        if (++calls === 1) return [row];
        if (calls === 2) return [{ ...row, parked_pr: { number: 42, open: false } }];
        throw new Error('live verification unavailable');
      } });
      await store.loadTasks('s');
      const older = store.beginParkedDetail();
      await store.loadTasks('s', true);
      if (rename) store.upsertTask({ ...row, title: 'Renamed', parked_needs_you: undefined });
      await store.loadTasks('s', true);
      const facts = older({ ...row, parked_needs_you: true, parked_pr: { number: 42, open: true } });
      const current = store.findTask('p');
      seen.push([facts.parked_needs_you ?? false, Boolean(facts.parked_pr?.open), current.parked_needs_you ?? false, Boolean(current.parked_pr?.open)]);
    }
    return seen;
  })();
  expect(states).toEqual([[false, false, false, false], [false, false, false, false]]);
});

test('parked verification keeps a confirmed closure through old list fallback and concurrent rename replay', async () => {
  const seen = await (async () => {
    const storeModule = '/assets/store.js', statusModule = '/assets/status.js';
    const { createStore } = await import(storeModule);
    const { taskInfo } = await import(statusModule);
    const results = [];
    for (const olderList of [true, false]) {
      const initial = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: false };
      const open = { ...initial, parked_needs_you: true, parked_pr: { number: 42, open: true } };
      const closed = { ...initial, parked_pr: { number: 42, open: false } };
      const gate = Promise.withResolvers<void>();
      let reads = 0;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [initial];
        if (reads === 2) { await gate.promise; return [olderList ? open : closed]; }
        throw new Error('watch unavailable');
      } });
      await store.loadTasks('s');
      const detail = olderList ? undefined : store.beginParkedDetail();
      const list = store.loadTasks('s', true);
      if (olderList) store.beginParkedDetail()(closed);
      else {
        store.upsertTask({ ...initial, title: 'Renamed', parked_needs_you: undefined });
        gate.resolve();
        await list;
      }
      await store.loadTasks('s', true);
      if (olderList) { gate.resolve(); await list; }
      else detail(open);
      const row = store.findTask('p');
      results.push([taskInfo(row, null, store.pullForStatus(row)).group, row.parked_pr?.number, row.parked_pr?.open]);
    }
    return results;
  })();
  expect(seen).toEqual([['done', 42, false], ['done', 42, false]]);
});

test('a verified closure clears the open PR inherited by an overlapping parked rename', async () => {
  const seen = await (async () => {
    const storeModule = '/assets/store.js', statusModule = '/assets/status.js';
    const { createStore } = await import(storeModule);
    const { taskInfo } = await import(statusModule);
    const results = [];
    for (const source of ['detail', 'list']) {
      for (const owner of [false, true]) {
        const base = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done' };
        const open = { ...base, parked_needs_you: true, parked_pr: { number: 42, open: true } };
        const closed = { ...base, parked_needs_you: false, parked_pr: { number: 42, open: false } };
        const held = Promise.withResolvers<void>();
        let reads = 0;
        const store = createStore({ get: async () => {
          if (++reads === 1) return [open];
          await held.promise;
          return [closed];
        } });
        await store.loadTasks('s');
        const detail = source === 'detail' ? store.beginParkedDetail() : null;
        const list = detail ? null : store.loadTasks('s', true);
        store.upsertTask({ ...base, title: 'Renamed', needs_you: owner ? { action: 'Choose a version' } : null });
        held.resolve();
        if (detail) detail(closed);
        else await list;
        const row = store.findTask('p');
        results.push([row.title, row.parked_pr?.open, taskInfo(row).group, row.needs_you?.action ?? null]);
      }
    }
    return results;
  })();
  const pair = [['Renamed', false, 'done', null], ['Renamed', false, 'needs', 'Choose a version']];
  expect(seen).toEqual([...pair, ...pair]);
});

test('a failed watch keeps a verified closure ahead of its older failing Git chip', async () => {
  const seen = await (async () => {
    const storeModule = '/assets/store.js', statusModule = '/assets/status.js';
    const { createStore } = await import(storeModule);
    const { taskInfo } = await import(statusModule);
    const base = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done' };
    const open = { ...base, parked_needs_you: true, parked_pr: { number: 42, open: true } };
    let unavailable = false;
    const store = createStore({ get: async (path: string) => {
      if (path.endsWith('/git')) return { tasks: [{ task_id: 'p', pr: { number: 42, state: 'open', checks: 'failure' } }] };
      if (unavailable) throw new Error('watch unavailable');
      return [open];
    } });
    await store.loadTasks('s');
    const git = Promise.withResolvers<void>();
    store.on('pulls', () => git.resolve());
    const stop = store.watchPulls('s');
    await git.promise;
    store.beginParkedDetail()({ ...base, parked_needs_you: false, parked_pr: { number: 42, open: false } });
    unavailable = true;
    await store.loadTasks('s', true);
    const row = store.findTask('p');
    stop();
    return [row.parked_pr.open, taskInfo(row, null, store.pullForStatus(row)).group, store.pullsOf('s').get('p').checks];
  })();
  expect(seen).toEqual([false, 'done', 'failure']);
});

test('an identical parked list verifies the mounted terminal before a held failing Git overview returns', async () => {
  const seen = await (async () => {
    const storeModule = '/assets/store.js', statusModule = '/assets/status.js';
    const { createStore } = await import(storeModule);
    const { taskInfo } = await import(statusModule);
    const healthy = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done',
      parked_needs_you: false, parked_pr: { number: 42, open: true } };
    const gitStarted = Promise.withResolvers<void>(), gitRelease = Promise.withResolvers<void>(), gitFinished = Promise.withResolvers<void>();
    const store = createStore({ get: async (path: string) => {
      if (!path.endsWith('/git')) return [structuredClone(healthy)];
      gitStarted.resolve();
      await gitRelease.promise;
      return { tasks: [{ task_id: 'p', pr: { number: 42, state: 'open', checks: 'failure' } }] };
    } });
    await store.loadTasks('s');
    const current = store.beginParkedDetail()(structuredClone(healthy), healthy);
    store.on('pulls', () => gitFinished.resolve());
    const stop = store.watchPulls('s');
    await gitStarted.promise;
    await store.loadTasks('s', true);
    gitRelease.resolve();
    await gitFinished.promise;
    const group = (row: typeof healthy) => taskInfo(row, null, store.pullForStatus(row)).group;
    stop();
    return [group(current), group(store.findTask('p')), store.pullsOf('s').get('p').checks];
  })();
  expect(seen).toEqual(['done', 'done', 'failure']);
});

test('a failed parked watch and a merged Git overview agree in both reply orders', async () => {
  const seen = await (async () => {
    const storeModule = '/assets/store.js', statusModule = '/assets/status.js';
    const { createStore } = await import(storeModule);
    const { taskInfo } = await import(statusModule);
    const results = [];
    for (const owner of [false, true]) {
      for (const listFirst of [true, false]) {
        const healthy = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', parked_needs_you: false,
          parked_pr: { number: 42, open: true }, needs_you: owner ? { action: 'Choose a version' } : null };
        const listGate = Promise.withResolvers<void>(), gitGate = Promise.withResolvers<void>();
        const gitStarted = Promise.withResolvers<void>(), gitSeen = Promise.withResolvers<void>();
        const fallbackSeen = Promise.withResolvers<void>();
        let reads = 0;
        const store = createStore({ get: async (path: string) => {
          if (path.endsWith('/git')) {
            gitStarted.resolve();
            await gitGate.promise;
            return { tasks: [{ task_id: 'p', pr: { number: 42, state: 'merged', checks: 'success' } }] };
          }
          if (++reads === 1) return [structuredClone(healthy)];
          await listGate.promise;
          throw new Error('watch unavailable');
        } });
        await store.loadTasks('s');
        store.beginParkedDetail()(structuredClone(healthy), healthy);
        store.on('pulls', () => gitSeen.resolve());
        store.on('task', () => fallbackSeen.resolve());
        const stop = store.watchPulls('s');
        await gitStarted.promise;
        if (listFirst) {
          listGate.resolve(); await fallbackSeen.promise;
          gitGate.resolve(); await gitSeen.promise;
        } else {
          gitGate.resolve(); await gitSeen.promise;
          listGate.resolve(); await fallbackSeen.promise;
        }
        const row = store.findTask('p');
        results.push([taskInfo(row, null, store.pullForStatus(row)).group, row.parked_pr.open,
          store.pullsOf('s').get('p').state, row.needs_you?.action ?? null]);
        stop();
      }
    }
    return results;
  })();
  expect(seen).toEqual([['done', false, 'merged', null], ['done', false, 'merged', null],
    ['needs', false, 'merged', 'Choose a version'], ['needs', false, 'merged', 'Choose a version']]);
});

test('a parked detail respects a later resume or removal and supersedes a held pre-park list', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const live = { id: 'p', sandbox_id: 's', status: 'running', activity: 'done' };
    const parked = { ...live, status: 'parked', parked_needs_you: true };
    const results = [];
    for (const event of ['resume', 'remove', 'old-list']) {
      const gate = Promise.withResolvers<void>();
      let reads = 0;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [event === 'old-list' ? live : parked];
        await gate.promise;
        return [live];
      } });
      await store.loadTasks('s');
      const stale = store.loadTasks('s', true);
      const publish = store.beginParkedDetail();
      if (event === 'resume') store.upsertTask(live);
      if (event === 'remove') store.removeTask('p');
      publish(parked);
      gate.resolve();
      await stale;
      const row = store.findTask('p');
      results.push([row?.status ?? null, row?.parked_needs_you ?? null]);
    }
    return results;
  })();
  expect(seen).toEqual([['running', null], [null, null], ['parked', true]]);
});

test('a failed watch protects a newly discovered park when another parked task already used the watch', async () => {
  const groups = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const live = { id: 'p', sandbox_id: 's', status: 'running', activity: 'done' };
    const parked = { ...live, status: 'parked', parked_needs_you: false, parked_pr: { number: 42, open: true } };
    const peer = { ...parked, id: 'peer' };
    const seen = [];
    for (const competingList of [false, true]) {
      let fail = false, hold = false;
      const gate = Promise.withResolvers<void>();
      const store = createStore({ get: async () => {
        if (fail) throw new Error('status unavailable');
        if (hold) await gate.promise;
        return [live, peer];
      } });
      await store.loadTasks('s');
      hold = true;
      const competing = competingList ? store.loadTasks('s') : Promise.resolve();
      const olderDetail = store.beginParkedDetail();
      fail = true;
      await store.loadTasks('s', true);
      gate.resolve();
      await competing;
      const conservative = olderDetail(parked);
      const waiting = store.findTask('p');
      const verified = store.beginParkedDetail()(parked);
      seen.push([conservative.parked_needs_you, waiting.parked_needs_you, waiting.parked_pr?.number, verified.parked_needs_you]);
    }
    return seen;
  })();
  expect(groups).toEqual([[true, true, 42, false], [true, true, 42, false]]);
});

test('an older empty list cannot drop a missed park or resume that detail has published', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const [status, listFirst, removal] of [
      ['parked', true, 'none'], ['parked', false, 'none'], ['running', true, 'none'], ['running', false, 'none'],
      ['parked', true, 'archive'], ['parked', true, 'delete'], ['parked', true, 'newer list'], ['parked', true, 'still parked'], ['parked', false, 'still parked'],
    ] as const) {
      const before = { id: 'p', sandbox_id: 's', status: status === 'parked' && removal !== 'still parked' ? 'running' : 'parked', title: 'Before' };
      const held = Promise.withResolvers<void>();
      let reads = 0;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [before];
        await held.promise;
        return [];
      } });
      await store.loadTasks('s');
      const stale = store.loadTasks('s', true);
      const publish = store.beginParkedDetail(before);
      const detail = { ...before, status, title: 'After', account_id: 'second', request: 'private' };
      if (!listFirst) publish(detail);
      held.resolve();
      await stale;
      if (removal === 'archive') store.upsertTask({ ...before, archived: true });
      if (removal === 'delete') store.removeTask('p');
      if (removal === 'newer list') await store.loadTasks('s');
      if (listFirst) publish(detail);
      const row = store.findTask('p');
      results.push([row?.status ?? null, row?.title ?? null, row?.account_id ?? null, Object.hasOwn(row ?? {}, 'request')]);
    }
    return results;
  })();
  const park = ['parked', 'After', 'second', false], resume = ['running', 'After', 'second', false];
  const removed = [null, null, null, false];
  expect(seen).toEqual([park, park, resume, resume, removed, removed, removed, removed, removed]);
});

test('a missed park keeps the PR discovered by an older list across a newer failed watch', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const detailFirst of [true, false]) {
      const running = { id: 'p', sandbox_id: 's', status: 'running', activity: 'done', title: 'Earlier title' };
      const parked = { ...running, status: 'parked', parked_needs_you: false };
      const peer = { ...parked, id: 'peer' };
      const held = Promise.withResolvers<void>();
      let reads = 0;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [running, peer];
        if (reads === 2) { await held.promise; return [{ ...parked, parked_pr: { number: 42, open: true } }, peer]; }
        throw new Error('verification unavailable');
      } });
      await store.loadTasks('s');
      const list = store.loadTasks('s');
      const publish = store.beginParkedDetail(running);
      await store.loadTasks('s', true);
      const detail = { ...parked, title: 'New title' };
      if (detailFirst) publish(detail);
      held.resolve(); await list;
      if (!detailFirst) publish(detail);
      const row = store.findTask('p');
      results.push([row.title, row.status, row.parked_needs_you, row.parked_pr?.number]);
    }
    return results;
  })();
  expect(seen).toEqual([['New title', 'parked', true, 42], ['New title', 'parked', true, 42]]);
});

test('an unverified park event retains the owner action and the PR identified by overlapping terminal detail', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js', statusModule = '/assets/status.js';
    const { createStore } = await import(module);
    const { taskInfo } = await import(statusModule);
    const results = [];
    for (const owner of [false, true]) {
      for (const eventFirst of [true, false]) {
        const running = { id: 'p', sandbox_id: 's', status: 'running', activity: 'done', title: 'Before' };
        const detail = { ...running, status: 'parked', parked_needs_you: true, parked_pr: { number: 42, open: true } };
        const event = { ...running, status: 'parked', title: 'Renamed', needs_you: owner ? { action: 'Choose a version' } : null };
        let reads = 0;
        const store = createStore({ get: async () => {
          if (++reads === 1) return [running];
          throw new Error('verification unavailable');
        } });
        await store.loadTasks('s');
        const publish = store.beginParkedDetail(running);
        if (!eventFirst) publish(detail);
        store.upsertTask(event);
        await store.loadTasks('s', true);
        if (eventFirst) publish(detail);
        const row = store.findTask('p');
        results.push([row.title, row.parked_pr?.number, row.parked_needs_you, taskInfo(row).group, taskInfo(row).needsYou?.action ?? null]);
      }
    }
    return results;
  })();
  const red = ['Renamed', 42, true, 'needs', null];
  const requested = ['Renamed', 42, true, 'needs', 'Choose a version'];
  expect(seen).toEqual([red, red, requested, requested]);
});

test('a live event overtaking parked terminal detail remains working through an older explicit list', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const listFirst of [false, true]) {
      const running = { id: 'p', sandbox_id: 's', status: 'running', activity: 'waiting' };
      const working = { ...running, activity: 'working', title: 'Resumed' };
      const parked = { ...running, status: 'parked', activity: 'done', parked_needs_you: false };
      let reads = 0;
      const held = Promise.withResolvers<void>();
      const store = createStore({ get: async () => {
        if (++reads === 1) return [running];
        await held.promise;
        return [running];
      } });
      await store.loadTasks('s');
      const stale = store.loadTasks('s');
      const publish = store.beginParkedDetail(running);
      store.upsertTask(working);
      let terminal;
      if (!listFirst) terminal = publish(parked, working);
      held.resolve(); await stale;
      if (listFirst) terminal = publish(parked, working);
      const row = store.findTask('p');
      results.push([row.status, row.activity, terminal.status, terminal.activity]);
    }
    return results;
  })();
  const working = ['running', 'working', 'running', 'working'];
  expect(seen).toEqual([working, working]);
});

test('a live event and a stale parked detail preserve the list confirmation of an owner action', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const confirmed of [true, false]) {
      for (const detailFirst of [true, false]) {
        const running = { id: 'p', sandbox_id: 's', status: 'running', activity: 'waiting' };
        const resumed = { ...running, activity: 'working' };
        const parked = { ...running, status: 'parked', parked_needs_you: false };
        const owner = { ...parked, parked_needs_you: true, needs_you: { action: 'Review the delivery' } };
        const held = Promise.withResolvers<void>();
        let reads = 0;
        const store = createStore({ get: async () => {
          if (++reads === 1) return [running];
          if (reads === 2) { await held.promise; return [parked]; }
          if (confirmed) return [owner];
          throw new Error('confirmation unavailable');
        } });
        await store.loadTasks('s');
        const list = store.loadTasks('s');
        const publish = store.beginParkedDetail(running);
        store.upsertTask(resumed);
        if (detailFirst) publish(parked);
        held.resolve(); await list;
        if (!detailFirst) publish(parked);
        const row = store.findTask('p');
        results.push([reads, row.status, row.needs_you?.action ?? null]);
      }
    }
    return results;
  })();
  const owner = [3, 'parked', 'Review the delivery'];
  const resumed = [3, 'running', null];
  expect(seen).toEqual([owner, owner, resumed, resumed]);
});

test('an observed archive outranks a pre-park list and terminal detail while a genuine Undo can restore the row', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const localArchive of [false, true]) {
      for (const undo of [false, true]) {
        for (const listFirst of [false, true]) {
          const live = { id: 'p', sandbox_id: 's', status: localArchive ? 'running' : 'closed', activity: 'done' };
          const detail = { ...live, status: 'parked', parked_needs_you: true, needs_you: { action: 'Previously requested' } };
          const closed = { ...live, status: 'closed', archived: false };
          const held = Promise.withResolvers<void>();
          let reads = 0;
          const store = createStore({ get: async () => {
            if (++reads === 1) return [live];
            if (reads === 2) { await held.promise; return [live]; }
            throw new Error('confirmation unavailable');
          } });
          await store.loadTasks('s');
          const list = store.loadTasks('s');
          const publish = store.beginParkedDetail(live);
          if (localArchive) store.removeTask('p', { archived: true });
          else store.upsertTask({ ...closed, archived: true });
          if (undo) store.upsertTask(closed);
          if (!listFirst) publish(detail);
          held.resolve(); await list;
          if (listFirst) publish(detail);
          const row = store.findTask('p');
          results.push([row?.status ?? null, row?.needs_you?.action ?? null]);
        }
      }
    }
    return results;
  })();
  const absent = [null, null], restored = ['closed', null];
  expect(seen).toEqual([absent, absent, restored, restored, absent, absent, restored, restored]);
});

test('a missed resume from task detail preserves live work across an older parked list', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const gate = Promise.withResolvers<void>();
    const old = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', background_shells: 0, parked_needs_you: false };
    let reads = 0;
    const store = createStore({ get: async () => {
      if (++reads > 1) await gate.promise;
      return [{ ...old }];
    } });
    await store.loadTasks('s');
    const pending = store.loadTasks('s', true);
    store.upsertTask({ ...old, title: 'Renamed' });
    const live = { ...old, status: 'running', background_shells: 1, parked_needs_you: undefined, account_email: 'private@example.invalid' };
    store.beginParkedDetail()(live);
    gate.resolve();
    await pending;
    const row = store.findTask('p');
    return [row.status, row.background_shells, row.parked_needs_you ?? null, Object.hasOwn(row, 'account_email')];
  })();
  expect(seen).toEqual(['running', 1, null, false]);
});

test('a held capacity snapshot cannot reverse a later detail that saw the parked session running', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const parked = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', background_shells: 0 };
    const results = [];
    for (const staleStatus of ['waiting_capacity', 'running']) {
      const gate = Promise.withResolvers<void>();
      let reads = 0;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [parked];
        await gate.promise;
        return [{ ...parked, status: staleStatus, activity: 'waiting' }];
      } });
      await store.loadTasks('s');
      const held = store.loadTasks('s', true);
      const seenStatus: string[] = [];
      store.on('task', (row: { status: string }) => seenStatus.push(row.status));
      store.beginParkedDetail()({ ...parked, status: 'running', activity: 'working', background_shells: 1 });
      gate.resolve();
      await held;
      const row = store.findTask('p');
      results.push([row.status, row.activity, row.background_shells, seenStatus, reads]);
    }
    return results;
  })();
  expect(seen).toEqual([['running', 'working', 1, ['running'], 2], ['running', 'working', 1, ['running'], 2]]);
});

test('a detail after an earlier live list publishes the completed resume and its public subscription ID', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const parked = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done', background_shells: 0 };
    const results = [];
    for (const intermediate of ['waiting_capacity', 'running']) {
      let reads = 0;
      const gate = Promise.withResolvers<void>();
      const store = createStore({ get: async () => {
        if (++reads === 1) return [parked];
        await gate.promise;
        return [{ ...parked, status: intermediate, activity: 'waiting' }];
      } });
      await store.loadTasks('s');
      const list = store.loadTasks('s', true);
      const publish = store.beginParkedDetail(store.findTask('p'));
      gate.resolve();
      await list;
      const live = { ...parked, status: 'running', activity: 'working', background_shells: 1, account_id: 'new-account', account_email: 'private@example.invalid' };
      publish(live);
      store.beginParkedDetail()(live);
      const reached = store.findTask('p');
      store.beginParkedDetail()(parked);
      const back = store.findTask('p');
      results.push([reached.status, reached.activity, reached.background_shells, reached.account_id ?? null, Object.hasOwn(reached, 'account_email'), back.account_id ?? null]);
    }
    return results;
  })();
  expect(seen).toEqual([['running', 'working', 1, 'new-account', false, null], ['running', 'working', 1, 'new-account', false, null]]);
});

test('a live update after a missed resume survives an older explicit list and failed confirmation', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const parked = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done' };
    const running = { ...parked, status: 'running', activity: 'working' };
    const held = Promise.withResolvers<void>();
    let reads = 0;
    const store = createStore({ get: async () => {
      if (++reads === 1) return [parked];
      if (reads === 2) { await held.promise; return [{ ...running, activity: 'waiting' }]; }
      throw new Error('confirmation unavailable');
    } });
    await store.loadTasks('s');
    const stale = store.loadTasks('s');
    store.beginParkedDetail(parked)(running);
    store.upsertTask({ ...running, title: 'Owner renamed the resumed task' });
    held.resolve();
    await stale;
    const row = store.findTask('p');
    return [row.title, row.activity];
  })();
  expect(seen).toEqual(['Owner renamed the resumed task', 'working']);
});

test('a newer watched list notifies the terminal when it supersedes a detail-discovered resume', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const [listFirst, rename] of [[false, false], [true, false], [false, true], [true, true]]) {
      const parked = { id: 'p', sandbox_id: 's', status: 'parked', activity: 'done' };
      const running = { ...parked, status: 'running', activity: 'working' };
      const waiting = { ...parked, status: 'waiting_capacity', activity: 'waiting' };
      const held = Promise.withResolvers<void>();
      let reads = 0, terminal = parked;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [parked];
        await held.promise;
        return [waiting];
      } });
      await store.loadTasks('s');
      store.on('task', (row: typeof parked) => { terminal = row; });
      const publish = store.beginParkedDetail(parked);
      if (rename && !listFirst) terminal = publish(running, terminal);
      if (rename) store.upsertTask({ ...running, title: 'Renamed' });
      const newerList = store.loadTasks('s', true);
      if (!rename && !listFirst) terminal = publish(running, terminal);
      held.resolve(); await newerList;
      if (listFirst) terminal = publish(running, terminal);
      const row = store.findTask('p');
      results.push([row.status, row.activity, terminal.status, terminal.activity]);
    }
    return results;
  })();
  const waiting = ['waiting_capacity', 'waiting', 'waiting_capacity', 'waiting'];
  expect(seen).toEqual([waiting, waiting, waiting, waiting]);
});

test('a failed parked watch preserves PR discovery, resume and archive from an earlier detail', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const transition of ['discovery', 'resume', 'archive']) {
      const row = { id: 'p', sandbox_id: 's', status: 'parked', archived: false, parked_needs_you: false };
      let calls = 0;
      const store = createStore({ get: async () => {
        if (++calls > 1) throw new Error('watch unavailable');
        return [row];
      } });
      await store.loadTasks('s');
      const publish = store.beginParkedDetail();
      await store.loadTasks('s', true);
      const facts = publish(transition === 'discovery' ? { ...row, parked_pr: { number: 42, open: true } }
        : { ...row, status: transition === 'resume' ? 'running' : 'closed', archived: transition === 'archive' });
      const current = store.findTask('p');
      results.push([facts.status, current?.status ?? null, current?.parked_pr?.number ?? null, current?.parked_needs_you ?? null]);
    }
    return results;
  })();
  expect(seen).toEqual([['parked', 'parked', 42, true], ['running', 'running', null, false], ['closed', null, null, null]]);
});

test('a newer unarchived detail restores the task across an intermediate empty list in every reply order', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const status of ['closed', 'stopped_cancelled', 'failed_spawn_error']) {
      for (const schedule of ['ALU', 'AUL', 'LAU', 'LUA', 'UAL', 'ULA']) {
        const initial = { id: 'p', sandbox_id: 's', status, archived: false, title: 'Before' };
        const held = Promise.withResolvers<void>();
        let reads = 0;
        const store = createStore({ get: async () => {
          if (++reads === 1) return [initial];
          await held.promise;
          return [];
        } });
        await store.loadTasks('s');
        const archive = store.beginParkedDetail(initial);
        const list = store.loadTasks('s', true);
        const undo = store.beginParkedDetail(initial);
        for (const reply of schedule) {
          if (reply === 'A') {
            // The mounted terminal drops an older reply after applying a newer detail.
            if (schedule.indexOf('U') < schedule.indexOf('A')) archive.release();
            else archive({ ...initial, archived: true });
          }
          if (reply === 'L') { held.resolve(); await list; }
          if (reply === 'U') undo({ ...initial, archived: false, title: 'Restored' });
        }
        results.push(store.findTask('p')?.title ?? null);
      }
    }
    return results;
  })();
  expect(seen).toEqual(Array(18).fill('Restored'));
});

test('a mounted resting task can verify Undo after a list already omitted its row', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const status of ['closed', 'stopped_cancelled', 'failed_spawn_error']) {
      for (const removal of ['none', 'delete', 'newer empty list']) {
        const visible = { id: 'p', sandbox_id: 's', status, archived: false, title: 'Before' };
        let reads = 0;
        const store = createStore({ get: async () => ++reads === 1 ? [visible] : [] });
        await store.loadTasks('s');
        const oldArchive = store.beginParkedDetail(visible);
        await store.loadTasks('s', true);
        const undo = store.beginParkedDetail({ ...visible });
        if (removal === 'delete') store.removeTask('p');
        if (removal === 'newer empty list') await store.loadTasks('s', true);
        undo({ ...visible, title: 'Restored' });
        oldArchive.release();
        results.push(store.findTask('p')?.title ?? null);
      }
    }
    return results;
  })();
  expect(seen).toEqual(['Restored', null, null, 'Restored', null, null, 'Restored', null, null]);
});

test('a detail discovering an archive removes the parked row through older lists and later Undo', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const initial = { id: 'p', sandbox_id: 's', status: 'parked', archived: false, parked_needs_you: true };
    const results = [];
    for (const undo of [false, true]) {
      let reads = 0;
      const held = Promise.withResolvers<void>();
      const store = createStore({ get: async () => {
        if (++reads === 1) return [initial];
        if (reads === 2) { await held.promise; return [initial]; }
        return undo ? [initial] : [];
      } });
      await store.loadTasks('s');
      const pending = store.loadTasks('s', true);
      store.beginParkedDetail()({ ...initial, status: 'closed', archived: true });
      const removed = store.tasksOf('s').length === 0;
      if (undo) store.upsertTask(initial);
      held.resolve();
      await pending;
      results.push([removed, store.tasksOf('s').length, store.findTask('p')?.archived ?? null]);
    }
    return results;
  })();
  expect(seen).toEqual([[true, 0, null], [true, 1, false]]);
});

test('a failed confirmation cannot replay an earlier rename over a newly discovered archive', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const undo of [false, true]) {
      const initial = { id: 'p', sandbox_id: 's', status: 'parked', archived: false, title: 'Before', parked_needs_you: false };
      const first = Promise.withResolvers<void>(), confirming = Promise.withResolvers<void>(), finish = Promise.withResolvers<void>();
      let reads = 0;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [initial];
        if (reads === 2) { await first.promise; return [initial]; }
        confirming.resolve();
        await finish.promise;
        throw new Error('confirmation unavailable');
      } });
      await store.loadTasks('s');
      const refresh = store.loadTasks('s');
      store.upsertTask({ ...initial, title: 'Earlier rename' });
      first.resolve();
      await confirming.promise;
      store.beginParkedDetail(initial)({ ...initial, status: 'closed', archived: true });
      const removed = !store.findTask('p');
      if (undo) store.upsertTask({ ...initial, title: 'Restored' });
      finish.resolve();
      await refresh;
      results.push([removed, store.findTask('p')?.title ?? null]);
    }
    return results;
  })();
  expect(seen).toEqual([[true, null], [true, 'Restored']]);
});

test('overlapping terminal reads preserve the later archive or Undo in both reply orders', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const status of ['parked', 'closed']) {
      for (const undoLast of [false, true]) {
        for (const laterFirst of [false, true]) {
          const parked = { id: 'p', sandbox_id: 's', status, archived: false };
          const closed = { ...parked, status: 'closed' };
          const archived = { ...closed, archived: true };
          const store = createStore({ get: async () => [parked] });
          await store.loadTasks('s');
          const first = store.beginParkedDetail(parked);
          const later = store.beginParkedDetail(parked);
          const old = undoLast ? archived : closed, fresh = undoLast ? closed : archived;
          if (laterFirst) { later(fresh); first(old); }
          else { first(old); later(fresh); }
          results.push(store.findTask('p')?.status ?? null);
        }
      }
    }
    return results;
  })();
  expect(seen).toEqual([null, null, 'closed', 'closed', null, null, 'closed', 'closed']);
});

test('the terminal receives Undo when a newer active list restores a detail-discovered archive', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const order of ['detail first', 'list first', 'list starts after archive']) {
      const parked = { id: 'p', sandbox_id: 's', status: 'parked', archived: false, title: 'Parked' };
      const archived = { ...parked, status: 'closed', archived: true, title: 'Archive' };
      const restored = { ...archived, archived: false, title: 'Undo' };
      const held = Promise.withResolvers<void>();
      let reads = 0, terminal = parked;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [parked];
        await held.promise;
        return [restored];
      } });
      await store.loadTasks('s');
      store.on('task', (row: typeof parked) => { terminal = row; });
      const publish = store.beginParkedDetail(parked);
      if (order === 'list starts after archive') terminal = publish(archived, terminal);
      const list = store.loadTasks('s', true);
      if (order === 'detail first') terminal = publish(archived, terminal);
      held.resolve(); await list;
      if (order === 'list first') terminal = publish(archived, terminal);
      const row = store.findTask('p');
      results.push([row.archived, row.title, terminal.archived, terminal.title]);
    }
    return results;
  })();
  const undo = [false, 'Undo', false, 'Undo'];
  expect(seen).toEqual([undo, undo, undo]);
});

test('a terminal detail begun by archive publication can observe Undo until a newer removal', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const removal of ['none', 'delete', 'newer empty list']) {
      const parked = { id: 'p', sandbox_id: 's', status: 'parked', archived: false };
      const archive = { ...parked, status: 'closed', archived: true };
      const undo = { ...archive, archived: false, title: 'Restored' };
      let reads = 0;
      const store = createStore({ get: async () => ++reads === 1 ? [parked] : [] });
      await store.loadTasks('s');
      let follow: (detail: typeof undo) => unknown;
      store.on('task', (row: typeof archive) => {
        if (row.archived) follow = store.beginParkedDetail({ ...row });
      });
      store.beginParkedDetail(parked)(archive);
      if (removal === 'delete') store.removeTask('p');
      if (removal === 'newer empty list') await store.loadTasks('s', true);
      follow!(undo);
      const row = store.findTask('p');
      results.push(row?.title ?? null);
    }
    return results;
  })();
  expect(seen).toEqual(['Restored', null, null]);
});

test('an empty list preserves the terminal archive notification and its follow-up Undo', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const [listFirst, listStartsFirst] of [[true, true], [false, true], [true, false], [false, false]]) {
      const parked = { id: 'p', sandbox_id: 's', status: 'parked', archived: false };
      const archive = { ...parked, status: 'closed', archived: true };
      const undo = { ...archive, archived: false };
      const held = Promise.withResolvers<void>();
      let reads = 0, terminal = parked;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [parked];
        await held.promise;
        return [];
      } });
      const notifications: boolean[] = [];
      let follow: ((detail: typeof undo) => typeof undo) | undefined;
      store.on('task', (row: typeof parked) => {
        terminal = row;
        notifications.push(row.archived);
        if (row.archived) follow = store.beginParkedDetail({ ...row });
      });
      await store.loadTasks('s');
      const earlier = listStartsFirst ? store.loadTasks('s', true) : null;
      const publish = store.beginParkedDetail(parked);
      const list = earlier ?? store.loadTasks('s', true);
      if (!listFirst) terminal = publish(archive, terminal);
      held.resolve(); await list;
      if (listFirst) terminal = publish(archive, terminal);
      if (follow) terminal = follow(undo);
      results.push([notifications, terminal.archived, store.findTask('p')?.status ?? null]);
    }
    return results;
  })();
  const restored = [[true, false], false, 'closed'];
  expect(seen).toEqual([restored, restored, restored, restored]);
});

test('a later archive confirmation outranks an older Undo without notifying twice about the same archive', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const laterFirst of [true, false]) {
      const parked = { id: 'p', sandbox_id: 's', status: 'parked', archived: false };
      const archived = { ...parked, status: 'closed', archived: true };
      const undo = { ...archived, archived: false };
      const store = createStore({ get: async () => [parked] });
      await store.loadTasks('s');
      const notices: boolean[] = [];
      store.on('task', (t: typeof archived) => notices.push(t.archived));
      store.beginParkedDetail(parked)(archived);
      const older = store.beginParkedDetail({ ...archived });
      const later = store.beginParkedDetail({ ...archived });
      if (laterFirst) { later(archived); older(undo); }
      else { older(undo); later(archived); }
      results.push([!!store.findTask('p'), notices]);
    }
    return results;
  })();
  expect(seen).toEqual([[false, [true]], [false, [true, false, true]]]);
});

test('terminal detail observes an archive when only the preceding Closed event was delivered', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const results = [];
    for (const listFirst of [true, false]) {
      const parked = { id: 'p', sandbox_id: 's', status: 'parked', archived: false };
      const closed = { ...parked, status: 'closed' };
      const archive = { ...closed, archived: true };
      const held = Promise.withResolvers<void>();
      let reads = 0, terminal = parked;
      const store = createStore({ get: async () => {
        if (++reads === 1) return [parked];
        if (reads === 2) { await held.promise; return []; }
        return [closed];
      } });
      await store.loadTasks('s');
      const notices: boolean[] = [];
      store.on('task', (row: typeof closed) => { terminal = row; notices.push(row.archived); });
      store.upsertTask(closed);
      const stale = store.loadTasks('s', true);
      const publish = store.beginParkedDetail({ ...terminal });
      if (!listFirst) terminal = publish(archive, archive);
      held.resolve(); await stale;
      if (listFirst) terminal = publish(archive, archive);
      const absent = !store.findTask('p');
      await store.loadTasks('s', true);
      results.push([absent, terminal.archived, store.findTask('p')?.archived ?? null, notices]);
    }
    // A list that still has the Closed row is the ordinary close-then-archive order.
    const closed = { id: 'p', sandbox_id: 's', status: 'closed', archived: false };
    const store = createStore({ get: async () => [closed] });
    await store.loadTasks('s');
    const observed = store.beginParkedDetail(closed)({ ...closed, archived: true });
    results.push([!store.findTask('p'), observed.archived ?? null]);
    return results;
  })();
  expect(seen).toEqual([[true, false, false, [false, true, false]], [true, false, false, [false, true, false]], [true, true]]);
});

test('a parked terminal can discover archive and Undo after the active list has already omitted it', async () => {
  const seen = await (async () => {
    const module = '/assets/store.js';
    const { createStore } = await import(module);
    const cases = [];
    for (const removal of ['none', 'delete', 'newer empty list']) {
      const mounted = { id: 'p', sandbox_id: 's', status: 'parked', archived: false, title: 'Mounted' };
      const archived = { ...mounted, status: 'closed', archived: true, title: 'Archived' };
      const undo = { ...archived, archived: false, title: 'Restored' };
      let reads = 0;
      const store = createStore({ get: async () => ++reads === 1 ? [mounted] : [] });
      await store.loadTasks('s');
      await store.loadTasks('s', true);
      const notices: string[] = [];
      store.on('task', (task: typeof mounted) => notices.push(task.title));
      const archive = store.beginParkedDetail({ ...mounted });
      const restore = store.beginParkedDetail({ ...mounted });
      archive(archived);
      if (removal === 'delete') store.removeTask('p');
      if (removal === 'newer empty list') await store.loadTasks('s', true);
      restore(undo);
      cases.push([notices, store.findTask('p')?.title ?? null]);
    }
    return cases;
  })();
  expect(seen).toEqual([[['Archived', 'Restored'], 'Restored'], [['Archived'], null], [['Archived'], null]]);
});
