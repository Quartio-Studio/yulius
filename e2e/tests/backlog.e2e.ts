import { test, type Browser, type Screen } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, eventsConnected, failOnPageErrors, mock, openTool } from './support.ts';

failOnPageErrors();

// Task #689 (SPEC-703): "Po prawej dodaj Backlog sandboxa, gdzie można zapisać rzecz do zrobienia
// bez uruchamiania zadania. […] Test w przeglądarce ma sprawdzić zapis po odświeżeniu i dostęp do
// schowanych narzędzi."

type Mock = { __yuliusMock: { tasks: unknown[]; failBacklog?: boolean; holdBacklogRemove?: Promise<void>; backlogTeammate: (sandboxId: string, text: string) => void } };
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

const prompt = (browser: Browser) => browser.evaluate(() => document.querySelector('.composer-prompt')?.textContent ?? null);
async function draftNames(browser: Browser, screen: Screen) {
  await screen.getByRole('button', 'Drafts').click();
  await expect(screen.getByRole('menu')).toBeVisible();
  const names = await browser.evaluate(() => [...document.querySelectorAll('[role="menuitemradio"]')].map((n) => n.textContent?.trim()).sort());
  await browser.keyboard.press('Escape');
  return names;
}
async function addItem(screen: Screen, text: string) {
  const field = screen.getByRole('textbox', 'New backlog item');
  // Pressing the rail's Backlog again would close it.
  if (!(await field.count())) await openTool(screen, 'Backlog');
  await field.fill(text);
  await field.press('Enter');
  await expect(screen.getByRole('button', `Start a task from “${text}”`)).toBeVisible();
}

// Review of #689 round 1: on the sandbox's own composer page Start task did nothing.
test('Start task on the composer page puts the item in the composer without a history entry, and keeps it after a reload', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&browserask=0'));
  await expect(screen.getByRole('textbox', 'Task prompt')).toBeVisible();
  await addItem(screen, 'Write the release notes');
  const entries = await browser.evaluate(() => history.length);
  await screen.getByRole('button', 'Start a task from “Write the release notes”').click();
  await expect.poll(() => prompt(browser)).toBe('Write the release notes');
  expect(await browser.evaluate(() => history.length)).toBe(entries);
  await browser.reload();
  await expect.poll(() => prompt(browser)).toBe('Write the release notes');
});

test('Start task on the composer page keeps the prompt being written as another draft', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0&browserask=0'));
  await screen.getByRole('textbox', 'Task prompt').fill('My own prompt');
  await addItem(screen, 'Write the release notes');
  await screen.getByRole('button', 'Start a task from “Write the release notes”').click();
  await expect.poll(() => prompt(browser)).toBe('Write the release notes');
  expect(await draftNames(browser, screen)).toEqual(['My own prompt', 'Write the release notes']);
});

