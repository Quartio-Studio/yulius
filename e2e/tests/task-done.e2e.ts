import { test, type Browser } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, firstShown, mock, touchTask } from './support.ts';

failOnPageErrors();

// F 2026-10-10 (TSK-014): "when the task's goal is achieved and none left shell is running, the
// task should be marked as finished (with green 'v' icon). Atm it keeps running."

test('a task whose goal is achieved is Done with a green check', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/13'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#13 Improve the code');

  // The header says Done with the check, although the pull request's checks still run.
  const state = browser.locator('.strip-status');
  await expect(state).toHaveText(/^Done/);
  await expect(state).toHaveAttribute('data-tone', 'done');
  await expect(browser.locator('.strip-status .glyph.tone-done')).toBeVisible();

  // The sidebar lists it under Done, not Working.
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Improve the code/)).toBeHidden();

  expect(await axeViolations(browser)).toEqual([]);
});

// SPEC-621 FIN-004 (quartio-v2 #331 read Done while its failed integration candidate still
// applied): a live owner whose failure the PR watch has not cleared waits on Yulius, in the
// terminal, Task Info and the sidebar alike, and is Done again once the server omits it.
for (const [page, route, selector] of [['terminal', 't', '.strip-status'], ['Task Info', 'tasks', '.gt-state']] as const) {
  test(`${page} and the sidebar wait on Yulius while a live owner's integration failure is pending`, async ({ app, browser, screen }) => {
    await app.open(mock(`/s/studio/${route}/13`, '&ambient=0'));
    const label = browser.locator(selector);
    await expect(label).toHaveText(/Done/);
    await touchTask(browser, 'sb_studio', 13, { candidate_pending: true });
    await expect(label).toHaveText(/Waiting for checks or merge/);
    await expect(screen.getByRole('region', 'Working').getByRole('link', /Improve the code/)).toBeVisible();
    await touchTask(browser, 'sb_studio', 13, { candidate_pending: false });
    await expect(label).toHaveText(/Done/);
    await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  });
}

test('the terminal takes a cleared integration failure from its detail read', async ({ app, browser }) => {
  await app.open(mock('/s/studio/t/13', '&ambient=0'));
  const label = browser.locator('.strip-status');
  await touchTask(browser, 'sb_studio', 13, { candidate_pending: true });
  await expect(label).toHaveText(/Waiting for checks or merge/);
  // Cleared with no event yet: reopening reads the detail, which omits it.
  await browser.evaluate(() => {
    type Fixture = { __yuliusMock: { tasks: { id: string; candidate_pending?: boolean }[] } };
    (window as unknown as Fixture).__yuliusMock.tasks.find(t => t.id === 'tsk_studio_13')!.candidate_pending = false;
    location.hash = '/s/studio/t/12';
  });
  await expect(browser.locator('.strip-status')).not.toHaveText(/Improve the code/);
  await browser.evaluate(() => { location.hash = '/s/studio/t/13'; });
  await expect(label).toHaveText(/^Done/);
});

test('a resume found by the terminal brings a pending integration failure to the sidebar row', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&ambient=0'));
  await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'done' });
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  // The resume and its pending failure are known only from the detail.
  await browser.evaluate(() => {
    type Fixture = { __yuliusMock: { tasks: { id: string; status: string; candidate_pending?: boolean }[] } };
    Object.assign((window as unknown as Fixture).__yuliusMock.tasks.find(t => t.id === 'tsk_studio_13')!,
      { status: 'running', candidate_pending: true });
    location.hash = '/s/studio/t/13';
  });
  await expect(browser.locator('.strip-status')).toHaveText(/Waiting for checks or merge/);
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Improve the code/)).toBeVisible();
});

test('a finished goal with a background shell still running stays Working and says why', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/14'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#14 Start the preview server');

  await expect(browser.locator('.strip-status')).toHaveText(/Working · 1 background task still running/);
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Start the preview server/)).toBeVisible();
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Start the preview server/)).toBeHidden();
});

test('the Tasks page groups a task with an achieved goal under Done', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Tasks');

  await expect(browser.locator('.tl-group.group-done')).toHaveText(/Improve the code/);
  await expect(browser.locator('.tl-group.group-working')).toHaveText(/Start the preview server/);
});

