import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import type { Browser, Screen } from '@e2e-dev/web';
import { axeViolations, failOnPageErrors, firstShown, mock, openSuperagent } from './support.ts';

failOnPageErrors();

// Superagent chats (SPEC-708): the Superagent panel holds its person's independent chats, each
// working in every sandbox they can access, in place of the This sandbox and All sandboxes tabs.

const panel = (screen: Screen) => screen.getByRole('region', 'Tool panel');
const bar = (screen: Screen) => panel(screen).getByRole('group', 'Chats');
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
  // Back to the first chat: the chat in front is now not the one made last.
  await bar(screen).getByRole('button', /^Chat: /).click();
  await browser.locator('.menu [role="menuitemradio"][aria-checked="false"]').click();
  await expect(terminal(browser)).toHaveText(/remember this line/);

  await browser.reload();
  await openSuperagent(browser, screen);
  // The chat switched to last is in front again, its conversation resumed.
  await expect(terminal(browser)).toHaveText(/resumed your last/);
  await expect(terminal(browser)).toHaveText(/remember this line/);
  await expect(terminal(browser)).not.toHaveText(/and the other one/);
  // The other keeps its own.
  const other = /and the other one/;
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

type MockChat = { id: string; title: string; pinned?: boolean; origin_sandbox?: string; origin_lost?: boolean; created_at: string; opened_at: string; archived_at: string | null; said: string };
type ChatsMock = { __yuliusMock: { chats: MockChat[]; sent: Record<string, number>; shells: Map<string, { chat?: string; session?: { viewers: Set<unknown>; end: (code: number) => void } }>; failPath: string | null; holdPath: string | null; held: Promise<void> | null; release: () => void } };
const at = (minute: number) => new Date(Date.UTC(2026, 11, 1, 10, minute)).toISOString();
const chatOf = (id: string, title: string, minute: number, more: Partial<MockChat> = {}): MockChat => ({ id, title, pinned: false, created_at: at(0), opened_at: at(minute), archived_at: null, said: '', ...more });

/** Gives the mock person `chats`, as if they had them before this page (a reload keeps them). */
async function seed(browser: Browser, chats: MockChat[]): Promise<void> {
  await browser.evaluate((list) => {
    const db = (window as unknown as ChatsMock).__yuliusMock;
    db.chats = list;
    sessionStorage.setItem('yulius.mock.chats', JSON.stringify(list));
  }, chats);
}
/** Changes the mock's chat `id` as another device or tab would. */
async function elsewhere(browser: Browser, id: string, patch: Partial<MockChat>): Promise<void> {
  await browser.evaluate(([chatId, change]) => {
    const db = (window as unknown as ChatsMock).__yuliusMock;
    const chat = db.chats.find((c) => c.id === chatId)!;
    Object.assign(chat, change);
    if (change.archived_at || change.origin_lost) {
      for (const [key, shell] of db.shells) if (shell.chat === chatId) { db.shells.delete(key); shell.session?.end(0); }
    }
    sessionStorage.setItem('yulius.mock.chats', JSON.stringify(db.chats));
  }, [id, patch] as const);
}
const sent = (browser: Browser, key: string) => browser.evaluate((k) => (window as unknown as ChatsMock).__yuliusMock.sent[k] ?? 0, key);

test('the remembered chat gone, the chat opened last comes to the front, not the pinned one listed first', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Pinned early', 1, { pinned: true }), chatOf('chat_b', 'Opened later', 5), chatOf('chat_c', 'Remembered', 3)]);
  await browser.evaluate(() => localStorage.setItem('yulius.superagentChat', JSON.stringify('chat_c')));
  await elsewhere(browser, 'chat_c', { archived_at: at(9) });
  await browser.reload();
  await openSuperagent(browser, screen);
  await expect(bar(screen).getByRole('button', /^Chat: Opened later/)).toBeVisible();
});

