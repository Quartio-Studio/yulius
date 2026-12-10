import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, mock, terminalShown, touchTask } from './support.ts';

failOnPageErrors();

// SPEC-512 part 1 (#1412): a task whose turn ended and that waits for a person is parked after a
// grace period: its session ends, the task stays where the list showed it and resumes when someone
// writes to it.

// SPEC-512 PRK-008: the Capacity card shows working sessions of the limit, and parked, idle and
// queued ones apart, with when an idle session parks.
test('the Capacity card shows working and parked sessions apart (unit, in the page)', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const read = await browser.evaluate(async () => {
    const layoutUrl = '/assets/layout.js';
    const { capacityPanel } = await import(layoutUrl);
    const tile = (sessions: Record<string, number>) => {
      const panel = capacityPanel({ subscriptions: 1, sessions });
      const found = [...panel.querySelectorAll('.stat-tile')].find((t) => t.textContent.startsWith('Sessions'));
      return found ? [found.querySelector('.tile-value').textContent, [...found.querySelectorAll('.stat-detail')].map((d) => d.textContent)] : null;
    };
    return {
      busy: tile({ working: 8, limit: 8, idle: 2, parked: 13, queued: 3, park_after_ms: 1800000 }),
      quiet: tile({ working: 1, limit: 8, idle: 0, parked: 0, queued: 0, park_after_ms: 0 }),
      none: capacityPanel({ subscriptions: 1 }).textContent.includes('Sessions'),
    };
  });
  expect(read).toEqual({
    busy: ['8 / 8 working', ['13 parked · 2 idle · 3 queued', 'Idle sessions park after 30 min']],
    quiet: ['1 / 8 working', ['None parked', 'Parking is off']],
    none: false,
  });
});

// What a person sees: a parked task's row and strip, and a queued task's reason on its page.
test('a parked task shows where it was, marked parked; a queued task page says why it waits', async ({ app, browser, screen }) => {
  // No ambient activity: the mock's own changes would regroup the list under the test.
  await app.open(mock('/s/studio/t/13', '&ambient=0'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#13 Improve the code');
  await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'done' });
  await expect(browser.locator('.strip-status')).toHaveText(/· parked/);
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await touchTask(browser, 'sb_studio', 13, { status: 'queued', activity: null, queue_reason: 'Waiting for a free session: 8 of 8 in use' });
  await expect(browser.locator('.strip-status')).toHaveText(/Queued · Waiting for a free session: 8 of 8 in use/);
  // A task that nothing holds says which start of the queue keeps it (SPEC-689 QWT-006).
  const late = 'A session is free, but the queue has been starting #12 for over 5 min and has not come to this task. The queue goes on when that start returns or Yulius is restarted; Yulius\'s log may say what it waits for.';
  await touchTask(browser, 'sb_studio', 13, { status: 'queued', activity: null, queue_reason: late });
  await expect(browser.locator('.strip-status')).toHaveText(`Queued · ${late}`);
});

// SPEC-553 PRK-101, PRK-102: a parked Codex/Claude task renders the calm info-tone parked banner
// with a visible Resume button (distinct from a crash or operator stop), offers Resume and Reply
// in the waiting bar for its owner, and wakes via Resume or Reply while keeping stopped tasks inert.
test('a parked task terminal shows its parked banner and Resume action, distinct from a crash, and wakes on Resume or Reply', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/13', '&ambient=0'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#13 Improve the code');

  // Verify termsocket.js treats parked as a non-live session state so the banner renders on load.
  const ended = await browser.evaluate(async () => {
    const { isEndedStatus } = await import('/assets/termsocket.js');
    return {
      parked: isEndedStatus('parked'),
      running: isEndedStatus('running'),
      stopped: isEndedStatus('stopped_cancelled'),
      crashed: isEndedStatus('stopped_crashed'),
    };
  });
  expect(ended).toEqual({ parked: true, running: false, stopped: true, crashed: true });

  // Connect a Codex account in the mock DB so Resume/Reply work on a Codex task too.
  await browser.evaluate(() => {
    (window as unknown as { __yuliusMock: { connectCodex: () => void } }).__yuliusMock.connectCodex();
  });

  // Park the task in "Your turn · parked" (the quartio-v2 #323 / #324 state).
  await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'waiting', harness: 'codex' });
  const infoBanner = browser.locator('.term-banner-info');
  await expect(infoBanner).toBeVisible();
  await expect(infoBanner).toHaveText(/parked this idle session/);
  await expect(infoBanner.getByRole('button', { name: 'Resume' })).toBeVisible();
  await expect(browser.locator('.term-banner-warn')).toHaveCount(0);
  await expect(browser.locator('.term')).toHaveAttribute('data-cursor-blink', 'false');

  // Waiting attention bar uses calm `.waiting` info styling (never warning), offers Resume + Reply.
  const bar = browser.locator('.attention-bar');
  await expect(bar).toBeVisible();
  await expect(bar).toHaveAttribute('class', /\bwaiting\b/);
  await expect(bar).toHaveText(/This idle session was parked \(your turn\)/);
  await expect(bar.getByRole('button', { name: 'Resume' })).toBeVisible();
  await expect(bar.getByRole('button', { name: 'Reply' })).toBeVisible();

  // Compare against a crash: crash shows a warning banner with Continue, not the parked info banner,
  // and typing into a crashed terminal MUST NOT wake it.
  await touchTask(browser, 'sb_studio', 13, { status: 'stopped_crashed', activity: null });
  await expect(browser.locator('.term-banner-warn')).toBeVisible();
  await expect(browser.locator('.term-banner-warn')).toHaveText(/The agent stopped/);
  await expect(browser.locator('.term-banner-warn').getByRole('button', { name: 'Continue' })).toBeVisible();
  await browser.locator('.xterm-helper-textarea').focus();
  await browser.keyboard.type('do not wake crash');
  await expect(browser.locator('.term-banner-warn')).toBeVisible();

  // Compare against an operator stop: shows stopped banner and typing MUST NOT wake it.
  await touchTask(browser, 'sb_studio', 13, { status: 'stopped_cancelled', activity: null });
  await expect(browser.locator('.term-banner-info')).toHaveText(/You stopped this task/);
  await browser.locator('.xterm-helper-textarea').focus();
  await browser.keyboard.type('do not wake');
  await expect(browser.locator('.term-banner-info')).toHaveText(/You stopped this task/);

  // Back to parked: clicking Resume in the banner wakes the task into running through POST /continue.
  await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'waiting' });
  await expect(infoBanner.getByRole('button', { name: 'Resume' })).toBeVisible();
  await infoBanner.getByRole('button', { name: 'Resume' }).click();
  await expect(browser.locator('.strip-status')).not.toHaveText(/Starting|· parked/);
  await expect(browser.locator('.term-banner-info')).toHaveCount(0);
  await expect(browser.locator('.term')).toHaveAttribute('data-cursor-blink', 'true');

  // The next idle park is announced asynchronously. Exercise a park that arrives
  // after the ordinary five-second button assertion budget (#1501).
  await browser.evaluate(() => {
    type Mock = { touchTask(sandbox: string, number: number, changes: Record<string, string>): void };
    const db = (window as unknown as { __yuliusMock: Mock }).__yuliusMock;
    setTimeout(() => db.touchTask('sb_studio', 13, { status: 'parked', activity: 'waiting' }), 6_500);
  });
  await expect(bar).toHaveText(/This idle session was parked \(your turn\)/, { timeout: 15_000 });
  await expect(bar.getByRole('button', { name: 'Reply' })).toBeVisible();
  await bar.getByRole('button', { name: 'Reply' }).click();
  await bar.getByRole('textbox', { name: 'Reply to the agent' }).fill('Check CI status');
  await bar.getByRole('button', { name: 'Send' }).click();
  await expect(browser.locator('.strip-status')).not.toHaveText(/Starting|· parked/);

  await expect.poll(() => browser.evaluate(() => {
    type Session = { lines: unknown[] };
    const db = (window as unknown as { __yuliusMock: { sessions: Map<string, Session> } }).__yuliusMock;
    return db.sessions.get('tsk_studio_13')?.lines.some(line => typeof line === 'string' && line.replace(/\x1b\[[\d;]*m/g, '') === '> Check CI status');
  })).toBe(true);

  // Park again and type across BOTH `parked` and `starting` before `running`: all typed characters
  // stay buffered with zero terminal error notices and are delivered once the session runs.
  await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'waiting' });
  await expect(infoBanner).toBeVisible();
  await browser.locator('.xterm-helper-textarea').focus();
  await browser.keyboard.type('hel');
  await expect(browser.locator('.strip-status')).toHaveText(/Starting/);
  await browser.keyboard.type('lo');
  await browser.keyboard.press('Enter');
  await expect(browser.locator('.strip-status')).not.toHaveText(/Starting|· parked/);
  await expect(browser.locator('.term-notice')).not.toBeVisible();
  await expect(browser.locator('.xterm-rows')).toHaveText(/hello/);

  // Non-owner ownership boundary: another user's parked task never exposes Resume or Reply.
  await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'waiting', owner: { login: 'anna-q' } });
  await expect(bar.getByRole('button', { name: 'Resume' })).toHaveCount(0);
  await expect(bar.getByRole('button', { name: 'Reply' })).toHaveCount(0);

  // Initial-load parked view: navigating directly to an already-parked task renders the calm
  // parked banner, visible Resume action, and disabled cursor blink on first paint.
  await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'waiting', owner: { login: 'mkarp' } });
  await browser.evaluate(() => { window.location.hash = '#/s/studio'; });
  await expect(screen.getByRole('link', /Improve the code/)).toBeVisible();
  await screen.getByRole('link', /Improve the code/).click();
  await expect(browser.locator('.term-banner-info')).toBeVisible();
  await expect(browser.locator('.term-banner-info').getByRole('button', { name: 'Resume' })).toBeVisible();
  await expect(browser.locator('.term')).toHaveAttribute('data-cursor-blink', 'false');
});