test('a task being stopped moves straight to Stopped, never into Working', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Checkout API/)).toBeVisible();

  await browser.locator('.taskview .stepstrip-main [aria-label="Task actions"]').click();
  await screen.getByRole('menuitem', /^Stop/).click();
  await screen.getByRole('button', 'Stop task').click();

  // Whether it still reads "Stopping" (the process going away) or already "Stopped", the sidebar
  // lists it with the ended tasks, never under Working.
  await expect(screen.getByRole('region', 'Stopped').getByRole('link', /Checkout API/)).toBeVisible();
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Checkout API/)).toBeHidden();
});

/** Changes a mock task of the studio sandbox as the server would announce it. */
const touchStudioTask = (browser: Browser, number: number, changes: Record<string, unknown>) => touchTask(browser, 'sb_studio', number, changes);

test('an idle agent with a background shell running is Working, not your turn', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');

  // The turn ended while the agent's build runs in the background: it wakes by itself.
  await touchStudioTask(browser, 12, { activity: 'waiting', background_shells: 1 });
  await expect(browser.locator('.strip-status')).toHaveText(/Working · 1 background task still running/);
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Checkout API/)).toBeVisible();
  await expect(browser.locator('.attention-bar')).toBeHidden();

  // The shell ended and nothing else runs: now the next move is the user's.
  await touchStudioTask(browser, 12, { background_shells: 0 });
  await expect(browser.locator('.strip-status')).toHaveText(/Your turn/);
  await expect(browser.locator('.attention-bar')).toHaveText(/waiting for your reply/);
});

// SPEC-085 STT-002 (F 2026-10-13: "needs you was too often"): an agent that waits in `yulius wait`
// for its checks or its armed merge goes on by itself when Yulius has news.
test('an agent waiting for Yulius is Working, not your turn', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#12 Checkout API');

  // The turn ended while the agent waits for its checks (its plan's merge step is still open).
  await touchStudioTask(browser, 12, { activity: 'waiting', yulius_wait: true });
  await expect(browser.locator('.strip-status')).toHaveText(/Waiting for checks or merge/);
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Checkout API/)).toBeVisible();
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Checkout API/)).toBeHidden();
  await expect(browser.locator('.attention-bar')).toBeHidden();

  // The wait returned and the agent stopped: now the next move is the user's.
  await touchStudioTask(browser, 12, { yulius_wait: false });
  await expect(browser.locator('.strip-status')).toHaveText(/Your turn/);
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Checkout API/)).toBeVisible();
});

// SPEC-429 (task #17 of another project on 2026-11-06: "so all good here and you don't need
// anything from me?" was answered "Yes, nothing is needed from you", and the task still read Your
// turn under Needs you): an agent that stopped with nothing open answered. It is with the Done
// tasks, counted nowhere and without "waiting for your reply"; work left is still Your turn.
test('an agent that answered with nothing open is not your turn', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');

  // A conversation without a plan: the agent answered and stopped.
  await touchStudioTask(browser, 12, { activity: 'waiting', stepsList: [] });
  const strip = browser.locator('.strip-status');
  await expect(strip).toHaveText('Answered');
  await expect(strip).toHaveAttribute('data-tone', 'done');
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Checkout API/)).toBeVisible();
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Checkout API/)).toBeHidden();
  await expect(browser.locator('.attention-bar')).toBeHidden();

  // Its goal failed: the work is unfinished, so the next move is the user's.
  await touchStudioTask(browser, 12, { goal_unfinished: true });
  await expect(strip).toHaveText(/Your turn/);
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Checkout API/)).toBeVisible();
  await expect(browser.locator('.attention-bar')).toHaveText(/waiting for your reply/);

  // A prompt typed into it: Working again.
  await touchStudioTask(browser, 12, { activity: 'working', goal_unfinished: false });
  await expect(strip).toHaveText(/Working/);

  // The row's second line (the task graph, a screen reader's row) says it too (review of SPEC-429).
  const lines = await browser.evaluate(async () => {
    const statusUrl = '/assets/status.js';
    const { activityLine } = await import(statusUrl);
    const idle = { status: 'running', activity: 'waiting', steps: { done: 0, total: 0 } };
    return {
      answered: activityLine(idle),
      unfinished: activityLine({ ...idle, goal_unfinished: true }),
      midPlan: activityLine({ ...idle, steps: { done: 1, total: 3 } }),
    };
  });
  expect(lines).toEqual({ answered: 'Agent answered — nothing asked of you', unfinished: 'Agent replied — your turn', midPlan: 'Agent replied — your turn' });
});