test('the chat shown first is remembered, so a reload keeps it when another device opens another', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'First', 1), chatOf('chat_b', 'Second', 5)]);
  await openSuperagent(browser, screen);
  await expect(bar(screen).getByRole('button', /^Chat: Second/)).toBeVisible();
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await elsewhere(browser, 'chat_a', { opened_at: '2999-01-01T00:00:00.000Z' });
  await browser.reload();
  await openSuperagent(browser, screen);
  await expect(bar(screen).getByRole('button', /^Chat: Second/)).toBeVisible();
});

test('a double press of + New chat starts one chat', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Only', 1)]);
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await browser.evaluate(() => { const b = document.querySelector('.chat-new') as HTMLButtonElement; b.click(); b.click(); });
  await expect(bar(screen).getByRole('button', /^Chat: New chat/)).toBeVisible();
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  expect(await sent(browser, 'POST /api/superagent/chats')).toBe(1);
});

test('a switch lets the earlier chat\'s terminal go; its session runs on', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Alpha', 1), chatOf('chat_b', 'Beta', 5)]);
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  const viewers = (id: string) => browser.evaluate((chatId) => {
    const shell = [...(window as unknown as ChatsMock).__yuliusMock.shells.values()].find((s) => s.chat === chatId);
    return shell && shell.session ? shell.session.viewers.size : -1;
  }, id);
  await expect.poll(() => viewers('chat_b')).toBe(1);
  await bar(screen).getByRole('button', /^Chat: /).click();
  await screen.getByRole('menuitemradio', /Alpha/).click();
  await expect(terminal(browser)).toHaveText(/chats\/chat_a/);
  await expect.poll(() => viewers('chat_b')).toBe(0);
});

test('Unpin takes the mark and the chat out of the pinned group', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Kept on top', 1, { pinned: true }), chatOf('chat_b', 'Recent', 5)]);
  await openSuperagent(browser, screen);
  expect(await listed(browser, screen)).toEqual(['Kept on top', 'Recent']);
  await bar(screen).getByRole('button', /^Chat: /).click();
  await screen.getByRole('menuitemradio', /Kept on top/).click();
  await expect(browser.locator('.chat-pin:not([hidden])')).toBeVisible();
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Unpin').click();
  await expect(browser.locator('.chat-pin')).toBeHidden();
  expect(await browser.evaluate(() => (window as unknown as ChatsMock).__yuliusMock.chats.find((c) => c.id === 'chat_a')!.pinned)).toBe(false);
  await bar(screen).getByRole('button', /^Chat: /).click();
  expect(await browser.locator('.menu .menu-header').allTextContents()).not.toContain('Pinned');
  await browser.keyboard.press('Escape');
});

test('Undo after Archive brings the chat back to the front with its conversation', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Other', 1), chatOf('chat_b', 'Keep', 5)]);
  await openSuperagent(browser, screen);
  await say(browser, 'still here');
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Archive').click();
  await expect(bar(screen).getByRole('button', /^Chat: Other/)).toBeVisible();
  await screen.getByRole('button', 'Undo').click();
  await expect(bar(screen).getByRole('button', /^Chat: Keep/)).toBeVisible();
  await expect(terminal(browser)).toHaveText(/still here/);
});

test('after an archive the chat opened last on the server comes forward', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Alpha', 3), chatOf('chat_b', 'Beta', 1), chatOf('chat_c', 'Gamma', 5)]);
  await openSuperagent(browser, screen);
  await expect(bar(screen).getByRole('button', /^Chat: Gamma/)).toBeVisible();
  await elsewhere(browser, 'chat_b', { opened_at: '2999-01-01T00:00:00.000Z' });
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Archive').click();
  await expect(bar(screen).getByRole('button', /^Chat: Beta/)).toBeVisible();
});

test('archiving the last chat says so and hands the keyboard to + New chat', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Only', 1)]);
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Archive').click();
  await expect(panel(screen)).toHaveText(/No chats\. Start one with \+ New chat\./);
  await expect(bar(screen).getByRole('button', 'Chat actions')).toBeDisabled();
  await expect(bar(screen).getByRole('button', '+ New chat')).toBeFocused();
  expect(await axeViolations(browser)).toEqual([]);
});

