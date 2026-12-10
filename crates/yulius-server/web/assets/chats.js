// Superagent chats (SPEC-708, ADR-0490): the Superagent panel holds its person's independent
// chats, each working in every sandbox they can access. A chat bar on top switches between them
// (pinned first, then by last opened), starts a new one, and renames, pins or archives the one in
// front; archived chats are listed apart and restored from there. One chats view serves the whole
// page, as the Global Superagent's did (SPEC-428 SAT-004): whichever sandbox's panel shows it
// holds it, so a chat's session is attached once. The chat in front is remembered per browser.

import { enc } from './api.js';
import { BRAND } from './brand.js';
import { h, icon, openMenu, openModal, setChildren, loadError, skeleton, toast, errorToast } from './dom.js';
import { readJson, writeJson } from './store.js';
import { createChatSession, createRequests } from './agent.js';

/** The chat in front, as this browser remembers it (CHT-010). */
const CHAT_KEY = 'yulius.superagentChat';
/** A chat title's most characters (the server's bound). */
const TITLE_MAX = 80;

/** Whether `chat` was brought over from a sandbox its person no longer sees (CHT-005). */
const lostOrigin = (chat) => chat.origin_access === false;
/** The chat opened last among `list` that can open, else the one opened last. */
const openedLast = (list) => {
  const last = (of) => of.reduce((best, chat) => (!best || chat.opened_at > best.opened_at ? chat : best), null);
  return last(list.filter((chat) => !lostOrigin(chat))) || last(list);
};
/** What a chat whose sandbox its person no longer sees shows instead of its session (the server's 403). */
const LOST_ORIGIN = 'You no longer have access to the sandbox this conversation began in.';

/**
 * The page's chats view: the chat bar, the chats' note and the session of the chat in front.
 * Nothing is read or started before its first show.
 */