// SPEC-444 PRN-009 (task #426, quartio-v2 2026-11-08: green pull requests sat 30 to 60 minutes with
// nobody noticing): a task whose open pull request made no progress for an hour shows it on the task
// list and in its header, in the attention tone, with what Yulius told it; its group stays.
test('a task whose pull request stalled says so on the task list', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await touchStudioTask(browser, 12, { activity: 'waiting', yulius_wait: true });
  await expect(browser.locator('.strip-status')).toHaveText(/Waiting for checks or merge/);

  const why = 'Pull request #12 has made no progress for 61 min: The merge is armed.';
  await touchStudioTask(browser, 12, { pr_stalled: why });
  await expect(browser.locator('.strip-status')).toHaveText(/Waiting for checks or merge · PR stalled/);
  await expect(browser.locator('.strip-status')).toHaveAttribute('data-tone', 'attention');
  await expect(browser.locator('.task-row .task-mark .glyph[aria-label*="PR stalled"]')).toHaveCount(1);
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Checkout API/)).toBeVisible();

  // The pull request moved: the stall is gone.
  await touchStudioTask(browser, 12, { pr_stalled: null });
  await expect(browser.locator('.strip-status')).not.toHaveText(/PR stalled/);
});

// SPEC-688 GHW-004 (2026-12-01: five tasks showed "Needs you" for a gate another task had to
// repair): a task whose armed merge the integration branch's red gate holds shows that it waits
// for the repair and by which task, in the muted tone of a wait, among the working tasks; nobody
// is asked. When the gate is green again it reads as any armed merge.
test('a task whose merge the red gate holds shows that it waits for the repair', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await touchStudioTask(browser, 12, { activity: 'waiting', yulius_wait: true, merge_armed: true });
  const strip = browser.locator('.strip-status');
  await expect(strip).toHaveText(/Waiting for checks or merge/);

  const text = 'Pull request #12 waits: the after-merge gate of `dev` is red (`tests::broken` (first at 7713224a587f, task #11); run ci-7713224a587f). Hands off meanwhile.';
  await touchStudioTask(browser, 12, { gate_wait: { tasks: [11], text } });
  await expect(strip).toHaveText(/Waiting for the gate repair by #11/);
  await expect(strip).not.toHaveText(/Waiting for checks or merge/);
  await expect(strip).toHaveAttribute('data-tone', 'queued');
  const listed = screen.getByRole('region', 'Working').getByRole('link', /Checkout API/);
  await expect(listed).toBeVisible();
  await expect(listed).toHaveAttribute('title', /Waiting for the gate repair by #11/);
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Checkout API/)).toHaveCount(0);

  // No task is named for the failure.
  await touchStudioTask(browser, 12, { gate_wait: { tasks: [], text } });
  await expect(strip).toHaveText(/Waiting for the gate repair/);
  await expect(strip).not.toHaveText(/ by #/);

  // The gate is green again.
  await touchStudioTask(browser, 12, { gate_wait: null });
  await expect(strip).toHaveText(/Waiting for checks or merge/);
});

// SPEC-688 GHW-004: the held merge keeps its wait whatever its pull request says: a green, open
// pull request of an achieved goal is not "Done", and the row's second line says what happens.
test('a held merge reads as a wait with its pull request open or its goal achieved', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const rows = await browser.evaluate(async () => {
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
  });
  const row = ['working', 'Waiting for the gate repair by #3, #7', 'why', 'Its merge stays armed and merges by itself once the gate is green', 'needs', 'Waiting for the gate repair'];
  expect(rows).toEqual([row, row]);
});

