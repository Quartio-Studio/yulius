// A Superagent chat's session and the requests a sandbox's Superagent leaves for its person. A chat
// (SPEC-708, ADR-0490) is plain Claude Code that works in every sandbox its person can access
// through Yulius's tools; its terminal is the shell terminal protocol, opened (or started, resuming
// its conversation) by POST /api/superagent/chats/{id}/open. `chats.js` is the panel around it.

import { enc } from './api.js';
import { h, icon, setChildren, loadError, skeleton, toast, errorToast } from './dom.js';
import { createTerminalView } from './terminal.js';
import { allows } from './status.js';
import { attachTerminalDrop, globalSuperagentAttachments } from './filedrop.js';
import { isPhone } from './theme.js';

/**
 * One Superagent chat's session (SPEC-708): its terminal, started on the first show, resuming the
 * chat's conversation, and followed to a new session when a usage limit or an update restarts it.
 * `onRefused` hears an open the server refuses as archived, gone or out of reach (403, 404, 409).
 */
export function createChatSession(ctx, chat, { onRefused } = {}) {
  const name = 'Superagent';
  // Opens (or starts) the chat's session, resuming its conversation (SPEC-708 CHT-002).
  const openShell = () => ctx.api.post(`/api/superagent/chats/${enc(chat.id)}/open`);
  const body = h('div', { class: 'agent-term' });
  const el = h('div', { class: 'agent' }, body);
  let terminal = null;
  let alive = true;
  let opening = false;
  let started = false;
  let shown = false;
  let current = null;
  let recovering = false;
  /** Whether the last mount was to take the keyboard, and from where (for a recovery after it). */
  let asked = { focus: false, from: null };

  function drop() {
    if (terminal) terminal.destroy();
    terminal = null;
  }

  /** Opens the session; `focus` only when the person asked for the Superagent (not a new page or sandbox). */
  /**
   * What the person typed while the session restarted in place, for the new one:
   * whole frames, so a cut never splits a key's sequence or a paste's markers.
   */
  let held = [];
  const heldText = () => held.join('');

  async function open({ focus: wantFocus = true, keep = false } = {}) {
    if (opening || !alive) return;
    // Where the keyboard was: a slow start does not take it once the person has moved on.
    const from = document.activeElement;
    opening = true;
    // A restart in place keeps the ended terminal, and the keyboard in it, until the new one runs:
    // what the person types meanwhile is kept for it.
    if (!keep) {
      drop();
      setChildren(body, skeleton(`Starting your ${name}…`, 3, { block: true }));
    }
    let shell;
    try {
      shell = await openShell();
    } catch (err) {
      opening = false;
      // The restart failed: the ended terminal goes, and what was typed for it with it (review of slice 9a, F6).
      held = [];
      if (keep) drop();
      if (alive) setChildren(body, h('div', { class: 'agent-msg' }, loadError(`Couldn’t start the ${name}: ${err.message}`, () => open())));
      // Archived, gone or no longer reachable: the panel reads the chats again (SPEC-708).
      if (alive && onRefused && [403, 404, 409].includes(err.status)) onRefused(err);
      return;
    }
    opening = false;
    if (alive) mount(shell, { focus: wantFocus && stayed(from), from });
  }

  /**
   * The terminal lost its session (refused as not found, or the connection dropped): ask for the
   * Superagent again, which starts it when its process is gone (a reboot), and follow it to its new id.
   * The same id means it still runs; the terminal reconnects by itself.
   */
  async function recover() {
    if (recovering || opening || !alive || !current) return;
    recovering = true;
    try {
      const shell = await openShell();
      // The keyboard stays where it is: in the Superagent if it was there (a refused session's terminal
      // takes it when shown, before it is refused), or was going there when the connection dropped
      // before the first screen; else with the page beside it.
      const keep = el.contains(document.activeElement) || (asked.focus && stayed(asked.from));
      if (alive && current && shell.id !== current.id) mount(shell, { focus: keep, from: asked.from });
    } catch {
      // The terminal shows its own connection state and Retry.
    } finally {
      recovering = false;
    }
  }

  /** The keyboard is still where it was when the start began (or nowhere, or in the Superagent). */
  const stayed = (from) => {
    const now = document.activeElement;
    return now === from || !now || now === document.body || el.contains(now);
  };

  function focus() {
    // On phones a focused terminal raises the soft keyboard over the page (as in the task view).
    if (!shown || isPhone()) return;
    if (terminal) terminal.focus();
  }

  function mount(shell, { focus: wantFocus = true, from = null } = {}) {
    drop();
    asked = { focus: wantFocus, from };
    current = shell;
    terminal = createTerminalView({
      transport: ctx.transport,
      path: `/api/shells/${enc(shell.id)}/terminal`,
      onLink: (uri, event) => ctx.openLink(uri, event),
      // A usage limit moved it to another subscription, or an update restarts
      // it to get new tools: it goes on, so the panel follows it instead of
      // offering Start again.
      exitMessage: (exit) => (exit.status === 'switched'
        ? { tone: 'info', text: `Restarting the ${name}; its conversation continues…` }
        : { tone: 'info', text: `The ${name} stopped. Its conversation is kept.` }),
      exitActions: (exit) => (exit.status === 'switched' ? [] : [{ label: 'Start again', run: () => open() }]),
      // Opened again rather than recovered: the server answers once the new one runs (it holds the
      // start), and a failure shows why with Try again instead of leaving "Moving…" on screen.
      onExit: (exit) => { if (exit.status === 'switched') open({ focus: el.contains(document.activeElement), keep: true }); },
      // Typed while it restarts in place: kept, and typed into the new session once it runs.
      onExitedInput: (data, exit) => {
        if (exit.status !== 'switched') return false;
        // A Ctrl-C would interrupt the new session as it starts (review of slice 9a, F7).
        const keys = data.replace(/\x03/g, '');
        if (keys) held.push(keys);
        // The newest frame stays whole, also a long paste on its own (review of slice 9a, R3).
        while (held.length > 1 && heldText().length > HELD_MAX) held.shift();
        return true;
      },
      onFatal: (message) => { if (message.code === 'not_found') recover(); },
      // Once its first screen shows, the wish to focus from opening it is spent: a later recovery
      // leaves the keyboard where it is.
      onReady: () => {
        asked = { focus: false, from: null };
        // Kept until they are sent: if the socket is not open yet, the next terminal mounted sends them.
        if (held.length && terminal.sendKeys(heldText())) held = [];
      },
      onConnection: (status) => { if (status === 'reconnecting' || status === 'failed') recover(); },
      // A chat has no files: it works through Yulius only, so its paths open nothing.
    });
    // A pasted or dropped image reaches Claude by path, in the person's own folder, the only one
    // a chat sees.
    attachTerminalDrop(ctx, terminal, { label: 'Drop an image to send to Claude', upload: globalSuperagentAttachments(ctx) });
    setChildren(body, terminal.el);
    terminal.start();
    if (wantFocus) focus();
  }

  return {
    el,
    title: name,
    show(opts = {}) {
      shown = true;
      // The session starts the first time the panel shows it, not when a sandbox opens.
      if (!started) { started = true; open({ focus: !opts.context }); return; }
      // Shown again for a new page (`context`), it only refits: the keyboard stays with the page.
      if (terminal) setTimeout(() => { if (terminal) { terminal.refit(); if (!opts.context) focus(); } }, 0);
    },
    hide() { shown = false; },
    destroy() {
      alive = false;
      drop();
    },
  };
}

