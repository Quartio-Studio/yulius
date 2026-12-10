import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import type { Browser, Screen } from '@e2e-dev/web';
import { axeViolations, failOnPageErrors, firstShown, mock, openSuperagent } from './support.ts';

failOnPageErrors();

// Superagent chats (SPEC-708): the Superagent panel holds its person's independent chats, each
// working in every sandbox they can access, in place of the This sandbox and All sandboxes tabs.

const panel = (screen: Screen) => screen.getByRole('region', 'Tool panel');
const bar = (screen: Screen) => panel(screen).getByRole('toolbar', 'Chats');
const terminal = (browser: Browser) => browser.locator('.panel-view:not([hidden]) .chat-body .xterm-rows');
const opens = (browser: Browser) => browser.evaluate(() => {
  const db = (window as unknown as { __yuliusMock: { chatOpens?: Record<string, number>; chatStarts?: number; cockpitStarts?: number } }).__yuliusMock;
  return { chats: Object.keys(db.chatOpens || {}).length, starts: db.chatStarts ?? 0, sandbox: db.cockpitStarts ?? 0 };
});

/** Types `text` into the chat in front and waits for its answer. */
async function say(browser: Browser, text: string): Promise<void> {
  // Its session is up first: keys typed before then are not its.
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await browser.locator('.panel-view:not([hidden]) .chat-body .xterm-helper-textarea').focus();
  await browser.keyboard.type(text);
  await browser.keyboard.press('Enter');
  await expect(terminal(browser)).toHaveText(new RegExp(text.replace(/[?]/g, '\\?')));
}

/** The chat list's item names, in its order. */
async function listed(browser: Browser, screen: Screen): Promise<string[]> {
  await bar(screen).getByRole('button', /^Chat: /).click();
  await expect(screen.getByRole('menuitem', 'New chat')).toBeVisible();
  const names = await browser.evaluate(() => [...document.querySelectorAll('.menu [role="menuitemradio"] .menu-label')].map((e) => e.textContent));
  await browser.keyboard.press('Escape');
  return names as string[];
}

test('the Superagent panel shows a chat bar instead of This sandbox and All sandboxes, the same in and out of a sandbox', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await firstShown(screen.getByRole('heading', { level: 1 }), '#12 Checkout API');
  await openSuperagent(browser, screen);
  expect(await browser.locator('[role="tablist"][aria-label="Superagents"]').count()).toBe(0);
  await expect(bar(screen).getByRole('button', /^Chat: New chat/)).toBeVisible();
  await expect(screen.getByRole('note', 'About Superagent chats')).toHaveText(/Works in every sandbox you can access/);
  await expect(terminal(browser)).toHaveText(/superagent\/chats\//);
  await say(browser, 'what runs where?');
  expect(await axeViolations(browser)).toEqual([]);
  // No sandbox Superagent starts; the chat started once.
  expect(await opens(browser)).toEqual({ chats: 1, starts: 1, sandbox: 0 });

  // Another sandbox and a page outside every sandbox keep the same chat and session.
  await screen.getByRole('navigation', 'Sandboxes').getByRole('link', /^product\b/).click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('New task');
  await expect(terminal(browser)).toHaveText(/what runs where\?/);
  await app.open(mock('/settings'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Settings');
  await expect(terminal(browser)).toHaveText(/what runs where\?/);
  expect(await browser.locator('.chats').count()).toBe(1);
  expect(await opens(browser)).toEqual({ chats: 1, starts: 1, sandbox: 0 });
});

test('the owner starts, renames, pins and switches chats; each keeps its own conversation', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await openSuperagent(browser, screen);
  await expect(bar(screen).getByRole('button', /^Chat: New chat/)).toBeVisible();
  await say(browser, 'first chat here');

  // Rename it.
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Rename…').click();
  const name = screen.getByRole('dialog', 'Rename chat').getByRole('textbox', 'Chat name');
  await name.fill('Release check');
  await browser.keyboard.press('Enter');
  await expect(bar(screen).getByRole('button', /^Chat: Release check/)).toBeVisible();

  // Start a second chat: a fresh conversation.
  await bar(screen).getByRole('button', '+ New chat').click();
  await expect(bar(screen).getByRole('button', /^Chat: New chat/)).toBeVisible();
  await expect(terminal(browser)).not.toHaveText(/first chat here/);
  await say(browser, 'second chat here');

  // Pin the first: it leads the list though the second was opened last.
  expect(await listed(browser, screen)).toEqual(['New chat', 'Release check']);
  await bar(screen).getByRole('button', /^Chat: /).click();
  await screen.getByRole('menuitemradio', /Release check/).click();
  await expect(terminal(browser)).toHaveText(/first chat here/);
  await expect(terminal(browser)).not.toHaveText(/second chat here/);
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Pin').click();
  await expect(browser.locator('.chat-pin:not([hidden])')).toBeVisible();
  await bar(screen).getByRole('button', /^Chat: /).click();
  await screen.getByRole('menuitemradio', /New chat/).click();
  await expect(terminal(browser)).toHaveText(/second chat here/);
  expect(await listed(browser, screen)).toEqual(['Release check', 'New chat']);
  expect(await opens(browser)).toMatchObject({ chats: 2, starts: 2 });
});

test('after a reload the chat in front comes back with its history', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await openSuperagent(browser, screen);
  await say(browser, 'remember this line');
  await bar(screen).getByRole('button', '+ New chat').click();
  await expect(terminal(browser)).not.toHaveText(/remember this line/);
  await say(browser, 'and the other one');
  await bar(screen).getByRole('button', /^Chat: /).click();
  await screen.getByRole('menuitemradio', /New chat/).first().click();

  await browser.reload();
  await openSuperagent(browser, screen);
  // The chat switched to last is in front again, its conversation resumed.
  await expect(terminal(browser)).toHaveText(/resumed your last/);
  const shown = await terminal(browser).textContent();
  expect(/remember this line/.test(shown || '') !== /and the other one/.test(shown || '')).toBe(true);
  // The other keeps its own.
  const other = /remember this line/.test(shown || '') ? /and the other one/ : /remember this line/;
  await bar(screen).getByRole('button', /^Chat: /).click();
  await browser.locator('.menu [role="menuitemradio"][aria-checked="false"]').click();
  await expect(terminal(browser)).toHaveText(other);

  // Another device opens the other chat later: this browser still shows the chat it had in front
  // (CHT-010), not the one opened last.
  await browser.evaluate((said) => {
    const db = (window as unknown as { __yuliusMock: { chats: { said: string; opened_at: string }[] } }).__yuliusMock;
    for (const chat of db.chats) if (!new RegExp(said).test(chat.said)) chat.opened_at = '2999-01-01T00:00:00.000Z';
    sessionStorage.setItem('yulius.mock.chats', JSON.stringify(db.chats));
  }, other.source);
  await browser.reload();
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/resumed your last/);
  await expect(terminal(browser)).toHaveText(other);
});