// SPEC-493 SCO-002: another live task claims paths this one claims: the task's header and its row
// on the list say which, until a claim is released.
test('a task whose claims overlap those of another says so', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await touchStudioTask(browser, 12, { activity: 'waiting' });
  await touchStudioTask(browser, 12, { overlaps: [{ task_number: 11, task_title: '3D model viewer', patterns: ['crates/a/**'] }] });
  await expect(browser.locator('.strip-status')).toHaveText(/· overlaps #11/);
  await expect(browser.locator('.task-row .task-mark .glyph[aria-label*="overlaps #11"]')).toHaveCount(1);
  // With a stalled pull request too, both are said, in its attention tone (review round 1).
  await touchStudioTask(browser, 12, { pr_stalled: 'Pull request #12 has made no progress for 61 min.' });
  await expect(browser.locator('.strip-status')).toHaveText(/overlaps #11 · PR stalled/);
  await expect(browser.locator('.strip-status')).toHaveAttribute('data-tone', 'attention');
  await touchStudioTask(browser, 12, { pr_stalled: null });
  // Released: the mark is gone.
  await touchStudioTask(browser, 12, { overlaps: [] });
  await expect(browser.locator('.strip-status')).not.toHaveText(/overlaps/);
});

// SPEC-130 DMD-003 (#474, task #109 on 2026-10-14: "this is done but pr isnt purple"): its plan was
// complete and its pull request's checks green, but its agent still waited in `yulius wait` for
// the merge it had armed. Not Done before that merge: it goes on by itself.
test('a task waiting for its armed merge is not Done before it', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/11'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#11 3D model viewer');
  // Its plan is complete and its pull request tested: with the agent stopped, that is Done.
  await expect(browser.locator('.strip-status')).toHaveText(/^Done · PR #221/);

  await touchStudioTask(browser, 11, { yulius_wait: true });
  await expect(browser.locator('.strip-status')).toHaveText(/Waiting for checks or merge/);
  await expect(screen.getByRole('region', 'Working').getByRole('link', /3D model viewer/)).toBeVisible();
  await expect(screen.getByRole('region', 'Done').getByRole('link', /3D model viewer/)).toBeHidden();

  // An achieved goal is Done whatever the wait still does.
  await touchStudioTask(browser, 11, { activity: 'done' });
  await expect(browser.locator('.strip-status')).toHaveText(/^Done · PR #221/);
  await expect(screen.getByRole('region', 'Done').getByRole('link', /3D model viewer/)).toBeVisible();
});

// SPEC-100 WTI-001 (task #85, #393: "git icon started rotating and became green"): the branch of a
// task waiting for Yulius stands still in the muted tone of the other waits, unlike the Working ring.
test('an agent waiting for Yulius shows a still, muted branch', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#12 Checkout API');

  await touchStudioTask(browser, 12, { activity: 'waiting', yulius_wait: true });
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Checkout API/)).toBeVisible();
  const marks = () => browser.evaluate(() => {
    const working = document.querySelector('.task-row:has(.task-mark .glyph[aria-label="Working"]) .task-mark .glyph');
    const waits = document.querySelector('.task-row:has(.task-mark .glyph[aria-label^="Waiting for checks or merge"]) .task-mark .glyph');
    const read = (glyph: Element | null) => glyph && {
      animation: getComputedStyle(glyph.querySelector('.icon') as Element).animationName,
      color: getComputedStyle(glyph).color,
    };
    return { working: read(working), waits: read(waits) };
  });
  await expect.poll(async () => (await marks()).waits !== null).toBe(true);
  const { working, waits } = await marks();
  // Another studio task is Working: its ring turns, in Working's colour.
  expect(working?.animation).toBe('spin');
  expect(waits?.animation).toBe('none');
  expect(waits?.color).not.toBe(working?.color);
});

// SPEC-085 STT-003 (task #63 on 2026-10-13: "Needs you" with failing checks while its agent had
// fixed them and waited for its review agent).
test('failing checks wait for the agent’s own work before they need you', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/4'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#4 Payment webhook');

  // Its pull request's checks fail while a background agent of its idle session still runs.
  await touchStudioTask(browser, 4, { status: 'running', activity: 'waiting', background_shells: 1 });
  await expect(browser.locator('.strip-status')).toHaveText(/Working · PR #209 checks failing/);
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Payment webhook/)).toBeVisible();
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Payment webhook/)).toBeHidden();

  // Nothing runs any more and the agent stopped: the failing checks are the user's.
  await touchStudioTask(browser, 4, { background_shells: 0 });
  await expect(browser.locator('.strip-status')).toHaveText(/PR #209 · checks failing/);
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Payment webhook/)).toBeVisible();
});

test('a Codex wait and a failed check do not ask for a terminal reply', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/4'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#4 Payment webhook');
  await touchStudioTask(browser, 4, { harness: 'codex', status: 'running', activity: 'waiting', yulius_wait: true });
  await expect(browser.locator('.strip-status')).toHaveText(/Waiting for checks or merge · PR #209 checks failing/);
  await expect(screen.getByRole('region', 'Working').getByRole('link', /Payment webhook/)).toBeVisible();
  await expect(browser.locator('.attention-bar')).toBeHidden();

  await touchStudioTask(browser, 4, { yulius_wait: false });
  await expect(browser.locator('.strip-status')).toHaveText(/PR #209 · checks failing/);
  await expect(browser.locator('.attention-bar')).toBeHidden();

  await touchStudioTask(browser, 4, { needs_you: { action: 'Choose the test account', problem: 'Two accounts match.' } });
  await expect(browser.locator('.attention-bar')).toHaveText(/Choose the test account/);
  await expect(browser.locator('.attention-bar').getByRole('button', 'Reply')).toBeVisible();
});