/** Start options a request shows, in the composer's words. */
const OPTION_LABELS = {
  harness: (v) => `Agent: ${v}`,
  workflow: (v) => `Workflow: ${v}`,
  mode: (v) => `Mode: ${v}`,
  after_task: (v) => `After #${v}`,
  start_rule: (v) => `When ${v}`,
  supertask: (v) => (v ? 'Supertask: runs alone' : null),
  prepared: (v) => (v ? 'Prepared: waits for Start now' : null),
  start_at: (v) => `Starts at ${v}`,
  model: (v) => `Model: ${v}`,
  effort: (v) => `Effort: ${v}`,
  // A production release.
  environment: (v) => `Environment: ${v}`,
  expect: (v) => `Commit: ${v}`,
  release: (v) => `Release: ${v}`,
  part: (v) => `Part: ${v}`,
  // Whose a secret asked for is.
  scope: (v) => (v === 'personal' ? 'Yours only (personal)' : 'This project’s (sandbox)'),
};

/**
 * What each request asks, its card's heading (before the target) and button.
 * A request about a task names it as `#N`.
 */
function askedFor(request) {
  const task = request.task ? `#${request.task.number}` : '';
  switch (request.action) {
    // The server says whether the update starts the task now (a supertask does too).
    case 'update':
      return request.starts_now
        ? { heading: `to start ${task} now in `, button: 'Start now', done: `Started ${task}`, failed: `start ${task}`, declined: 'nothing was changed' }
        : { heading: `to change how ${task} starts in `, button: 'Change start', done: `Changed how ${task} starts`, failed: `change how ${task} starts`, declined: 'nothing was changed' };
    case 'message':
      return { heading: `to send ${task} a message from you in `, button: 'Send message', done: `Sent the message to ${task}`, failed: `send ${task} the message`, declined: 'nothing was sent', text: 'Message' };
    case 'stop':
      return { heading: `to stop ${task} in `, button: 'Stop task', done: `Stopped ${task}`, failed: `stop ${task}`, declined: 'nothing was changed' };
    // A decision only the person makes, on the Superagent's own panel: no target.
    case 'ask':
      return { heading: 'you to decide', own: true, answer: true, button: 'Yes', decline: 'No', done: 'Answered yes', failed: 'answer', declined: 'answered no', text: 'Question' };
    // A secret's value, typed masked here and sent to the vault; never shown.
    case 'secret':
      return { heading: `you for the secret ${request.title} in `, secret: true, button: 'Store', done: `Stored ${request.title}`, failed: `store ${request.title}`, declined: 'nothing was stored', text: request.prompt ? 'What it is for' : null };
    // Production, on the Superagent's own panel; the slug typed, as on the CD page.
    case 'deploy': {
      const env = (request.options && request.options.environment) || 'production';
      return { heading: `to deploy ${env} in `, button: 'Deploy', done: 'Deploy started', failed: `deploy ${env}`, declined: 'nothing was deployed', typed: true };
    }
    case 'rollback': {
      const env = (request.options && request.options.environment) || 'production';
      return { heading: `to roll ${env} back in `, button: 'Roll back', done: 'Rollback started', failed: `roll ${env} back`, declined: 'nothing was rolled back', typed: true };
    }
    case 'promote':
      return { heading: 'to promote production in ', button: 'Promote', done: 'Promotion done', failed: 'promote', declined: 'nothing was promoted', typed: true };
    case 'onboard':
      return { heading: 'to start onboarding in ', button: 'Start onboarding', done: 'Onboarding started', failed: 'start onboarding', declined: 'onboarding did not start', text: request.prompt ? 'Hand-over' : null };
    default:
      return { heading: 'to start a task in ', button: 'Create task', failed: 'create the task', declined: 'nothing was created', text: 'Prompt' };
  }
}