type TerminalViewer = { push(message: string): void };
type ParkedSession = {
  cols: number;
  rows: number;
  task: { status: string };
  parkedScreen: { cols: number; rows: number; text: string } | null;
  viewers: Set<TerminalViewer>;
  receive(viewer: TerminalViewer, data: string): void;
  sendStates(): void;
  sendSnapshot(viewer: TerminalViewer): void;
  state(): string;
  snapshot(): string;
};
type TerminalMock = { __yuliusMock: { sessions: Map<string, ParkedSession> } };

for (const status of ['parked', 'queued', 'starting', 'waiting_capacity']) {
  test(`the owner sees every row of a parked screen while the task is ${status}`, async ({ app, browser }) => {
    await browser.setViewport({ width: 390, height: 844 });
    await app.open(mock('/s/studio/t/12', '&still=1'));
    await terminalShown(browser);
    await browser.evaluate((status) => {
      const session = (window as unknown as TerminalMock).__yuliusMock.sessions.get('tsk_studio_12')!;
      session.task.status = status;
      session.parkedScreen = {
        cols: 220, rows: 90,
        text: '\x1b[2J\x1b[HLast answer begins\x1b[89;1HLast answer ends\x1b[90;1HYulius parked this session. Write to resume.',
      };
      session.sendStates();
      for (const viewer of session.viewers) session.sendSnapshot(viewer);
    }, status);
    const rows = browser.locator('.taskview .xterm-rows > div');
    await expect(rows).toHaveCount(90);
    await expect(rows.first()).toHaveText(/Last answer begins/);
    // A phone's resize can arrive after the first rows of the saved screen are visible.
    const afterResize = await browser.evaluate(() => {
      const session = (window as unknown as TerminalMock).__yuliusMock.sessions.get('tsk_studio_12')!;
      for (const viewer of session.viewers) session.receive(viewer, JSON.stringify({ type: 'resize', cols: 44, rows: 28 }));
      return { state: JSON.parse(session.state()), snapshot: session.snapshot() };
    });
    await expect(rows.nth(88)).toHaveText(/Last answer ends/);
    expect(afterResize.snapshot).toContain('Last answer ends');
    expect(afterResize.state).toMatchObject({ parked_screen: true, attempt_seq: null, rows: 90, cols: 220 });
    await expect(rows.last()).toHaveText(/Write to resume/);
    // Opening a parked page receives state and snapshot. Staying connected also receives exit.
    if (status === 'parked') {
      await browser.evaluate(() => {
        const session = (window as unknown as TerminalMock).__yuliusMock.sessions.get('tsk_studio_12')!;
        for (const viewer of session.viewers) viewer.push(JSON.stringify({ type: 'exit', status: 'parked', code: 0 }));
      });
      await expect(rows).toHaveCount(90);
      await expect(rows.last()).toHaveText(/Write to resume/);
    }
    const fits = await browser.evaluate(() => {
      const host = document.querySelector('.taskview .term-host')!.getBoundingClientRect();
      const grid = document.querySelector('.taskview .xterm-rows')!.getBoundingClientRect();
      const notice = document.querySelector('.taskview .xterm-rows > div:last-child')!.getBoundingClientRect();
      return grid.left >= host.left - 1 && grid.right <= host.right + 1 && grid.top >= host.top - 1 && notice.bottom <= host.bottom + 1;
    });
    expect(fits).toBe(true);
    if (status === 'waiting_capacity') {
      // Offer the same desktop grid on resume. A phone that still mirrors it would show 90 rows.
      await browser.evaluate(() => {
        const session = (window as unknown as TerminalMock).__yuliusMock.sessions.get('tsk_studio_12')!;
        session.parkedScreen = null;
        session.cols = 220;
        session.rows = 90;
        session.sendStates();
      });
      await expect(browser.locator('.taskview .term-host.term-mirror')).toHaveCount(0);
      await expect(rows).not.toHaveCount(90);
    }
  });
}

test('a cold task page recovers when its other list request succeeds', async ({ app, browser, screen }) => {
  await browser.addInitScript(() => {
    const w = window as unknown as { __yuliusTaskListReply: (url: string) => Promise<Response | undefined>; releaseList: () => void };
    let reads = 0;
    w.__yuliusTaskListReply = async (url) => {
      if (!String(url).includes('/sb_studio/tasks?archived=false')) return;
      const request = ++reads;
      if (request === 1) await new Promise<void>(resolve => { w.releaseList = resolve; });
      if (request === 2) return new Response(JSON.stringify({ error: { code: 'unavailable', message: 'fixture list unavailable' } }), { status: 503 });
    };
  });
  await app.open(mock('/s/studio/t/13', '&ambient=0'));
  await expect(screen.getByText(/Couldn’t load the tasks of studio/i).first()).toBeVisible();
  await browser.evaluate(() => (window as unknown as { releaseList: () => void }).releaseList());
  await expect(browser.locator('.task-row').first()).toBeVisible();
  await expect(browser.locator('.taskview .strip-status')).toBeVisible();
  await expect(screen.getByText(/Couldn’t load the tasks of studio/i)).toHaveCount(0);
});