test('a finished task whose pull request is tested can be archived and is closed', async ({ app, browser, screen }) => {
  // #11 finished its turn with a complete plan and green checks: Done (#35), although it idles.
  await app.open(mock('/s/studio/t/11'));
  await expect(browser.locator('.strip-status')).toHaveText(/^Done · PR #221/);

  await browser.locator('.taskview .stepstrip-main [aria-label="Task actions"]').click();
  await screen.getByRole('menuitem', 'Archive').click();
  await expect(screen.getByText('Task #11 archived.')).toBeVisible();
  await expect(screen.getByRole('region', 'Done').getByRole('link', /3D model viewer/)).toBeHidden();
  const status = await browser.evaluate(() => (window as unknown as { __yuliusMock: { tasks: { number: number; sandbox_id: string; status: string }[] } }).__yuliusMock.tasks.find((t) => t.sandbox_id === 'sb_studio' && t.number === 11)?.status);
  expect(status).toBe('closed');
});

// #294: the pull requests are read on their own; when that read lands after the task view drew its
// strip (and after the task's detail), the strip follows it, as the sidebar does.
test('a task view reads Done once its pull request is read late', async ({ app, browser, screen }) => {
  type HoldingGit = Window & { __yuliusHoldGit?: Promise<void>; __releaseGit?: () => void };
  await browser.addInitScript(() => {
    const w = window as unknown as HoldingGit;
    w.__yuliusHoldGit = new Promise<void>((resolve) => { w.__releaseGit = resolve; });
  });
  await app.open(mock('/s/studio/t/11'));
  // The task's detail has been read and drawn: the strip's step list shows its steps.
  await browser.locator('.taskview .stepstrip-toggle').click();
  await expect(browser.locator('.taskview .step-item').first()).toBeVisible();
  // The mock's one browser request (task #10, about 5 s after the start) redraws the strip too;
  // it came before the release, so only the pull request read can make the strip Done.
  await expect(screen.getByRole('link', /^Needs you in the browser Task #10 AWS login for deploy/)).toBeVisible({ timeout: 15_000 });
  const strip = browser.locator('.strip-status');
  // Its plan is complete and nothing asks: before the pull request is read it answered (SPEC-429).
  await expect(strip).toHaveText('Answered');
  await browser.evaluate(() => (window as unknown as HoldingGit).__releaseGit!());
  await expect(strip).toHaveText(/^Done · PR #221/);
});

// F 2026-10-12 (task #37, SPEC-039): "This task is done but I still can't delete it."
test('a Done task can be deleted from its menu; a working one says it has to be stopped first', async ({ app, browser, screen }) => {
  // #12 is still at work: Delete stays off and says why in words.
  await app.open(mock('/s/studio/t/12'));
  await browser.locator('.taskview .stepstrip-main [aria-label="Task actions"]').click();
  const blocked = screen.getByRole('menuitem', /^Delete permanently/);
  await expect(blocked).toHaveAttribute('aria-disabled', 'true');
  await expect(blocked).toHaveText(/Still running: stop the task before deleting it/);
  await browser.keyboard.press('Escape');

  // #13's goal is achieved: Done, although its session idles. Delete closes it and deletes it.
  await app.open(mock('/s/studio/t/13'));
  await expect(browser.locator('.strip-status')).toHaveText(/^Done/);
  await browser.locator('.taskview .stepstrip-main [aria-label="Task actions"]').click();
  await screen.getByRole('menuitem', /^Delete permanently/).click();
  await expect(screen.getByRole('dialog')).toHaveText(/finished session is closed first/);
  await screen.getByRole('button', 'Delete permanently').click();
  await expect(screen.getByText('Task #13 deleted.')).toBeVisible();
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeHidden();
});

// #290 (SPEC-065 END-007): closing a Done task takes a few seconds; the UI says so and a second
// confirmation meanwhile sends nothing.
test('deleting a Done task says so while it runs and sends one request', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/13'));
  await expect(browser.locator('.strip-status')).toHaveText(/^Done/);
  await browser.evaluate(() => {
    const mocked = window as unknown as { __yuliusMock: { holdDelete?: Promise<void>; releaseDelete?: () => void } };
    mocked.__yuliusMock.holdDelete = new Promise<void>((resolve) => { mocked.__yuliusMock.releaseDelete = resolve; });
  });
  const confirmDelete = async () => {
    await browser.locator('.taskview .stepstrip-main [aria-label="Task actions"]').click();
    await screen.getByRole('menuitem', /^Delete permanently/).click();
    await screen.getByRole('button', 'Delete permanently').click();
  };
  await confirmDelete();
  await expect(screen.getByText('Deleting #13…')).toBeVisible();
  await confirmDelete();
  const requests = () => browser.evaluate(() => (window as unknown as { __yuliusMock: { deleteRequests?: number } }).__yuliusMock.deleteRequests || 0);
  expect(await requests()).toBe(1);

  await browser.evaluate(() => (window as unknown as { __yuliusMock: { releaseDelete: () => void } }).__yuliusMock.releaseDelete());
  await expect(screen.getByText('Task #13 deleted.')).toBeVisible();
  await expect(screen.getByText('Deleting #13…')).toBeHidden();
  expect(await requests()).toBe(1);
});

test('a task being stopped says Stopping… on its Delete item and can be stopped again', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await touchStudioTask(browser, 12, { status: 'stopping', activity: null });
  await browser.locator('.taskview .stepstrip-main [aria-label="Task actions"]').click();
  const item = screen.getByRole('menuitem', /^Delete permanently/);
  await expect(item).toHaveAttribute('aria-disabled', 'true');
  await expect(item).toHaveText(/Stopping…/);
  // A stop whose session could not be ended is retried from the same menu (SPEC-065).
  await expect(screen.getByRole('menuitem', /^Stop/)).not.toHaveAttribute('aria-disabled', 'true');
});

// SPEC-229 (task #215, 2026-10-19): after the host rebooted, idle and finished tasks read
// "Yulius restarted while the agent was working", which was untrue. A finished task now comes
// back Closed (server side); a stopped one says the restart ended its session.
test('a session a restart ended says so without claiming the agent was working (unit, in the page)', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const read = await browser.evaluate(async () => {
    const statusUrl = '/assets/status.js';
    const { endedMessage, statusInfo } = await import(statusUrl);
    const lost = endedMessage('stopped_server_lost');
    const closed = statusInfo({ status: 'closed', steps: { done: 8, total: 8 } });
    return { tone: lost.tone, text: lost.text, closed: [closed.label, closed.tone] };
  });
  expect(read).toEqual({
    tone: 'warn',
    text: 'Yulius restarted, which ended this session. Its branch and changes are safe.',
    closed: ['Closed', 'closed'],
  });
});

// SPEC-268 (task #254, 2026-10-22): a session that ended while its sandbox was at its process or
// memory limit says so instead of "The agent stopped unexpectedly"; the cause comes from the exit
// frame, or after a reload from the run's recorded exit reason.
test('a session that ended at a sandbox limit says which (unit, in the page)', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const read = await browser.evaluate(async () => {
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
  });
  expect(read).toEqual({
    pids: 'The agent stopped: the sandbox hit its process limit while it ran (too many processes and threads in this project’s tasks at once). Its branch and changes are safe.',
    memory: 'The agent stopped: the sandbox ran out of memory while it ran. Its branch and changes are safe.',
    plain: 'The agent stopped unexpectedly. Its branch and changes are safe.',
    cancelled: 'You stopped this task. Its branch and changes are safe.',
    causes: ['pids', 'memory', null, null],
  });
});

