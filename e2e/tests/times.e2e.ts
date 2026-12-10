import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, mock } from './support.ts';

failOnPageErrors();

// SPEC-087 (2026-10-13): "time shown next to the tasks + data in dashboards doesn't seem real
// often". The sidebar showed a bare "1m" — the time since the task's last change of anything —
// next to tasks that had worked for hours. Every time now says what it measures.

test('the sidebar and the Tasks page say how long a task has worked, not when it last changed', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/13'));
  // #12 last changed 20 s ago (a turn its background work woke) and has worked for over two hours.
  const age = (group: string, title: string) => browser.locator(`.task-group.group-${group} .task-row:has-text("${title}") .task-age`);
  await expect(age('working', 'Checkout API')).toHaveText(/^working 2h 1[45]m$/);
  await expect(age('working', 'Checkout API')).toHaveAttribute('title', /^Working without needing you since .+ \(2 h 1[45] min\) · created /);
  await expect(age('needs', 'AWS login for deploy')).toHaveText(/^waiting \d/);
  await expect(age('done', 'Improve the code')).toHaveText(/^done \d+m ago$/);
  await expect(age('ended', 'Payment webhook')).toHaveText('stopped 9h ago');

  await app.open(mock('/s/studio/tasks'));
  await expect(browser.locator('.tl-columns')).toHaveText(/Created\s*For/i);
  const row = '.tl-row[data-task-id="tsk_studio_12"]';
  await expect(browser.locator(`${row} .tl-time`)).toHaveText(/^working 2h 1[45]m$/);
  await expect(browser.locator(`${row} .tl-started`)).toHaveAttribute('title', /^Created /);
  expect(await axeViolations(browser)).toEqual([]);
});

test('a task overview and the dashboard name what each figure measures', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks/12'));
  const facts = browser.locator('.ti-facts');
  await expect(facts).toContainText('Created');
  await expect(facts).toContainText(/Now\s*working 2h 1[45]m/);
  await expect(facts).toContainText(/Agent work\s*41 min\s*17 turns · sessions open/);

  await app.open(mock('/s/studio/dashboard'));
  const kpis = screen.getByRole('region', 'Key figures');
  await expect(kpis).toContainText(/Agent work per task\s*26 min/);
  await expect(kpis).toContainText(/Agent working time/);
  await expect(kpis).toContainText(/sessions open .+, idle included/);
  await expect(kpis).not.toContainText('Median duration');
  // A chart for every figure whose days mean something, like Tasks (SPEC-110 TUS-009, TUS-010).
  for (const name of ['Tasks', 'Agent work per task', 'Agent working time', 'Tokens', 'Subscription switches']) {
    await expect(kpis.getByRole('img', new RegExp(`^${name}, last 30 days: first .+, highest .+, last .+$`))).toBeVisible();
  }
  await expect(kpis.getByRole('img', /^Feedback correct/)).toBeHidden();
  // A running task whose goal is achieved is finished: Done, not Running, in the outcomes.
  await expect(browser.locator('.db-legend')).toContainText(/Done\s*2/);
  await expect(browser.locator('.db-card.db-main')).toContainText('UTC days');
  expect(await axeViolations(browser)).toEqual([]);
});