test('an aborted task-list fixture cannot return its held reply', async ({ app, browser }) => {
  await app.open(mock('/settings'));
  const result = await browser.evaluate(async () => {
    const url = '/assets/mock.js';
    const { createMockTransport } = await import(url);
    const mock = createMockTransport(new URLSearchParams('ambient=0'));
    let release!: (response: Response) => void;
    const held = new Promise<Response>(resolve => { release = resolve; });
    const w = window as unknown as { __yuliusTaskListReply?: () => Promise<Response> };
    w.__yuliusTaskListReply = () => held;
    const controller = new AbortController();
    const read = mock.fetch('/api/sandboxes/sb_studio/tasks?archived=false', { signal: controller.signal })
      .then((r: Response) => String(r.status), (e: Error) => e.name);
    controller.abort();
    release(new Response(null, { status: 200 }));
    delete w.__yuliusTaskListReply;
    return await read;
  });
  expect(result).toBe('AbortError');
});

test('retrying a cold archived task opens it with one archive lookup', async ({ app, browser }) => {
  type Fixture = { allowActiveList: boolean; archiveReads: number; __yuliusTaskListReply: (url: string) => Response | undefined };
  await browser.addInitScript(() => {
    const w = window as unknown as Fixture;
    w.archiveReads = 0;
    w.__yuliusTaskListReply = (url) => {
      if (!String(url).includes('/sb_studio/tasks?archived=')) return;
      const archived = String(url).includes('archived=true');
      if (archived ? ++w.archiveReads === 1 : w.allowActiveList) return;
      return new Response(JSON.stringify({ error: { code: 'unavailable', message: 'fixture list unavailable' } }), { status: 503 });
    };
  });
  await app.open(mock('/s/studio/t/1', '&ambient=0'));
  const retry = browser.locator('main .load-error button');
  await expect(retry).toBeVisible();
  await browser.evaluate(() => { (window as unknown as Fixture).allowActiveList = true; });
  await retry.click();
  await expect(browser.locator('.taskview .strip-status')).toBeVisible();
  expect(await browser.evaluate(() => (window as unknown as Fixture).archiveReads)).toBe(1);
});

for (const scenario of [
  { title: 'two successful active lists recover the same archived task only once', number: 1, failArchive: false },
  { title: 'an active task in the retry list wins over the held archive list', number: 13, failArchive: false },
  { title: 'an active task in the retry list wins over a failed archive lookup', number: 13, failArchive: true },
  { title: 'an active task in a later retry list reopens a cold missing task page', number: 13, failArchive: false, archiveFirst: true },
]) {
  test(scenario.title, async ({ app, browser }) => {
    type Fixture = {
      __yuliusTaskListReply: (url: string) => Promise<Response | undefined>;
      __yuliusMock: { tasks: { sandbox_id: string; number: number; title: string }[] };
      failArchive: boolean; releaseOriginal: () => void; releaseRetry?: () => void; releaseArchive?: () => void; archiveReads: number;
    };
    await browser.addInitScript(() => {
      const w = window as unknown as Fixture;
      let activeReads = 0;
      w.archiveReads = 0;
      w.__yuliusTaskListReply = async (url) => {
        if (!String(url).includes('/sb_studio/tasks?archived=')) return;
        if (String(url).includes('archived=true')) {
          if (++w.archiveReads === 1) {
            await new Promise<void>(resolve => { w.releaseArchive = resolve; });
            if (!w.failArchive) return;
          }
        } else {
          const read = ++activeReads;
          if (read === 1) {
            await new Promise<void>(resolve => { w.releaseOriginal = resolve; });
            return new Response('[]', { headers: { 'Content-Type': 'application/json' } });
          }
          if (read === 3) {
            await new Promise<void>(resolve => { w.releaseRetry = resolve; });
            w.__yuliusMock.tasks.find(t => t.sandbox_id === 'sb_studio' && t.number === 13)!.title = 'Retry list arrived';
            return;
          }
        }
        return new Response(JSON.stringify({ error: { code: 'unavailable', message: 'fixture list unavailable' } }), { status: 503 });
      };
    });
    await app.open(mock(`/s/studio/t/${scenario.number}`, '&ambient=0'));
    await browser.evaluate((failArchive) => { (window as unknown as Fixture).failArchive = failArchive; }, scenario.failArchive);
    await browser.locator('main .load-error button').click();
    await expect.poll(() => browser.evaluate(() => Boolean((window as unknown as Fixture).releaseRetry))).toBe(true);
    await browser.evaluate(() => (window as unknown as Fixture).releaseOriginal());
    await expect.poll(() => browser.evaluate(() => Boolean((window as unknown as Fixture).releaseArchive))).toBe(true);
    if (scenario.archiveFirst) {
      await browser.evaluate(() => (window as unknown as Fixture).releaseArchive!());
      await expect(browser.locator('main').getByText('Task not found')).toBeVisible();
    }
    await browser.evaluate(() => (window as unknown as Fixture).releaseRetry!());
    await expect(browser.locator('.sidebar .task-row:has-text("Retry list arrived")')).toBeVisible();
    if (!scenario.archiveFirst) await browser.evaluate(() => (window as unknown as Fixture).releaseArchive!());
    await expect(browser.locator('.taskview .strip-status')).toBeVisible();
    expect(await browser.evaluate(() => (window as unknown as Fixture).archiveReads)).toBe(1);
  });
}

test('the sidebar keeps verified unfinished parked work under Needs you with a healthy Git chip', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0'));
  type Fixture = { __yuliusMock: { tasks: { id: string; stepsList: { status: string }[] }[];
    touchTask(s: string, n: number, fields: object): void; changePull(s: string, n: number, fields: object): void } };
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
    db.changePull('sb_studio', 520, { checks: 'success' });
    db.touchTask('sb_studio', 13, {
      status: 'parked', activity: 'done', stepsList: task.stepsList.map(step => ({ ...step, status: 'done' })),
      parked_needs_you: false, parked_pr: { number: 520, open: true },
    });
  });
  const task = /PR #520\s*, pull request, open, checks passed.*Improve the code/;
  await expect(screen.getByRole('region', 'Done').getByRole('link', task)).toBeVisible();
  await touchTask(browser, 'sb_studio', 13, { parked_needs_you: true });
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', task)).toBeVisible();
  await touchTask(browser, 'sb_studio', 13, { parked_needs_you: false });
  await expect(screen.getByRole('region', 'Done').getByRole('link', task)).toBeVisible();
  for (const flag of ['spec_unfinished', 'goal_unfinished']) {
    await touchTask(browser, 'sb_studio', 13, { [flag]: true });
    await expect(screen.getByRole('region', 'Needs you').getByRole('link', task)).toBeVisible();
    await touchTask(browser, 'sb_studio', 13, { [flag]: false });
    await expect(screen.getByRole('region', 'Done').getByRole('link', task)).toBeVisible();
  }
});

test('the sidebar follows parked PR reruns while the Git overview is held', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0'));
  await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'done', parked_needs_you: false, parked_pr: { number: 520, open: true } });
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  await browser.evaluate(() => {
    (window as unknown as { __yuliusMock: { holdGitReads: boolean } }).__yuliusMock.holdGitReads = true;
  });
  for (const fails of [true, false]) {
    await browser.evaluate((red) => {
      type Mock = { tasks: { id: string; parked_needs_you?: boolean }[]; changePull(sandbox: string, number: number, changes: object): void };
      const db = (window as unknown as { __yuliusMock: Mock }).__yuliusMock;
      // The summary changes on the server. The only event is the PR watch.
      db.tasks.find((t) => t.id === 'tsk_studio_13')!.parked_needs_you = red;
      db.changePull('sb_studio', 520, { checks: red ? 'failure' : 'success' });
    }, fails);
    await expect(screen.getByRole('region', fails ? 'Needs you' : 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  }
});

