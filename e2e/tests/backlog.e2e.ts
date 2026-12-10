import { test, type Browser } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, eventsConnected, failOnPageErrors, mock, openTool } from './support.ts';

failOnPageErrors();

// Task #689 (SPEC-703): "Po prawej dodaj Backlog sandboxa, gdzie można zapisać rzecz do zrobienia
// bez uruchamiania zadania. […] Test w przeglądarce ma sprawdzić zapis po odświeżeniu i dostęp do
// schowanych narzędzi."

type Mock = { __yuliusMock: { tasks: unknown[]; backlogTeammate: (sandboxId: string, text: string) => void } };
const itemTexts = (browser: Browser) => browser.evaluate(() => [...document.querySelectorAll('.backlog-item .backlog-text')].map((n) => n.textContent));
const taskCount = (browser: Browser) => browser.evaluate(() => (window as unknown as Mock).__yuliusMock.tasks.length);

test('a Backlog item is saved without a task, kept after a reload, and the tools under More stay reachable', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&ambient=0&browserask=0'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#12 Checkout API');
  const tasksBefore = await taskCount(browser);

  // Backlog sits at the rail's top, with the Superagent and the Browser (MOR-001).
  await openTool(screen, 'Backlog');
  await expect(browser.locator('.panel .panel-title')).toHaveText('Backlog');
  await expect(screen.getByText('Nothing in this sandbox’s backlog yet.')).toBeVisible();
  const field = screen.getByRole('textbox', 'New backlog item');
  await field.fill('Rotate the deploy key');
  await field.press('Enter');
  await expect.poll(() => itemTexts(browser)).toEqual(['Rotate the deploy key']);
  await expect(field).toHaveValue('');
  await field.fill('  Try the new CI runner  ');
  await screen.getByRole('button', 'Add').click();
  await expect.poll(() => itemTexts(browser)).toEqual(['Rotate the deploy key', 'Try the new CI runner']);
  await expect(browser.locator('.backlog-item').first()).toContainText('mkarp');
  // Saving started nothing (BKL-006).
  expect(await taskCount(browser)).toBe(tasksBefore);
  expect(await axeViolations(browser)).toEqual([]);

  // After a reload the items are still there.
  await browser.reload();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#12 Checkout API');
  await openTool(screen, 'Backlog');
  await expect.poll(() => itemTexts(browser)).toEqual(['Rotate the deploy key', 'Try the new CI runner']);

  // Removed, and still removed after a reload.
  await screen.getByRole('button', 'Remove “Rotate the deploy key”').click();
  await expect.poll(() => itemTexts(browser)).toEqual(['Try the new CI runner']);
  await browser.reload();
  await openTool(screen, 'Backlog');
  await expect.poll(() => itemTexts(browser)).toEqual(['Try the new CI runner']);
  expect(await taskCount(browser)).toBe(tasksBefore);

  // The tools moved under More open from it after the reload.
  for (const tool of ['Editor', 'Shell', 'Notes'] as const) {
    await openTool(screen, tool);
    await expect(browser.locator('.panel .panel-title')).toHaveText(tool);
    await expect(screen.getByRole('navigation', 'Tools').getByRole('button', tool)).toHaveAttribute('aria-pressed', 'true');
  }
  await openTool(screen, 'Backlog');
  await expect.poll(() => itemTexts(browser)).toEqual(['Try the new CI runner']);
});

test('Start task puts a Backlog item into a new draft of the composer and keeps the item', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&ambient=0&browserask=0'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#12 Checkout API');
  await openTool(screen, 'Backlog');
  const field = screen.getByRole('textbox', 'New backlog item');
  await field.fill('Add rate limits to the checkout API');
  await field.press('Enter');
  await expect.poll(() => itemTexts(browser)).toEqual(['Add rate limits to the checkout API']);

  await screen.getByRole('button', 'Start a task from “Add rate limits to the checkout API”').click();
  await expect(browser).toHaveURL(/#\/s\/studio$/);
  await expect(browser.locator('.composer-prompt')).toHaveText('Add rate limits to the checkout API');
  expect(await itemTexts(browser)).toEqual(['Add rate limits to the checkout API']);
});

test('a reader sees the Backlog without adding or removing, and a teammate’s item shows at once', async ({ app, browser, screen }) => {
  await app.open(mock('/s/sandbox-3', '&ambient=0&browserask=0'));
  await eventsConnected(browser);
  await openTool(screen, 'Backlog');
  await expect(browser.locator('.panel .panel-title')).toHaveText('Backlog');
  await expect(screen.getByText('Only people who can write to the repository add or remove items.')).toBeVisible();
  await expect(screen.getByRole('textbox', 'New backlog item')).toHaveCount(0);

  await browser.evaluate(() => (window as unknown as Mock).__yuliusMock.backlogTeammate('sb_three', 'Upgrade the base image'));
  await expect.poll(() => itemTexts(browser)).toEqual(['Upgrade the base image']);
  await expect(screen.getByRole('button', /^Remove/)).toHaveCount(0);
  await expect(screen.getByRole('button', /^Start a task/)).toHaveCount(0);
});