/** The most a restart keeps of what was typed meanwhile (a message's worth). */
const HELD_MAX = 16384;
/** How long a new request's buttons wait before they take a click (one aimed at the terminal it pushed down). */
const ARM_MS = 600;
/** Characters a person cannot see that could hide or reorder a prompt's words: shown by their code. */
const INVISIBLE = /(?![\n\t])[\p{Cc}\p{Cf}\p{Co}\p{Cn}\u{034F}\u{115F}\u{1160}\u{17B4}\u{17B5}\u{180B}-\u{180F}\u{3164}\u{FFA0}\u{FE00}-\u{FE0F}\u{E0100}-\u{E01EF}]/gu;

/** A request's text as a person can check it: invisible characters named by their code (the server refuses them too). */
const shownText = (text) => String(text).replace(/\r\n?|[\u{2028}\u{2029}]/gu, '\n').replace(INVISIBLE, (c) => `⟨U+${c.codePointAt(0).toString(16).toUpperCase().padStart(4, '0')}⟩`);

/** The prompt as a person can check it: invisible characters named, long runs of empty lines counted. */
export function shownPrompt(text) {
  const named = shownText(text);
  // A line of only spaces of any kind (no-break, ideographic, braille blank…) is empty too.
  return named.replace(/\n(?:(?:[^\S\n]|\u{2800})*\n){2,}/gu, (run) => `\n[${run.split('\n').length - 2} empty lines]\n`);
}

/**
 * What the person's Superagent asks to start in another sandbox, above its
 * session. Nothing reaches that sandbox until the person presses Create task; each request is
 * answered once, and stays until it is answered or the Superagent withdraws it. Create task takes a click only once the
 * whole prompt was in view (scrolled to its end) and the card has been there a moment.
 * The same cards ask to start, re-chain, message or stop a task there (Start now, Change
 * start, Send message, Stop task); a message is read to its end as a prompt is.
 * A decision the Superagent leaves to its person (Yes, No), its question read to its end too.
 */
