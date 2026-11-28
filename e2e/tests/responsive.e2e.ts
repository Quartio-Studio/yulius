import { test, type Browser } from '@e2e-dev/web';
import { expect } from 'e2e';
import { drag, eventsConnected, failOnPageErrors, firstShown, mock, openSuperagent } from './support.ts';

failOnPageErrors();

/**
 * Header, toolbar and list controls whose boxes intersect (each box clipped to its scrolling or
 * clipping ancestors, so text cut by an ellipsis does not count), and whether the page scrolls
 * sideways. One line per overlapping pair.
 */
function layoutProblems(browser: Browser) {
  return browser.evaluate(() => {
    const main = document.querySelector('.app')!;
    const page = main.querySelector('#main .page');
    const selector = [
      '.page-head > *', '.page-actions > *', '.toolbar > *', '.tl-toolbar button', '.tl-summary', '.ss-toolbar > *',
      '.tl-columns > span', '.tl-row > *', '.tl-link > *', '.item-title > *', '.item-controls > *',
      '.home-card-head > *', '.home-count', '.home-card-actions > *',
      '.dl-need > *', '.dl-need .btn', '.dl-env > *', '.dl-strip > *', '.dl-board > *', '.dl-col-head > *',
      '.wf-head .gt-title-row > *', '.stepstrip-main > *', '.stepstrip-toggle > *', '.step-label > *', '.panel-head > *', '.panel-head .row > *',
    ].join(', ');
    const describe = (el: Element) => `${el.tagName.toLowerCase()}.${[...el.classList].slice(0, 2).join('.')} "${(el.getAttribute('aria-label') || el.textContent || '').trim().slice(0, 24)}"`;
    const box = (el: Element) => {
      const r = el.getBoundingClientRect();
      let { left, right, top, bottom } = r;
      for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) {
        const style = getComputedStyle(p);
        if (style.overflowX === 'visible' && style.overflowY === 'visible') continue;
        const q = p.getBoundingClientRect();
        left = Math.max(left, q.left); right = Math.min(right, q.right);
        top = Math.max(top, q.top); bottom = Math.min(bottom, q.bottom);
      }
      return { left, right, top, bottom };
    };
    const items = [...main.querySelectorAll(selector)]
      .filter((el) => !el.closest('[hidden]') && getComputedStyle(el).visibility !== 'hidden')
      .map((el) => ({ el, b: box(el) }))
      .filter(({ b }) => b.right - b.left > 1 && b.bottom - b.top > 1);
    const overlaps: string[] = [];
    for (let i = 0; i < items.length; i += 1) {
      for (let j = i + 1; j < items.length; j += 1) {
        const a = items[i];
        const b = items[j];
        if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
        const w = Math.min(a.b.right, b.b.right) - Math.max(a.b.left, b.b.left);
        const h = Math.min(a.b.bottom, b.b.bottom) - Math.max(a.b.top, b.b.top);
        if (w > 1 && h > 1) overlaps.push(`${describe(a.el)} × ${describe(b.el)}`);
      }
    }
    return {
      overlaps,
      sideways: Boolean(page && page.scrollWidth > page.clientWidth + 1) || document.documentElement.scrollWidth > window.innerWidth,
    };
  });
}

// SPEC-001 UI-046 (F 2026-10-10): "when it's smaller buttons are overlapping".
const pages = [
  ['home', '/', 'Sandboxes'],
  ['tasks', '/s/studio/tasks', 'Tasks'],
  // The task overview: its figures and its sessions fit a 390 px phone (#147).
  ['task overview', '/s/studio/tasks/12', '#12 Checkout API'],
  ['sessions', '/s/studio/sessions', 'Sessions'],
  ['git', '/s/studio/git', 'Git'],
  ['CI', '/s/studio/ci', 'CI/CD'],
  ['CD', '/s/studio/ci?section=cd', 'CI/CD'],
  ['workflows', '/s/studio/workflows', 'Workflows'],
  ['skills', '/s/studio/skills', 'Skills'],
  ['automations', '/s/studio/automations', 'Automations'],
  // The editor's action bar with its start chip wraps on a phone (SPEC-093 AUT-024).
  ['automation editor', '/s/studio/automations/aut_1', 'Edit automation'],
  ['MCP', '/s/studio/mcp', 'MCP'],
  ['secrets', '/s/studio/secrets', 'Secrets'],
  ['dashboard', '/s/studio/dashboard', 'Dashboard'],
  ['pipeline', '/s/studio/dashboard?section=pipeline', 'Dashboard'],
  ['pipeline timeline', '/s/studio/dashboard?section=pipeline&open=ci_run:ci_s2', 'Dashboard'],
  ['settings', '/settings', 'Settings'],
] as const;