test('a verified parked recovery displaces an earlier failing chip only for the same PR', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0'));
  type Fixture = { __yuliusMock: {
    holdGitReads: boolean; tasks: { id: string; parked_needs_you?: boolean; parked_pr?: { number: number; open: boolean }; title: string }[];
    changePull(s: string, n: number, changes: object): void; touchTask(s: string, n: number, changes: object): void;
  } };
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    db.touchTask('sb_studio', 13, { status: 'parked', activity: 'done', parked_needs_you: true, parked_pr: { number: 520, open: true } });
    db.changePull('sb_studio', 520, { checks: 'failure' });
  });
  const chip = /PR #520\s*, pull request, open, checks fail.*Improve the code/;
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', chip)).toBeVisible();
  for (const number of [521, 520]) {
    await browser.evaluate((number) => {
      const db = (window as unknown as Fixture).__yuliusMock;
      db.holdGitReads = true;
      const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
      task.parked_needs_you = false;
      task.parked_pr = { number, open: true };
      db.tasks.find(t => t.id === 'tsk_studio_12')!.title = 'Verified alongside PR ' + number;
      db.changePull('sb_studio', 520, { checks: 'success' });
    }, number);
    await expect(browser.locator('.task-row').getByText('Verified alongside PR ' + number)).toBeVisible();
    await expect(screen.getByRole('region', number === 520 ? 'Done' : 'Needs you').getByRole('link', chip)).toBeVisible();
  }
});

for (const [name, finishActive, rename] of [
  ['the parked terminal shows a completed plan after the watch observes the last step finish', true, false],
  ['the parked terminal keeps the active ordinal when a later step finishes', false, false],
  ['the parked terminal keeps the active ordinal after a case-only title edit', false, true],
] as const) {
  test(name, async ({ app, browser, screen }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
    type Fixture = { releaseDetail: () => void; __yuliusMock: { holdDetail?: Promise<void>; tasks: { id: string; stepsList: { status: string; title: string }[] }[];
      holdGitReads: boolean; changePull(s: string, n: number, fields: object): void;
      touchTask(s: string, n: number, fields: object): void } };
    await browser.evaluate(finishActive => {
      const db = (window as unknown as Fixture).__yuliusMock;
      const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
      db.touchTask('sb_studio', 13, { status: 'parked', activity: 'done', parked_needs_you: true,
        parked_pr: { number: 520, open: true }, stepsList: task.stepsList.map((step, i) => ({ ...step, status: i === 1 ? 'in_progress' : !finishActive && i === 6 ? 'pending' : 'done' })) });
      location.hash = `/s/studio/t/13`;
    }, finishActive);
    await expect(browser.locator('.step-count')).toHaveText('Step 2/7');
    await browser.evaluate(({ finishActive, rename }) => {
      const db = (window as unknown as Fixture).__yuliusMock;
      db.holdGitReads = true;
      db.holdDetail = new Promise<void>(resolve => { (window as unknown as Fixture).releaseDetail = resolve; });
      const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
      task.stepsList[finishActive ? 1 : 6].status = 'done';
      if (rename) task.stepsList[1].title = task.stepsList[1].title.toUpperCase();
      Object.assign(task, { parked_needs_you: !finishActive });
      db.changePull('sb_studio', 520, { checks: 'success' });
    }, { finishActive, rename });
    await expect(browser.locator('.stepstrip [role=progressbar]')).toHaveAttribute('aria-label', finishActive ? /^7 of 7 steps done/ : /^6 of 7 steps done/);
    await expect(screen.getByRole('region', finishActive ? 'Done' : 'Needs you').getByRole('link', /Improve the code/)).toBeVisible();
    await expect(browser.locator('.step-count')).toHaveText(finishActive ? 'Step 7/7' : 'Step 2/7');
    await browser.evaluate(() => (window as unknown as Fixture).releaseDetail());
  });
}

const parkedPages = [['terminal', 't', '.strip-status'], ['Task Info', 'tasks', '.gt-state']] as const;

for (const [page, route, statusSelector] of parkedPages) {
  test(`${page} drops a resolved owner action when a parked PR later needs attention`, async ({ app, browser, screen }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
    type Fixture = { __yuliusMock: { tasks: { id: string; parked_needs_you?: boolean; needs_you_notice?: object }[];
      holdGitReads: boolean; touchTask(s: string, n: number, f: object): void; changePull(s: string, n: number, f: object): void } };
    await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'done', needs_you_notice: { happened: 'Old owner action', action: 'Choose the old option' }, parked_needs_you: true, parked_pr: { number: 520, open: true } });
    await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Improve the code/)).toBeVisible();
    await browser.evaluate((route) => {
      const db = (window as unknown as Fixture).__yuliusMock;
      db.holdGitReads = true;
      location.hash = `/s/studio/${route}/13`;
    }, route);
    if (page === 'Task Info') await expect(browser.locator('.ti-kv')).toBeVisible();
    const strip = browser.locator(page === 'Task Info' ? '.gt-meta' : statusSelector);
    await expect(strip).toHaveText(/Old owner action/);
    for (const needs of [false, true]) {
      await browser.evaluate(needs => {
        const db = (window as unknown as Fixture).__yuliusMock;
        const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
        delete task.needs_you_notice;
        task.parked_needs_you = needs;
        db.changePull('sb_studio', 520, { checks: needs ? 'failure' : 'success' });
      }, needs);
      await expect(strip).toHaveText(needs ? /Your turn.*parked/ : /Done.*parked/);
    }
    await expect(strip).not.toHaveText(/Old owner action/);
  });
}

for (const [page, route, statusSelector] of parkedPages) {
  test(`an older ${page} detail cannot undo a verified parked rerun`, async ({ app, browser }) => {
    await app.open(mock(`/s/studio/${route}/13`, '&ambient=0&pullgap=0'));
    const state = browser.locator(statusSelector);
    await expect(state).toBeVisible();
    type Fixture = {
      __release: () => void;
      __yuliusMock: {
        detailReads?: Record<string, number>; holdDetail?: Promise<void>; heldDetailAnswered?: boolean;
        holdGitReads: boolean; tasks: { id: string; parked_needs_you?: boolean }[];
        changePull(sid: string, pr: number, changes: object): void;
      };
    };
    await expect.poll(() => browser.evaluate(() => Boolean((window as unknown as Fixture).__yuliusMock.detailReads?.tsk_studio_13))).toBe(true);
    await browser.evaluate(() => {
      const w = window as unknown as Fixture;
      w.__yuliusMock.holdDetail = new Promise<void>(resolve => { w.__release = resolve; });
    });
    await touchTask(browser, 'sb_studio', 13, { status: 'parked', activity: 'done', parked_needs_you: false, parked_pr: { number: 520, open: true } });
    await expect(state).toHaveText(/Done.*parked/);
    await expect.poll(() => browser.evaluate(() => !(window as unknown as Fixture).__yuliusMock.holdDetail)).toBe(true);
    await browser.evaluate(() => {
      const db = (window as unknown as Fixture).__yuliusMock;
      db.holdGitReads = true;
      db.tasks.find(t => t.id === 'tsk_studio_13')!.parked_needs_you = true;
      db.changePull('sb_studio', 520, { checks: 'failure' });
    });
    await expect(state).toHaveText(/Your turn.*parked/);
    await touchTask(browser, 'sb_studio', 13, { title: 'Renamed during detail read' });
    const title = browser.locator(page === 'terminal' ? '.step-task' : '.gt-title');
    await expect(title).toHaveText(/Renamed during detail read/);
    await browser.evaluate(() => (window as unknown as Fixture).__release());
    await expect.poll(() => browser.evaluate(() => Boolean((window as unknown as Fixture).__yuliusMock.heldDetailAnswered))).toBe(true);
    await expect(state).toHaveText(/Your turn.*parked/);
    await expect(title).toHaveText(/Renamed during detail read/);
  });
}

