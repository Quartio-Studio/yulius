import { test, type Browser } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, mock } from './support.ts';

failOnPageErrors();

/**
 * Where the tools rail's items sit: items (and their count badges) reaching outside the rail,
 * the pressed (open) tools, and whether the rail or the page reaches past the window's edge.
 */
function railLayout(browser: Browser) {
  return browser.evaluate(() => {
    const rail = document.querySelector('nav.rail')!;
    const box = rail.getBoundingClientRect();
    // The rail's content box: inside its edge line.
    const left = box.left + rail.clientLeft;
    const right = left + rail.clientWidth;
    const outside: string[] = [];
    const pressed: string[] = [];
    for (const item of rail.querySelectorAll<HTMLElement>('button')) {
      if (!item.offsetParent) continue; // in the closed More group
      const name = item.getAttribute('aria-label') ?? '';
      const r = item.getBoundingClientRect();
      if (r.left < left - 0.5 || r.right > right + 0.5 || item.scrollWidth > item.clientWidth) outside.push(name);
      for (const mark of item.querySelectorAll('.rail-badge:not([hidden]), .rail-dot:not([hidden])')) {
        const m = mark.getBoundingClientRect();
        if (m.left < r.left - 0.5 || m.right > r.right + 0.5) outside.push(`${name} (count)`);
      }
      if (item.getAttribute('aria-pressed') === 'true') pressed.push(name);
    }
    return {
      outside,
      pressed,
      railInWindow: box.right <= window.innerWidth + 0.5,
      pageScrollsSideways: document.documentElement.scrollWidth > window.innerWidth,
    };
  });
}

/** The names of the rail's buttons a person sees, top to bottom. */
function shownTools(browser: Browser) {
  return browser.evaluate(() => [...document.querySelectorAll<HTMLElement>('nav.rail button')].filter((b) => b.offsetParent).map((b) => b.getAttribute('aria-label')));
}

// F 2026-10-09: the rail looked "a little broken": highlighted items ran past its right edge.
test('the tools rail keeps its items inside it, with one open tool', async ({ app, browser, screen }) => {
  // Without the sandbox browser's sign-in request 5 s after the start (`browserask=0`): it names
  // the Browser item "Browser, an agent needs your action", which a slower run read (#525).
  await app.open(mock('/s/studio/t/12', '&browserask=0'));
  await screen.getByRole('button', /^Show tools/).click();
  const rail = screen.getByRole('navigation', 'Tools');
  await expect(rail).toBeVisible();

  // SPEC-028 (MSR-005): there are no Messages; SPEC-035 (AGT-001): the Superagent (SPEC-074) comes first; then
  // Browser and the Backlog; Editor, Shell and Notes (SPEC-041) sit under More at the rail's foot (SPEC-703).
  expect(await shownTools(browser)).toEqual(['Superagent', 'Browser', 'Backlog', 'More tools']);
  await rail.getByRole('button', 'More tools').click();
  expect(await shownTools(browser)).toEqual(['Superagent', 'Browser', 'Backlog', 'Editor', 'Shell', 'Notes', 'More tools']);
  await rail.getByRole('button', 'Editor').click();
  await expect(rail.getByRole('button', 'Editor')).toHaveAttribute('aria-pressed', 'true');
  expect(await railLayout(browser)).toEqual({ outside: [], pressed: ['Editor'], railInWindow: true, pageScrollsSideways: false });

  await rail.getByRole('button', 'Shell').click();
  await expect(rail.getByRole('button', 'Shell')).toHaveAttribute('aria-pressed', 'true');
  expect(await railLayout(browser)).toEqual({ outside: [], pressed: ['Shell'], railInWindow: true, pageScrollsSideways: false });

  expect(await axeViolations(browser)).toEqual([]);
});

// The cause found for F 2026-10-09: a panel opened in a wide window kept its width when the window
// narrowed, so the grid grew wider than the window and cut the rail's right side off.
test('the rail stays in the window when the window narrows with a panel open', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await screen.getByRole('button', /^Show tools/).click();
  const rail = screen.getByRole('navigation', 'Tools');
  await rail.getByRole('button', 'More tools').click();
  await rail.getByRole('button', 'Editor').click();
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();

  // Before the fix the rail's right 20 px were cut off here.
  await browser.setViewport({ width: 1040, height: 800 });
  await expect.poll(() => railLayout(browser)).toEqual({ outside: [], pressed: ['Editor'], railInWindow: true, pageScrollsSideways: false });

  // Past the breakpoint where the sidebar narrows, the panel has given way and the centre keeps room.
  await browser.setViewport({ width: 1000, height: 800 });
  await expect.poll(() => railLayout(browser)).toEqual({ outside: [], pressed: ['Editor'], railInWindow: true, pageScrollsSideways: false });
  await expect.poll(() => browser.evaluate(() => document.querySelector('.center')!.getBoundingClientRect().width)).toBeGreaterThanOrEqual(300);
});