test('an archived chat leaves the list, its session ends, and it comes back restored', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await openSuperagent(browser, screen);
  await say(browser, 'keep me');
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Rename…').click();
  await screen.getByRole('dialog', 'Rename chat').getByRole('textbox', 'Chat name').fill('Old work');
  await browser.keyboard.press('Enter');
  await expect(bar(screen).getByRole('button', /^Chat: Old work/)).toBeVisible();
  await bar(screen).getByRole('button', '+ New chat').click();
  await expect(bar(screen).getByRole('button', /^Chat: New chat/)).toBeVisible();
  await bar(screen).getByRole('button', /^Chat: /).click();
  await screen.getByRole('menuitemradio', /Old work/).click();
  await expect(terminal(browser)).toHaveText(/keep me/);

  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Archive').click();
  // The other chat comes to the front; the archived one is listed only apart.
  await expect(bar(screen).getByRole('button', /^Chat: New chat/)).toBeVisible();
  expect(await listed(browser, screen)).toEqual(['New chat']);
  const running = await browser.evaluate(() => [...(window as unknown as { __yuliusMock: { shells: Map<string, { chat?: string }> } }).__yuliusMock.shells.values()].filter((s) => s.chat).length);
  expect(running).toBe(1);

  await bar(screen).getByRole('button', /^Chat: /).click();
  await screen.getByRole('menuitem', 'Archived chats…').click();
  const dialog = screen.getByRole('dialog', 'Archived chats');
  await dialog.getByRole('button', 'Restore Old work').click();
  await expect(bar(screen).getByRole('button', /^Chat: Old work/)).toBeVisible();
  await expect(terminal(browser)).toHaveText(/keep me/);
});

test('a chat begun in a sandbox its person no longer sees does not open and says why', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  // Two chats brought over from sandbox Superagents: one from a sandbox still seen, one from a lost one,
  // the lost one opened last.
  await browser.evaluate(() => {
    const db = (window as unknown as { __yuliusMock: { chats: unknown[] } }).__yuliusMock;
    db.chats = [
      { id: 'chat_kept', title: 'studio Superagent', pinned: false, origin_sandbox: 'sb_studio', created_at: '2026-12-01T10:00:00.000Z', opened_at: '2026-12-01T10:00:00.000Z', archived_at: null, said: '' },
      { id: 'chat_lost', title: 'gone Superagent', pinned: false, origin_sandbox: 'sb_gone', origin_lost: true, created_at: '2026-12-02T10:00:00.000Z', opened_at: '2026-12-02T10:00:00.000Z', archived_at: null, said: '' },
    ];
  });
  await openSuperagent(browser, screen);
  // The chat opened last that can open comes to the front, not the lost one.
  await expect(bar(screen).getByRole('button', /^Chat: studio Superagent/)).toBeVisible();
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);

  await bar(screen).getByRole('button', /^Chat: /).click();
  await expect(screen.getByRole('menuitemradio', /gone Superagent/)).toHaveText(/No access to its sandbox/);
  await screen.getByRole('menuitemradio', /gone Superagent/).click();
  await expect(bar(screen).getByRole('button', /^Chat: gone Superagent/)).toBeVisible();
  await expect(panel(screen).getByRole('status')).toHaveText(/You no longer have access to the sandbox this conversation began in/);
  expect(await browser.locator('.panel-view:not([hidden]) .chat-body .xterm-rows').count()).toBe(0);
  expect(await axeViolations(browser)).toEqual([]);
  // It never opened; it can still be archived.
  expect(await browser.evaluate(() => Object.keys((window as unknown as { __yuliusMock: { chatOpens?: Record<string, number> } }).__yuliusMock.chatOpens || {}))).toEqual(['chat_kept']);
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Archive').click();
  await expect(bar(screen).getByRole('button', /^Chat: studio Superagent/)).toBeVisible();
});