test('the parked terminal uses its fresh detail when a step reopens in the same second', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0'));
  type Task = { id: string; stepsList: { status: string }[]; parked_needs_you?: boolean };
  type Fixture = { __yuliusMock: { tasks: Task[]; touchTask(sid: string, number: number, changes: object): void } };
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
    db.touchTask('sb_studio', 13, {
      status: 'parked', activity: 'done', stepsList: task.stepsList.map(step => ({ ...step, status: 'done' })),
      parked_needs_you: false, parked_pr: { number: 520, open: true },
    });
  });
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  await browser.evaluate(() => {
    const task = (window as unknown as Fixture).__yuliusMock.tasks.find(t => t.id === 'tsk_studio_13')!;
    task.stepsList[task.stepsList.length - 1].status = 'pending';
    task.parked_needs_you = true;
    location.hash = '/s/studio/t/13';
  });
  await expect(browser.locator('.step-count')).toHaveText('Step 6/7');
  await expect(browser.locator('.strip-status')).toHaveText(/Your turn.*parked/);
});

for (const [page, route, statusSelector] of parkedPages) {
  for (const initial of [false, true]) {
    test(`a parked ${page} detail follows a rerun back to the original ${initial ? 'Needs you' : 'Done'} group`, async ({ app, browser, screen }) => {
      await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
      type Task = { id: string; title: string; stepsList: { status: string }[]; parked_needs_you?: boolean };
      type Fixture = { __yuliusMock: { tasks: Task[]; holdGitReads: boolean; changePull(s: string, n: number, fields: object): void; touchTask(s: string, n: number, fields: object): void } };
      await browser.evaluate((needs) => {
        const db = (window as unknown as Fixture).__yuliusMock;
        const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
        db.touchTask('sb_studio', 13, {
          status: 'parked', activity: 'done', stepsList: task.stepsList.map(step => ({ ...step, status: 'done' })),
          parked_needs_you: needs, parked_pr: { number: 520, open: true },
        });
      }, initial);
      const region = screen.getByRole('region', initial ? 'Needs you' : 'Done');
      await expect(region.getByRole('link', /Improve the code/)).toBeVisible();
      await browser.evaluate(({ needs, route }) => {
        const db = (window as unknown as Fixture).__yuliusMock;
        db.holdGitReads = true;
        db.tasks.find(t => t.id === 'tsk_studio_13')!.parked_needs_you = !needs;
        location.hash = `/s/studio/${route}/13`;
      }, { needs: initial, route });
      const strip = browser.locator(statusSelector);
      await expect(strip).toHaveText(initial ? /Done.*parked/ : /Your turn.*parked/);
      await browser.evaluate((needs) => {
        const db = (window as unknown as Fixture).__yuliusMock;
        db.tasks.find(t => t.id === 'tsk_studio_13')!.parked_needs_you = needs;
        db.tasks.find(t => t.id === 'tsk_studio_12')!.title = 'New list arrived';
        db.changePull('sb_studio', 520, { checks: needs ? 'failure' : 'success' });
      }, initial);
      await expect(browser.locator('.task-row').getByText('New list arrived')).toBeVisible();
      await expect(region.getByRole('link', /Improve the code/)).toBeVisible();
      await expect(strip).toHaveText(initial ? /Your turn.*parked|checks failing.*parked/ : /Done.*parked/);
    });
  }
}

for (const [page, route, statusSelector] of parkedPages) {
  test(`${page} clears a stale PR identity when the new parked detail omits it`, async ({ app, browser, screen }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0'));
    type Task = { id: string; title: string; stepsList: { status: string }[]; parked_needs_you?: boolean; parked_pr?: object };
    type Fixture = { __yuliusMock: { tasks: Task[]; changePull(s: string, n: number, fields: object): void; touchTask(s: string, n: number, fields: object): void } };
    await browser.evaluate(() => {
      const db = (window as unknown as Fixture).__yuliusMock;
      const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
      db.touchTask('sb_studio', 13, {
        status: 'parked', activity: 'done', stepsList: task.stepsList.map(step => ({ ...step, status: 'done' })),
        parked_needs_you: true, parked_pr: { number: 520, open: true },
      });
      db.changePull('sb_studio', 520, { checks: 'failure' });
    });
    await expect(screen.getByRole('region', 'Needs you').getByRole('link', /checks failing.*Improve the code/)).toBeVisible();
    await browser.evaluate((route) => {
      const task = (window as unknown as Fixture).__yuliusMock.tasks.find(t => t.id === 'tsk_studio_13')!;
      task.parked_needs_you = false;
      delete task.parked_pr;
      task.title = 'Detail read completed';
      location.hash = `/s/studio/${route}/13`;
    }, route);
    await expect(browser.locator(page === 'terminal' ? '.step-task' : '.gt-title')).toHaveText(/Detail read completed/);
    await expect(browser.locator(statusSelector)).toHaveText(/PR #520.*checks failing.*parked/);
  });
}

test('Task Info shows verified completion in the header, Now and sidebar while the PR chip shows its last checks', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
  await browser.evaluate(() => {
    type Fixture = { __yuliusMock: { tasks: { id: string; stepsList: { status: string }[] }[];
      touchTask(s: string, n: number, fields: object): void; changePull(s: string, n: number, fields: object): void } };
    const db = (window as unknown as Fixture).__yuliusMock;
    const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
    db.touchTask('sb_studio', 13, { status: 'parked', activity: 'done', parked_needs_you: true,
      parked_pr: { number: 520, open: true }, stepsList: task.stepsList.map(s => ({ ...s, status: 'done' })) });
    db.changePull('sb_studio', 520, { checks: 'failure' });
  });
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /checks failing.*Improve the code/)).toBeVisible();
  await browser.evaluate(() => {
    type Fixture = { __yuliusMock: { holdGitReads: boolean; tasks: { id: string; parked_needs_you?: boolean }[] } };
    const db = (window as unknown as Fixture).__yuliusMock;
    db.holdGitReads = true;
    db.tasks.find(t => t.id === 'tsk_studio_13')!.parked_needs_you = false;
    location.hash = '/s/studio/tasks/13';
  });
  await expect(browser.locator('.gt-meta .tl-pr-chip')).toHaveAttribute('aria-label', /PR #520.*failing/);
  await expect(browser.locator('.gt-state')).toHaveText(/Done.*parked/);
  await expect(browser.locator('.ti-stat').nth(1)).toHaveText(/Now.*done/i);
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
});

