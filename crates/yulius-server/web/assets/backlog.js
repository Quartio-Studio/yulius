// A sandbox's Backlog in the tools rail (SPEC-703): things to do written down without starting a
// task. Writers add an item (Enter or Add) and remove it; Start task opens the composer in a new
// draft holding the item's text, and the item stays until someone removes it. Readers see the list.
// A teammate's change (`backlog.changed`) or a resync lists the items again.

import { enc } from './api.js';
import { act, emptyState, h, icon, loadError, setChildren, skeleton } from './dom.js';
import { draftFor, newDraft, saveDraft } from './drafts.js';
import { relLong } from './format.js';
import { currentLocation, refreshRoute } from './router.js';
import { allows } from './status.js';

/** Longest item, as the server takes it (BKL-002). */
const MAX_CHARS = 2000;

export function createBacklogView(ctx, sandbox) {
  const writer = allows(sandbox.access, 'write');
  const path = `/api/sandboxes/${enc(sandbox.id)}/backlog`;
  const list = h('ul', { class: 'backlog-list', 'aria-label': 'Backlog items' });
  const field = h('input', { type: 'text', class: 'input backlog-input', placeholder: 'Something to do later…', maxlength: MAX_CHARS, 'aria-label': 'New backlog item', autocomplete: 'off' });
  const addButton = h('button', { type: 'submit', class: 'btn btn-primary' }, icon('plus', { size: 14 }), 'Add');
  const form = writer
    ? h('form', { class: 'backlog-form' }, field, addButton)
    : h('p', { class: 'backlog-note' }, icon('lock', { size: 14 }), 'Only people who can write to the repository add or remove items.');
  const intro = h('p', { class: 'backlog-intro' }, 'Write down what to do later. Nothing starts until you press Start task.');
  // The list, or in its place the loading, empty or failed state.
  const body = h('div', { class: 'backlog-body' });
  const el = h('div', { class: 'panel-view backlog' }, intro, form, body);
  let items = null;
  let failure = null;
  let shown = false;
  let destroyed = false;
  let loading = null;

  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    if (!writer) return;
    const text = field.value.trim();
    if (!text) { field.focus(); return; }
    const added = await act([field, addButton], async () => {
      const item = await ctx.api.post(path, { text });
      if (items && !items.some((known) => known.id === item.id)) items = [...items, item];
    }, { fail: 'Couldn’t add to the backlog' });
    if (added) field.value = '';
    render();
    field.focus();
  });

  function startTask(item) {
    const userId = ctx.store.state.me && ctx.store.state.me.user ? ctx.store.state.me.user.id : null;
    // Always a draft of its own: a prompt already being written stays as another draft, and a
    // composer showing the current one gives way to it (it is keyed by its draft).
    newDraft(draftFor(userId, sandbox.id));
    const draft = draftFor(userId, sandbox.id);
    draft.text = item.text;
    // Stored at once (a pending write first, which `now` then makes), so a reload keeps it.
    saveDraft(draft);
    saveDraft(draft, { now: true });
    const composer = `/s/${encodeURIComponent(sandbox.slug)}`;
    // Already on the composer: show the new draft there without a second history entry.
    if (currentLocation().path === composer) refreshRoute();
    else ctx.navigate(composer);
  }

  async function remove(item, button) {
    // Taken before the request: the button, disabled meanwhile, loses the keyboard.
    const place = focusPlace();
    const removed = await act(button, () => ctx.api.del(`${path}/${enc(item.id)}`), { fail: 'Couldn’t remove the item' });
    if (removed && items) items = items.filter((known) => known.id !== item.id);
    render(place);
  }

  /** An item's text as a short accessible name: the start of its first line. */
  function shortName(text) {
    const line = text.split('\n')[0];
    return line.length > 60 ? `${line.slice(0, 59)}…` : line;
  }

  /**
   * The keyboard's place in the list (which item, which button) before a render, so it is given
   * back after: to the same button, or once the item is gone to the next item's (else the one
   * before, else the field).
   */
  function focusPlace() {
    const active = document.activeElement;
    const row = active && list.contains(active) ? active.closest('[data-item]') : null;
    if (!row) return null;
    const ids = [...list.querySelectorAll('[data-item]')].map((node) => node.dataset.item);
    return { id: row.dataset.item, kind: active.dataset.kind, at: ids.indexOf(row.dataset.item) };
  }

  function giveFocus(place) {
    if (!place || !items) return;
    // Moved on meanwhile (the field, or outside the panel): left there.
    const active = document.activeElement;
    if (active && active !== document.body && !list.contains(active)) return;
    const rows = [...list.querySelectorAll('[data-item]')];
    const row = rows.find((node) => node.dataset.item === place.id) || rows[Math.min(place.at, rows.length - 1)];
    const target = row && row.querySelector(`[data-kind="${place.kind}"]`);
    if (target) target.focus();
    else if (writer) field.focus();
  }

  function render(place = focusPlace()) {
    if (failure) setChildren(body, loadError(`Couldn’t load the backlog: ${failure}`, () => { failure = null; items = null; render(); load(); }));
    else if (items === null) setChildren(body, skeleton('Loading the backlog…', 3, { block: true }));
    else if (!items.length) {
      // Emptied too, so the keyboard of a removed last item goes to the field.
      setChildren(list);
      setChildren(body, emptyState({ title: 'Nothing in this sandbox’s backlog yet.' }));
    }
    else {
      setChildren(list, items.map((item) => {
        const name = shortName(item.text);
        const actions = writer ? h('div', { class: 'backlog-actions' },
          h('button', { type: 'button', class: 'btn btn-sm', 'data-kind': 'start', 'aria-label': `Start a task from “${name}”`, title: 'Open the composer with this text', onClick: () => startTask(item) }, 'Start task'),
          h('button', { type: 'button', class: 'btn-icon btn-sm', 'data-kind': 'remove', 'aria-label': `Remove “${name}”`, title: 'Remove', onClick: (event) => remove(item, event.currentTarget) }, icon('trash', { size: 14 }))) : null;
        return h('li', { class: 'backlog-item', 'data-item': item.id },
          h('p', { class: 'backlog-text' }, item.text),
          h('div', { class: 'backlog-meta' }, h('span', null, `${item.created_by} · ${relLong(item.created_at)}`), actions));
      }));
      setChildren(body, list);
    }
    giveFocus(place);
  }

  /** Lists the items again; a load already running is followed by one more. */
  async function load() {
    if (loading) { loading.again = true; return; }
    loading = { again: false };
    try {
      const fresh = await ctx.api.get(path);
      if (destroyed) return;
      items = Array.isArray(fresh) ? fresh : [];
      failure = null;
      render();
    } catch (error) {
      if (destroyed) return;
      // Items already shown stay; a first load that failed says so with a way out.
      if (items === null) { failure = error.message; render(); }
    } finally {
      const again = loading && loading.again;
      loading = null;
      if (again && !destroyed) load();
    }
  }

  const offs = [
    ctx.store.on('backlog', (event) => { if (event.sandbox_id === sandbox.id && shown) load(); }),
    ctx.store.on('resync', () => { if (shown) load(); }),
  ];
  render();

  return {
    el,
    show(opts = {}) {
      shown = true;
      load();
      // Opened by the person, the field takes the keyboard; shown again for a new page, it stays there.
      if (writer && !opts.context) setTimeout(() => { if (shown) field.focus(); }, 0);
    },
    hide() { shown = false; },
    destroy() { destroyed = true; offs.forEach((off) => off()); },
  };
}
