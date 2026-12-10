import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, dragTab, failOnPageErrors, mock } from './support.ts';

failOnPageErrors();

// Task #689 (SPEC-703): "Pozwól ukryć wybrane sandboxy z górnego paska i przywrócić je z listy":
// a sandbox tab is hidden from its menu and comes back from the row's Hidden list.

const tabNames = (browser: { evaluate: <T>(fn: () => T) => Promise<T> }) =>
  browser.evaluate(() => [...document.querySelectorAll('.tabrow-tabs .tab-name')].map((n) => n.textContent));

async function tabMenu(browser: { evaluate: <T, A>(fn: (arg: A) => T, arg: A) => Promise<T> }, name: string) {
  await browser.evaluate((tabName: string) => {
    const tab = [...document.querySelectorAll<HTMLElement>('.tabrow-tabs .tab')].find((t) => t.querySelector('.tab-name')?.textContent === tabName)!;
    const box = tab.getBoundingClientRect();
    tab.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: box.left + 8, clientY: box.bottom }));
  }, name);
}

test('a sandbox hidden from the tab row stays hidden after a reload and comes back from the Hidden list', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0'));
  const row = screen.getByRole('navigation', 'Sandboxes');
  await expect(row.getByRole('link', /^sandbox-3\b/)).toBeVisible();
  expect(await tabNames(browser)).toEqual(['studio', 'product', 'sandbox-3']);
  await expect(screen.getByRole('button', /^Hidden \(/)).toHaveCount(0);

  await tabMenu(browser, 'sandbox-3');
  await screen.getByRole('menuitem', 'Hide from tab row').click();
  await expect.poll(() => tabNames(browser)).toEqual(['studio', 'product']);
  await tabMenu(browser, 'product');
  await screen.getByRole('menuitem', 'Hide from tab row').click();
  await expect.poll(() => tabNames(browser)).toEqual(['studio']);
  const hidden = screen.getByRole('button', /^Hidden \(2\)/);
  await expect(hidden).toHaveText('Hidden (2)');
  expect(await axeViolations(browser)).toEqual([]);

  // Kept for this person (HID-003), after a reload; the phone dropdown still lists every sandbox (HID-005).
  expect(await browser.evaluate(() => localStorage.getItem('yulius.hiddenSandboxes.usr_1'))).toBe('["sb_three","sb_product"]');
  await browser.reload();
  await expect(screen.getByRole('button', /^Hidden \(2\)/)).toBeVisible();
  expect(await tabNames(browser)).toEqual(['studio']);
  expect(await browser.evaluate(() => [...document.querySelectorAll('.tab-select option')].map((o) => o.textContent?.replace(' (!)', ''))))
    .toEqual(['All sandboxes', 'studio', 'product', 'sandbox-3', '+ Add sandbox…']);

  // The sandbox in view keeps its tab while it is hidden (HID-004).
  await app.open(mock('/s/product', '&ambient=0'));
  await expect.poll(() => tabNames(browser)).toEqual(['studio', 'product']);
  await expect(row.getByRole('link', /^product\b/)).toHaveAttribute('aria-current', 'page');
  await expect(screen.getByRole('button', /^Hidden \(2\)/)).toBeVisible();

  // Back from the list, one, then all.
  await screen.getByRole('button', /^Hidden \(2\)/).click();
  await expect(screen.getByRole('menuitem', 'Show product')).toBeVisible();
  await screen.getByRole('menuitem', 'Show sandbox-3').click();
  await expect.poll(() => tabNames(browser)).toEqual(['studio', 'product', 'sandbox-3']);
  await expect(screen.getByRole('button', /^Hidden \(1\)/)).toBeVisible();
  await screen.getByRole('button', /^Hidden \(1\)/).click();
  await screen.getByRole('menuitem', 'Show all').click();
  await expect(screen.getByRole('button', /^Hidden \(/)).toHaveCount(0);
  await app.open(mock('/s/studio', '&ambient=0'));
  await expect.poll(() => tabNames(browser)).toEqual(['studio', 'product', 'sandbox-3']);
  await browser.reload();
  await expect.poll(() => tabNames(browser)).toEqual(['studio', 'product', 'sandbox-3']);
});

test('moving a tab past a hidden sandbox keeps the hidden one in its place', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0'));
  await expect(screen.getByRole('navigation', 'Sandboxes').getByRole('link', /^sandbox-3\b/)).toBeVisible();
  await tabMenu(browser, 'product');
  await screen.getByRole('menuitem', 'Hide from tab row').click();
  await expect.poll(() => tabNames(browser)).toEqual(['studio', 'sandbox-3']);

  await tabMenu(browser, 'studio');
  await screen.getByRole('menuitem', 'Move right').click();
  await expect.poll(() => tabNames(browser)).toEqual(['sandbox-3', 'studio']);
  expect(await browser.evaluate(() => localStorage.getItem('yulius.sandboxOrder'))).toBe('["sb_three","sb_product","sb_studio"]');

  // Shown again, it comes back where it was.
  await screen.getByRole('button', /^Hidden \(1\)/).click();
  await screen.getByRole('menuitem', 'Show product').click();
  await expect.poll(() => tabNames(browser)).toEqual(['sandbox-3', 'product', 'studio']);
});

test('dragging a tab past a hidden sandbox keeps the hidden one in its place', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0'));
  const row = screen.getByRole('navigation', 'Sandboxes');
  await expect(row.getByRole('link', /^sandbox-3\b/)).toBeVisible();
  await tabMenu(browser, 'product');
  await screen.getByRole('menuitem', 'Hide from tab row').click();
  await expect.poll(() => tabNames(browser)).toEqual(['studio', 'sandbox-3']);

  await dragTab(browser, row.getByRole('link', /^sandbox-3\b/), row.getByRole('link', /^studio\b/));
  await expect.poll(() => tabNames(browser)).toEqual(['sandbox-3', 'studio']);
  expect(await browser.evaluate(() => localStorage.getItem('yulius.sandboxOrder'))).toBe('["sb_three","sb_product","sb_studio"]');
});

test('a hidden sandbox that is gone is forgotten', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0'));
  await expect(screen.getByRole('navigation', 'Sandboxes').getByRole('link', /^sandbox-3\b/)).toBeVisible();
  // Another tab of this browser hid a sandbox since removed, and something not an id.
  await browser.evaluate(() => localStorage.setItem('yulius.hiddenSandboxes.usr_1', JSON.stringify(['sb_gone', 'sb_product', 7])));
  await browser.reload();
  await expect.poll(() => tabNames(browser)).toEqual(['studio', 'sandbox-3']);
  await expect(screen.getByRole('button', /^Hidden \(1\)/)).toBeVisible();
  expect(await browser.evaluate(() => localStorage.getItem('yulius.hiddenSandboxes.usr_1'))).toBe('["sb_product"]');
});

test('the Hidden list keeps the keyboard on its button after showing one', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio', '&ambient=0'));
  await expect(screen.getByRole('navigation', 'Sandboxes').getByRole('link', /^sandbox-3\b/)).toBeVisible();
  for (const name of ['product', 'sandbox-3']) {
    await tabMenu(browser, name);
    await screen.getByRole('menuitem', 'Hide from tab row').click();
  }
  await screen.getByRole('button', /^Hidden \(2\)/).click();
  await screen.getByRole('menuitem', 'Show product').click();
  await expect(screen.getByRole('button', /^Hidden \(1\)/)).toBeFocused();
});