for (const [name, path, heading] of pages) {
  test(`the ${name} page has no overlapping controls and no sideways scroll at 768 and 390 px`, async ({ app, browser, screen }) => {
    await browser.setViewport({ width: 768, height: 900 });
    await app.open(mock(path));
    await firstShown(screen.getByRole('heading', { level: 1 }), heading);
    await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });

    await browser.setViewport({ width: 390, height: 844 });
    await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
  });
}

// The reported screenshot: Tasks with a tool panel open. The state tabs ran past the page and an
// origin chip covered the Status column; the tabs now wrap and a narrow list stacks its columns.
test('the Tasks page with a tool panel open wraps its state tabs instead of overlapping', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks'));
  await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('button', 'Shell').click();
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
  await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
  await expect(screen.getByRole('radio', /^Closed/)).toBeVisible();
});

// Task #100 (SPEC-115): the Git page beside a tool panel kept four board columns and two summary
// cards side by side, because they gave way to the window's width, not the page's. A column a few
// letters wide broke task titles letter by letter. Each column and card now keeps room for words.
const gitRoom = (browser: Browser) => browser.evaluate(() => {
  const widths = [...document.querySelectorAll('#main .dl-col, #main .dl-strip > .dl-card')]
    .map((el) => Math.round(el.getBoundingClientRect().width));
  return { count: widths.length, narrowest: widths.length ? Math.min(...widths) : 0 };
});

test('the Git page beside a tool panel keeps its board columns and summary cards wide enough to read', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/git'));
  await firstShown(screen.getByRole('heading', { level: 1 }), 'Git');
  // Without a panel a wide window still shows the board's columns side by side, in one row.
  await expect.poll(() => browser.evaluate(() => new Set([...document.querySelectorAll('#main .dl-col')]
    .map((el) => Math.round(el.getBoundingClientRect().top))).size)).toBe(1);
  await expect.poll(async () => (await gitRoom(browser)).count).toBeGreaterThan(2);
  await screen.getByRole('button', /^Show tools/).click();
  for (const tool of ['Editor', 'Shell']) {
    await screen.getByRole('navigation', 'Tools').getByRole('button', new RegExp(`^${tool}`)).click();
    await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
    for (const width of [1920, 1440, 1024]) {
      await browser.setViewport({ width, height: 900 });
      await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
      await expect.poll(async () => (await gitRoom(browser)).narrowest).toBeGreaterThanOrEqual(180);
      expect((await gitRoom(browser)).count).toBeGreaterThan(2);
    }
  }
});

// Task #663 (SPEC-679): a task's overview in a 2000 px window with the Superagent panel widened,
// leaving the page about 600 px. The header kept the title beside its three buttons, squeezing a
// long title into a tower of words about 150 px wide, because the row wrapped only in a narrow
// window; Details put the Author's and Owner's names in a column a few letters wide ("Mr / Fi / sh").
const headRoom = (browser: Browser) => browser.evaluate(() => {
  const row = document.querySelector('#main .gt-title-row')!;
  const titleEl = row.querySelector('.gt-title')!;
  const title = titleEl.getBoundingClientRect();
  const margins = parseFloat(getComputedStyle(titleEl).marginLeft) + parseFloat(getComputedStyle(titleEl).marginRight);
  const buttons = [...row.querySelectorAll('.btn')].filter((el) => !(el as HTMLElement).closest('[hidden]'))
    .map((el) => el.getBoundingClientRect());
  return {
    titleFillsRow: title.width + margins >= row.getBoundingClientRect().width - 1,
    buttonsBelow: buttons.length > 0 && buttons.every((b) => b.top >= title.bottom - 1),
    // The buttons keep together: one line of them, whichever line it is.
    buttonLines: new Set(buttons.map((b) => Math.round(b.top))).size,
  };
});