// SPEC-268 review round 1: the rendered views. #3 "Image pipeline" crashed while its sandbox was
// at its process limit (`limit=pids` in its run's exit reason): after a load, the task's banner
// and its overview both say so.
test('a task that crashed at the sandbox’s process limit says so in its banner and overview', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/3'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#3 Image pipeline');
  await expect(browser.locator('.taskview .term-banner')).toContainText('the sandbox hit its process limit while it ran');
  await app.open(mock('/s/studio/tasks/3'));
  await expect(browser.locator('main')).toContainText('Ended · the sandbox hit its process limit');
});

// SPEC-268 review round 2: the details can arrive after the end banner is drawn (the terminal's
// state frame came first); the banner is drawn again with the limit they name.
test('the end banner names the limit once the task’s details arrive after it', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  await browser.evaluate(() => {
    const w = window as unknown as { __yuliusMock: { holdDetail?: Promise<void> | null }; __releaseDetail?: () => void };
    w.__yuliusMock.holdDetail = new Promise<void>((resolve) => { w.__releaseDetail = resolve; });
    location.hash = '#/s/studio/t/3';
  });
  const banner = browser.locator('.taskview .term-banner');
  await expect(banner).toContainText('The agent stopped unexpectedly.');
  await browser.evaluate(() => (window as unknown as { __releaseDetail?: () => void }).__releaseDetail?.());
  await expect(banner).toContainText('the sandbox hit its process limit while it ran');
});