test('a chat archived on another device, then started again here, gives way to the next chat', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Stays', 1), chatOf('chat_b', 'Goes', 5)]);
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await elsewhere(browser, 'chat_b', { archived_at: at(9) });
  await panel(screen).getByRole('button', 'Start again').click();
  await expect(bar(screen).getByRole('button', /^Chat: Stays/)).toBeVisible();
  await expect(terminal(browser)).toHaveText(/chats\/chat_a/);
});

test('a failed read of the chats says why and Try again reads them; the list does not open after it', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Alpha', 1)]);
  await browser.evaluate(() => { (window as unknown as ChatsMock).__yuliusMock.failPath = '/api/superagent/chats'; });
  await openSuperagent(browser, screen);
  await expect(panel(screen).getByRole('alert')).toHaveText(/Couldn’t load your chats/);
  expect(await axeViolations(browser)).toEqual([]);
  await browser.evaluate(() => { (window as unknown as ChatsMock).__yuliusMock.failPath = null; });
  await panel(screen).getByRole('button', 'Try again').click();
  await expect(bar(screen).getByRole('button', /^Chat: Alpha/)).toBeVisible();
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);

  // The switcher's read fails: a toast says why and no menu opens.
  await browser.evaluate(() => { (window as unknown as ChatsMock).__yuliusMock.failPath = '/api/superagent/chats'; });
  await bar(screen).getByRole('button', /^Chat: /).click();
  await expect(screen.getByRole('alert').filter({ hasText: /Couldn’t load your chats/ })).toBeVisible();
  expect(await browser.locator('.menu').count()).toBe(0);
});

test('the list read slowly does not open once the keyboard moved on', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Alpha', 1)]);
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await browser.evaluate(() => {
    const db = (window as unknown as ChatsMock).__yuliusMock;
    db.holdPath = '/api/superagent/chats';
    db.held = new Promise<void>((resolve) => { db.release = resolve; });
  });
  const switcher = bar(screen).getByRole('button', /^Chat: /);
  await switcher.click();
  await expect(switcher).toHaveAttribute('aria-busy', 'true');
  await browser.locator('.panel-view:not([hidden]) .chat-body .xterm-helper-textarea').focus();
  await browser.evaluate(() => (window as unknown as ChatsMock).__yuliusMock.release());
  await expect(switcher).not.toHaveAttribute('aria-busy', 'true');
  expect(await browser.locator('.menu').count()).toBe(0);
});

test('Rename with an empty name says a chat needs one and changes nothing', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Named', 1)]);
  await openSuperagent(browser, screen);
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Rename…').click();
  const dialog = screen.getByRole('dialog', 'Rename chat');
  await dialog.getByRole('textbox', 'Chat name').fill('   ');
  await dialog.getByRole('button', 'Rename').click();
  await expect(dialog).toHaveText(/A chat needs a name\./);
  expect(await sent(browser, 'PATCH /api/superagent/chats/chat_a')).toBe(0);
  await dialog.getByRole('button', 'Cancel').click();
  await expect(bar(screen).getByRole('button', /^Chat: Named/)).toBeVisible();
});

test('Archived chats says when there are none and when they cannot be read', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Alpha', 1)]);
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await bar(screen).getByRole('button', /^Chat: /).click();
  const archivedItem = screen.getByRole('menuitem', 'Archived chats…');
  await expect(archivedItem).toBeVisible();
  // Held while it loads: the loading state is no WCAG violation either.
  await browser.evaluate(() => {
    const db = (window as unknown as ChatsMock).__yuliusMock;
    db.holdPath = '/api/superagent/chats';
    db.held = new Promise<void>((resolve) => { db.release = resolve; });
  });
  await archivedItem.click();
  const dialog = screen.getByRole('dialog', 'Archived chats');
  await expect(dialog.getByRole('status')).toHaveText(/Loading archived chats/);
  expect(await axeViolations(browser)).toEqual([]);
  await browser.evaluate(() => { const db = (window as unknown as ChatsMock).__yuliusMock; db.holdPath = null; db.release(); });
  await expect(dialog).toHaveText(/No archived chats\./);
  expect(await axeViolations(browser)).toEqual([]);
  await browser.keyboard.press('Escape');
  await expect(dialog).toBeHidden();

  await browser.evaluate(() => { (window as unknown as ChatsMock).__yuliusMock.failPath = '/api/superagent/chats'; });
  await bar(screen).getByRole('button', /^Chat: /).click();
  await expect(screen.getByRole('alert').filter({ hasText: /Couldn’t load your chats/ })).toBeVisible();
  await browser.evaluate(() => { (window as unknown as ChatsMock).__yuliusMock.failPath = null; });
  await bar(screen).getByRole('button', /^Chat: /).click();
  const item = screen.getByRole('menuitem', 'Archived chats…');
  await expect(item).toBeVisible();
  await browser.evaluate(() => { (window as unknown as ChatsMock).__yuliusMock.failPath = '/api/superagent/chats'; });
  await item.click();
  await expect(screen.getByRole('dialog', 'Archived chats').getByRole('alert')).toHaveText(/Couldn’t load archived chats/);
  expect(await axeViolations(browser)).toEqual([]);
});

