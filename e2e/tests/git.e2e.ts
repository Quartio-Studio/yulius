import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, mock, touchTask } from './support.ts';

failOnPageErrors();

// The mock's studio sandbox: its GitHub App lacks "Commit statuses" (assets/mock/helpers.js, checksAccess).
const MISSING = /can't read commit statuses for Quartio-Studio\/studio: the GitHub App needs the 'Commit statuses: read' permission/;

// F 2026-10-10 (#111): "bruh" at a yellow "GitHub: checks cannot be read: GitHub: GitHub refused
// the request (HTTP 403)" banner. A permission the App lacks is one quiet line for administrators.
test('the Git page names a missing GitHub App permission to administrators until dismissed', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/git'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Git');
  await expect(screen.getByText(MISSING)).toBeVisible();
  await expect(screen.getByRole('link', 'Open the App’s permissions')).toHaveAttribute(
    'href',
    'https://github.com/organizations/Quartio-Studio/settings/apps/yulius-quartio-studio/permissions',
  );
  // Not a warning banner.
  expect(await browser.evaluate(() => document.querySelectorAll('.banner-warn').length)).toBe(0);
  expect(await axeViolations(browser)).toEqual([]);

  // Dismissed, it stays hidden for the session, also after a reload.
  await screen.getByRole('button', 'Dismiss until the next session').click();
  await expect(screen.getByText(MISSING)).toBeHidden();
  await browser.reload();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Git');
  await expect(screen.getByRole('heading', /^Blocked/)).toBeVisible();
  await expect(screen.getByText(MISSING)).toBeHidden();
});