test('Task Info waits for the parked subscription email when its ID changes under the same name', async ({ app, browser }) => {
  await app.open(mock('/s/studio/tasks/14', '&ambient=0'));
  const subscription = browser.locator('.ti-kv dt:text-is("Subscription") + dd');
  await expect(subscription).toHaveText(/Claude #2.*team@example.com/);
  type Fixture = { release: () => void; __yuliusMock: {
    holdDetail?: Promise<void>; accounts: { label: string; email: string }[];
    touchTask(s: string, n: number, fields: object): void;
  } };
  await touchTask(browser, 'sb_studio', 14, { status: 'parked', account_id: 'original' });
  await expect(browser.locator('.gt-state')).toHaveText(/parked/);
  await expect(subscription).toHaveText(/team@example.com/);
  await browser.evaluate(() => {
    const w = window as unknown as Fixture;
    w.__yuliusMock.holdDetail = new Promise<void>(resolve => { w.release = resolve; });
    w.__yuliusMock.accounts.find(a => a.label === 'Claude #2')!.email = 'replacement@example.invalid';
    w.__yuliusMock.touchTask('sb_studio', 14, { account_id: 'replacement', title: 'Subscription moved' });
  });
  await expect(browser.locator('.gt-title')).toHaveText(/Subscription moved/);
  await expect(subscription).toHaveText(/Claude #2.*email unknown/);
  await browser.evaluate(() => (window as unknown as Fixture).release());
  await expect(subscription).toHaveText(/Claude #2.*replacement@example.invalid/);
});

for (const parked of [false, true]) {
  test(`Task Info applies both overlapping step replies in order for a ${parked ? 'parked' : 'running'} task`, async ({ app, browser }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
    await expect(browser.locator('.task-row').first()).toBeVisible();
    await browser.evaluate((parked) => {
      const db = (window as unknown as Fixture).__yuliusMock;
      if (parked) Object.assign(db.tasks.find(t => t.id === 'tsk_studio_14')!, {
        status: 'parked', activity: 'done', parked_needs_you: true, parked_pr: { number: 521, open: true },
      });
      location.hash = '/s/studio/tasks/14';
    }, parked);
    await expect(browser.locator('.ti-kv')).toBeVisible();
    type Fixture = { release: Record<string, () => void>; __yuliusMock: {
      holdDetail?: Promise<void>; tasks: { id: string; title: string; stepsList: { title: string; status: string }[] }[];
      eventSockets: Set<{ push(message: string): void }>;
    } };
    for (const marker of ['First update', 'Second update']) {
      await browser.evaluate((marker) => {
        const w = window as unknown as Fixture;
        const db = w.__yuliusMock;
        const task = db.tasks.find(t => t.id === 'tsk_studio_14')!;
        task.title = marker;
        task.stepsList = task.stepsList.map((s, i) => ({ ...s, title: i === 0 ? marker : s.title, status: marker === 'First update' ? 'pending' : 'done' }));
        w.release ??= {};
        db.holdDetail = new Promise<void>(resolve => { w.release[marker] = resolve; });
        for (const socket of db.eventSockets) socket.push(JSON.stringify({ type: 'steps.updated', task_id: task.id }));
      }, marker);
      await expect.poll(() => browser.evaluate(() => !(window as unknown as Fixture).__yuliusMock.holdDetail)).toBe(true);
    }
    for (const marker of ['First update', 'Second update']) {
      await browser.evaluate((marker) => (window as unknown as Fixture).release[marker](), marker);
      await expect(browser.locator('.ti-steps')).toContainText(marker);
      await expect(browser.locator('.ti-stat').nth(3)).toContainText(marker === 'First update' ? '0/7' : '7/7');
      await expect(browser.locator('.gt-title')).toContainText(marker);
    }
  });
}

for (const listFirst of [true, false]) {
  test(`a newer parked detail wins over a held watch on the terminal when the ${listFirst ? 'list' : 'detail'} answers first`, async ({ app, browser, screen }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
    type Fixture = {
      __yuliusTaskListReply?: (url: string) => Promise<Response | undefined>;
      releaseList?: () => void; releaseDetail: () => void;
      __yuliusMock: { tasks: { id: string; number: number; account_label: string; stepsList: { status: string }[] }[];
        holdGitReads: boolean; holdDetail?: Promise<void>; heldDetailAnswered?: boolean;
        changePull(s: string, n: number, fields: object): void; touchTask(s: string, n: number, fields: object): void };
    };
    await browser.evaluate(() => {
      const db = (window as unknown as Fixture).__yuliusMock;
      const task = db.tasks.find(t => t.number === 13 && t.id === 'tsk_studio_13')!;
      db.touchTask('sb_studio', 13, { status: 'parked', activity: 'done', parked_needs_you: false, parked_pr: { number: 520, open: true },
        stepsList: task.stepsList.map(s => ({ ...s, status: 'done' })) });
    });
    const inGroup = (group: string) => screen.getByRole('region', group).getByRole('link', /Improve the code/);
    await expect(inGroup('Done')).toBeVisible();
    await browser.evaluate(() => {
      const w = window as unknown as Fixture;
      const db = w.__yuliusMock;
      db.holdGitReads = true;
      w.__yuliusTaskListReply = async url => {
        if (!url.includes('/sb_studio/tasks?archived=false')) return;
        delete w.__yuliusTaskListReply;
        await new Promise<void>(resolve => { w.releaseList = resolve; });
        return Response.json([{ id: 'tsk_studio_13', account_label: db.tasks.find(t => t.id === 'tsk_studio_13')!.account_label, number: 13, sandbox_id: 'sb_studio', title: 'Improve the code — watched',
          status: 'parked', activity: 'done', steps: { done: 7, total: 7 }, parked_needs_you: true, parked_pr: { number: 520, open: true } }]);
      };
      db.changePull('sb_studio', 520, { checks: 'failure' });
    });
    await expect.poll(() => browser.evaluate(() => Boolean((window as unknown as Fixture).releaseList))).toBe(true);
    await browser.evaluate(() => {
      const w = window as unknown as Fixture;
      w.__yuliusMock.holdDetail = new Promise<void>(resolve => { w.releaseDetail = resolve; });
      location.hash = `/s/studio/t/13`;
    });
    await expect.poll(() => browser.evaluate(() => !(window as unknown as Fixture).__yuliusMock.holdDetail)).toBe(true);
    if (listFirst) {
      await browser.evaluate(() => (window as unknown as Fixture).releaseList!());
      await expect(inGroup('Needs you')).toBeVisible();
    }
    await browser.evaluate(() => (window as unknown as Fixture).releaseDetail());
    await expect.poll(() => browser.evaluate(() => Boolean((window as unknown as Fixture).__yuliusMock.heldDetailAnswered))).toBe(true);
    if (!listFirst) await browser.evaluate(() => (window as unknown as Fixture).releaseList!());
    // The older list still contributes the title, even when its status has been superseded.
    await expect(browser.locator('.task-row').getByText(/Improve the code — watched/)).toBeVisible();
    await expect(inGroup('Done')).toBeVisible();
    await expect(browser.locator('.strip-status')).toHaveText(/Done.*parked/);
  });
}

test('a successful parked detail still updates the terminal when resync reads fail', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
  await expect(screen.getByRole('link', /Improve the code/).first()).toBeVisible();
  type Fixture = { releaseDetail: () => void; __yuliusTaskListReply?: () => Promise<Response>;
    __yuliusMock: { tasks: { id: string }[]; failNextDetail?: boolean; holdDetail?: Promise<void>; heldDetailAnswered?: boolean;
      resyncNow(): void; changePull(s: string, n: number, fields: object): void; touchTask(s: string, n: number, fields: object): void } };
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    db.changePull('sb_studio', 520, { state: 'merged', checks: 'success' });
    db.touchTask('sb_studio', 13, { status: 'parked', activity: 'done', parked_needs_you: false, parked_pr: { number: 520, open: false } });
  });
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  await browser.evaluate(() => {
    const w = window as unknown as Fixture;
    Object.assign(w.__yuliusMock.tasks.find(t => t.id === 'tsk_studio_13')!, { parked_needs_you: true, parked_pr: { number: 521, open: true } });
    w.__yuliusMock.holdDetail = new Promise<void>(resolve => { w.releaseDetail = resolve; });
    location.hash = '/s/studio/t/13';
  });
  await expect.poll(() => browser.evaluate(() => !(window as unknown as Fixture).__yuliusMock.holdDetail)).toBe(true);
  await browser.evaluate(() => {
    const w = window as unknown as Fixture;
    w.__yuliusTaskListReply = async () => Response.json({ error: { code: 'unavailable', message: 'list unavailable' } }, { status: 503 });
    w.__yuliusMock.failNextDetail = true;
    w.__yuliusMock.resyncNow();
  });
  await expect.poll(() => browser.evaluate(() => !(window as unknown as Fixture).__yuliusMock.failNextDetail)).toBe(true);
  await browser.evaluate(() => (window as unknown as Fixture).releaseDetail());
  await expect.poll(() => browser.evaluate(() => Boolean((window as unknown as Fixture).__yuliusMock.heldDetailAnswered))).toBe(true);
  await expect(browser.locator('.strip-status')).toHaveText(/Your turn.*parked/);
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Improve the code/)).toBeVisible();
});