test('a press that leaves the keyboard where it was opens the chat list (Safari does not focus a pressed button)', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Alpha', 1), chatOf('chat_b', 'Beta', 5)]);
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await browser.locator('.panel-view:not([hidden]) .chat-body .xterm-helper-textarea').focus();
  // A click as Safari makes it: the button is pressed, the keyboard stays in the terminal.
  await browser.evaluate(() => (document.querySelector('.chat-switch') as HTMLButtonElement).click());
  await expect(screen.getByRole('menuitemradio', /Alpha/)).toBeVisible();
  await browser.keyboard.press('Escape');
});

test('Undo pressed as soon as it shows keeps the restored chat in front', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Other', 1), chatOf('chat_b', 'Keep', 5)]);
  await openSuperagent(browser, screen);
  await say(browser, 'keep this');
  // The archive's read of the chats is held: no Undo is offered before the archive is done here.
  await browser.evaluate(() => {
    const db = (window as unknown as ChatsMock).__yuliusMock;
    db.holdPath = '/api/superagent/chats';
    db.held = new Promise<void>((resolve) => { db.release = resolve; });
  });
  await bar(screen).getByRole('button', 'Chat actions').click();
  await screen.getByRole('menuitem', 'Archive').click();
  await expect.poll(() => browser.evaluate(() => (window as unknown as { __yuliusMock: { heldWaiting?: number } }).__yuliusMock.heldWaiting ?? 0)).toBe(1);
  expect(await browser.locator('.toast button:has-text("Undo")').count()).toBe(0);
  await browser.evaluate(() => { const db = (window as unknown as ChatsMock).__yuliusMock; db.holdPath = null; db.release(); });
  await screen.getByRole('button', 'Undo').click();
  await expect(bar(screen).getByRole('button', /^Chat: Keep/)).toBeVisible();
  await expect(terminal(browser)).toHaveText(/keep this/);
  // Still in front once everything settled.
  await expect.poll(() => browser.evaluate(() => (window as unknown as { __yuliusMock: { heldWaiting?: number } }).__yuliusMock.heldWaiting ?? 0)).toBe(0);
  await expect(bar(screen).getByRole('button', /^Chat: Keep/)).toBeVisible();
});

test('a chat in front whose sandbox is lost elsewhere, started again, says why in place of its session', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await seed(browser, [chatOf('chat_a', 'Other', 1), chatOf('chat_b', 'From studio', 5, { origin_sandbox: 'sb_studio' })]);
  await openSuperagent(browser, screen);
  await expect(terminal(browser)).toHaveText(/Welcome to Claude Code/);
  await elsewhere(browser, 'chat_b', { origin_lost: true });
  await panel(screen).getByRole('button', 'Start again').click();
  await expect(panel(screen).getByRole('status').filter({ hasText: /no longer have access/ })).toBeVisible();
  await expect(bar(screen).getByRole('button', /^Chat: From studio/)).toBeVisible();
  expect(await browser.locator('.panel-view:not([hidden]) .chat-body .xterm-rows').count()).toBe(0);
});
