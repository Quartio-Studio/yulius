// Center view of the selected task: step strip, native terminal and phone quick input. The
// new-task composer shown when no task is selected is in composer.js.

import { enc } from './api.js';
import { h, icon, iconButton, setChildren, errorToast, skeleton, statusMark, singleFlight, keepFocus } from './dom.js';
import { createTerminalView } from './terminal.js';
import { createWatchView } from './watchview.js';
import { taskInfo, isLive, allows, taskActions, otherOwner, endedMessage, agentOf, cliOf, limitCause, pausedLine, planGrowth, decidedLabel, resetAround, shellsLine, heldBy, preparedLine } from './status.js';
import { heldPromptCard } from './intake.js';
import { openTaskMenu, openSubscriptionMenu, continueTask, deliveryStrip } from './actions.js';
import { attachTerminalDrop, taskAttachments } from './filedrop.js';
import { relLong, dateTime, shortSha } from './format.js';
import { readJson, writeJson } from './store.js';
import { href } from './router.js';
import { aName, agentOfHarness } from './agents.js';
import { isPhone } from './theme.js';
import { handoffsPanel } from './handoffs.js';
import { createAttentionBar, withCode, fitNeedsYou } from './taskview/attention.js';
import { createQueueCard, RAN } from './taskview/queue.js';

const STEP_MARK = { done: '✓', in_progress: '▸', pending: '·', skipped: '–', blocked: '✕' };
const STEP_LABEL = { done: 'Done', in_progress: 'In progress', pending: 'To do', blocked: 'Blocked', skipped: 'Skipped' };
const STRIP_KEY = 'yulius.stepsOpen';
// Phone quick-input keys.
const QUICK_KEYS = [
  ['Esc', '\x1b'],
  ['Ctrl-C', '\x03'],
  ['Tab', '\t'],
  ['↑', '\x1b[A'],
  ['↓', '\x1b[B'],
  ['Enter', '\r'],
];

function readOnlyText(sandbox) {
  return sandbox && sandbox.access === 'read' ? 'Read-only (GitHub: read)' : 'Read-only';
}

/**
 * What a blank terminal means while the agent has not drawn anything yet (helpful
 * empty states instead of an empty black screen); null once it should show the session. `busy`
 * states shimmer like the composer's working state.
 */
function emptyTerminalMessage(task) {
  switch (task.status) {
    // What it waits for, when the server says.
    // A sentence of the server already says when it starts.
    case 'queued': return { title: 'Queued', text: !task.queue_reason ? 'The agent starts as soon as a session slot is free.' : /\.$/.test(task.queue_reason) ? task.queue_reason : `${task.queue_reason}. It starts by itself.`, busy: true };
    case 'starting': return { title: `Starting ${cliOf(task)}…`, text: 'The session appears here in a moment.', busy: true };
    case 'switching': return { title: 'Continuing…', text: 'The session picks up where it left off in a moment.', busy: true };
    case 'waiting_capacity': return task.waits_for_account
      ? { title: `Waiting for ${agentOf(task)}`, text: `${pausedLine(task)}. It starts by itself once an instance administrator connects one or signs one in again.` }
      : { title: 'Paused', text: `${pausedLine(task)}. It continues by itself.` };
    case 'running': return { title: `${cliOf(task)} is starting…`, text: 'The session appears here in a moment.', busy: true };
    case 'chained': {
      const after = task.after;
      if (after && after.blocked) return { title: 'Waiting for you', text: after.blocked };
      if (after && after.rule) return { title: 'Queued by a rule', text: `It starts by itself when ${after.rule}.` };
      return { title: after ? `Queued after #${after.number}` : 'Queued after another task', text: after ? `It starts by itself when #${after.number} is done.` : 'It starts by itself when that task is done.' };
    }
    case 'prepared': return { title: task.start_at ? 'Scheduled' : 'Prepared', text: preparedLine(task) };
    default: return null;
  }
}