/** Each Details name: its lines of text, whether an ellipsis cuts it, and its title. */
const names = (browser: Browser) => browser.evaluate(() => [...document.querySelectorAll('#main .ti-person-name')].map((el) => {
  const range = document.createRange();
  range.selectNodeContents(el);
  const lines = new Set([...range.getClientRects()].filter((r) => r.width > 0).map((r) => Math.round(r.top))).size;
  const card = el.closest('dd')!.getBoundingClientRect();
  const avatar = Math.round(el.parentElement!.querySelector('.avatar')!.getBoundingClientRect().width);
  return { lines, cut: el.scrollWidth > el.clientWidth, inside: el.getBoundingClientRect().right <= card.right + 0.5, title: el.getAttribute('title'), avatar };
}));

/** Whether Details sits under Plan (one column) or beside it. */
const columns = (browser: Browser) => browser.evaluate(() => {
  const [plan, details] = ['ti-plan', 'ti-details'].map((id) => document.querySelector(`#main section[aria-labelledby="${id}"]`)!.getBoundingClientRect());
  if (Math.abs(plan.left - details.left) < 1 && details.top >= plan.bottom) return 'stacked';
  return Math.abs(plan.top - details.top) < 1 && details.left >= plan.right ? 'side by side' : 'other';
});

const pageWidth = (browser: Browser) => browser.evaluate(() => Math.round(document.querySelector('#main .page')!.getBoundingClientRect().width));
const LONG_TITLE = 'A page opens its sources’ own addresses on a person’s press, and nothing on a page looks like a link that opens nothing';