for (const [width, moreOpen] of [[390, false], [390, true], [360, true]] as const) {
  // Review of #689 round 1: More open put 6 buttons in the bar, over the tools toggle at 360 px.
  test(`on a ${width} px phone the rail sits in the top bar without covering it, More ${moreOpen ? 'open' : 'closed'}`, async ({ app, browser, screen }) => {
    await browser.setViewport({ width, height: 844 });
    await app.open(mock('/s/studio/t/12'));
    await screen.getByRole('button', /^Show tools/).click();
    await expect(screen.getByRole('navigation', 'Tools')).toBeVisible();
    if (moreOpen) {
      await screen.getByRole('navigation', 'Tools').getByRole('button', 'More tools').click();
      await expect(screen.getByRole('navigation', 'Tools').getByRole('button', 'Notes')).toBeVisible();
    }
    expect(await phoneLayout(browser)).toEqual({ topBarClearOfRail: true, railInWindow: true, itemsCentred: true, pageScrollsSideways: false });
    // Every tool is still reachable: the top ones come back when More closes.
    if (moreOpen) {
      await screen.getByRole('navigation', 'Tools').getByRole('button', 'More tools').click();
      await expect(screen.getByRole('navigation', 'Tools').getByRole('button', 'Browser')).toBeVisible();
      expect(await phoneLayout(browser)).toEqual({ topBarClearOfRail: true, railInWindow: true, itemsCentred: true, pageScrollsSideways: false });
    }
  });
}

// Review of #689 round 2: More left open on a phone hid the Superagent outside a sandbox, where it
// is the rail's only tool.
test('on a phone with More left open the rail outside a sandbox still has the Superagent', async ({ app, browser, screen }) => {
  await browser.setViewport({ width: 390, height: 844 });
  await app.open(mock('/s/studio/t/12', '&browserask=0'));
  await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('navigation', 'Tools').getByRole('button', 'More tools').click();
  await expect(screen.getByRole('navigation', 'Tools').getByRole('button', 'Notes')).toBeVisible();
  const shown = () => browser.evaluate(() => [...document.querySelectorAll<HTMLElement>('nav.rail button')].filter((b) => b.offsetParent).map((b) => b.getAttribute('aria-label')));
  await browser.evaluate(() => { window.location.hash = '#/settings'; });
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Settings');
  await expect.poll(shown).toEqual(['Superagent']);
  await browser.reload();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Settings');
  await expect.poll(shown).toEqual(['Superagent']);
  await screen.getByRole('navigation', 'Tools').getByRole('button', 'Superagent').click();
  await expect(screen.getByRole('navigation', 'Tools').getByRole('button', 'Superagent')).toHaveAttribute('aria-pressed', 'true');
});

// A request for the person's action shows on the Browser also while More is open on a phone.
test('on a phone with More open the Browser stays while an agent needs the person there', async ({ app, browser, screen }) => {
  await browser.setViewport({ width: 390, height: 844 });
  await app.open(mock('/s/studio/t/12'));
  await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('navigation', 'Tools').getByRole('button', 'More tools').click();
  // The mock's sign-in request about 5 s after the start.
  await expect(screen.getByRole('navigation', 'Tools').getByRole('button', /^Browser, an agent needs your action/)).toBeVisible({ timeout: 15_000 });
  expect(await phoneLayout(browser)).toEqual({ topBarClearOfRail: true, railInWindow: true, itemsCentred: true, pageScrollsSideways: false });
});