export function createChatsView(ctx) {
  const name = h('span', { class: 'chat-name' });
  const pinMark = h('span', { class: 'chat-pin', hidden: true, title: 'Pinned' }, icon('pin', { size: 14, label: 'Pinned' }));
  const switcher = h('button', { type: 'button', class: 'btn btn-sm chat-switch', 'aria-haspopup': 'menu', 'aria-expanded': 'false', onClick: () => listMenu() },
    pinMark, name, icon('down', { size: 14 }));
  const add = h('button', { type: 'button', class: 'btn btn-sm chat-new', onClick: () => startNew() }, '+ New chat');
  const more = h('button', { type: 'button', class: 'btn-icon chat-more', 'aria-haspopup': 'menu', 'aria-expanded': 'false', 'aria-label': 'Chat actions', title: 'Chat actions', onClick: () => actionsMenu() }, icon('more', { size: 16 }));
  const bar = h('div', { class: 'chat-bar', role: 'group', 'aria-label': 'Chats' }, switcher, add, more);
  const note = h('div', { class: 'banner banner-info agent-note small', role: 'note', 'aria-label': 'About Superagent chats' },
    icon('info', { size: 16 }),
    h('span', { class: 'banner-text' },
      h('strong', null, 'Works in every sandbox you can access'), `, through ${BRAND.name}: what runs where, tasks, CI, files and pull requests. Code work belongs in a task in its sandbox.`));
  const body = h('div', { class: 'chat-body' });
  const el = h('div', { class: 'chats' }, bar, note, body);
  let chats = [];
  let current = null; // the chat in front
  let session = null; // its session view
  let shown = false;
  let started = false;
  let alive = true;
  let busy = false;

  /** Draws the bar for the chat in front. */
  function paint() {
    const chat = current;
    name.textContent = chat ? chat.title : 'No chat';
    pinMark.hidden = !(chat && chat.pinned);
    switcher.setAttribute('aria-label', chat ? `Chat: ${chat.title}. Switch chats` : 'Switch chats');
    more.disabled = !chat;
  }
  // Named before the chats are read too (an unnamed button is not reachable by its name).
  paint();

  async function readChats(archived = false) {
    const list = await ctx.api.get(archived ? '/api/superagent/chats?archived=1' : '/api/superagent/chats');
    return Array.isArray(list) ? list : [];
  }

  /** Reads the chats and shows the one remembered, else the one opened last, else a new one. */
  async function load({ focus = false } = {}) {
    setChildren(body, skeleton('Loading your chats…', 3, { block: true }));
    try {
      chats = await readChats();
    } catch (err) {
      if (alive) setChildren(body, h('div', { class: 'agent-msg' }, loadError(`Couldn’t load your chats: ${err.message}`, () => load({ focus }))));
      return;
    }
    if (!alive) return;
    const remembered = readJson(CHAT_KEY, null);
    const chat = chats.find((c) => c.id === remembered) || openedLast(chats);
    // Stored, so a reload shows this chat even once another device opens another (CHT-010).
    if (chat) select(chat, { focus });
    else await startNew({ focus });
  }

  /** Shows the next chat in front: the one opened last, or none (`current` left the list). */
  function showNext(focusAdd) {
    if (session) session.destroy();
    session = null;
    current = null;
    const next = openedLast(chats);
    if (next) { select(next, { focus: false }); return; }
    paint();
    setChildren(body, h('div', { class: 'agent-msg' }, h('p', null, 'No chats. Start one with + New chat.')));
    if (focusAdd) add.focus();
  }

  /**
   * The chat in front was refused (archived or lost on another device or tab): read the chats
   * again and show what the server says now. Any other refusal (three chats in a turn) stays shown.
   */
  async function refused(chat) {
    let list;
    try { list = await readChats(); } catch { return; }
    if (!alive || !current || current.id !== chat.id) return;
    chats = list;
    const now = chats.find((c) => c.id === chat.id);
    if (!now) { showNext(false); return; }
    if (!lostOrigin(now)) return;
    if (session) session.destroy();
    session = null;
    current = null;
    select(now, { focus: false });
  }

  /** Shows `chat`'s session in front; the one shown before is let go (its session runs on). */
  function select(chat, { focus = true, remember = true } = {}) {
    if (current && current.id === chat.id && session) {
      current = chat;
      paint();
      return;
    }
    if (session) session.destroy();
    session = null;
    current = chat;
    if (remember) writeJson(CHAT_KEY, chat.id);
    if (lostOrigin(chat)) {
      // It does not open (CHT-005): it can still be renamed, unpinned or archived.
      setChildren(body, h('div', { class: 'agent-msg' }, h('p', { role: 'status' }, LOST_ORIGIN, ' Archive it, or start a new chat.')));
      paint();
      return;
    }
    session = createChatSession(ctx, chat, { onRefused: () => refused(chat) });
    setChildren(body, session.el);
    paint();
    if (shown) session.show({ context: !focus });
  }

  async function startNew({ focus = true } = {}) {
    if (busy) return;
    busy = true;
    try {
      const chat = await ctx.api.post('/api/superagent/chats', {});
      chats = [chat, ...chats];
      if (alive) select(chat, { focus });
    } catch (err) {
      if (!current && alive) setChildren(body, h('div', { class: 'agent-msg' }, loadError(`Couldn’t start a chat: ${err.message}`, () => startNew({ focus }))));
      else errorToast(err, 'Couldn’t start a chat');
    } finally {
      busy = false;
    }
  }

  /** The chat list: pinned first, then by last opened (the server's order), and the archived ones. */
  async function listMenu() {
    if (switcher.getAttribute('aria-busy') === 'true') return;
    switcher.setAttribute('aria-busy', 'true');
    // Where the keyboard was at the press: Safari does not focus a pressed button.
    const from = document.activeElement;
    try {
      chats = await readChats();
    } catch (err) {
      errorToast(err, 'Couldn’t load your chats');
      return;
    } finally {
      switcher.removeAttribute('aria-busy');
    }
    // Read slowly, it opens only where the person still is: keys typed elsewhere stay there.
    const now = document.activeElement;
    if (!alive || ![from, switcher, document.body, null].includes(now)) return;
    const item = (chat) => ({
      label: chat.title,
      icon: chat.pinned ? 'pin' : 'chat',
      checked: Boolean(current && chat.id === current.id),
      description: lostOrigin(chat) ? 'No access to its sandbox' : chat.pinned ? 'Pinned' : null,
      onSelect: () => select(chat),
    });
    const pinned = chats.filter((c) => c.pinned).map(item);
    const others = chats.filter((c) => !c.pinned).map(item);
    openMenu(switcher, [
      pinned.length ? { header: 'Pinned', items: pinned } : null,
      others.length ? { header: pinned.length ? 'Recent' : 'Chats', items: others } : null,
      { separator: true },
      { label: 'New chat', icon: 'plus', onSelect: () => startNew() },
      { label: 'Archived chats…', icon: 'archive', onSelect: () => archivedDialog() },
    ]);
  }

  function actionsMenu() {
    if (!current) return;
    const chat = current;
    openMenu(more, [
      { label: 'Rename…', icon: 'pencil', onSelect: () => renameDialog(chat) },
      { label: chat.pinned ? 'Unpin' : 'Pin', icon: 'pin', onSelect: () => change(chat, { pinned: !chat.pinned }, chat.pinned ? 'Unpinned.' : 'Pinned.') },
      { separator: true },
      { label: 'Archive', icon: 'archive', onSelect: () => archive(chat) },
    ], { align: 'end' });
  }

  /** Applies `patch` to `chat` and redraws; answers the chat as the server has it. */
  async function change(chat, patch, said) {
    try {
      const updated = await ctx.api.patch(`/api/superagent/chats/${enc(chat.id)}`, patch);
      chats = chats.map((c) => (c.id === updated.id ? updated : c));
      if (current && current.id === updated.id) { current = updated; paint(); }
      if (said) toast(said, { kind: 'ok' });
      return updated;
    } catch (err) {
      errorToast(err, 'Couldn’t change the chat');
      return null;
    }
  }

  function renameDialog(chat) {
    const input = h('input', { type: 'text', class: 'input', value: chat.title, maxlength: String(TITLE_MAX), 'aria-label': 'Chat name', autocomplete: 'off' });
    openModal({
      title: 'Rename chat',
      body: h('label', { class: 'field' }, h('span', { class: 'field-label' }, 'Name'), input),
      actions: [
        { label: 'Cancel', value: false },
        {
          label: 'Rename',
          kind: 'primary',
          run: async () => {
            const title = input.value.trim();
            if (!title) throw new Error('A chat needs a name.');
            await ctx.api.patch(`/api/superagent/chats/${enc(chat.id)}`, { title }).then((updated) => {
              chats = chats.map((c) => (c.id === updated.id ? updated : c));
              if (current && current.id === updated.id) { current = updated; paint(); }
            });
          },
        },
      ],
    });
    setTimeout(() => { input.focus(); input.select(); }, 0);
  }

  /**
   * Archives `chat`: its session ends; the chat opened last of the others, as the server has them
   * now, comes to the front. With none left the keyboard goes to + New chat.
   */
  async function archive(chat) {
    const archived = await change(chat, { archived: true });
    if (!archived || !alive) return;
    try {
      chats = await readChats();
    } catch {
      chats = chats.filter((c) => c.id !== chat.id);
    }
    if (!alive) return;
    if (current && current.id === chat.id) {
      const focusAdd = bar.contains(document.activeElement) || document.activeElement === document.body;
      showNext(focusAdd);
    }
    // Offered once the next chat is in front: an Undo then restores it after that, not before.
    toast('Chat archived.', { action: { label: 'Undo', run: () => restore(archived) } });
  }

  async function restore(chat) {
    const restored = await change(chat, { archived: false });
    if (!restored || !alive) return;
    chats = [restored, ...chats.filter((c) => c.id !== restored.id)];
    select(restored);
  }

  async function archivedDialog() {
    // The loading and error states sit beside the list, never inside it (a list holds items only).
    const holder = h('div', { class: 'chat-archived-body' });
    const list = h('ul', { class: 'chat-archived', 'aria-label': 'Archived chats' });
    const modal = openModal({ title: 'Archived chats', body: holder, actions: [{ label: 'Close', value: false }] });
    setChildren(holder, skeleton('Loading archived chats…', 2));
    let archived;
    try {
      archived = await readChats(true);
    } catch (err) {
      setChildren(holder, loadError(`Couldn’t load archived chats: ${err.message}`, () => { modal.close(); archivedDialog(); }));
      return;
    }
    if (!archived.length) { setChildren(holder, h('p', { class: 'muted' }, 'No archived chats.')); return; }
    setChildren(holder, list);
    setChildren(list, archived.map((chat) => h('li', { class: 'chat-archived-item' },
      h('span', { class: 'chat-archived-name' }, chat.title),
      h('button', { type: 'button', class: 'btn btn-sm', 'aria-label': `Restore ${chat.title}`, onClick: () => { modal.close(); restore(chat); } }, 'Restore'))));
  }

  return {
    el,
    title: 'Superagent',
    show(opts = {}) {
      shown = true;
      if (!started) { started = true; load({ focus: !opts.context }); return; }
      if (session) session.show(opts);
    },
    hide() {
      shown = false;
      if (session && session.hide) session.hide();
    },
    destroy() {
      alive = false;
      if (session) session.destroy();
      session = null;
    },
  };
}

/**
 * The Superagent panel of `sandbox` (null outside a sandbox): the page's chats view (`chats()`)
 * and, in a sandbox, the requests its own Superagent leaves for its person (CHT-011).
 */
export function createSuperagentPanel(ctx, sandbox, { chats }) {
  const holder = h('div', { class: 'superagent-chats' });
  const requests = sandbox ? createRequests(ctx, sandbox) : null;
  const el = h('div', { class: 'superagent' }, requests && requests.el, holder);
  let shown = false;
  return {
    el,
    title: 'Superagent',
    show(opts = {}) {
      shown = true;
      const view = chats();
      if (view.el.parentNode !== holder) holder.append(view.el);
      view.show(opts);
    },
    hide() {
      // The chats view may already show in another sandbox's panel.
      if (shown && holder.firstChild) chats().hide();
      shown = false;
    },
    destroy() {
      if (requests) requests.destroy();
      // The chats view outlives this panel: it is only taken out.
      if (holder.firstChild) holder.firstChild.remove();
    },
  };
}