test(`the terminal page reconciles a missed park from the verified task detail`, async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
  await expect(screen.getByRole('link', /Improve the code/).first()).toBeVisible();
  await browser.evaluate(() => {
    type Fixture = { __yuliusMock: { tasks: { id: string }[]; holdGitReads: boolean } };
    const db = (window as unknown as Fixture).__yuliusMock;
    db.holdGitReads = true;
    // Update the server record without sending the lifecycle event to this tab.
    Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, {
      status: 'parked', activity: 'done', parked_needs_you: true, parked_pr: { number: 520, open: true },
    });
    location.hash = `/s/studio/t/13`;
  });
  await expect(browser.locator('.strip-status')).toHaveText(/Your turn.*parked|checks.*parked/);
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /parked.*Improve the code/i)).toBeVisible();
});

for (const [page, route, statusSelector] of parkedPages) {
  test(`${page} verifies a missed park when a PR rerun was announced during its detail read`, async ({ app, browser, screen }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
    await expect(screen.getByRole('link', /Improve the code/).first()).toBeVisible();
    type Fixture = {
      releaseDetail: () => void; releaseList?: () => void; listReads: number;
      __yuliusTaskListReply?: (url: string) => Promise<void>;
      __yuliusMock: { tasks: { id: string; parked_needs_you?: boolean }[]; holdDetail?: Promise<void>; holdGitReads: boolean;
        changePull(s: string, n: number, fields: object): void; touchTask(s: string, n: number, fields: object): void };
    };
    await browser.evaluate((route) => {
      const w = window as unknown as Fixture;
      const db = w.__yuliusMock;
      db.holdGitReads = true;
      Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, {
        status: 'parked', activity: 'done', parked_needs_you: false, parked_pr: { number: 520, open: true },
      });
      db.holdDetail = new Promise<void>(resolve => { w.releaseDetail = resolve; });
      location.hash = `/s/studio/${route}/13`;
    }, route);
    await expect.poll(() => browser.evaluate(() => !(window as unknown as Fixture).__yuliusMock.holdDetail)).toBe(true);
    await browser.evaluate(() => {
      const w = window as unknown as Fixture;
      const db = w.__yuliusMock;
      w.listReads = 0;
      w.__yuliusTaskListReply = async url => {
        if (url.includes('/sb_studio/tasks?archived=false') && ++w.listReads === 1) {
          await new Promise<void>(resolve => { w.releaseList = resolve; });
        }
      };
      db.tasks.find(t => t.id === 'tsk_studio_13')!.parked_needs_you = true;
      db.changePull('sb_studio', 520, { checks: 'failure' });
      db.touchTask('sb_studio', 12, { title: 'Rerun announced' });
    });
    await expect(browser.locator('.task-row').getByText('Rerun announced')).toBeVisible();
    await browser.evaluate(() => (window as unknown as Fixture).releaseDetail());
    await expect(browser.locator(statusSelector)).toHaveText(/Your turn.*parked|checks.*parked/);
    await expect.poll(() => browser.evaluate(() => Boolean((window as unknown as Fixture).releaseList))).toBe(true);
    await browser.evaluate(() => (window as unknown as Fixture).releaseList!());
    await expect(screen.getByRole('region', 'Needs you').getByRole('link', /parked.*Improve the code/i)).toBeVisible();
    expect(await browser.evaluate(() => (window as unknown as Fixture).listReads)).toBe(1);
  });
}

test('a terminal first discovering a parked recovery shows Done beside its older failing PR chip', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
  type Fixture = { __yuliusMock: { tasks: { id: string }[]; holdGitReads: boolean; changePull(s: string, n: number, fields: object): void } };
  await browser.evaluate(() => (window as unknown as Fixture).__yuliusMock.changePull('sb_studio', 520, { checks: 'failure' }));
  await expect(screen.getByRole('link', /checks failing.*Improve the code/)).toBeVisible();
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    db.holdGitReads = true;
    Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { title: 'Fresh parked detail', status: 'parked',
      activity: 'done', parked_needs_you: false, parked_pr: { number: 520, open: true } });
    location.hash = '/s/studio/t/13';
  });
  await expect(browser.locator('.step-task')).toHaveText(/Fresh parked detail/);
  await expect(browser.locator('.strip-status')).toHaveText(/Done.*parked/);
  await expect(screen.getByRole('region', 'Done').getByRole('link', /checks failing.*Fresh parked detail/)).toBeVisible();
});

for (const archived of [false, true]) {
  test(`opening a parked terminal discovers its missed ${archived ? 'archive' : 'resume'} in the sidebar`, async ({ app, browser, screen }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
    type Fixture = { __yuliusMock: { tasks: { id: string }[]; holdGitReads: boolean; touchTask(s: string, n: number, fields: object): void } };
    await browser.evaluate(() => {
      const db = (window as unknown as Fixture).__yuliusMock;
      db.touchTask('sb_studio', 13, { status: 'parked', activity: 'waiting', parked_needs_you: true });
    });
    await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Improve the code/)).toBeVisible();
    await browser.evaluate((archived) => {
      const db = (window as unknown as Fixture).__yuliusMock;
      db.holdGitReads = true;
      Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, {
        status: archived ? 'closed' : 'running', archived, activity: archived ? 'done' : 'working', parked_needs_you: undefined,
        title: 'Verified terminal detail',
      });
      location.hash = '/s/studio/t/13';
    }, archived);
    await expect(browser.locator('.step-task')).toHaveText(/Verified terminal detail/);
    await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Improve the code|Verified terminal detail/)).toBeHidden();
    if (!archived) await expect(screen.getByRole('region', 'Working').getByRole('link', /Verified terminal detail/)).toBeVisible();
    else await expect(browser.locator('.task-row').getByText('Verified terminal detail')).toBeHidden();
  });
}

test('the resumed terminal clears its former subscription when it later waits without one', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
  type Fixture = { __yuliusMock: { tasks: { id: string; account_id?: string }[]; holdGitReads: boolean; resync(): void; touchTask(s: string, n: number, fields: object): void } };
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    db.touchTask('sb_studio', 13, { status: 'parked', activity: 'waiting', parked_needs_you: true, account_label: null });
  });
  await expect(screen.getByRole('region', 'Needs you').getByRole('link', /Improve the code/)).toBeVisible();
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    db.holdGitReads = true;
    Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, {
      status: 'running', activity: 'working', parked_needs_you: undefined, account_label: 'Claude #4', account_id: 'acc_x1',
    });
    location.hash = '/s/studio/t/13';
  });
  const chip = browser.locator('.taskview .stepstrip-main button.account-chip');
  await expect(chip).toHaveText('Claude #4');
  await chip.click();
  await expect(screen.getByRole('menuitem', /^Claude #4\s*Runs on it now/)).toBeVisible();
  await browser.keyboard.press('Escape');
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    const task = db.tasks.find(t => t.id === 'tsk_studio_13')!;
    Object.assign(task, { status: 'waiting_capacity', activity: 'waiting', account_label: null });
    delete task.account_id;
    db.resync();
  });
  await expect(chip).toHaveText('No subscription');
  await chip.click();
  await expect(screen.getByRole('menuitem', /^Claude #4\s*5 h 12% · week 33%/)).toBeVisible();
});

