import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, mock } from './support.ts';

failOnPageErrors();

// The Tasks page's Graph view (SPEC-164): the queue in start order, the chains, start rules and
// supertask holds drawn as a graph, the prepared tasks and the tasks on their own. `tasks=graph`
// seeds studio with that structure (mock.js).

const GRAPH = '&tasks=graph';

type WithMock = { __yuliusMock: { touchTask: (sandbox: string, number: number, changes: unknown) => void } };

/** Each node's box, by task number (JSON-safe). */
const boxes = () => Object.fromEntries([...document.querySelectorAll<HTMLElement>('.tg-node')].map((node) => {
  const r = node.getBoundingClientRect();
  return [node.dataset.number, { left: r.left, right: r.right, top: r.top }];
}));
/** Every drawn link as "from>to:kind". */
const edges = () => [...document.querySelectorAll<SVGPathElement>('.tg-edge')].map((edge) => `${edge.dataset.from}>${edge.dataset.to}:${edge.dataset.kind}`).sort();

test('Starts next lists the queue in start order: the supertask first, then the longest queued (TGR-002)', async ({ app, browser }) => {
  await app.open(mock('/s/studio/tasks?view=graph', GRAPH));
  const items = browser.locator('.tg-queue .tg-queue-item');
  await expect(items).toHaveCount(3);
  await expect(browser.locator('.tg-queue .tg-queue-item:nth-child(1)')).toHaveText(/^1.*#20.*Security hardening.*Supertask/);
  await expect(browser.locator('.tg-queue .tg-queue-item:nth-child(2)')).toHaveText(/^2.*#8.*Nightly feedback digest.*supertask #20/);
  await expect(browser.locator('.tg-queue .tg-queue-item:nth-child(3)')).toHaveText(/^3.*#21.*Translate the docs/);
  await expect(browser.locator('.tg-queue')).toContainText('shared with other projects');
});

test('Chains, rules and supertask holds are drawn left to right, one arrow per link (TGR-003, TGR-004)', async ({ app, browser }) => {
  await app.open(mock('/s/studio/tasks?view=graph', GRAPH));
  await expect(browser.locator('.tg-node[data-number="17"]')).toBeVisible();
  const box = await browser.evaluate(boxes);
  expect(box['15'].left).toBeGreaterThan(box['12'].right);
  expect(box['16'].left).toBeGreaterThan(box['15'].right);
  expect(box['17'].left).toBeGreaterThan(box['16'].right);
  const drawn = await browser.evaluate(edges);
  expect(drawn).toEqual(expect.arrayContaining(['12>15:after', '15>16:after', '12>17:rule', '16>17:rule', '12>20:hold', '6>20:hold', '20>8:hold', '20>21:hold']));
  // The rule's anchor link is not drawn twice.
  expect(drawn).not.toContain('12>17:after');
  // A rule-started task says its rule; a node is a link to the task's overview with its words.
  await expect(browser.locator('.tg-node[data-number="17"]')).toContainText('#12 done and #16 done');
  await expect(browser.locator('.tg-node[data-number="15"]')).toHaveAttribute('href', /\/s\/studio\/tasks\/15$/);
  await expect(browser.locator('.tg-node[data-number="15"]')).toHaveAttribute('aria-label', /^Task #15 Cart totals, .*#12/);
  // The legend names the three kinds of link.
  await expect(browser.locator('.tg-legend')).toHaveText(/Runs after.*Start rule.*Supertask hold/);
  // The archived #1 a rule names is a ghost node; nothing else from the closed past is drawn.
  await expect(browser.locator('.tg-node[data-number="1"]')).toHaveAttribute('class', /tg-ghost/);
  await expect(browser.locator('.tg-node[data-number="5"]')).toHaveCount(0);
  // #11 (done, PR in review; its turn ended ten minutes ago, so it still holds the supertask:
  // SPEC-689 QWT-001) is drawn faded, as context.
  await expect(browser.locator('.tg-node[data-number="11"]')).toHaveAttribute('class', /tg-context/);
  // #14 once ran after #13 but has started: what waits for what no longer includes it.
  await expect(browser.locator('.tg-node[data-number="14"]')).toHaveCount(0);
  await expect(browser.locator('.tg-alone .tg-item:has-text("#14")')).toHaveCount(1);
  // The cards are in the DOM (and the Tab order) column by column, top to bottom.
  const order = await browser.evaluate(() => [...document.querySelectorAll<HTMLElement>('.tg-node')].map((n) => { const r = n.getBoundingClientRect(); return [Math.round(r.left), Math.round(r.top)]; }));
  expect(order).toEqual([...order].sort((a, b) => a[0] - b[0] || a[1] - b[1]));
  await browser.locator('.tg-node[data-number="15"]').click();
  await expect(browser).toHaveURL(/#\/s\/studio\/tasks\/15$/);
});

test('Prepared and On their own hold the rest; a task appears in one place (TGR-005)', async ({ app, browser }) => {
  await app.open(mock('/s/studio/tasks?view=graph', GRAPH));
  await expect(browser.locator('.tg-prepared .tg-item')).toHaveCount(2);
  await expect(browser.locator('.tg-prepared .tg-item:has-text("#18")')).toContainText('Scheduled');
  await expect(browser.locator('.tg-prepared .tg-item:has-text("#19")')).toContainText('When you decide');
  await expect(browser.locator('.tg-alone .tg-item:has-text("#7")')).toContainText('Paused');
  // #12 is in the graph, #8 in the queue: neither is on its own.
  await expect(browser.locator('.tg-alone .tg-item:has-text("#12 ")')).toHaveCount(0);
  await expect(browser.locator('.tg-alone .tg-item:has-text("#8 ")')).toHaveCount(0);
  expect(await axeViolations(browser)).toEqual([]);
});

test('Without any structure the sections that would be empty are left out (TGR-005)', async ({ app, browser }) => {
  await app.open(mock('/s/sandbox-3/tasks?view=graph'));
  await expect(browser.locator('.tg-alone .tg-item')).toHaveCount(1);
  await expect(browser.locator('.tg-queue, .tg-graph, .tg-prepared')).toHaveCount(0);
});

test('Links forming a cycle still draw every node once (TGR-006)', async ({ app, browser }) => {
  await app.open(mock('/s/studio/tasks?view=graph', `${GRAPH}&graph=cycle`));
  await expect(browser.locator('.tg-node[data-number="23"]')).toHaveCount(1);
  await expect(browser.locator('.tg-node[data-number="24"]')).toHaveCount(1);
  expect(await browser.evaluate(edges)).toEqual(expect.arrayContaining(['23>24:after', '24>23:after']));
});

test('The List / Graph switch keeps the view in the URL; the sidebar opens the graph; live tasks join it (TGR-001, TGR-006)', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks', GRAPH));
  await expect(browser.locator('.tl-row').first()).toBeVisible();
  await screen.getByText('Graph', { exact: true }).click();
  await expect(screen.getByRole('radio', 'Graph')).toBeChecked();
  await expect(browser).toHaveURL(/#\/s\/studio\/tasks\?view=graph$/);
  await expect(browser.locator('.tg-node[data-number="15"]')).toBeVisible();
  await screen.getByText('List', { exact: true }).click();
  await expect(browser).toHaveURL(/#\/s\/studio\/tasks$/);
  await expect(browser.locator('.tg')).toHaveCount(0);

  // From another page, the Working group's button opens the graph.
  await browser.evaluate(() => { location.hash = '#/s/studio/git'; });
  await screen.getByRole('link', 'Show as a graph').click();
  await expect(browser).toHaveURL(/#\/s\/studio\/tasks\?view=graph$/);
  await expect(browser.locator('.tg-node[data-number="15"]')).toBeVisible();

  // #7 is chained after #16 meanwhile (as the server announces it): it joins the graph without a reload.
  await browser.evaluate(() => (window as unknown as WithMock).__yuliusMock.touchTask('sb_studio', 7, { status: 'chained', afterLink: { task_id: 'tsk_studio_16', number: 16, title: 'Receipt emails', status: 'chained', blocked: null, rule: null } }));
  await expect(browser.locator('.tg-node[data-number="7"]')).toBeVisible();
  expect(await browser.evaluate(edges)).toContain('16>7:after');
});

test('On a phone the graph scrolls in its frame, never the page (TGR-006)', async ({ app, browser }) => {
  await browser.setViewport({ width: 390, height: 844 });
  await app.open(mock('/s/studio/tasks?view=graph', GRAPH));
  await expect(browser.locator('.tg-node[data-number="17"]')).toHaveCount(1);
  const sizes = await browser.evaluate(() => {
    const frame = document.querySelector('.tg-frame') as HTMLElement;
    return { page: document.documentElement.scrollWidth, window: innerWidth, frame: frame.scrollWidth > frame.clientWidth };
  });
  expect(sizes.page).toBeLessThanOrEqual(sizes.window);
  expect(sizes.frame).toBe(true);
  expect(await axeViolations(browser)).toEqual([]);
});

test('A live update keeps the focused card and the frame scrolled where it was (TGR-006)', async ({ app, browser }) => {
  await browser.setViewport({ width: 390, height: 844 });
  await app.open(mock('/s/studio/tasks?view=graph', GRAPH));
  await expect(browser.locator('.tg-node[data-number="16"]')).toHaveCount(1);
  await browser.evaluate(() => {
    (document.querySelector('.tg-frame') as HTMLElement).scrollLeft = 200;
    (document.querySelector('.tg-node[data-number="16"]') as HTMLElement).focus({ preventScroll: true });
  });
  await browser.evaluate(() => (window as unknown as WithMock).__yuliusMock.touchTask('sb_studio', 12, { title: 'Checkout API v2' }));
  await expect(browser.locator('.tg-node[data-number="12"]')).toContainText('Checkout API v2');
  expect(await browser.evaluate(() => ({ focused: (document.activeElement as HTMLElement).dataset.number ?? null, left: (document.querySelector('.tg-frame') as HTMLElement).scrollLeft }))).toEqual({ focused: '16', left: 200 });
});

test('A live update keeps a focused row of a list section; "." on a card does nothing (TGR-006)', async ({ app, browser }) => {
  await app.open(mock('/s/studio/tasks?view=graph', GRAPH));
  const row = '.tg-queue .tg-queue-item:nth-child(2) .tg-item';
  await expect(browser.locator(row)).toBeVisible();
  await browser.evaluate((sel) => (document.querySelector(sel) as HTMLElement).focus(), row);
  await browser.evaluate(() => (window as unknown as WithMock).__yuliusMock.touchTask('sb_studio', 8, { title: 'Nightly feedback digest v2' }));
  await expect(browser.locator(row)).toContainText('v2');
  await expect(browser.locator(row)).toBeFocused();
  await browser.evaluate(() => (document.querySelector('.tg-node[data-number="15"]') as HTMLElement).focus());
  await browser.keyboard.press('.');
  await expect(browser.locator('[role="menu"]')).toHaveCount(0);
  await expect(browser.locator('.tg-node[data-number="15"]')).toBeFocused();
});

test('The Graph loads in its own shape, and with nothing open shows one empty state (TGR-005)', async ({ app, browser }) => {
  await app.open(mock('/s/studio/tasks?view=graph', `${GRAPH}&hold=/api/sandboxes/sb_studio/tasks`));
  const shape = '#main .skeleton[role="status"]';
  await expect(browser.locator(shape)).toHaveText(/^Loading the tasks of /);
  await expect(browser.locator(`${shape} .tg-section`).first()).toBeAttached();
  expect(await browser.evaluate(() => (document.querySelector('.tl-toolbar') as HTMLElement).hidden)).toBe(true);
  await browser.evaluate(() => (window as unknown as { __yuliusMock: { release: () => void } }).__yuliusMock.release());
  await expect(browser.locator('.tg-node[data-number="15"]')).toBeVisible();

  await app.open(mock('/s/studio/tasks?view=graph', '&tasks=0'));
  await expect(browser.locator('.tg .empty-state')).toHaveText(/Nothing is open in studio/);
  await expect(browser.locator('.tg-section')).toHaveCount(0);
});

test('In the Graph, j / k move between tasks and the search shows its matches in the List', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks?view=graph', GRAPH));
  await expect(browser.locator('.tg-node[data-number="15"]')).toBeVisible();
  await browser.keyboard.press('j');
  await expect(browser.locator('.tg-queue .tg-queue-item:nth-child(1) .tg-item')).toBeFocused();
  await browser.keyboard.press('j');
  await expect(browser.locator('.tg-queue .tg-queue-item:nth-child(2) .tg-item')).toBeFocused();

  await screen.getByRole('button', 'Search tasks').click();
  await screen.getByRole('combobox', /Search tasks in studio/).fill('Cart');
  await browser.locator('.spot-item.spot-more').click();
  await expect(browser).toHaveURL(/#\/s\/studio\/tasks\?q=Cart$/);
  await expect(browser.locator('.tl-row')).toHaveCount(1);
  await expect(screen.getByRole('radio', 'List')).toBeChecked();
});

test('an open task search keeps its query, selection and focus when its tasks arrive', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks?view=graph', `${GRAPH}&hold=/api/sandboxes/sb_studio/tasks`));
  await expect(browser.locator('#main .skeleton[role="status"]')).toBeVisible();
  await screen.getByRole('button', 'Search tasks').click();
  const query = screen.getByRole('combobox', /Search tasks in studio/);
  await query.fill('Cart');
  const selected = browser.locator('.spot-item[aria-selected="true"]');
  await expect(selected).toContainText('Show every task matching');
  await browser.evaluate(() => (window as unknown as { __yuliusMock: { release: () => void } }).__yuliusMock.release());
  await expect(browser.locator('.spot-item:not(.spot-more)')).toHaveCount(1);
  await expect(selected).toContainText('Show every task matching');
  await expect(query).toBeFocused();
  await expect(query).toHaveValue('Cart');

  // Pick the task, then put another matching task before it in the live results.
  await browser.keyboard.press('ArrowUp');
  await expect(selected).toContainText('Cart totals');
  await browser.evaluate(() => (window as unknown as WithMock).__yuliusMock.touchTask('sb_studio', 12, {
    title: 'Cart checkout', updated_at: new Date().toISOString(),
  }));
  const matches = browser.locator('.spot-item:not(.spot-more)');
  await expect(matches).toHaveCount(2);
  await expect(matches.first()).toContainText('Cart checkout');
  await expect(selected).toContainText('Cart totals');
  await expect(query).toBeFocused();
});

test('the task search shows its results, also in Safari (SPEC-500 DLG-003)', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks?view=graph', GRAPH));
  await expect(browser.locator('.tg-node[data-number="15"]')).toBeVisible();
  await screen.getByRole('button', 'Search tasks').click();
  await screen.getByRole('combobox', /Search tasks in studio/).fill('a');
  await expect(browser.locator('dialog.spot[open] .spot-item:not(.spot-more)').first()).toBeVisible();
  const list = await browser.evaluate(() => {
    const element = document.querySelector('dialog.spot[open] .spot-list') as HTMLElement;
    const first = element.querySelector('.spot-item:not(.spot-more)') as HTMLElement;
    return {
      basis: getComputedStyle(element).flexBasis,
      firstBottom: first.getBoundingClientRect().bottom,
      listBottom: element.getBoundingClientRect().bottom,
    };
  });
  // WebKit 26.0 resolves a 0% basis to zero in the auto-height search dialog and the list shrinks
  // to its padding; this suite runs Chromium only, so the rule WebKit needs is checked directly.
  expect(list.basis).toBe('auto');
  // The first result is wholly inside the list's box, not cut off by it.
  expect(list.firstBottom).toBeLessThanOrEqual(list.listBottom);
});