// SPEC-272 SHR-006 (SPEC-268 review round 3): every detail read (a resync, a steps event, a status
// change) draws the end banner again; a keyboard user on its button keeps the focus there.
test('the end banner keeps keyboard focus when the task’s details are read again', async ({ app, browser }) => {
  await app.open(mock('/s/studio/t/3'));
  await expect(browser.locator('.taskview .term-banner')).toContainText('the sandbox hit its process limit while it ran');
  // The terminal shown first: the focus asked for on open lands as it shows, over a button
  // (terminal-core.js), which a slow machine did after this test focused the banner's
  // (#1120 CI run 2beeaf29).
  await expect.poll(() => browser.evaluate(() => document.querySelector('.taskview .term-host') !== null && document.querySelector('.taskview .term-pending') === null)).toBe(true);
  const label = await browser.evaluate(() => {
    const button = document.querySelector<HTMLButtonElement>('.taskview .term-banner button');
    if (!button) return null;
    button.focus();
    button.dataset.drawn = 'before';
    return button.textContent;
  });
  expect(label).toMatch(/Continue|Try again/);
  await browser.evaluate(() => (window as unknown as { __yuliusMock: { resyncNow: () => void } }).__yuliusMock.resyncNow());
  // The banner was drawn again: the button focused before is gone.
  await expect.poll(() => browser.evaluate(() => document.querySelector('.taskview .term-banner button[data-drawn]') === null)).toBe(true);
  const focused = await browser.evaluate(() => {
    const active = document.activeElement;
    return active && active.closest('.taskview .term-banner') ? active.textContent : null;
  });
  expect(focused).toBe(label);
});

// SPEC-483 GRP-001 to GRP-003 (findings W2, D8): the sidebar's rule and its counters agree with
// the server's (`AttentionFacts::group`): a paused run is Working whatever it waited for; the
// onboarding task a pending sandbox waits for is counted in line; an armed merge keeps even an
// achieved goal out of Done.
test('a paused task, a waiting onboarding task and an armed merge are counted as the server counts them (unit, in the page)', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const read = await browser.evaluate(async () => {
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
  });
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
test('a conflicting pull request and a spec that does not say done keep a task out of Done (unit, in the page)', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const read = await browser.evaluate(async () => {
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
  });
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

test('a stopped turn shows its staging wait until the outcome arrives', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const rows = await browser.evaluate(async () => {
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
  });
  const row = ['working', 'Waiting for the merged revision’s full suite', 'needs', 'needs'];
  expect(rows).toEqual([row, ['needs', 'Parked to free its session · resumes when you write to it', 'needs', 'needs']]);
});

test('a mounted task clears the staging wait when the outcome is delivered', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  const strip = browser.locator('.strip-status');
  await touchStudioTask(browser, 12, { activity: 'waiting', staging_wait: 'Waiting for staging to deploy and verify' });
  await expect(strip).toHaveText(/Waiting for staging to deploy and verify/);
  await touchStudioTask(browser, 12, { staging_wait: null, staging_outcome: 'Staging gate failed · delivery::gate at 7713224a587f' });
  await expect(strip).toHaveText(/Your turn.*Staging gate failed.*delivery::gate/);
  const listed = screen.getByRole('region', 'Needs you').getByRole('link', /Checkout API/);
  await expect(listed).toBeVisible();
  await expect(listed).toHaveAttribute('title', /Staging gate failed.*delivery::gate at 7713224a587f/);
});

test('a parked detail supplies and clears the staging wait in the shared list', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const observed = await browser.evaluate(async () => {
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
  });
  expect(observed).toEqual(['Waiting for staging to deploy and verify', null]);
});