test('members who cannot change the GitHub App do not see it', async ({ app, screen }) => {
  await app.open(mock('/s/studio/git', '&role=member'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Git');
  await expect(screen.getByRole('heading', /^Blocked/)).toBeVisible();
  await expect(screen.getByText(MISSING)).toBeHidden();
});

// "git should be presentation layer strictly because all responsibilities will be handled by
// agents" (F 2026-10-10, #136): status, links and output only; agents merge, and a person
// releases on the CD page (ADR-0110; SPEC-483 SHP-004: the page said agents release).
const ACTIONS = /^(merge|release|deploy|mark .* verified|verify|open pull request|deliver\b)/i;

test('the Git page shows delivery state without merge, release, deploy or verify buttons', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/git'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Git');
  await expect(screen.getByRole('heading', /^Where every task is/)).toBeVisible();
  await expect(screen.getByRole('heading', /^Blocked/)).toBeVisible();
  // Studio puts every merge live (auto_promote): Yulius releases it, not an agent.
  await expect(screen.getByText(/right away\. .*Agents merge; Yulius releases each merge\./)).toBeVisible();
  await expect(screen.getByText(/Agents merge and release/)).toHaveCount(0);
  const sentences = await browser.evaluate(async () => {
    const { profileSentence } = await import('/assets/pages/git.js' as string);
    const profile = { integration_branch: 'dev', production_branch: 'main', environments: [] };
    const staging = { ...profile, environments: [{ name: 'staging', after: 'integration' }] };
    return [
      profileSentence(profile),
      profileSentence({ ...profile, auto_promote: true }),
      profileSentence(staging),
      profileSentence({ ...staging, auto_promote: true }),
    ];
  });
  // SPEC-483 slice 27: the environments are named only when the profile has some.
  expect(sentences[0]).toContain('Agents merge; a person releases on the CD page.');
  expect(sentences[1]).toBe('Merging a pull request into dev puts it live on main right away. Merges wait for green checks. Agents merge; Yulius releases each merge. This page shows where things are.');
  expect(sentences[2]).toContain('is checked on staging, then is released to main. Merges wait for green checks. Agents merge and deploy staging; a person releases on the CD page.');
  expect(sentences[3]).toBe('Merging a pull request into dev puts it live on main once it passed staging. Merges wait for green checks. Agents merge and deploy staging; Yulius releases each merge then. This page shows where things are.');
  await expect(screen.getByRole('link', 'Pull requests')).toHaveAttribute('href', /\/pulls$/);
  const labels = await browser.evaluate(() => [...document.querySelectorAll('#main button, #main a.btn')].map((b) => (b.textContent ?? '').trim()));
  expect(labels.filter((label) => ACTIONS.test(label))).toEqual([]);

  // A task's delivery details are read-only too.
  await browser.locator('.dl-deliver').first().click();
  const dialog = screen.getByRole('dialog', /^Delivery · #/);
  await expect(dialog).toBeVisible();
  await expect(dialog.getByText(/Agents open and merge pull requests and deploy the integration environments, if any, following this sandbox’s delivery profile; a person releases on the CD page\./)).toBeVisible();
  const dialogLabels = await browser.evaluate(() => [...document.querySelectorAll('dialog[open] button')].map((b) => (b.textContent ?? '').trim()));
  expect(dialogLabels.filter((label) => ACTIONS.test(label))).toEqual([]);
  expect(await axeViolations(browser)).toEqual([]);
  await browser.keyboard.press('Escape');
  await expect(dialog).toBeHidden();

  // The task view's delivery line shows the pull request, not a Merge button.
  await app.open(mock('/s/studio/t/13'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText(/^#13 /);
  await expect(screen.getByRole('button', /^PR #520, pull request/)).toBeVisible();
  await expect(screen.getByRole('button', 'Merge…')).toBeHidden();
});

// Task #108 (SPEC-122 TID-3): a bare #N is a task's number, so a pull request's chip says "PR".
test('pull request chips read "PR #N" wherever they show', async ({ app, browser, screen }) => {
  const chipText = (selector: string) => browser.evaluate((s: string) => [...document.querySelectorAll(s)].map((el) => (el.textContent ?? '').replace(/\s+/g, ' ').trim()), selector);

  await app.open(mock('/s/studio/tasks'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Tasks');
  await expect(browser.locator('.task-list .tl-pr-chip').first()).toBeVisible();
  const sidebar = await chipText('.task-list .tl-pr-chip');
  expect(sidebar.find((t) => t.includes('520'))).toMatch(/^PR #520(?!\d)/);
  await expect(browser.locator('#main .tl-pr-chip').first()).toBeVisible();
  for (const text of await chipText('#main .tl-pr-chip')) expect(text).toMatch(/^PR #\d+$/);
  // The word replaces the branch icon (only a checks icon may follow it); the tooltip still names
  // the pull request in full.
  expect(await browser.evaluate(() => [...document.querySelectorAll('.tl-pr-chip')].filter((el) => el.firstElementChild?.tagName === 'svg').length)).toBe(0);
  await expect(browser.locator('#main a.tl-pr-chip').first()).toHaveAttribute('title', /^Pull request #\d+/);

  // The sidebar row's chip is heard as a pull request, not as "PR".
  await expect(screen.getByRole('link', /Task #13 PR #520\s*, pull request, open/)).toBeVisible();
  // Review round 2 (WCAG 2.5.3): a chip's name starts with what it shows.
  expect(await browser.evaluate(() => [...document.querySelectorAll('#main .tl-pr-chip')]
    .filter((el) => !(el.getAttribute('aria-label') ?? '').startsWith((el.textContent ?? '').trim())).length)).toBe(0);

  await app.open(mock('/s/studio/t/13'));
  await expect(screen.getByRole('button', /^PR #520, pull request/)).toHaveText('PR #520');

  // Review round 1: the Git board's cards carry their own chip, under the task's #N.
  await app.open(mock('/s/studio/git'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Git');
  await expect(browser.locator('.dl-card-task .tl-pr-chip').first()).toBeVisible();
  for (const text of await chipText('#main .tl-pr-chip')) expect(text).toMatch(/^PR #\d+$/);
  expect(await browser.evaluate(() => [...document.querySelectorAll('.tl-pr-chip')].filter((el) => el.firstElementChild?.tagName === 'svg').length)).toBe(0);
  // And the delivery details name the pull request as one.
  await browser.locator('.dl-deliver').first().click();
  const dialog = screen.getByRole('dialog', /^Delivery · #/);
  await expect(dialog.getByRole('link', /^PR #\d+$/).first()).toBeVisible();
});

// Task #327 (SPEC-343, #943): "i got this after clicking on clickable element. element shouldnt be
// clickable but just say that it's gone": a card whose task has no worktree opened a changes view
// that could only say "Couldn't load the changes: the task's worktree is gone". A task not started
// yet has none either (review round 1): it says so, not that it is gone.
test('a board card without a worktree says why and opens nothing', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/git', '&ambient=0'));
  await expect(screen.getByRole('heading', /^Where every task is/)).toBeVisible();
  await expect(browser.locator('.dl-card-link').first()).toBeVisible();
  const cards = () => browser.evaluate(() => [...document.querySelectorAll('.dl-card-task')].map((card) => ({
    number: Number(/^#(\d+)/.exec((card.querySelector('.dl-card-title')?.textContent ?? '').trim())?.[1]),
    link: card.querySelector('.dl-card-title a')?.getAttribute('href') ?? null,
    clickable: card.classList.contains('clickable'),
    text: (card.textContent ?? '').replace(/\s+/g, ' '),
  })));
  const [gone, unstarted, kept] = (await cards()).filter((c) => c.link);
  expect(gone.link).toMatch(new RegExp(`/git/t/${gone.number}$`));
  expect(kept).toBeTruthy();

  // One task's worktree is removed and another's not created yet; the page reads the overview again.
  await browser.evaluate(([g, u]: number[]) => {
    const task = (n: number) => (window as any).__yuliusMock.tasks.find((t: any) => t.sandbox_id === 'sb_studio' && t.number === n);
    task(g).worktree = 'gone';
    task(u).worktree = 'not_created';
  }, [gone.number, unstarted.number]);
  await screen.getByRole('button', 'Refresh').click();
  await expect(browser.locator('.dl-card-task:has-text("Worktree gone")')).toBeVisible();

  const after = await cards();
  const goneCard = after.find((c) => c.number === gone.number);
  expect(goneCard).toMatchObject({ link: null, clickable: false });
  expect(goneCard?.text).toContain('Worktree gone');
  const unstartedCard = after.find((c) => c.number === unstarted.number);
  expect(unstartedCard).toMatchObject({ link: null, clickable: false });
  expect(unstartedCard?.text).toContain('No worktree yet');
  expect(unstartedCard?.text).not.toContain('gone');
  // Only those cards: the others still open their changes.
  expect(after.find((c) => c.number === kept.number)).toMatchObject({ link: kept.link, clickable: true });
  expect(after.filter((c) => c.text.includes('Worktree gone')).length).toBe(1);
  expect(await axeViolations(browser)).toEqual([]);
});

// Task #353 (SPEC-370, #945): the task overview's "Review changes" and "N files · review" opened
// the same changes view, which could only say "Couldn't load the changes" without a worktree. They
// follow the Git overview's `worktree`, and offer nothing while it is still being read.
test('a task overview links to its changes only when its worktree is there', async ({ app, browser, screen }) => {
  type HoldingGit = Window & { __yuliusHoldGit?: Promise<void>; __releaseGit?: () => void };
  await browser.addInitScript(() => {
    const w = window as unknown as HoldingGit;
    w.__yuliusHoldGit = new Promise<void>((resolve) => { w.__releaseGit = resolve; });
  });
  // The links to the task's changes a person can see.
  const changesLinks = () => browser.evaluate(() => [...document.querySelectorAll('#main a[href$="/git/t/12"]')]
    .filter((a) => a.checkVisibility()).map((a) => (a.textContent ?? '').trim()));
  const changesTile = browser.locator('.ti-facts .stat:has-text("Changes")');

  // Each case its own query, so the page loads again (a new mock, the Git overview held again).
  for (const [worktree, reason] of [['gone', 'Worktree gone'], ['not_created', 'No worktree yet']]) {
    await app.open(mock('/s/studio/tasks/12', `&ambient=0&case=${worktree}`));
    await expect(browser.locator('.ti-facts')).toContainText('Agent work');
    // The Git overview is held: no link that may answer 409.
    await expect(screen.getByRole('heading', { level: 1 })).toContainText('#12');
    expect(await changesLinks()).toEqual([]);
    await browser.evaluate((state: string) => {
      const w = window as any;
      w.__yuliusMock.tasks.find((t: any) => t.id === 'tsk_studio_12').worktree = state;
      w.__releaseGit();
    }, worktree);
    await expect(changesTile).toContainText(reason);
    expect(await changesLinks()).toEqual([]);
    await expect(screen.getByRole('link', 'Review changes')).toBeHidden();
    if (worktree === 'not_created') await expect(changesTile).not.toContainText('gone');
    await expect(screen.getByRole('link', 'Go to task')).toBeVisible();
    expect(await axeViolations(browser)).toEqual([]);
  }

  // Its worktree there, both open the changes once the overview is read.
  await app.open(mock('/s/studio/tasks/12', '&ambient=0&case=present'));
  await expect(browser.locator('.ti-facts')).toContainText('Agent work');
  expect(await changesLinks()).toEqual([]);
  await browser.evaluate(() => (window as unknown as HoldingGit).__releaseGit!());
  await expect(screen.getByRole('link', 'Review changes')).toBeVisible();
  await expect(browser.locator('.ti-facts .stat:has-text("Changes") a')).toHaveText(/^\d+ files? · review$/);
  expect(await changesLinks()).toHaveLength(2);
  expect(await axeViolations(browser)).toEqual([]);
});

test('the Git task review follows a request for a person without navigation', async ({ app, browser }) => {
  await app.open(mock('/s/studio/git/t/12', '&ambient=0'));
  const state = browser.locator('.gt-state');
  await expect(state).toBeVisible();
  const initial = await browser.evaluate(() => document.querySelector('.gt-state')!.textContent);
  await touchTask(browser, 'sb_studio', 12, {
    needs_you: { action: 'Review the delivery', decision: false, at: new Date().toISOString() },
  });
  await expect(state).toHaveText('Needs you: Review the delivery');
  await touchTask(browser, 'sb_studio', 12, { needs_you: null });
  await expect(state).toHaveText(initial!);
});

test('a playground task shows its local squash before delivery and no release after it', async ({ app, browser, screen }) => {
  await app.open(mock('/s/lab/git', '&guest=1&labtask=1&ambient=0'));
  const details = browser.locator('.dl-deliver').first();
  await details.click();
  const dialog = screen.getByRole('dialog', /^Delivery · #/);
  await expect(dialog.getByText('Merge: ready')).toBeVisible();
  await browser.keyboard.press('Escape');
  await touchTask(browser, 'sb_lab', 1, { delivery: { stage: 'merged_integration', environment: null, pr: null } });
  await details.click();
  await expect(dialog.getByText('Nothing is pending at this stage.')).toBeVisible();
  await expect(dialog.getByText(/Release to production: ready/)).toHaveCount(0);
});

test('task delivery links to the evidence for its landed commit', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/13', '&ambient=0'));
  const pull = browser.locator('.taskview .strip-pr');
  await expect(pull).toHaveText(/^PR #520/);
  const sha = 'b'.repeat(40);
  const url = `/api/tasks/tsk_studio_13/delivery/evidence/${sha}`;
  await browser.evaluate(({ sha, url }) => {
    type Task = { id: string; delivery: { stage: string; pr: { state: string }; evidence?: { merged_sha: string; url: string } } };
    const db = (window as unknown as { __yuliusMock: { tasks: Task[] } }).__yuliusMock;
    const task = db.tasks.find((t) => t.id === 'tsk_studio_13')!;
    task.delivery.stage = 'merged_integration';
    task.delivery.pr.state = 'merged';
    task.delivery.evidence = { merged_sha: sha, url };
  }, { sha, url });
  await pull.click();
  await expect(screen.getByRole('link', 'Verification evidence for bbbbbbbbb')).toHaveAttribute('href', url);
});
