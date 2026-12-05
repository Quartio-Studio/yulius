// The task view's queue card: messages queued into the request of a task that has not started.

import { enc } from '../api.js';
import { h, icon, setChildren, toast, errorToast } from '../dom.js';
import { allows } from '../status.js';
import { SUBMIT_KEYS, SUBMIT_ARIA } from '../shortcuts.js';
import { attachPromptDrop, taskAttachments, openAttachment } from '../filedrop.js';
import { createPromptInput } from '../promptinput.js';
import { parsePrompt } from '../promptparts.js';
import { isPhone } from '../theme.js';

// Waiting states in which a task that never started takes queued messages (SPEC-052).
const WAITING = new Set(['queued', 'chained', 'prepared', 'waiting_capacity']);

// An attached file the server serves as an image (`is_image` in yulius-domain).
const IMAGE_PATH = /\.(png|jpe?g|gif|webp)$/i;

// States only a task with a run is in.
export const RAN = new Set(['running', 'switching', 'stopping']);

/** The queue card of a task view; `view` is its state (taskview.js). Returns {el, render(), open()}. */
export function createQueueCard(ctx, sandbox, view) {
  const { owner, closeHistory, destroyers } = view;
  // ---- queued messages (SPEC-052): a task that waits and never started takes messages into its
  // request, so a person can correct it before the agent sees it. The card sits at the bottom of
  // the empty terminal, where a message is typed; the request shows as the agent will get it.
  const queueSlot = h('div', { class: 'queue-slot', hidden: true });
  const requestEl = h('div', { class: 'queue-request', role: 'region', 'aria-label': 'Request', tabindex: 0 });
  // The message box is the composer's prompt input (SPEC-168): a file pasted or dropped uploads to
  // the task's own folder and sits at the caret as a placeholder that moves and deletes like one
  // character; double-click opens it. Its images are numbered after the request's, in the order
  // the text holds them: the numbers the request gives them once queued.
  const queueFiles = new Map(); // every file uploaded here: path → { name, type, file }
  const queueUrls = new Map(); // path → the object URL a file of the box opened with
  let queueImages = []; // the paths of the box's images not in the request, in the text's order
  let requestNumbers = new Map(); // each image of the request (by path) → its number
  const WAIT_UPLOAD = 'Wait for the upload to finish.';
  // Its own callbacks read it: null until it is made.
  let queueBox = null;
  queueBox = createPromptInput({
    label: 'Message for the agent',
    placeholder: 'Queue a message for the agent… Paste or drop images where they belong.',
    keyshortcuts: SUBMIT_ARIA,
    maxLength: 65536,
    face: (path) => {
      const item = queueFiles.get(path);
      if (!item) return null;
      if (!IMAGE_PATH.test(path)) return { name: item.name };
      const n = requestNumbers.get(path) || (queueImages.includes(path) ? requestNumbers.size + queueImages.indexOf(path) + 1 : 0);
      return { name: item.name, image: true, label: n ? `Image ${n}` : 'Image' };
    },
    known: (path) => queueFiles.has(path),
    onChange: () => {
      if (!queueBox) return;
      const images = [...new Set(queueBox.paths().filter((path) => IMAGE_PATH.test(path) && queueFiles.has(path) && !requestNumbers.has(path)))];
      if (images.join('\n') !== queueImages.join('\n')) { queueImages = images; queueBox.refresh(); }
      // The upload ended (or failed): the reason no longer holds.
      if (queueError.textContent === WAIT_UPLOAD && !queueBox.el.querySelector('.pi-pending')) queueError.textContent = '';
    },
    onSubmit: () => queueMessage(),
    onOpen: (path) => openQueuedFile(path),
  });
  queueBox.el.classList.add('queue-input');
  function openQueuedFile(path) {
    const item = queueFiles.get(path);
    if (!item) return;
    // One URL per file, however often it opens; revoked with the view.
    const urlOf = (blob) => {
      if (!queueUrls.has(path)) queueUrls.set(path, URL.createObjectURL(blob));
      return queueUrls.get(path);
    };
    openAttachment(item, { image: IMAGE_PATH.test(path) ? urlOf(item.file) : null, url: urlOf });
  }
  const queueButton = h('button', { type: 'button', class: 'btn btn-primary', title: `Queue (${SUBMIT_KEYS})`, onClick: () => queueMessage() }, 'Queue');
  const queueError = h('div', { class: 'field-error', role: 'alert' });
  const queueNote = h('span', { class: 'muted' });
  // A card kept after the start (below) goes once the person has their text (SPEC-056 WUI-106).
  const queueDismiss = h('button', { type: 'button', class: 'btn', hidden: true, onClick: () => {
    queueBox.setValue('');
    queueError.textContent = '';
    renderQueue();
    closeHistory(false);
    if (!isPhone()) view.terminal.focus();
  } }, 'Dismiss');
  // The request's files (SPEC-168): each a placeholder where it sits, `Image N` for an image (N
  // its number among the request's images), its name otherwise; a click reads the file from the
  // prompt endpoint (by its index among the request's files) and opens it.
  // One read per file at a time and one URL per file (the request only grows, so an index keeps
  // naming its file); leaving the view stops the reads (`reads`, below) and revokes the URLs.
  const requestUrls = new Map(); // `index\npath` → object URL
  const requestReads = new Set();
  destroyers.push(() => {
    for (const url of [...requestUrls.values(), ...queueUrls.values()]) URL.revokeObjectURL(url);
    requestUrls.clear();
    queueUrls.clear();
  });
  let requestShown = null;
  async function openRequestFile(index, path, image) {
    const name = path.split('/').pop();
    const key = `${index}\n${path}`;
    if (requestReads.has(key)) return;
    const fileUrl = `/api/tasks/${enc(view.task.id)}/prompt/attachments/${index}`;
    let url = requestUrls.get(key);
    if (!url) {
      requestReads.add(key);
      try {
        // Another file can be as large as an upload (1 GiB, a screen recording: SPEC-325): the
        // browser downloads it from its link.
        if (!image) {
          await ctx.api.download(fileUrl, name, { signal: view.reads.signal });
          return;
        }
        // An image can be as large too: longer than a JSON read.
        const blob = await ctx.api.get(fileUrl, { as: 'blob', signal: view.reads.signal, timeoutMs: 120000 });
        if (!view.alive) return;
        url = URL.createObjectURL(blob);
        requestUrls.set(key, url);
      } catch (error) {
        if (!view.alive || error.code === 'aborted') return;
        // Gone (drafts are removed after a week), or never one of this task's files.
        if (error.status === 404) toast(`${name} is not on the server.`, { kind: 'warn' });
        else errorToast(error, `Couldn’t open ${name}`);
        return;
      } finally {
        requestReads.delete(key);
      }
    }
    openAttachment({ name }, { image: url });
  }
  function drawRequest(text) {
    const { parts, paths } = parsePrompt(text);
    // One number per image, however often the request names it (the box counts the same way).
    const images = new Map();
    for (const path of paths) if (IMAGE_PATH.test(path) && !images.has(path)) images.set(path, images.size + 1);
    const numbers = paths.map((path) => images.get(path) || 0);
    // The box's images are numbered after these.
    if ([...images.keys()].join('\n') !== [...requestNumbers.keys()].join('\n')) {
      requestNumbers = images;
      queueImages = queueImages.filter((path) => !images.has(path));
      queueBox.refresh();
    }
    setChildren(requestEl, parts.map((part) => {
      if ('text' in part) return part.text;
      const path = paths[part.file];
      const name = path.split('/').pop();
      const n = numbers[part.file];
      return h('button', { type: 'button', class: ['pi-atom', 'queue-file', n ? 'pi-image' : 'pi-file'], title: name, 'aria-label': n ? `Image ${n}, ${name}` : name, onClick: () => openRequestFile(part.file, path, Boolean(n)) },
        icon(n ? 'image' : 'file', { size: 14 }), h('span', { class: 'pi-file-name' }, n ? `Image ${n}` : name));
    }));
  }
  const queueCompose = h('div', { class: 'queue-compose' }, queueBox.el, queueButton, queueDismiss);
  setChildren(queueSlot, h('section', { class: 'queue-card', role: 'region', 'aria-label': 'Queued messages' },
    h('div', { class: 'queue-head' }, icon('send', { size: 16 }), h('strong', null, 'Queued messages'), queueNote),
    requestEl,
    queueCompose,
    queueError));
  attachPromptDrop(ctx, {
    box: queueCompose,
    prompt: queueBox,
    label: 'Drop to add to the message',
    upload: (file, options) => taskAttachments(ctx, view.task.id)(file, options),
    // A task that started meanwhile takes no more queued files (its card is gone or kept read-only).
    writable: () => view.alive && !queueSlot.hidden,
    unwritable: 'The task has started: the file was not added.',
    // In the card's error line, which keeps a kept card until dismissed (SPEC-306); a card already
    // gone (the task ended or was archived) takes none, so none comes back with it.
    onRefused: (message) => {
      if (!view.alive || queueSlot.hidden) return;
      queueError.textContent = message;
      renderQueue();
    },
    onAttach: (items, place) => {
      for (const item of items) queueFiles.set(item.path, { name: item.name, type: item.file.type, file: item.file });
      if (place) place.insert(items.map((item) => item.path));
    },
  });
  let queueing = false;
  async function queueMessage() {
    if (queueing || queueBox.readOnly) return;
    // A file still uploading is not in the text yet: queueing now would leave it out.
    if (queueBox.el.querySelector('.pi-pending')) { queueError.textContent = WAIT_UPLOAD; return; }
    const text = queueBox.value;
    if (!text.trim()) return;
    queueing = true;
    queueButton.disabled = true;
    queueError.textContent = '';
    try {
      const out = await ctx.api.post(`/api/tasks/${enc(view.task.id)}/queued-messages`, { text });
      if (!view.alive) return;
      queueBox.setValue('');
      queueImages = [];
      queueBox.refresh();
      if (view.detail) view.detail = { ...view.detail, request: out.request };
      renderQueue();
    } catch (error) {
      // The text stays in the box; the reason shows in place (UI-050).
      if (view.alive) queueError.textContent = error.message || 'Couldn’t queue the message.';
    } finally {
      queueing = false;
      if (view.alive) renderQueue();
    }
  }
  /** Whether the task waits, has never started and takes queued messages from this person. */
  function queueOpen() {
    const access = (ctx.store.sandboxById(sandbox.id) || sandbox).access;
    return Boolean(view.detail && view.detail.id === view.task.id && view.detail.started === false
      && WAITING.has(view.task.status) && !view.task.archived && allows(access, 'write') && !owner());
  }
  function renderQueue() {
    const waiting = queueOpen();
    // The task started while the box held text or a refusal: the card stays with them, so the
    // person can copy the text into the session (SPEC-052 QMS-006, SPEC-056 WUI-106). A task that
    // ended or was archived instead takes the card away.
    const started = view.task.status === 'starting' || RAN.has(view.task.status);
    const kept = !waiting && started && !view.task.archived && !queueSlot.hidden && Boolean(queueBox.value.trim() || queueError.textContent || queueBox.el.querySelector('.pi-pending'));
    // Back to waiting before it ran: a refusal from the start no longer holds.
    if (waiting && !queueDismiss.hidden) queueError.textContent = '';
    queueSlot.hidden = !waiting && !kept;
    if (queueSlot.hidden) return;
    queueNote.textContent = kept ? 'The task has started: copy your message into its session.' : 'The agent gets them with the request when the task starts.';
    queueBox.readOnly = kept;
    queueButton.disabled = queueing || kept;
    queueDismiss.hidden = !kept;
    if (kept) return;
    const text = view.detail.request || '';
    if (requestShown !== text) {
      requestShown = text;
      drawRequest(text);
      requestEl.scrollTop = requestEl.scrollHeight; // the latest message in view
    }
  }
  return { el: queueSlot, render: renderQueue, open: queueOpen };
}