test('Start task from a task page keeps an earlier draft as another one', async ({ app, browser, screen }) => {
  await browser.addInitScript(() => {
    if (sessionStorage.getItem('seeded')) return;
    sessionStorage.setItem('seeded', '1');
    localStorage.setItem('yulius.draft.usr_1.sb_studio', JSON.stringify({ text: 'Earlier prompt' }));
  });
  await app.open(mock('/s/studio/t/12', '&ambient=0&browserask=0'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#12 Checkout API');
  await addItem(screen, 'Write the release notes');
  await screen.getByRole('button', 'Start a task from “Write the release notes”').click();
  await expect(browser).toHaveURL(/#\/s\/studio$/);
  await expect.poll(() => prompt(browser)).toBe('Write the release notes');
  expect(await draftNames(browser, screen)).toEqual(['Earlier prompt', 'Write the release notes']);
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

// Review of #689 round 1: the panel's failures and the keyboard's place.
const failBacklog = (browser: Browser, on: boolean) => browser.evaluate((value) => { (window as unknown as Mock).__yuliusMock.failBacklog = value; }, on);
const focused = (browser: Browser) => browser.evaluate(() => document.activeElement?.getAttribute('aria-label') ?? document.activeElement?.tagName ?? null);

test('a Backlog that fails to load says so and loads again; a refused add or remove changes nothing', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&ambient=0&browserask=0'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#12 Checkout API');
  await failBacklog(browser, true);
  await openTool(screen, 'Backlog');
  await expect(screen.getByRole('alert')).toContainText('Couldn’t load the backlog');
  await failBacklog(browser, false);
  await screen.getByRole('alert').getByRole('button', 'Try again').click();
  await expect(screen.getByText('Nothing in this sandbox’s backlog yet.')).toBeVisible();
  await expect(screen.getByRole('alert')).toHaveCount(0);

  await addItem(screen, 'Keep me');
  await failBacklog(browser, true);
  const field = screen.getByRole('textbox', 'New backlog item');
  await field.fill('Refused');
  await field.press('Enter');
  await expect(screen.getByText(/Couldn’t add to the backlog/)).toBeVisible();
  await expect(field).toHaveValue('Refused');
  await screen.getByRole('button', 'Remove “Keep me”').click();
  await expect(screen.getByText(/Couldn’t remove the item/)).toBeVisible();
  expect(await itemTexts(browser)).toEqual(['Keep me']);
});

test('the keyboard stays in the Backlog list when an item goes or a teammate adds one', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&ambient=0&browserask=0'));
  await eventsConnected(browser);
  for (const text of ['First', 'Second', 'Third']) await addItem(screen, text);
  // Removed with the keyboard: it moves to the next item's Remove, and to the one before at the end.
  await screen.getByRole('button', 'Remove “Second”').focus();
  await browser.keyboard.press('Enter');
  await expect.poll(() => itemTexts(browser)).toEqual(['First', 'Third']);
  await expect.poll(() => focused(browser)).toBe('Remove “Third”');
  await browser.keyboard.press('Enter');
  await expect.poll(() => itemTexts(browser)).toEqual(['First']);
  await expect.poll(() => focused(browser)).toBe('Remove “First”');
  // A teammate's item re-lists them; the keyboard keeps its button.
  await screen.getByRole('button', 'Start a task from “First”').focus();
  await browser.evaluate(() => (window as unknown as Mock).__yuliusMock.backlogTeammate('sb_studio', 'From bob'));
  await expect.poll(() => itemTexts(browser)).toEqual(['First', 'From bob']);
  expect(await focused(browser)).toBe('Start a task from “First”');
  // Moved to the field while a removal is under way: the answer leaves it there.
  await addItem(screen, 'Second');
  await browser.evaluate(() => { const w = window as unknown as Mock & { __release?: () => void }; w.__yuliusMock.holdBacklogRemove = new Promise<void>((resolve) => { w.__release = resolve; }); });
  await screen.getByRole('button', 'Remove “First”').focus();
  await browser.keyboard.press('Enter');
  await screen.getByRole('textbox', 'New backlog item').focus();
  await browser.evaluate(() => (window as unknown as { __release: () => void }).__release());
  await expect.poll(() => itemTexts(browser)).toEqual(['From bob', 'Second']);
  expect(await focused(browser)).toBe('New backlog item');
  await browser.evaluate(() => { delete (window as unknown as Mock).__yuliusMock.holdBacklogRemove; });
  // The only item gone: the keyboard goes to the field.
  for (const text of ['From bob', 'Second']) {
    await screen.getByRole('button', `Remove “${text}”`).focus();
    await browser.keyboard.press('Enter');
    await expect(screen.getByRole('button', `Remove “${text}”`)).toHaveCount(0);
  }
  await expect(screen.getByText('Nothing in this sandbox’s backlog yet.')).toBeVisible();
  await expect.poll(() => focused(browser)).toBe('New backlog item');
  // A long item is named by its first 59 characters and an ellipsis.
  const field = screen.getByRole('textbox', 'New backlog item');
  await field.fill('y'.repeat(70));
  await field.press('Enter');
  await expect(screen.getByRole('button', `Remove “${'y'.repeat(59)}…”`)).toBeVisible();
});