function phoneLayout(browser: Browser) {
  return browser.evaluate(() => {
    const rail = document.querySelector('nav.rail')!.getBoundingClientRect();
    const bar = document.querySelector('.tabrow')!;
    const reach = Math.max(...[...bar.querySelectorAll('button, select')].filter((e) => (e as HTMLElement).offsetParent).map((e) => e.getBoundingClientRect().right));
    const items = [...document.querySelectorAll<HTMLElement>('nav.rail button')].filter((b) => b.offsetParent).map((b) => b.getBoundingClientRect());
    return {
      topBarClearOfRail: reach <= rail.left + 0.5,
      railInWindow: rail.right <= window.innerWidth + 0.5,
      itemsCentred: items.every((b) => Math.abs(b.top + b.height / 2 - (rail.top + rail.height / 2)) <= 1),
      pageScrollsSideways: document.documentElement.scrollWidth > window.innerWidth,
    };
  });
}

// Task #689 (SPEC-703): "Editor, Shell i Notes przenieś pod More na dole".
test('Editor, Shell and Notes sit under More at the rail’s foot, which stays as it was left', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&browserask=0'));
  await screen.getByRole('button', /^Show tools/).click();
  const rail = screen.getByRole('navigation', 'Tools');
  const more = rail.getByRole('button', 'More tools');
  await expect(more).toHaveAttribute('aria-expanded', 'false');
  // At the foot: More's bottom is the rail's, the top tools are at the top.
  const foot = () => browser.evaluate(() => {
    const rail = document.querySelector('nav.rail')!.getBoundingClientRect();
    const toggle = document.querySelector('nav.rail .rail-more-toggle')!.getBoundingClientRect();
    return rail.bottom - toggle.bottom < 16 && toggle.top - rail.top > rail.height / 2;
  });
  expect(await foot()).toBe(true);

  await more.click();
  await expect(more).toHaveAttribute('aria-expanded', 'true');
  expect(await foot()).toBe(true);
  for (const tool of ['Editor', 'Shell', 'Notes']) {
    await rail.getByRole('button', tool).click();
    await expect(browser.locator('.panel .panel-title')).toHaveText(tool);
    await expect(rail.getByRole('button', tool)).toHaveAttribute('aria-pressed', 'true');
  }
  expect(await axeViolations(browser)).toEqual([]);

  // Kept after a reload, open; then closed, and closed after a reload.
  await browser.reload();
  await expect(rail.getByRole('button', 'More tools')).toHaveAttribute('aria-expanded', 'true');
  await expect(rail.getByRole('button', 'Shell')).toBeVisible();
  await rail.getByRole('button', 'More tools').click();
  expect(await shownTools(browser)).toEqual(['Superagent', 'Browser', 'Backlog', 'More tools']);
  await browser.reload();
  await expect(rail.getByRole('button', 'More tools')).toHaveAttribute('aria-expanded', 'false');
  expect(await shownTools(browser)).toEqual(['Superagent', 'Browser', 'Backlog', 'More tools']);
});

test('a tool of the closed More group brought back with its sandbox shows the group while it is open', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&browserask=0'));
  await screen.getByRole('button', /^Show tools/).click();
  const rail = screen.getByRole('navigation', 'Tools');
  const more = rail.getByRole('button', 'More tools');
  await more.click();
  await rail.getByRole('button', 'Notes').click();
  await expect(browser.locator('.panel .panel-title')).toHaveText('Notes');
  // Closed by the person with Notes open: the group hides and More says it holds the open tool.
  await more.click();
  await expect(more).toHaveAttribute('aria-expanded', 'false');
  expect(await shownTools(browser)).toEqual(['Superagent', 'Browser', 'Backlog', 'More tools']);
  await expect(more).toHaveAttribute('aria-current', 'true');

  // Another sandbox and back: Notes comes back with studio, and the group shows it.
  const tabs = screen.getByRole('navigation', 'Sandboxes');
  await tabs.getByRole('link', /^product\b/).click();
  // A sandbox seen first takes the open tool along; closed there, product keeps none.
  await expect(screen.getByRole('heading', { level: 1 })).not.toHaveText(/^#12/);
  await screen.getByRole('button', 'Close panel').click();
  await expect(browser.locator('.panel:not([hidden])')).toHaveCount(0);
  await tabs.getByRole('link', /^studio\b/).click();
  await expect(rail.getByRole('button', 'Notes')).toHaveAttribute('aria-pressed', 'true');
  await expect(more).toHaveAttribute('aria-expanded', 'true');
  // Closed again: the group goes back to the person's choice, closed.
  await screen.getByRole('button', 'Close panel').click();
  expect(await shownTools(browser)).toEqual(['Superagent', 'Browser', 'Backlog', 'More tools']);
  await browser.reload();
  await expect(rail.getByRole('button', 'More tools')).toHaveAttribute('aria-expanded', 'false');
});