test('a task overview in a narrow column of a wide window keeps its title whole above the buttons and its names on one line', async ({ app, browser, screen }) => {
  await browser.setViewport({ width: 2000, height: 1100 });
  await app.open(mock('/s/studio/tasks/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await eventsConnected(browser);
  await touchTask(browser, 12, { title: LONG_TITLE, created_by: { login: 'MrFishPL' } });
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText(/^#12 A page opens/);
  // Wide: the buttons beside the title, Plan beside Details.
  await expect.poll(() => headRoom(browser)).toEqual({ titleFillsRow: false, buttonsBelow: false, buttonLines: 1 });
  await expect.poll(() => columns(browser)).toBe('side by side');

  await openSuperagent(browser, screen);
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
  // Widen the panel by its edge until the page is about 600 px, as in the report.
  await drag(browser, screen.getByRole('separator', 'Resize panel'), 600 - (await pageWidth(browser)));
  await expect.poll(() => pageWidth(browser)).toBeLessThanOrEqual(620);
  await expect.poll(() => headRoom(browser)).toEqual({ titleFillsRow: true, buttonsBelow: true, buttonLines: 1 });
  await expect.poll(() => columns(browser)).toBe('stacked');
  const whole = { lines: 1, cut: false, inside: true, title: 'MrFishPL', avatar: 20 };
  await expect.poll(() => names(browser)).toEqual([whole, whole]);
  await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });

  // The Git task review shares the header: its one button goes below a long title too.
  await screen.getByRole('link', 'Review changes').click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText(/^#12 A page opens/);
  await expect.poll(() => headRoom(browser)).toEqual({ titleFillsRow: true, buttonsBelow: true, buttonLines: 1 });
  await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
  // With the panel closed the page is wide: the button sits beside the title again.
  await screen.getByRole('button', 'Close panel').click();
  await expect.poll(() => pageWidth(browser)).toBeGreaterThan(1500);
  await expect.poll(() => headRoom(browser)).toEqual({ titleFillsRow: false, buttonsBelow: false, buttonLines: 1 });

  // A login too long for a phone's card ends in an ellipsis on its one line, whole in its title.
  const login = 'a-very-long-login-name-of-thirty-nine-c';
  await browser.evaluate(() => { location.hash = '#/s/studio/tasks/12'; });
  await touchTask(browser, 12, { created_by: { login } });
  await browser.setViewport({ width: 390, height: 844 });
  // The avatar keeps its 20 px beside a cut name.
  const cut = { lines: 1, cut: true, inside: true, title: login, avatar: 20 };
  await expect.poll(() => names(browser)).toEqual([cut, cut]);
});

// SPEC-679 review: the buttons wrapped one by one, so on a page of 768-1000 px a task whose Fork is
// off ("Not started yet: no conversation to fork") kept two buttons beside the title and sent the
// reason, or "Go to task" alone, to the next line, far from Fork. They now leave the row together:
// below the title when it would get narrower than 20rem beside them (a 768 px page), else beside it.
test('a task overview whose Fork is off keeps its buttons and the reason together, beside or under the title', async ({ app, browser, screen }) => {
  for (const [width, below] of [[1068, true], [1150, false], [1250, false]] as const) {
    await browser.setViewport({ width, height: 900 });
    await app.open(mock('/s/studio/tasks/8', '&ambient=0'));
    await firstShown(screen.getByRole('heading', { level: 1 }), /^#8 /);
    await expect(browser.locator('#main .fork-why')).toHaveText('Not started yet: no conversation to fork');
    await expect.poll(() => pageWidth(browser)).toBe(width - 300);
    await expect.poll(() => headRoom(browser)).toEqual({ titleFillsRow: below, buttonsBelow: below, buttonLines: 1 });
    await expect.poll(() => forkReason(browser)).toBe('beside');
    await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
  }

  // SPEC-679 review round 2: on a phone, with "Review changes" before it, Fork leaves the line with
  // its reason (Antigravity cannot fork), and in 320 px the reason goes under Fork, not after it.
  await browser.setViewport({ width: 390, height: 844 });
  await app.open(mock('/s/studio/tasks/12', '&ambient=0'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await eventsConnected(browser);
  await touchTask(browser, 12, { harness: 'antigravity', account_label: 'Antigravity #1', account_id: 'acc_google_1' });
  await expect(browser.locator('#main .fork-why')).toHaveText('Antigravity cannot fork a conversation');
  await expect(screen.getByRole('link', 'Review changes')).toBeVisible();
  await expect.poll(() => forkReason(browser)).toBe('beside');
  await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
  await browser.setViewport({ width: 320, height: 700 });
  await expect.poll(() => forkReason(browser)).toBe('under');
  await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
});

/** Where Fork's reason is: right after Fork on its line, under it at its left edge, or elsewhere. */
const forkReason = (browser: Browser) => browser.evaluate(() => {
  const fork = document.querySelector('#main .fork-button')!.getBoundingClientRect();
  const why = document.querySelector('#main .fork-why')!.getBoundingClientRect();
  if (Math.abs(why.top + why.height / 2 - (fork.top + fork.height / 2)) <= 2 && why.left >= fork.right && why.left - fork.right <= 16) return 'beside';
  if (Math.abs(why.left - fork.left) <= 1 && why.top >= fork.bottom && why.top - fork.bottom <= 8) return 'under';
  return `elsewhere: Fork ${Math.round(fork.left)},${Math.round(fork.top)}; reason ${Math.round(why.left)},${Math.round(why.top)}`;
});

// A task beside a tool panel: the step strip's parts gave way to nothing, so "Step 3/7" ran under the
// progress bar; the panel's head at its narrowest kept its title.
test('a task with a tool panel open keeps its step strip and the panel head apart', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await screen.getByRole('button', /^Show tools/).click();
  for (const tool of ['Editor', 'Browser', 'Shell']) {
    await screen.getByRole('navigation', 'Tools').getByRole('button', new RegExp(`^${tool}`)).click();
    await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
    await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
  }
  await browser.setViewport({ width: 1024, height: 768 });
  await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
});

// Task #68 (SPEC-073, #341): a long state ("Working · 1 background task still running · …") kept
// its width and left the strip's label too little room, so "Step 7/7" ran under the progress bar.
// The toggle clips its label, so the overlap check alone cannot see a count pushed out of it: the
// count must also end inside the toggle. A short state stays whole while the step name has room.
const stripRoom = (browser: Browser) => browser.evaluate(() => {
  const toggle = document.querySelector('.taskview .stepstrip-toggle')!;
  const count = document.querySelector('.taskview .step-count');
  const state = document.querySelector('.taskview .strip-state');
  const inner = toggle.getBoundingClientRect().right - parseFloat(getComputedStyle(toggle).paddingRight);
  return {
    countInside: Boolean(count && count.getBoundingClientRect().right <= inner + 0.5),
    stateWhole: Boolean(state && state.scrollWidth <= state.clientWidth),
  };
});

test('a task with a long state keeps its step count clear of the progress bar', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/14'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#14 Start the preview server');
  await expect(browser.locator('.taskview .strip-status')).toHaveText(/background task still running/);
  for (const width of [1440, 1024, 768]) {
    await browser.setViewport({ width, height: 900 });
    await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
    await expect.poll(async () => (await stripRoom(browser)).countInside).toBe(true);
  }
  await browser.setViewport({ width: 1440, height: 900 });
  await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('navigation', 'Tools').getByRole('button', /^Shell/).click();
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
  await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
  await expect.poll(async () => (await stripRoom(browser)).countInside).toBe(true);
});

// The strip's chips whose text spills out of their pill: a chip squeezed below its text broke
// "PR #520" onto two lines over its fixed height, which the overlap check cannot see (#542).
const spilledChips = (browser: Browser) => browser.evaluate(() => [...document.querySelectorAll('.taskview .stepstrip-main :is(.chip, .tl-pr-chip)')]
  .filter((el) => el.getClientRects().length > 0 && (el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1))
  .map((el) => (el.textContent || '').trim()));

// Beside a tool panel on a laptop-sized window the strip is 421-560 px: the bar, the state and the
// pull request chip left the label less than its count, even with a short "Done · PR #520".
test('a task beside a tool panel keeps room for its step count in a narrow strip', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/13'));
  await firstShown(screen.getByRole('heading', { level: 1 }), /^#13 /);
  await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('navigation', 'Tools').getByRole('button', /^Shell/).click();
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
  const narrow = new Set<number>();
  for (const task of [13, 14, 7]) {
    await app.open(mock(`/s/studio/t/${task}`));
    await firstShown(screen.getByRole('heading', { level: 1 }), new RegExp(`^#${task} `));
    await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
    // #13 has its pull request in the strip: the chip that broke onto two lines (#542).
    if (task === 13) await expect(browser.locator('.taskview .strip-pr')).toHaveText(/^PR #520/);
    for (let width = 1300; width <= 1440; width += 20) {
      await browser.setViewport({ width, height: 900 });
      await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
      await expect.poll(async () => (await stripRoom(browser)).countInside).toBe(true);
      expect(await spilledChips(browser)).toEqual([]);
      const strip = await browser.evaluate(() => document.querySelector('.taskview .stepstrip')!.getBoundingClientRect().width);
      if (strip > 420 && strip <= 500) narrow.add(width);
    }
  }
  // The sweep reached the band where the count used to run out of room.
  expect(narrow.size).toBeGreaterThan(0);
});

// #348: the strip's chips (Auto, the chain, the pull request) never shrank, so with enough of them
// the strip passed its edge beside a panel, and the Task actions menu slid under the panel. Parts
// give way whole, lowest priority first: the chain chips, then Auto, then the state's words, the
// bar and the pull request chip; the label, the state's icon and the menu stay.
type StripFit = { past: string[]; spilled: string[]; chips: string[]; shown: string[]; kept: boolean; menuOnTop: boolean };
const stripFit = (browser: Browser): Promise<StripFit> => browser.evaluate(() => {
  const strip = document.querySelector('.taskview .stepstrip')!;
  const edge = strip.getBoundingClientRect().right;
  const visible = (el: Element) => el.getClientRects().length > 0;
  const name = (el: Element) => `${[...el.classList][0]} "${(el.textContent || '').trim().slice(0, 16)}"`;
  const parts = [...strip.querySelectorAll('.stepstrip-main > *, .strip-extras > *, .strip-delivery > *')].filter(visible);
  const chips = [...strip.querySelectorAll('.strip-extras > *')];
  const menu = strip.querySelector('.stepstrip-main > [aria-label="Task actions"]')!;
  const r = menu.getBoundingClientRect();
  const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
  return {
    past: parts.filter((el) => el.getBoundingClientRect().right > edge + 0.5).map(name),
    spilled: parts.filter((el) => el.matches('.chip, .tl-pr-chip') && el.scrollWidth > el.clientWidth + 1).map(name),
    chips: chips.map((el) => (el.textContent || '').trim()),
    shown: chips.filter(visible).map((el) => (el.textContent || '').trim()),
    kept: ['.stepstrip-toggle', '.strip-status'].every((sel) => visible(strip.querySelector(sel)!)) && visible(menu),
    menuOnTop: Boolean(hit && menu.contains(hit)),
  };
});

test('the step strip gives way whole chips by priority and never passes its edge', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/13'));
  await firstShown(screen.getByRole('heading', { level: 1 }), /^#13 /);
  // Auto, "After #12" and two "Then" chips beside the pull request chip, as the server sends them.
  await touchTask(browser, 13, {
    supertask: true,
    auto: { mode: 'jev', workflow: 'jev', workflow_name: 'Feature' },
    afterLink: { task_id: 'tsk_studio_12', number: 12, title: 'Checkout API', status: 'running', blocked: null },
    nextLinks: [
      { task_id: 'tsk_studio_14', number: 14, title: 'Start the preview server', status: 'chained', blocked: null },
      { task_id: 'tsk_studio_11', number: 11, title: '3D model viewer', status: 'chained', blocked: null },
    ],
  });
  await expect(browser.locator('.taskview .strip-pr')).toHaveText(/^PR #520/);
  await expect.poll(async () => (await stripFit(browser)).chips).toEqual(['Supertask', 'Auto → Goal · Feature', 'After #12', 'Then #14', 'Then #11', 'Claude #2']);
  // The fit follows the resize at the next frame: the whole check is polled.
  const fits = async () => {
    await expect.poll(() => layoutProblems(browser)).toEqual({ overlaps: [], sideways: false });
    await expect.poll(async () => {
      const fit = await stripFit(browser);
      // Whole chips, in priority order: those shown are the first ones (the last give way first).
      const prefix = fit.shown.every((chip, i) => fit.chips[i] === chip);
      return { past: fit.past, spilled: fit.spilled, kept: fit.kept, menuOnTop: fit.menuOnTop, prefix };
    }).toEqual({ past: [], spilled: [], kept: true, menuOnTop: true, prefix: true });
    return stripFit(browser);
  };
  // No panel: everything shows on a wide window, and a narrower one only drops chips (the page
  // scrolled sideways at 980-990 px).
  await browser.setViewport({ width: 1920, height: 900 });
  await expect.poll(async () => (await fits()).shown).toHaveLength(6);
  for (const width of [990, 980]) {
    await browser.setViewport({ width, height: 900 });
    await fits();
  }
  // Beside the Shell panel: wide windows drop chips one by one, a laptop's window (the menu went
  // under the panel below about 1540 px) drops them all, and very narrow strips (110-300 px at
  // 770-960 px windows) also drop the bar and the pull request chip.
  await browser.setViewport({ width: 1800, height: 900 });
  await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('navigation', 'Tools').getByRole('button', /^Shell/).click();
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
  let dropped = false;
  for (const width of [1800, 1700, 1640, 1560, 1540, 1520, 1500, 1480]) {
    await browser.setViewport({ width, height: 900 });
    const fit = await fits();
    if (fit.shown.length < fit.chips.length && fit.shown.length > 0) dropped = true;
  }
  // The sweep reached a strip that keeps some chips but not all.
  expect(dropped).toBe(true);
  await browser.locator('.taskview .stepstrip-main [aria-label="Task actions"]').click();
  await expect(screen.getByRole('menu')).toBeVisible();
  await browser.keyboard.press('Escape');
  const mainParts = () => browser.evaluate(() => [...document.querySelectorAll('.taskview .stepstrip-main > *')].filter((el) => el.getClientRects().length > 0).map((el) => [...el.classList][0]));
  for (const width of [960, 920, 880, 840, 800, 770]) {
    await browser.setViewport({ width, height: 900 });
    await fits();
    // The bar gives way before the pull request chip (a 240 px strip keeps the chip only).
    if (width === 880) expect(await mainParts()).toEqual(['stepstrip-toggle', 'strip-status', 'strip-delivery', 'btn-icon']);
  }
  // In a strip of 110 px only the label, the state's icon and the menu are left.
  expect(await mainParts()).toEqual(['stepstrip-toggle', 'strip-status', 'btn-icon']);
  await browser.locator('.taskview .stepstrip-main [aria-label="Task actions"]').click();
  await expect(screen.getByRole('menu')).toBeVisible();
  await browser.keyboard.press('Escape');
  // A wider strip brings chips back, and so does content that leaves room: without Supertask and
  // Auto (the task then shows Goal), every chip fits where some gave way.
  await browser.setViewport({ width: 1880, height: 900 });
  // A widened strip refits at the next frame: wait for the chips it has room for.
  await expect.poll(async () => {
    const { shown, chips } = await fits();
    return shown.length > 1 && shown.length < chips.length;
  }).toBe(true);
  await touchTask(browser, 13, { supertask: false, auto: null });
  await expect.poll(async () => (await fits()).shown).toEqual(['Goal', 'After #12', 'Then #14', 'Then #11']);
});

const touchTask = (browser: Browser, number: number, changes: unknown) => browser.evaluate(([n, c]) => (window as unknown as { __yuliusMock: { touchTask: (s: string, n: number, c: unknown) => void } }).__yuliusMock.touchTask('sb_studio', n as number, c), [number, changes]);

// SPEC-073's narrow strip (421-560 px, a laptop window beside a panel) shows no chip even when one
// would fit, so the label keeps its room (UI-046; the 560 px query lost to the base rule, #348 review).
test('a narrow strip beside a panel shows no chip even when one fits', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await touchTask(browser, 12, { nextLinks: [{ task_id: 'tsk_studio_14', number: 14, title: 'Start the preview server', status: 'chained', blocked: null }] });
  await expect.poll(async () => (await stripFit(browser)).shown).toEqual(['Then #14', 'Claude #2']);
  await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('navigation', 'Tools').getByRole('button', /^Shell/).click();
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
  await browser.setViewport({ width: 1440, height: 900 });
  await expect.poll(() => browser.evaluate(() => document.querySelector('.taskview .stepstrip')!.getBoundingClientRect().width)).toBeLessThanOrEqual(560);
  await expect.poll(async () => (await stripFit(browser)).shown).toEqual([]);
  // Past 560 px the chips are back, the subscription's (last) once there is room for it.
  await browser.setViewport({ width: 1560, height: 900 });
  await expect.poll(async () => (await stripFit(browser)).shown[0]).toEqual('Then #14');
});

test('a task with a short state keeps it whole while the step name gives way', async ({ app, browser, screen }) => {
  await browser.setViewport({ width: 768, height: 900 });
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await expect.poll(() => stripRoom(browser)).toEqual({ countInside: true, stateWhole: true });
});

// SPEC-001 UI-047 (F 2026-10-10): "here is some space at the right".
test('every top-level page is centred, with no empty band on the right', async ({ app, browser, screen }) => {
  await browser.setViewport({ width: 1920, height: 1000 });
  // The content's margins inside the page's scrollport (its scrollbar excluded) differ by 2 px at most.
  const centred = () => browser.evaluate(() => {
    const page = document.querySelector('#main .page')!;
    const inner = page.querySelector('.page-inner')!.getBoundingClientRect();
    const start = page.getBoundingClientRect().left + page.clientLeft;
    return Math.abs((inner.left - start) - (start + page.clientWidth - inner.right)) <= 2;
  });
  for (const [, path, heading] of pages) {
    await app.open(mock(path));
    await firstShown(screen.getByRole('heading', { level: 1 }), heading);
    await expect.poll(centred).toBe(true);
  }
  // A builder page (its heading is for screen readers only).
  await app.open(mock('/s/studio/workflows/wf-feature'));
  await firstShown(browser.locator('#main .wf-page'));
  await expect.poll(centred).toBe(true);
});

// Task #104 (SPEC-119, #442): squeezed, the new-task composer's model, effort and Start moved to a
// second row as one block pushed to the right, its left half empty, and at its narrowest Start
// left the box. Squeezed, the last row now starts where the first does and ends with Start.
const composerControls = (browser: Browser) => browser.evaluate(() => {
  const box = document.querySelector('.composer-box')!.getBoundingClientRect();
  const controls = [...document.querySelectorAll('.composer-tools .chip-btn, .composer-tools .composer-preview-toggle, .composer-send')]
    .map((el) => ({ el, r: el.getBoundingClientRect() }));
  const send = document.querySelector('.composer-send')!.getBoundingClientRect();
  const rows = [...new Set(controls.map(({ r }) => Math.round(r.top + r.height / 2)))].sort((a, b) => a - b);
  const rowOf = (r: DOMRect) => rows.findIndex((y) => Math.abs(y - (r.top + r.height / 2)) <= 4);
  const left = (row: number) => Math.min(...controls.filter(({ r }) => rowOf(r) === row).map(({ r }) => r.left));
  const outside = controls.filter(({ r }) => r.left < box.left || r.right > box.right)
    .map(({ el }) => el.getAttribute('aria-label') || el.textContent!.trim());
  let overlaps = 0;
  for (const a of controls) for (const b of controls) {
    if (a === b) continue;
    if (Math.min(a.r.right, b.r.right) - Math.max(a.r.left, b.r.left) > 1 && Math.min(a.r.bottom, b.r.bottom) - Math.max(a.r.top, b.r.top) > 1) overlaps += 1;
  }
  const last = rows.length - 1;
  return {
    rows: new Set(controls.map(({ r }) => rowOf(r))).size,
    outside,
    overlaps,
    // The last row starts at the first row's left edge, and Start ends it, at the right.
    lastRowAligned: Math.abs(left(last) - left(0)) <= 1,
    startEndsLastRow: rowOf(send) === last && controls.every(({ r }) => r.right <= send.right + 0.5),
  };
});

test('the new-task composer squeezed keeps its controls in the box, the last row starting at the left', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio'));
  await firstShown(screen.getByRole('textbox', 'Task prompt'));
  // Wide, every control is on one row.
  await expect.poll(async () => (await composerControls(browser)).rows).toBe(1);
  const squeezed = { outside: [], overlaps: 0, lastRowAligned: true, startEndsLastRow: true };
  // A long label (a workflow or a task to run after) truncates and keeps the row whole.
  await browser.evaluate(() => {
    for (const label of document.querySelectorAll('.composer-tools .chip-label')) label.textContent = 'After #123 Migrate the billing service';
  });
  await expect.poll(() => composerControls(browser)).toEqual({ rows: 1, ...squeezed });
  const check = async () => {
    await expect.poll(async () => {
      const { rows: _rows, ...rest } = await composerControls(browser);
      return rest;
    }).toEqual(squeezed);
  };
  for (const width of [900, 768, 600, 390]) {
    await browser.setViewport({ width, height: 900 });
    await expect.poll(async () => (await composerControls(browser)).rows).toBeGreaterThan(1);
    await check();
  }
  // The reported screen: a tool panel beside the composer.
  await browser.setViewport({ width: 1440, height: 900 });
  await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('navigation', 'Tools').getByRole('button', /^Shell/).click();
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
  for (const width of [1920, 1440, 1280, 1024]) {
    await browser.setViewport({ width, height: 900 });
    await check();
  }
});
