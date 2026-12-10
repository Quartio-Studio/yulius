import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import type { Browser } from '@e2e-dev/web';
import { axeViolations, failOnPageErrors, firstShown, mock, openSuperagent, dropFiles, openTool } from './support.ts';

failOnPageErrors();

// The Superagent outside and across sandboxes (SPEC-427 GSA-006, SPEC-708): outside a sandbox the
// tools rail has one tool, the Superagent, whose panel holds the person's chats; each chat is a
// Global Superagent session that works in every sandbox of theirs. The panel is the same in every
// sandbox and page, and a sandbox starts no Superagent session of its own.

const shownAgent = '.panel-view:not([hidden]) .chat-body .agent';
const startsOf = (browser: Browser) => browser.evaluate(() => {
  const db = (window as unknown as { __yuliusMock: { cockpitStarts?: number; chatStarts?: number } }).__yuliusMock;
  return { sandbox: db.cockpitStarts ?? 0, chats: db.chatStarts ?? 0 };
});

test('outside a sandbox the rail opens the Superagent\'s chat, which stays open across those pages', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await firstShown(screen.getByRole('heading', { level: 1 }));
  await openSuperagent(browser, screen);
  const rail = screen.getByRole('navigation', 'Tools');
  // Its only tool here.
  expect(await browser.evaluate(() => [...document.querySelectorAll('nav.rail button')]
    .filter((b) => getComputedStyle(b).display !== 'none')
    .map((b) => b.getAttribute('aria-label')))).toEqual(['Superagent']);
  await expect(rail.getByRole('button', 'Superagent')).toHaveAttribute('aria-pressed', 'true');
  await expect(browser.locator('.panel .panel-title')).toHaveText('Superagent');
  // No tabs: the chat bar (SPEC-708 CHT-009).
  expect(await browser.locator('[role="tablist"][aria-label="Superagents"]').count()).toBe(0);
  await expect(screen.getByRole('toolbar', 'Chats')).toBeVisible();
  const note = screen.getByRole('note', 'About Superagent chats');
  await expect(note).toHaveText(/Works in every sandbox you can access/);
  await expect(note).toHaveText(/Code work belongs in a task in its sandbox/);
  const terminal = browser.locator(`${shownAgent} .xterm-rows`);
  await expect(terminal).toHaveText(/Welcome to Claude Code/);
  await expect(terminal).toHaveText(/superagent\/chats\//);
  // Its person types into it: no other box (SPEC-430 GKY-003).
  await expect(browser.locator(`${shownAgent} .xterm-helper-textarea`)).toBeFocused();
  await browser.keyboard.type('what runs where?');
  await browser.keyboard.press('Enter');
  await expect(terminal).toHaveText(/Good question/);
  expect(await browser.locator('.agent textarea:not(.xterm-helper-textarea)').count()).toBe(0);
  expect(await browser.locator(`${shownAgent} .term-banner-readonly`).count()).toBe(0);
  expect(await axeViolations(browser)).toEqual([]);

  // Settings is outside a sandbox too: the same session stays beside it.
  await app.open(mock('/settings'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Settings');
  await expect(terminal).toHaveText(/Good question/);
  expect(await startsOf(browser)).toEqual({ sandbox: 0, chats: 1 });
});

test('/superagent opens the Superagent with the chat in front', async ({ app, browser, screen }) => {
  await app.open(mock('/superagent'));
  await expect(screen.getByRole('toolbar', 'Chats').getByRole('button', /^Chat: New chat/)).toBeVisible();
  await expect(browser.locator(`${shownAgent} .xterm-rows`)).toHaveText(/Welcome to Claude Code/);
});

test('a sandbox entered while the Superagent is open keeps its chat and starts no Superagent of its own', async ({ app, browser, screen }) => {
  await app.open(mock('/superagent'));
  const terminal = browser.locator(`${shownAgent} .xterm-rows`);
  await expect(terminal).toHaveText(/Welcome to Claude Code/);
  await screen.getByRole('navigation', 'Sandboxes').getByRole('link', /^studio\b/).click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('New task');
  await expect(screen.getByRole('region', 'Tool panel')).toBeVisible();
  await expect(terminal).toHaveText(/superagent\/chats\//);
  expect(await startsOf(browser)).toEqual({ sandbox: 0, chats: 1 });
  // Shown for the new page, not by the person: the keyboard stays with the page.
  await expect(screen.getByRole('textbox', 'Task prompt')).toBeFocused();
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await expect(terminal).toHaveText(/superagent\/chats\//);
  await screen.getByRole('navigation', 'Sandboxes').getByRole('link', /^product\b/).click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('New task');
  await expect(terminal).toHaveText(/superagent\/chats\//);
  // Closed and opened again from the rail, it shows the same chat.
  await openSuperagent(browser, screen);
  await expect(screen.getByRole('region', 'Tool panel')).toBeHidden();
  await openSuperagent(browser, screen);
  await expect(terminal).toHaveText(/superagent\/chats\//);
  // /s/<slug>/superagent opens the same chats in that sandbox.
  await app.open(mock('/s/studio/superagent'));
  await expect(terminal).toHaveText(/superagent\/chats\//);
  expect(await startsOf(browser)).toEqual({ sandbox: 0, chats: 1 });
});

test('a chat\'s session follows its panel\'s size', async ({ app, browser, screen }) => {
  await browser.setViewport({ width: 1400, height: 900 });
  await app.open(mock('/superagent'));
  await expect(browser.locator(`${shownAgent} .xterm-rows`)).toHaveText(/Welcome to Claude Code/);
  const cols = () => browser.evaluate(() => {
    type Shells = { __yuliusMock: { shells: Map<string, { global?: boolean; session?: { cols: number; sized?: boolean } }> } };
    const shell = [...(window as unknown as Shells).__yuliusMock.shells.values()].find((s) => s.global && s.session);
    return shell && shell.session && shell.session.sized ? shell.session.cols : 0;
  });
  await expect.poll(cols).toBeGreaterThan(20);
  const before = await cols();
  await screen.getByRole('button', 'Maximize panel').click();
  await expect.poll(cols).toBeGreaterThan(before + 10);
});

test('the Superagent in front stays in front in a sandbox that had another tool open', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await openTool(screen, 'Notes');
  await expect(browser.locator('.panel .panel-title')).toHaveText('Notes');
  await app.open(mock('/superagent'));
  await expect(browser.locator(`${shownAgent} .xterm-rows`)).toHaveText(/superagent\/chats\//);
  // studio remembered Notes (SPEC-113 KST-005); the Superagent in front wins (SAT-005).
  await screen.getByRole('navigation', 'Sandboxes').getByRole('link', /^studio\b/).click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('#12 Checkout API');
  await expect(browser.locator('.panel .panel-title')).toHaveText('Superagent');
  expect(await startsOf(browser)).toEqual({ sandbox: 0, chats: 1 });
});

test('an image pasted into a chat reaches it by path; text stays text; other files are not sent', async ({ app, browser }) => {
  // SPEC-433: "I can't paste to the global superadmin". Kept in its own folder, inside its root.
  await app.open(mock('/superagent'));
  const terminal = browser.locator(`${shownAgent} .xterm-rows`);
  await expect(terminal).toHaveText(/Welcome to Claude Code/);
  const paste = (item: { image?: string; text?: string }) => browser.evaluate(([sel, it]) => {
    const data = new DataTransfer();
    if (it.image) data.items.add(new File(['img'], it.image, { type: 'image/png' }));
    if (it.text) data.setData('text/plain', it.text);
    document.querySelector(`${sel} .xterm-helper-textarea`)!.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
  }, [shownAgent, item] as const);

  // The panel is narrow: the path wraps where the row ends.
  const typed = () => browser.evaluate((sel) => (document.querySelector(`${sel} .xterm-rows`)!.textContent || '').replace(/\s+/g, ''), shownAgent);
  await paste({ image: 'image.png' });
  await expect.poll(typed).toMatch(/\/srv\/yulius\/users\/you\/superagent\/attachments\/pasted-\d{8}-\d{6}\.png/);
  await expect(browser.locator(`${shownAgent} .upload-text`)).toHaveText(/^Added pasted-\d{8}-\d{6}\.png$/);
  await paste({ text: 'plain words' });
  await expect(terminal).toHaveText(/plain words/);

  // It has no file tools: a PDF dropped on it is not sent, and the status says why.
  await dropFiles(browser, `${shownAgent} .term`, [['notes.pdf', '%PDF', 'application/pdf']], ['dragenter', 'dragover']);
  await expect(browser.locator(`${shownAgent} .drop-overlay`)).toHaveText('Drop an image to send to Claude');
  await dropFiles(browser, `${shownAgent} .term`, [['notes.pdf', '%PDF', 'application/pdf']], ['drop']);
  await expect(browser.locator(`${shownAgent} .upload-errors`)).toHaveText(/notes\.pdf: .*images only/);
  await expect(terminal).not.toHaveText(/notes\.pdf/);
  // Refused in the page, before any byte is sent (review round 1): only the image reached it.
  expect(await browser.evaluate(() => (window as unknown as { __yuliusMock: { globalUploads?: number } }).__yuliusMock.globalUploads)).toBe(1);
  expect(await axeViolations(browser)).toEqual([]);
});