export function createRequests(ctx, sandbox, onCount) {
  const el = h('div', { class: 'agent-requests', hidden: true });
  const path = `/api/sandboxes/${enc(sandbox.id)}/superagent/requests`;
  let alive = true;
  let reading = null;
  let again = false;
  const cards = new Map(); // request id → { el, destroy }

  async function load() {
    if (!allows(sandbox.access, 'write')) return;
    // One read at a time; a change announced during it brings one more.
    if (reading) { again = true; return; }
    reading = ctx.api.get(path).then(render, () => { /* the next event or resync reads again */ });
    try { await reading; } finally {
      reading = null;
      if (again && alive) { again = false; load(); }
    }
  }

  /**
   * Cards come and go; one already shown keeps its scroll. When one goes, the others move up under
   * the pointer, so their buttons arm again first: a double-click answers one request, not the next.
   */
  function render(list) {
    if (!alive) return;
    const items = Array.isArray(list) ? list : [];
    const ids = new Set(items.map((r) => r.id));
    const gone = [...cards.keys()].filter((id) => !ids.has(id));
    if (gone.length) for (const [id, shown] of cards) if (ids.has(id)) shown.rearm();
    for (const id of gone) { cards.get(id).destroy(); cards.delete(id); }
    for (const request of items) {
      const old = cards.get(request.id);
      // An amended request is drawn again, to be read to its end again.
      if (old && old.revision === (request.revision || 0)) continue;
      const shown = card(request);
      cards.set(request.id, shown);
      if (old) { old.el.replaceWith(shown.el); old.destroy(); } else el.append(shown.el);
    }
    el.hidden = cards.size === 0;
    if (onCount) onCount(cards.size);
  }

  function card(request) {
    const target = request.sandbox || {};
    const slug = target.slug;
    const options = Object.entries(request.options || {})
      .map(([key, value]) => (OPTION_LABELS[key] ? OPTION_LABELS[key](typeof value === 'string' ? shownText(value) : value) : null))
      .filter(Boolean);
    const asked = askedFor(request);
    const heading = `Your Superagent asks ${asked.heading}${asked.own ? '' : slug}`;
    // The text's last line: once it was on screen (not clipped by the text box, the list or the window), it was all read.
    // A request with no text (a start or a stop) has nothing to read.
    const end = asked.text ? h('span', { class: 'agent-request-end', 'aria-hidden': 'true' }) : null;
    const prompt = asked.text ? h('pre', { class: 'agent-request-prompt', tabindex: '0', 'aria-label': asked.text }, shownPrompt(request.prompt || ''), end) : null;
    const hint = h('div', { class: 'agent-request-hint', hidden: true }, `Scroll to the end of the ${{ Message: 'message to send it', Question: 'question to answer it', 'Hand-over': 'hand-over to start onboarding' }[asked.text] || 'prompt to create the task'}.`);
    // A production release takes the project's slug typed, as the CD page does.
    const typed = asked.typed ? h('input', { type: 'text', class: 'input', autocomplete: 'off', spellcheck: 'false', 'aria-label': `Type ${slug} to confirm`, onInput: () => update() }) : null;
    // A secret's value: masked, line breaks kept, sent once and cleared.
    // Masked as typed; where a browser cannot mask a text box, a password field (one line).
    const masks = typeof CSS !== 'undefined' && CSS.supports && CSS.supports('-webkit-text-security', 'disc');
    const fieldAttrs = { class: 'input agent-request-secret', autocomplete: 'new-password', autocapitalize: 'off', spellcheck: 'false', 'data-1p-ignore': '', 'data-lpignore': 'true', 'aria-label': `${request.title}’s value`, onInput: () => update() };
    const secretField = !asked.secret ? null : masks ? h('textarea', { ...fieldAttrs, rows: 3 }) : h('input', { ...fieldAttrs, type: 'password' });
    const create = h('button', { type: 'button', class: 'btn btn-sm btn-primary', disabled: true, onClick: () => respond(true) }, asked.button);
    const decline = h('button', { type: 'button', class: 'btn btn-sm', disabled: true, onClick: () => respond(false) }, asked.decline || 'Decline');
    let armed = false;
    let read = !end;
    let sending = false;
    // Answered: the card only waits to go; it takes no second click.
    let done = false;
    const update = () => {
      create.disabled = !armed || !read || sending || done || (typed !== null && typed.value.trim() !== slug)
        || (secretField !== null && secretField.value.length < 8);
      decline.disabled = !armed || sending || done;
      hint.hidden = read;
    };
    // The whole prompt was in view: its end was on screen. A hidden panel shows none of it.
    const seen = typeof IntersectionObserver === 'function'
      ? new IntersectionObserver((entries) => {
        if (!read && entries.some((entry) => entry.isIntersecting)) { read = true; update(); }
      })
      : null;
    if (seen && end) seen.observe(end);
    let timer = null;
    const arm = () => {
      clearTimeout(timer);
      armed = false;
      update();
      timer = setTimeout(() => { armed = true; if (!seen) read = true; update(); }, ARM_MS);
    };
    arm();

    async function respond(approve) {
      if (sending) return;
      sending = true;
      update();
      try {
        // The revision it showed: one the Superagent amended since is refused (409).
        const body = { approve, revision: request.revision || 0 };
        if (typed && approve) body.confirm = typed.value.trim();
        if (secretField && approve) body.value = secretField.value;
        const answer = await ctx.api.post(`${path}/${enc(request.id)}`, body);
        // Taken: the value leaves the page (kept while the server refuses it; review of slice 10a, M4).
        if (secretField) secretField.value = '';
        done = true;
        if (approve && answer && answer.task) {
          const to = `/s/${encodeURIComponent(answer.sandbox || slug)}/t/${answer.task.number}`;
          const said = asked.done ? `${asked.done} in ${answer.sandbox || slug}.` : `Created #${answer.task.number} in ${answer.sandbox || slug}.`;
          toast(said, { kind: 'ok', action: { label: 'Open', run: () => ctx.navigate(to) } });
        } else if (approve && answer && answer.staging) {
          // Staging was asked for the integration head; nothing started yet.
          const env = (request.options && request.options.environment) || 'staging';
          const wait = answer.staging.waiting || `the request is ${String(answer.staging.state).replace(/_/g, ' ')}`;
          toast(`Asked ${env} for the integration head in ${slug}. ${wait.replace(/\.$/, '')}.`, { kind: 'ok' });
        } else if (asked.answer) {
          toast(approve ? `${asked.done}.` : 'Answered no.', { kind: approve ? 'ok' : 'info' });
        } else if (approve && asked.done) {
          toast(`${asked.done} in ${slug}.`, { kind: 'ok' });
        } else if (!approve) {
          toast(`Declined: ${asked.declined}.`, { kind: 'info' });
        }
      } catch (err) {
        errorToast(err, approve ? `Couldn’t ${asked.failed} in ${slug}` : 'Couldn’t decline');
      } finally {
        sending = false;
        update();
        load();
      }
    }

    return {
      el: h('section', { class: 'agent-request banner banner-warn small', role: 'group', 'aria-label': heading },
        h('div', { class: 'agent-request-head' }, icon('spark', { size: 16 }),
          h('strong', null, `Your Superagent asks ${asked.heading}`, asked.own ? null : h('span', { class: 'agent-request-target' }, slug)),
          target.repository && !asked.own ? h('span', { class: 'muted' }, ` (${target.repository})`) : null),
        request.task ? h('div', { class: 'agent-request-title' }, `#${request.task.number} ${shownText(request.task.title || '')}`, h('span', { class: 'muted' }, ` · ${request.task.status}`)) : null,
        request.title ? h('div', { class: 'agent-request-title' }, shownText(request.title)) : null,
        prompt,
        options.length ? h('ul', { class: 'agent-request-options', 'aria-label': 'Start options' }, options.map((o) => h('li', null, o))) : null,
        hint,
        typed ? h('label', { class: 'field' }, h('span', { class: 'field-label' }, `Type “${slug}” to confirm`), typed) : null,
        request.replaces ? h('div', { class: 'agent-request-title' }, `Replaces the value of ${request.title}`) : null,
        secretField ? h('label', { class: 'field' }, h('span', { class: 'field-label' }, 'Value (hidden; never shown to your Superagent)'), secretField) : null,
        // A one-line field cannot take a key's line breaks (review of slice 10a, n1).
        secretField && secretField.tagName === 'INPUT' ? h('div', { class: 'agent-request-hint' }, 'This browser cannot hide a multi-line text: write a key’s line breaks as \\n.') : null,
        h('div', { class: 'agent-request-actions' }, create, decline)),
      rearm: arm,
      revision: request.revision || 0,
      destroy() {
        clearTimeout(timer);
        if (seen) seen.disconnect();
        this.el.remove();
      },
    };
  }

  const offs = [
    ctx.store.on('superagent-requests', (event) => { if (event && event.sandbox_id === sandbox.id) load(); }),
    ctx.store.on('resync', () => load()),
  ];
  load();

  return {
    el,
    destroy() {
      alive = false;
      for (const off of offs) if (typeof off === 'function') off();
      for (const shown of cards.values()) shown.destroy();
      cards.clear();
    },
  };
}