for (const source of ['detail', 'list']) {
  test(`a mounted stopped task returns to Tasks when the ${source} discovers Undo`, async ({ app, browser, screen }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
    type Fixture = { __yuliusMock: { tasks: { id: string }[]; eventSockets: Set<{ push(data: string): void }>;
      touchTask(s: string, n: number, fields: object): void; changePull(s: string, n: number, fields: object): void } };
    await browser.evaluate(() => {
      const db = (window as unknown as Fixture).__yuliusMock;
      db.touchTask('sb_studio', 12, { status: 'parked', parked_needs_you: false });
      db.touchTask('sb_studio', 13, { status: 'stopped_cancelled', archived: false, title: 'Stopped before archive' });
    });
    const stopped = screen.getByRole('region', 'Stopped');
    await expect(stopped.getByRole('link', /Stopped before archive/)).toBeVisible();
    await browser.evaluate(() => {
      const db = (window as unknown as Fixture).__yuliusMock;
      Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { title: 'Mounted detail' });
      location.hash = '/s/studio/t/13';
    });
    const title = browser.locator('.step-task');
    await expect(title).toHaveText(/Mounted detail/);
    await browser.evaluate(() => {
      (window as unknown as Fixture).__yuliusMock.touchTask('sb_studio', 13, { archived: true, title: 'Observed archive' });
    });
    await expect(title).toHaveText(/Observed archive/);
    await expect(stopped.getByRole('link', /Mounted detail|Stopped before archive|Observed archive/)).toBeHidden();
    await browser.evaluate((source) => {
      const db = (window as unknown as Fixture).__yuliusMock;
      Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { archived: false, title: 'Restored after Undo' });
      if (source === 'list') db.changePull('sb_studio', 520, { checks: 'success' });
      else for (const socket of db.eventSockets) socket.push(JSON.stringify({ type: 'steps.updated', task_id: 'tsk_studio_13' }));
    }, source);
    await expect(stopped.getByRole('link', /Restored after Undo/)).toBeVisible();
    await expect(title).toHaveText(/Restored after Undo/);
  });
}

test('a mounted terminal follows archive and Undo after receiving only the Closed event', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
  type Fixture = { __yuliusMock: { tasks: { id: string }[]; touchTask(s: string, n: number, fields: object): void; changePull(s: string, n: number, fields: object): void } };
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    for (const n of [12, 13]) db.touchTask('sb_studio', n, { status: 'parked', activity: 'done', parked_needs_you: false });
  });
  await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { title: 'Initial parked detail' });
    location.hash = '/s/studio/t/13';
  });
  const title = browser.locator('.step-task');
  await expect(title).toHaveText(/Initial parked detail/);
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    db.touchTask('sb_studio', 13, { status: 'closed', archived: false });
    Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { title: 'Archived task', archived: true });
  });
  await expect(title).toHaveText(/Archived task/);
  await expect(browser.locator('.task-row').getByText(/Initial parked detail|Archived task/)).toBeHidden();
  await browser.evaluate(() => {
    const db = (window as unknown as Fixture).__yuliusMock;
    Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { title: 'Restored task', archived: false });
    Object.assign(db.tasks.find(t => t.id === 'tsk_studio_12')!, { title: 'Peer list refreshed' });
    db.changePull('sb_studio', 520, { checks: 'success' });
  });
  await expect(browser.locator('.task-row').getByText('Peer list refreshed')).toBeVisible();
  await expect(title).toHaveText(/Restored task/);
});

for (const omitted of [false, true]) {
  test(`a mounted ${omitted ? 'Parked' : 'Closed'} terminal keeps Undo from its second outstanding detail read`, async ({ app, browser, screen }) => {
    await app.open(mock('/s/studio', '&ambient=0&pullgap=0&pullclock=manual'));
    type Fixture = { phase: 'archive' | 'undo'; captured: string[]; releaseArchive(): void; releaseUndo(): void; __yuliusMock: {
      tasks: { id: string }[]; eventSockets: Set<{ push(data: string): void }>;
      touchTask(s: string, n: number, fields: object): void; changePull(s: string, n: number, fields: object): void } };
    await browser.evaluate(() => {
      const db = (window as unknown as Fixture).__yuliusMock;
      db.touchTask('sb_studio', 12, { status: 'parked', parked_needs_you: false });
      db.touchTask('sb_studio', 13, { status: 'parked', activity: 'done', parked_needs_you: false });
    });
    await expect(screen.getByRole('region', 'Done').getByRole('link', /Improve the code/)).toBeVisible();
    await browser.evaluate(() => {
      const db = (window as unknown as Fixture).__yuliusMock;
      Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { title: 'Opened parked detail' });
      location.hash = '/s/studio/t/13';
    });
    const title = browser.locator('.step-task');
    await expect(title).toHaveText(/Opened parked detail/);
    if (omitted) {
      await browser.evaluate(() => {
        const db = (window as unknown as Fixture).__yuliusMock;
        Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { status: 'closed', archived: true });
        Object.assign(db.tasks.find(t => t.id === 'tsk_studio_12')!, { title: 'List omitted the archive' });
        db.changePull('sb_studio', 520, { checks: 'success' });
      });
      await expect(browser.locator('.task-row').getByText('List omitted the archive')).toBeVisible();
    }
    await browser.evaluate((omitted) => {
      const w = window as unknown as Fixture, db = w.__yuliusMock;
      const archive = Promise.withResolvers<void>(), undo = Promise.withResolvers<void>();
      w.releaseArchive = archive.resolve;
      w.releaseUndo = undo.resolve;
      w.phase = 'archive';
      w.captured = [];
      // Hold every incidental detail read in its phase, so another reader cannot
      // consume the terminal's gate before the corresponding lifecycle update.
      Object.defineProperty(db, 'holdDetail', {
        get() { w.captured.push(w.phase); return w.phase === 'archive' ? archive.promise : undo.promise; },
        set() {},
      });
      if (omitted) {
        for (const socket of db.eventSockets) socket.push(JSON.stringify({ type: 'steps.updated', task_id: 'tsk_studio_13' }));
      } else db.touchTask('sb_studio', 13, { status: 'closed', archived: false });
      Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { title: 'Held archive', archived: true });
    }, omitted);
    if (!omitted) await expect(browser.locator('.strip-status')).toHaveText(/Closed/i);
    await expect.poll(() => browser.evaluate(() => (window as unknown as Fixture).captured.includes('archive'))).toBe(true);
    await browser.evaluate(() => {
      const w = window as unknown as Fixture, db = w.__yuliusMock;
      w.phase = 'undo';
      Object.assign(db.tasks.find(t => t.id === 'tsk_studio_13')!, { title: 'Undo from newer detail', archived: false });
      for (const socket of db.eventSockets) socket.push(JSON.stringify({ type: 'steps.updated', task_id: 'tsk_studio_13' }));
    });
    await expect.poll(() => browser.evaluate(() => (window as unknown as Fixture).captured.includes('undo'))).toBe(true);
    await browser.evaluate(() => (window as unknown as Fixture).releaseArchive());
    await expect(title).toHaveText(/Held archive/);
    await browser.evaluate(() => (window as unknown as Fixture).releaseUndo());
    await expect(title).toHaveText(/Undo from newer detail/);
  });
}