/** Mount the task view for one task. Returns {el, key, update(task), destroy()}. */
export function mountTaskView(ctx, sandbox, task) {
  let current = task;
  let detail = null;
  // The limit the sandbox was at when the last run ended, as its record says.
  const lastLimitCause = () => {
    const runs = (detail && detail.attempts) || [];
    const last = runs.reduce((latest, run) => (!latest || run.seq > latest.seq ? run : latest), null);
    return last ? limitCause(last.exit_reason) : null;
  };
  let stripOpen = Boolean(readJson(STRIP_KEY, false));
  const destroyers = [];
  // Only the task's owner changes it: `owner()` names another owner, else null.
  const me = () => ctx.store.state.me?.user?.login;
  const owner = () => otherOwner(current, me());

  // ---- step strip
  const stripLabel = h('span', { class: 'step-label' });
  const progressFill = h('div', { class: 'step-progress-fill' });
  // The step in progress follows the finished share in the working colour.
  const progressActive = h('div', { class: 'step-progress-active', hidden: true });
  const progress = h('div', { class: 'step-progress', role: 'progressbar', 'aria-valuemin': 0, 'aria-valuemax': 100 }, progressFill, progressActive);
  // The session's state in words, coloured by tone; announced when it changes. The mode stays
  // beside it, in the strip's own colours; the subscription is not a property of the task
  // and shows only in Task details.
  const statusEl = h('span', { class: 'strip-status', role: 'status' });
  const extrasEl = h('span', { class: 'strip-extras' });
  // The pull request, its checks and the next delivery step, beside the state.
  const deliveryEl = h('span', { class: 'strip-delivery' });
  const toggleButton = h('button', { type: 'button', class: 'stepstrip-toggle', 'aria-expanded': String(stripOpen) }, icon('right', { size: 14 }), stripLabel);
  const kebab = iconButton('more', 'Task actions', () => openTaskMenu(ctx, kebab, current), { 'aria-haspopup': 'menu' });
  const stepList = h('div', { class: 'steplist', hidden: !stripOpen });
  const stripMain = h('div', { class: 'stepstrip-main' }, toggleButton, progress, statusEl, extrasEl, deliveryEl, kebab);
  const strip = h('div', { class: ['stepstrip', stripOpen && 'open'] }, stripMain, stepList);
  /**
   * The strip never passes its edge: parts give way whole, lowest priority first. The chain
   * chips (the last first), Auto or Goal, then Supertask go while the state keeps its words; then
   * the state's words shrink, then the bar and the pull request chip go. The label, the
   * state's icon and Task actions stay. Runs after every paint of the strip, when it resizes and
   * when a web font finishes loading.
   */
  function fitStrip() {
    for (const el of stripMain.querySelectorAll('.strip-gone')) el.classList.remove('strip-gone');
    const over = () => stripMain.scrollWidth > stripMain.clientWidth;
    const give = (el) => {
      // The keyboard on a part that goes stays in the strip, on its label.
      if (el.contains(document.activeElement)) toggleButton.focus({ preventScroll: true });
      el.classList.add('strip-gone');
    };
    stripMain.classList.add('strip-fitting');
    const chips = [...extrasEl.children].reverse();
    for (const chip of chips) { if (!over()) break; give(chip); }
    extrasEl.classList.toggle('strip-gone', chips.length > 0 && chips.every((chip) => chip.classList.contains('strip-gone')));
    stripMain.classList.remove('strip-fitting');
    for (const part of [progress, deliveryEl]) { if (!over()) break; give(part); }
  }
  const stripSize = new ResizeObserver(() => fitStrip());
  stripSize.observe(stripMain);
  // A web font that lands later changes the parts' widths, not the row's.
  document.fonts.addEventListener('loadingdone', fitStrip);
  destroyers.push(() => { stripSize.disconnect(); document.fonts.removeEventListener('loadingdone', fitStrip); });
  toggleButton.addEventListener('click', () => {
    stripOpen = !stripOpen;
    writeJson(STRIP_KEY, stripOpen);
    strip.classList.toggle('open', stripOpen);
    stepList.hidden = !stripOpen;
    toggleButton.setAttribute('aria-expanded', String(stripOpen));
    if (stripOpen) renderStepList();
    terminal.refit();
  });

  // ---- terminal, or the live transcript of someone else's task: the owner's terminal
  // is drawn for the owner's window, so a watcher reads the session as the Sessions view prints it.
  // `terminal` stays a terminal's interface: while watching, one that sends nothing.
  const makeTerminal = () => {
    // Ordinary owner typing into a parked terminal wakes it through the supervisor and replays
    // the buffered keys once running. Never wakes operator-stopped or crashed
    // tasks or non-owners.
    let parkedHeld = [];
    let resumingParked = false;
    const PARKED_HELD_MAX = 65536;
    const heldText = () => parkedHeld.join('');
    const bufferParkedInput = (data) => {
      // Ignore bare interrupts/escape/navigation sequences; bracketed paste (\x1b[200~) counts as typing.
      const unbracketed = data.replace(/\x1b\[200~/g, '').replace(/\x1b\[201~/g, '');
      if (!unbracketed || /^[\x03\x04\x1b]+$/.test(unbracketed) || unbracketed.startsWith('\x1b')) return false;
      const keys = data.replace(/[\x03\x04]/g, '');
      if (keys) parkedHeld.push(keys);
      while (parkedHeld.length > 1 && heldText().length > PARKED_HELD_MAX) parkedHeld.shift();
      return true;
    };
    let view = null;
    view = createTerminalView({
      transport: ctx.transport,
      path: `/api/tasks/${enc(task.id)}/terminal`,
      onLink: (uri, event) => ctx.openLink(uri, event),
      // Without write access to the sandbox that is the reason; someone else's task is watched as
      // its transcript, never in a terminal.
      readOnlyLabel: () => readOnlyText(ctx.store.sandboxById(sandbox.id) || sandbox),
      // The limit the sandbox was at: from the exit, else from the last run's record (a reload).
      exitMessage: (exit) => endedMessage(exit.status || current.status, exit.cause || lastLimitCause(), current.harness),
      emptyMessage: () => emptyTerminalMessage(current),
      // Claude Code shows a session only from its last compaction: past the terminal's top, the
      // whole session is offered.
      // A task that never started has no session to show.
      topOffer: { label: 'Earlier messages: show the whole session', open: () => openHistory(), when: () => !(detail && detail.started === false) },
      onExitedInput: (data, exit) => {
        if (current.status !== 'parked' || (exit.status && exit.status !== 'parked')) return false;
        if (!allows((ctx.store.sandboxById(sandbox.id) || sandbox).access, 'write') || owner() || current.archived) return false;
        if (!bufferParkedInput(data)) return false;
        if (!resumingParked) {
          resumingParked = true;
          continueTask(ctx, current).then((updated) => {
            if (!updated) { resumingParked = false; parkedHeld = []; }
          });
        }
        return true;
      },
      onPendingInput: (data) => {
        // Keep buffering while `continueTask` transitions `parked -> starting/queued -> running`
        // until WS `onState({ status: 'running' })` flushes `parkedHeld` atomically (preserving
        // FIFO order even if SSE `task.updated` arrives before WS `state`).
        if (!resumingParked) return false;
        if (!['parked', 'starting', 'queued', 'running'].includes(current.status)) {
          resumingParked = false;
          parkedHeld = [];
          return false;
        }
        bufferParkedInput(data);
        return true;
      },
      onState: (next) => {
        if (next.status === 'running' && (resumingParked || parkedHeld.length)) {
          resumingParked = false;
          const queued = heldText();
          parkedHeld = [];
          if (queued) queueMicrotask(() => { if (alive && view && view.sendKeys) view.sendKeys(queued); });
        } else if (next.status && !['parked', 'starting', 'queued', 'running'].includes(next.status)) {
          resumingParked = false;
          parkedHeld = [];
        }
      },
      exitActions: (exit) => {
        const message = endedMessage(exit.status || current.status, exit.cause || lastLimitCause(), current.harness);
        const actions = [];
        // Administrators go to the Subscriptions page, where a subscription signs in again; everyone
        // else sees the subscriptions' state in the Status panel.
        if (message.accounts) actions.push({ label: 'Check subscriptions', run: () => (ctx.isInstanceAdmin() ? ctx.navigate('/admin/accounts') : ctx.openStatus && ctx.openStatus()) });
        // The exit can arrive before the task's new status: write access is enough, but an archived
        // task is restored first, as in its menu (taskActions).
        if (allows(sandbox.access, 'write') && !owner() && !current.archived) {
          // A parked task resumes in its session.
          actions.push({ label: message.retry ? 'Try again' : message.resume ? 'Resume' : 'Continue', run: () => continueTask(ctx, current) });
        }
        return actions;
      },
      // Paths of files in the task's worktree open in the Editor. The files API needs
      // write access, as the editor does.
      fileLinks: allows(sandbox.access, 'write') ? {
        list: (dir) => ctx.api.get(`/api/sandboxes/${enc(sandbox.id)}/files?root=${encodeURIComponent(`task:${task.id}`)}&path=${encodeURIComponent(dir)}`).then((listing) => listing.entries || []),
        roots: () => (detail && detail.worktree ? [detail.worktree] : []),
        open: (file) => ctx.openFile && ctx.openFile(sandbox, { root: `task:${task.id}`, ...file }),
      } : null,
    });
    // Files dropped (or an image pasted) here reach the agent by path, as in a local terminal;
    // a Codex task's is Codex.
    attachTerminalDrop(ctx, view, { label: `Drop to send to ${agentOf(task)}`, upload: taskAttachments(ctx, task.id) });
    return view;
  };
  const makeWatch = () => createWatchView(ctx, {
    taskId: task.id,
    task: () => current,
    owner,
    emptyMessage: emptyTerminalMessage,
    sessionPath: (docId) => `/s/${encodeURIComponent((ctx.store.sandboxById(sandbox.id) || sandbox).slug)}/sessions/${encodeURIComponent(docId)}`,
  });
  const watchingTerminal = (view) => ({
    el: view.el, term: null, socket: { status: 'closed' }, canWrite: false, ready: true,
    start() { view.start(); }, focus() { view.focus(); }, answerHere() { view.focus(); }, sendKeys: () => false,
    reconnect() {}, refit() {}, refreshEmpty() {}, refreshBanner() {}, destroy() { view.destroy(); },
  });
  let watch = owner() ? makeWatch() : null;
  let terminal = watch ? watchingTerminal(watch) : makeTerminal();
  let started = false;
  /** Control passed: a watcher gets the transcript, the owner the terminal. */
  function placeScreen() {
    if (Boolean(owner()) === Boolean(watch)) return;
    const previous = terminal;
    // The keyboard in the screen that goes moves to the one that comes (not to the page).
    const focused = previous.el.contains(document.activeElement) || Boolean(history && history.el.contains(document.activeElement));
    dropHistory();
    watch = owner() ? makeWatch() : null;
    terminal = watch ? watchingTerminal(watch) : makeTerminal();
    previous.el.replaceWith(terminal.el);
    previous.destroy();
    termArea.classList.toggle('watching', Boolean(watch));
    if (started) {
      terminal.start();
      if (focused || (!watch && !isPhone())) terminal.focus();
    }
  }

  // ---- the whole session: Claude Code shows a session only from its last compaction,
  // so a wheel turn that reaches the terminal's top offers (terminal-core.js) the session's
  // transcript from its first line, in the terminal's place. The terminal stays connected
  // underneath, hidden, until the person comes back to it.
  let history = null;
  function openHistory() {
    if (watch || history) return;
    history = createWatchView(ctx, {
      taskId: task.id,
      task: () => current,
      owner,
      emptyMessage: emptyTerminalMessage,
      sessionPath: (docId) => `/s/${encodeURIComponent((ctx.store.sandboxById(sandbox.id) || sandbox).slug)}/sessions/${encodeURIComponent(docId)}`,
      whole: true,
      onBack: () => closeHistory(true),
    });
    terminal.el.hidden = true;
    terminal.el.after(history.el);
    history.start();
    history.focus();
  }
  /** Removes the History view; true when there was one. */
  function dropHistory() {
    if (!history) return false;
    const view = history;
    history = null;
    view.el.remove();
    view.destroy();
    return true;
  }
  function closeHistory(focus) {
    if (!dropHistory()) return;
    terminal.el.hidden = false;
    terminal.refit();
    if (focus) terminal.focus();
  }

  // ---- phone quick input
  const quickInput = h('input', { class: 'input', type: 'text', placeholder: 'Message the agent…', autocomplete: 'off', autocapitalize: 'off', enterkeyhint: 'send', 'aria-label': 'Quick input' });
  // Types text into the session and submits it separately, so TUIs treat it as typed input, not a
  // pasted newline. False when the terminal refused it (it says why: read-only, not connected).
  const typeAndSubmit = (text) => {
    if (!terminal.sendKeys(text)) return false;
    setTimeout(() => terminal.sendKeys('\r'), 60);
    return true;
  };
  const sendQuick = async () => {
    const text = quickInput.value;
    if (current.status === 'parked' && !owner() && allows((ctx.store.sandboxById(sandbox.id) || sandbox).access, 'write') && !current.archived) {
      const updated = await continueTask(ctx, current, text.trim() || null);
      if (updated && alive) quickInput.value = '';
      return;
    }
    if (!text) { terminal.sendKeys('\r'); return; }
    if (typeAndSubmit(text)) quickInput.value = '';
  };
  quickInput.addEventListener('keydown', (event) => { if (event.key === 'Enter') { event.preventDefault(); sendQuick(); } });
  const quickbar = h('div', { class: 'quickbar' },
    h('div', { class: 'quickbar-input' }, quickInput, h('button', { type: 'button', class: 'btn btn-primary', onClick: sendQuick }, 'Send')),
    h('div', { class: 'quickbar-keys', role: 'group', 'aria-label': 'Keys' }, QUICK_KEYS.map(([label, seq]) => h('button', { type: 'button', class: 'btn', onClick: () => terminal.sendKeys(seq), 'aria-label': `Send ${label}` }, label))));

  // What the attention bar and the queue card read of this view: the task as it is now, its
  // details, the screen in front, whether the view is still shown.
  const view = {
    get task() { return current; },
    get detail() { return detail; },
    set detail(next) { detail = next; },
    get terminal() { return terminal; },
    get alive() { return alive; },
    get reads() { return reads; },
    owner, me, closeHistory, quickInput, typeAndSubmit, destroyers,
  };
  const { el: attention, render: renderAttention } = createAttentionBar(ctx, sandbox, view);
  // A browser request changes the bar and the state in the strip ("Needs you in the browser").
  destroyers.push(ctx.store.on('browser-action', (event) => { if (event.sandbox_id === sandbox.id) renderStrip(); }));
  // So does its pull request ("Done · PR #…"), read on its own and often after this view.
  destroyers.push(ctx.store.on('pulls', (sandboxId) => { if (sandboxId === sandbox.id) renderStrip(); }));

  // The view's heading for screen readers and the page title (the strip shows it visually).
  const heading = h('h1', { class: 'sr-only' }, `#${task.number} ${task.title || ''}`);
  // A prompt typed into the session that Yulius held before it reached the agent:
  // the choices float over the terminal, which keeps its size.
  const held = h('div', { class: 'held-slot', hidden: true });
  let heldKey = '';
  function renderHeld() {
    const prompt = current.held_prompt;
    const key = prompt ? `${prompt.id}:${current.status}:${detail ? (detail.steps_list || []).map((s) => s.status).join() : ''}` : '';
    if (key === heldKey) return;
    heldKey = key;
    held.hidden = !prompt;
    setChildren(held, prompt ? heldPromptCard(ctx, sandbox, current, prompt, detail) : null);
  }

  const { el: queueSlot, render: renderQueue, open: queueOpen } = createQueueCard(ctx, sandbox, view);

  // Watching, the control card sits above the transcript in the flow.
  // Where it was handed off from, and its own handoffs.
  const handoffs = handoffsPanel(ctx, () => current, () => Boolean(current.owner && current.owner.login === me()));
  destroyers.push(handoffs.destroy);
  const termArea = h('div', { class: ['taskview-term', watch && 'watching'] }, terminal.el, attention, held, handoffs.el, queueSlot);
  // The terminal's corner notices start below the attention bar, however tall it is.
  const attentionSize = new ResizeObserver(() => {
    termArea.style.setProperty('--attention-h', `${attention.offsetHeight}px`);
    fitNeedsYou(attention);
  });
  attentionSize.observe(attention);
  destroyers.push(() => attentionSize.disconnect());
  // The way on past the terminal's top (terminal-core.js) sits below the cards floating over it,
  // however tall they are.
  let overlayBottom = null;
  const overlays = new ResizeObserver(() => {
    const bottom = [attention, held].reduce((most, card) => (card.hidden ? most : Math.max(most, card.offsetTop + card.offsetHeight)), 0);
    if (bottom === overlayBottom) return;
    overlayBottom = bottom;
    termArea.style.setProperty('--term-overlay-bottom', `${bottom}px`);
  });
  overlays.observe(attention);
  overlays.observe(held);
  destroyers.push(() => overlays.disconnect());
  const el = h('div', { class: 'taskview' }, heading, strip, termArea, quickbar);

  function renderStrip() {
    renderAttention();
    quickbar.hidden = Boolean(owner());
    renderHeld();
    renderQueue();
    const steps = current.steps || { done: 0, total: 0, current: null };
    // The session's state as the sidebar says it (pull request, browser request, usage limit).
    const info = taskInfo(current, ctx.store.state.actionRequests, ctx.store.pullForStatus(current));
    const total = steps.total || 0;
    const done = steps.done || 0;
    let n = total ? Math.min(total, done + (steps.current ? 1 : 0)) : 0;
    if (detail && Array.isArray(detail.steps_list)) {
      const ordered = [...detail.steps_list].sort((a, b) => a.ordinal - b.ordinal);
      const index = ordered.findIndex((s) => s.status === 'in_progress');
      // On a parked task the list can observe completion while detail still has the old active step.
      if (index >= 0) {
        const matchesActive = steps.current && ordered[index].title.toLowerCase() === steps.current.toLowerCase();
        if (current.status !== 'parked' || (index < total && matchesActive)) n = index + 1;
      }
    }
    // A plan that grew since its first step was finished says what it had then: the
    // server sends `first_total` only for such a plan.
    const first = planGrowth(steps);
    setChildren(stripLabel,
      h('span', { class: 'step-task', title: current.title }, h('span', { class: 'step-task-num' }, `#${current.number}`), h('span', { class: 'sr-only' }, ' '), current.title),
      total
        ? [h('span', { class: 'step-count' }, `Step ${n || done}/${total}`, first ? h('span', { class: 'step-first', title: first.title }, ` · ${first.text}`) : null, decidedLabel(steps) ? h('span', { class: 'step-first', title: 'Blocked steps a person decided to leave undone: still open, nobody is asked again.' }, ` · ${decidedLabel(steps)}`) : null), h('span', { class: 'step-current' }, steps.current ? `· ${steps.current}` : done === total ? '· All steps done' : '')]
        : h('span', { class: 'step-current muted' }, 'No plan steps yet'));
    // The server weighs steps by their declared effort; older servers send no percent.
    const pct = !total ? 0 : Number.isFinite(steps.percent) ? steps.percent : Math.floor((done / total) * 100);
    // Older servers send no in-progress share: no second segment.
    const active = !total || !Number.isFinite(steps.active_percent) ? 0 : Math.max(0, Math.min(100 - pct, steps.active_percent));
    progressFill.style.width = `${pct}%`;
    progressActive.style.width = `${active}%`;
    progressActive.hidden = !active;
    progress.setAttribute('aria-valuenow', String(pct));
    progress.setAttribute('aria-label', `${done} of ${total} steps done, ${pct}% of the plan${active ? `, ${active}% in progress` : ''}`);
    progress.hidden = !total;
    statusEl.dataset.tone = info.tone;
    // Waiting for an account of its agent to be connected has no reset to wait for.
    const reset = current.status !== 'waiting_capacity' ? '' : current.waits_for_account ? `waits for ${aName(agentOfHarness(current.harness))} account` : resetAround(current.resumes_at);
    const notice = info.group === 'needs' ? current.needs_you_notice : null;
    const needsBrief = notice && !info.needsYou ? (notice.happened || notice.action) : null;
    statusEl.title = [info.label, reset, notice && notice.happened, notice && notice.action, info.detail].filter(Boolean).join(' · ');
    setChildren(statusEl,
      statusMark(info),
      h('span', { class: 'strip-state' }, info.label, reset ? h('span', { class: 'strip-reset' }, ` · ${reset}`) : null,
        needsBrief ? h('span', { class: 'strip-reset strip-needs-reason' }, ` · ${needsBrief.replaceAll('`', '')}`) : null,
        info.shells ? h('span', { class: 'strip-reset' }, ` · ${shellsLine(info.shells, info.shellsSince)}`) : null,
        current.staging_outcome ? h('span', { class: 'strip-reset', title: current.staging_outcome }, ` · ${current.staging_outcome}`) : null,
        // A hold's label names it already; its sentence is on the bar below.
        current.status === 'queued' && current.queue_reason && !heldBy(current).length ? h('span', { class: 'strip-reset' }, ` · ${current.queue_reason}`) : null));
    // The chain shows on both tasks: what this task runs after, what runs after it.
    const slug = encodeURIComponent((ctx.store.sandboxById(sandbox.id) || sandbox).slug);
    const chainLink = (link, text, title) => (link.task_id
      ? h('a', { class: 'chip strip-extra chain-chip', href: href(`/s/${slug}/t/${link.number}`), dataset: { route: `/s/${slug}/t/${link.number}` }, title }, icon('branch', { size: 12 }), text)
      : h('span', { class: 'chip strip-extra chain-chip', title }, icon('branch', { size: 12 }), text));
    const after = current.after ? (current.after.rule
      ? chainLink(current.after, `When ${current.after.rule}`, `Starts by itself when ${current.after.rule}`)
      : chainLink(current.after, `After #${current.after.number}`, current.after.title ? `Runs after #${current.after.number} ${current.after.title}` : `#${current.after.number} was deleted`)) : null;
    const next = (current.next || []).map((link) => chainLink(link, `Then #${link.number}`, `#${link.number} ${link.title || ''} runs after this task`));
    // A fork shows on both tasks too: where it came from, and its forks.
    const origin = current.forked_from;
    const forkedFrom = origin ? chainLink(origin, `Fork of #${origin.number}`, `Continues #${origin.number} ${origin.title} from commit ${shortSha(origin.commit)}${origin.task_id ? '' : ' (deleted since)'}`) : null;
    const forks = (current.forks || []).map((link) => chainLink(link, `Forked: #${link.number}`, `#${link.number} ${link.title} continues this conversation from commit ${shortSha(link.commit)}`));
    // How the task runs: "Auto → Goal · Feature" when Auto chose it, else Goal.
    const auto = autoChoiceLabel(current);
    const supertask = current.supertask
      ? h('span', { class: 'chip strip-extra supertask-chip', title: 'A supertask: it runs alone in its project, the other tasks wait for it' }, icon('shield', { size: 12 }), 'Supertask')
      : null;
    // The subscription it runs on, a button to run it on another.
    const known = ctx.store.sandboxById(sandbox.id) || sandbox;
    const movable = taskActions(current, known.access, ctx.store.pullsOf(current.sandbox_id).get(current.id), ctx.store.state.me?.user?.login).move;
    const live = current.status === 'running' || current.status === 'waiting_capacity';
    const runsOn = current.account_label || (live ? 'No subscription' : null);
    const accountText = runsOn || 'Continue on…';
    const accountTitle = runsOn && current.account_label ? `Runs on ${current.account_label}` : live ? 'Not on a subscription right now' : 'Continue it on a subscription you choose';
    const account = movable
      ? h('button', { type: 'button', class: 'chip strip-extra account-chip', 'aria-haspopup': 'menu', title: `${accountTitle}: choose another`, onClick: (event) => openSubscriptionMenu(ctx, event.currentTarget, { ...current, model: taskModel() }) }, icon('key', { size: 12 }), accountText)
      : runsOn ? h('span', { class: 'chip strip-extra account-chip', title: accountTitle }, icon('key', { size: 12 }), runsOn) : null;
    setChildren(extrasEl,
      supertask,
      auto ? h('span', { class: 'chip strip-extra auto-chip', title: auto.title }, icon('zap', { size: 12 }), auto.text)
        : current.mode === 'goal' ? h('span', { class: 'chip strip-extra', title: 'Runs as a goal (/goal): the agent keeps working until it is met' }, 'Goal') : null,
      after,
      next,
      forkedFrom,
      forks,
      // Last, so it gives way first: Task details and the Tasks list name it too.
      account);
    fitStrip();
  }

  function renderStepList() {
    if (!stripOpen) return;
    if (!detail) { setChildren(stepList, skeleton('Loading steps…', 3)); return; }
    const steps = Array.isArray(detail.steps_list) ? [...detail.steps_list].sort((a, b) => a.ordinal - b.ordinal) : [];
    const waitHistory = Array.isArray(detail.wait_history) ? detail.wait_history : [];
    const historyEl = waitHistory.length
      ? h('div', { class: 'steplist-history', role: 'region', 'aria-label': 'Needs you history' },
        h('div', { class: 'steplist-history-title muted xs' }, 'Needs you history'),
        h('ul', { class: 'steplist-history-list' }, waitHistory.map((entry) => h('li', { class: ['steplist-history-item', entry.resolved_at && 'resolved'] },
          h('span', { class: 'steplist-history-meta muted xs', title: dateTime(entry.at) },
            `${entry.source} · ${relLong(entry.at)}`,
            entry.resolved_at ? ` · resolved ${relLong(entry.resolved_at)}` : ' · open'),
          h('div', { class: 'steplist-history-body small' }, withCode(entry.happened), entry.action ? [' ', h('span', { class: 'muted' }, `To do: ${entry.action.replaceAll('`', '')}`)] : null)))))
      : null;
    if (steps.length === 0) {
      setChildren(stepList,
        h('div', { class: 'muted small steplist-note' }, 'The agent has not written a plan yet. Steps appear here as soon as the task spec has a Plan checklist.'),
        historyEl);
      return;
    }
    setChildren(stepList,
      steps.map((step) => h('div', { class: ['step-item', `st-${step.status}`] },
        h('span', { class: 'step-mark', role: 'img', 'aria-label': step.decided ? 'Blocked, left undone by a decision' : STEP_LABEL[step.status] || step.status, title: step.decided ? 'A person decided to leave this step undone: nobody is asked again.' : null }, STEP_MARK[step.status] || '·'),
        h('span', { class: 'step-title' }, step.title),
        h('span', { class: 'step-audit', title: dateTime(step.updated_at) }, [step.updated_by, step.updated_at ? relLong(step.updated_at) : null].filter(Boolean).join(' · ')),
        step.note ? h('span', { class: 'step-note' }, step.note) : null)),
      detail.spec_path ? h('div', { class: 'muted xs steplist-spec' }, 'Spec: ', h('code', null, detail.spec_path)) : null,
      historyEl);
  }

  let alive = true;
  const reads = new AbortController(); // leaving the task cancels its reads in flight
  // Reads overlap (every status change reads again): an answer older than one already applied is
  // dropped, and only the latest read's answer sets the summary, so an older answer landing last
  // never brings back an older status. A newer read that fails leaves an older answer's details
  // standing. A change heard of while a read was out (an event, the answer to an
  // action) may be newer than the read's answer: the server answered, then the change arrived first,
  // both dated the same second. Every change carries each summary key the view shows, so that
  // answer leaves the summary as the change set it.
  let detailRead = 0;
  let appliedRead = 0;
  let changesHeard = 0;
  // The model the task asks for, known from its details (the summary carries none): which
  // subscriptions can take it depends on it.
  const taskModel = () => (detail && detail.id === current.id && detail.model) || null;
  async function loadDetail() {
    const read = ++detailRead;
    const heardBefore = changesHeard;
    const publishParked = ctx.store.beginParkedDetail(current);
    try {
      const fresh = await ctx.api.get(`/api/tasks/${enc(current.id)}`, { signal: reads.signal });
      if (!alive || read < appliedRead) return; // the view was left, or a newer answer was applied
      appliedRead = read;
      detail = fresh;
      if (detail && detail.id === current.id) {
        const unchanged = read === detailRead && changesHeard === heardBefore;
        const summary = unchanged ? { ...current, ...pickSummary(detail) } : current;
        current = publishParked(detail, summary);
        heldKey = '';
        renderStrip();
        // The end banner may name the limit the last run met, known only from here.
        terminal.refreshBanner();
      }
    } catch (error) {
      if (alive && read === detailRead && error.status !== 404) errorToast(error, 'Couldn’t load task details');
    } finally {
      publishParked.release();
    }
    if (alive) renderStepList();
  }

  let delivery = null;
  const renderDelivery = () => {
    keepFocus(deliveryEl, () => setChildren(deliveryEl, deliveryStrip(ctx, current, delivery, { canAct: allows(sandbox.access, 'write'), reload: loadDelivery })));
    fitStrip();
  };
  // Optional: the strip works without it (no GitHub, no branch yet), so a failed read stays quiet.
  const loadDelivery = singleFlight(async () => {
    try {
      const fresh = await ctx.api.get(`/api/tasks/${enc(current.id)}/delivery`, { signal: reads.signal });
      if (!alive) return;
      delivery = fresh;
    } catch {
      delivery = null;
    }
    if (alive) renderDelivery();
  });

  destroyers.push(ctx.store.on('steps', (taskId) => { if (taskId === current.id) loadDetail(); }));
  destroyers.push(ctx.store.on('resync', () => { loadDetail(); loadDelivery(); }));

  renderStrip();
  loadDetail();
  loadDelivery();

  return {
    el,
    key: `task:${task.id}`,
    start() {
      started = true;
      terminal.start();
      // Focus lands in the terminal as soon as it shows (the keyboard is the agent's).
      if (!isPhone()) terminal.focus();
    },
    update(next) {
      changesHeard += 1;
      const wasLive = isLive(current.status);
      const previousStatus = current.status;
      const previousUpdate = current.updated_at;
      const previousOwner = owner();
      current = { ...current, ...next, account_id: next.account_id, needs_you_notice: next.needs_you_notice, staging_wait: next.staging_wait, staging_outcome: next.staging_outcome,
        parked_needs_you: next.parked_needs_you, parked_pr: next.parked_pr, forked_from: next.forked_from, forks: next.forks,
        candidate_pending: next.candidate_pending };
      // Whether the task started is the detail's: a status with a run means it has, and any status
      // change reads the detail again (a start that found no capacity has not). A message someone
      // else queued changes the request: read it again too.
      if (detail && RAN.has(current.status)) detail = { ...detail, started: true };
      if (current.status !== previousStatus || (queueOpen() && current.updated_at !== previousUpdate)) loadDetail();
      renderStrip();
      if (current.status !== previousStatus) {
        terminal.refreshEmpty();
        terminal.refreshBanner(current.status);
      }
      if (watch) watch.update();
      if (history) history.update();
      if (current.status !== previousStatus) loadDelivery(); // a finished task may now be ready for a pull request
      else renderDelivery();
      // A continued task gets a new attempt: reconnect if the socket had ended.
      if (!wasLive && isLive(current.status) && terminal.socket.status !== 'open') terminal.reconnect();
      // Control passed: the screen changes between the terminal and the transcript, or
      // the terminal asks again whether this viewer may type.
      if (owner() !== previousOwner) {
        if (Boolean(owner()) !== Boolean(watch)) placeScreen();
        else terminal.reconnect();
      }
      // The user left the agent session (e.g. /exit): back to the task list.
      if (wasLive && current.status === 'closed' && ctx.onTaskClosed) ctx.onTaskClosed(current);
    },
    get task() { return current; },
    get detail() { return detail; },
    destroy() {
      alive = false;
      reads.abort();
      destroyers.forEach((off) => off());
      dropHistory();
      terminal.destroy();
    },
  };
}

function pickSummary(detail) {
  const keys = ['status', 'activity', 'title', 'steps', 'account_label', 'account_email', 'harness', 'branch', 'updated_at', 'archived', 'mode', 'after', 'next', 'held_prompt', 'auto', 'owner', 'control_request', 'control_from'];
  // The server omits the subscription ID when a task is no longer attached.
  // Fork links too, absent when empty, so a deleted fork or source leaves no stale chip.
  const out = { account_id: detail.account_id, staging_wait: detail.staging_wait, staging_outcome: detail.staging_outcome,
    forked_from: detail.forked_from, forks: detail.forks, candidate_pending: detail.candidate_pending };
  for (const key of keys) if (key in detail) out[key] = detail[key];
  return out;
}

/** "Auto → Goal · Feature" for a task whose mode or workflow Auto chose, with its why. */
export function autoChoiceLabel(task) {
  const auto = task && task.auto;
  if (!auto) return null;
  const mode = task.mode === 'prompt' ? 'Prompt' : 'Goal';
  const workflow = auto.workflow_name || 'No workflow';
  const why = (by) => (by === 'jev' ? 'chosen by Jev' : by === 'default' ? 'the default (Jev was unsure or is not set up)' : 'picked when it was created');
  return {
    text: `Auto → ${mode} · ${workflow}`,
    title: `Mode: ${mode}, ${why(auto.mode)}. Workflow: ${workflow}, ${why(auto.workflow)}.`,
  };
}
