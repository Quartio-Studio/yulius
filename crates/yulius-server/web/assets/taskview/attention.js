// The task view's attention bar: what the agent needs from the person, with the way to do it.

import { append, h, icon, toast } from '../dom.js';
import { waitingStartChip } from '../startchoice.js';
import { taskInfo, allows, taskActions, pauseLine, heldBy, supertaskLine, preparedLine } from '../status.js';
import { continueTask, startNow, stopTask, resumeTask, requestControl, takeControl, answerNeedsYou, withdrawNeedsYou, dropControlRequest, handOverTask, takeBackTask, rescheduleTask } from '../actions.js';
import { relLong, dateTime } from '../format.js';
import { isPhone } from '../theme.js';

/** Text with its `backticked` parts as code: commands and names stand out from the words. An
 * unpaired backtick stays a backtick. */
export function withCode(text) {
  const parts = text.split('`');
  if (parts.length % 2 === 0) parts.splice(-2, 2, `${parts.at(-2)}\`${parts.at(-1)}`);
  return parts.map((part, i) => (i % 2 ? part && h('code', null, part) : part)).filter(Boolean);
}

/**
 * An agent's request to a person (`needs_you`, SPEC-327): a heading, then What happened, Problem
 * and To do (Decide for a decision) as a labelled list, each part only when given, the to-do last.
 */
function needsYouText(asked) {
  const parts = [
    ['What happened', asked.happened],
    ['Problem', asked.problem],
    [asked.decision ? 'Decide' : 'To do', asked.action],
  ].filter(([, text]) => text);
  const when = asked.at ? relLong(asked.at) : '';
  // The list scrolls when long (a phone), its to-do held in view at its foot (`fitNeedsYou`).
  return h('div', { class: 'attention-text needs-you-text' },
    h('div', { class: 'needs-you-title' },
      h('strong', { class: 'needs-you-head' }, asked.decision ? 'Needs your decision' : 'Needs you'),
      when ? h('span', { class: 'needs-you-time muted xs', title: dateTime(asked.at) }, ` · ${when}`) : null),
    h('dl', { class: 'needs-you-parts' }, parts.map(([label, text], i) =>
      h('div', { class: i === parts.length - 1 ? 'needs-you-todo' : null }, h('dt', null, label), h('dd', null, withCode(text))))));
}

/** Where a request or a flag's reason is answered: a page of this Yulius opens in place. */
function openLink(link, label = 'Open') {
  const local = typeof link === 'string' && link.startsWith(location.origin);
  let route = null;
  if (local) {
    try {
      const parsed = new URL(link);
      route = `${parsed.pathname}${parsed.search}`;
    } catch { route = null; }
  }
  return h('a', { class: 'btn btn-sm', href: link, target: local ? null : '_blank', rel: 'noopener', dataset: route ? { route } : null }, label);
}

/** Whether `link` points to a different page than the task page currently shown. */
function isExternalTarget(link, sandbox, task) {
  if (!link) return false;
  const selfPath = `/s/${encodeURIComponent(sandbox.slug)}/t/${task.number}`;
  try {
    const parsed = new URL(link, location.origin);
    return parsed.origin !== location.origin || parsed.pathname !== selfPath || Boolean(parsed.search);
  } catch {
    return true;
  }
}

/** Words as a sentence of their own: a full stop unless they end one themselves. */
function sentence(text) {
  return /[.!?…:]$/.test(text) ? text : `${text}.`;
}

/** A request's list that scrolls takes the keyboard, so what scrolls is read without a pointer. */
export function fitNeedsYou(bar) {
  const list = bar.querySelector('.needs-you-parts');
  if (!list) return;
  if (list.scrollHeight > list.clientHeight) list.tabIndex = 0;
  else if (list !== document.activeElement) list.removeAttribute('tabindex');
}

/** The attention bar of a task view; `view` is its state (taskview.js). Returns {el, render()}. */
export function createAttentionBar(ctx, sandbox, view) {
  const { owner, me, closeHistory, quickInput, typeAndSubmit, destroyers } = view;
  // ---- attention bar (UX-03): what the agent needs from the user, with the way to do it. It
  // floats over the top of the terminal: coming and going with every turn, it must not resize
  // the terminal (each resize makes Claude Code redraw its whole screen, F 2026-10-09).
  // It takes the keyboard (tabindex -1) only from a reply field closed under someone typing.
  const attention = h('div', { class: 'attention-bar', role: 'status', tabindex: -1, hidden: true });
  // Where the user answers the agent: its terminal (the quick input on phones), which says that
  // it took the keyboard, as Claude Code's own cursor shows nothing of it (SPEC-472).
  // The whole session (SPEC-326) gives the terminal back first: the answer goes there.
  const focusReply = () => {
    closeHistory(false);
    if (isPhone()) quickInput.focus();
    else view.terminal.answerHere();
  };
  // Reply when the question is in the terminal: one button kept across the bar's renders, so the
  // keyboard stays on it through task updates (#406).
  const terminalReply = h('button', { type: 'button', class: 'btn btn-sm', onClick: focusReply }, 'Reply');
  // A press on the bar holds its renders until the press ends (#406): a browser clicks the nearest
  // common ancestor of the press and the release, so a button replaced in between lost its click
  // to the bar. The held render runs a task after the release, once a mouse's click (dispatched in
  // the release's task) has acted; a tap is hit-tested where it lands, on the bar as rebuilt. Only
  // a primary press holds, and whatever may swallow its release ends it: a context menu, a
  // cancel, a move with the button up, the window losing focus.
  let pressed = false;
  let attentionStale = false;
  const endPress = () => {
    if (!pressed) return;
    pressed = false;
    setTimeout(() => {
      if (pressed || !attentionStale || !view.alive) return;
      attentionStale = false;
      renderAttention();
    }, 0);
  };
  attention.addEventListener('pointerdown', (event) => { if (event.button === 0) pressed = true; });
  const onPointerMove = (event) => { if (pressed && (event.buttons & 1) === 0) endPress(); };
  // The window's own blur only (an element's blur does not bubble to it).
  const ends = [['pointerup', endPress, true], ['pointercancel', endPress, true], ['contextmenu', endPress, true], ['pointermove', onPointerMove, true], ['blur', endPress, false]];
  for (const [type, listener, capture] of ends) window.addEventListener(type, listener, capture);
  destroyers.push(() => { for (const [type, listener, capture] of ends) window.removeEventListener(type, listener, capture); });
  // A text answer (Needs you, waiting for your reply) is written in a field in the bar and typed
  // into the session (SPEC-156): focusing the terminal alone showed nothing, as Claude Code draws
  // its own cursor. Phones have the quick input for it. The field stays in the bar (hidden when not
  // replying), so the bar's updates never take it out from under someone typing (IME, readers).
  let replying = false;
  // The request a reply to someone else's task answers, as it was when Reply opened (SPEC-512
  // ANS-004): the agent may replace it while the field is open.
  let replyAskedAtMs = null;
  const replyInput = h('input', { class: 'input', type: 'text', placeholder: 'Reply to the agent…', autocomplete: 'off', enterkeyhint: 'send', 'aria-label': 'Reply to the agent' });
  const replyButton = h('button', { type: 'button', class: 'btn btn-sm', onClick: () => {
    // Someone else's task has no terminal to type in: its Needs you is answered in the field
    // (SPEC-516).
    if (isPhone() && !owner()) { quickInput.focus(); return; }
    replyAskedAtMs = view.task.needs_you && Number.isFinite(view.task.needs_you.at_ms) ? view.task.needs_you.at_ms : null;
    replying = true;
    renderAttention();
    replyInput.focus();
  } }, 'Reply');
  const closeReply = () => {
    replying = false;
    renderAttention();
    if (replyButton.isConnected) replyButton.focus();
  };
  let answering = false; // an answer to someone else's task is on its way
  const sendReply = async () => {
    if (!replying || answering) return; // a closed (hidden) field never sends
    const text = replyInput.value.trim();
    if (!text) { replyInput.focus(); return; }
    if (owner()) {
      // The question shown is no longer the one the field was opened on (SPEC-512 ANS-004): the
      // person is told and reads it; the field answers it from the next send on.
      const shown = view.task.needs_you && Number.isFinite(view.task.needs_you.at_ms) ? view.task.needs_you.at_ms : null;
      if (shown !== null && replyAskedAtMs !== null && shown !== replyAskedAtMs) {
        replyAskedAtMs = shown;
        toast('The question you answered was replaced by a new one: read it and answer again.', { kind: 'warn' });
        replyInput.focus();
        return;
      }
      // Someone else's task (SPEC-516): the answer goes to the server, which types it labelled
      // into the session; control stays with the owner. Refused, the field keeps its text.
      answering = true;
      replyInput.readOnly = true;
      const answered = await answerNeedsYou(ctx, view.task, text, replyAskedAtMs).finally(() => {
        answering = false;
        replyInput.readOnly = false;
      });
      if (!view.alive) return;
      if (!answered) { if (replying) replyInput.focus(); return; }
      replyInput.value = '';
      replying = false;
      renderAttention();
      return;
    }
    // A parked task resumes through the supervisor with the owner's reply as its prompt
    // (SPEC-553 PRK-102): typing into a dead PTY would fail.
    if (view.task.status === 'parked') {
      answering = true;
      replyInput.readOnly = true;
      const resumed = await continueTask(ctx, view.task, text).finally(() => {
        answering = false;
        replyInput.readOnly = false;
      });
      if (!view.alive) return;
      if (!resumed) { if (replying) replyInput.focus(); return; }
      replyInput.value = '';
      replying = false;
      renderAttention();
      return;
    }
    // The answer is for the terminal, sent or not: why it was not shows there (SPEC-326).
    closeHistory(false);
    if (!typeAndSubmit(text)) return;
    replyInput.value = '';
    replying = false;
    renderAttention();
    view.terminal.focus();
  };
  replyInput.addEventListener('keydown', (event) => {
    if (event.isComposing || event.keyCode === 229) return; // an IME's Enter (Safari: keyCode 229)
    if (event.key === 'Enter') { event.preventDefault(); sendReply(); }
    else if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeReply(); }
  });
  const replyForm = h('div', { class: 'attention-reply' }, replyInput,
    h('button', { type: 'button', class: 'btn btn-sm btn-primary', onClick: sendReply }, 'Send'),
    h('button', { type: 'button', class: 'btn btn-sm', onClick: closeReply }, 'Cancel'));
  replyForm.hidden = true;
  function renderAttention() {
    if (pressed) { attentionStale = true; return; }
    attentionStale = false;
    const pr = ctx.store.pullsOf(view.task.sandbox_id).get(view.task.id);
    const info = taskInfo(view.task, ctx.store.state.actionRequests, ctx.store.pullForStatus(view.task));
    // Failed checks already have their PR action in the strip.
    const waitingForReply = view.task.status === 'running' && view.task.activity === 'waiting' && info.group === 'needs' && !info.pr;
    const parkedWaiting = view.task.status === 'parked' && view.task.activity === 'waiting' && info.group === 'needs';
    let content = null;
    let asksPerson = false; // the bar shows a `needs_you` request
    let textAnswer = false; // the bar asks for an answer written in its reply field
    const access = (ctx.store.sandboxById(sandbox.id) || sandbox).access;
    const can = taskActions(view.task, access, pr, me(), Boolean(ctx.guest && ctx.guest()));
    const request = view.task.control_request;
    // Control of the task (SPEC-070), on its own row above what else the task needs.
    let control = null;
    if (owner() && allows(access, 'write') && view.task.control_from && view.task.control_from.login === me()) {
      // You handed it over, or it was taken from you: you take it back without asking (SPEC-490
      // OWN-009, OWN-010, SPEC-510 TKC-002).
      control = [icon('lock', { size: 16 }), h('span', { class: 'attention-text' }, h('strong', null, `@${owner()} has control of this task now. `), 'It acts on GitHub as them; you can take it back at any time.'),
        h('button', { type: 'button', class: 'btn btn-sm btn-primary', title: 'It acts on GitHub as you again', onClick: () => takeBackTask(ctx, view.task) }, 'Take back')];
    } else if (owner() && allows(access, 'write')) {
      // Someone else's task: it acts on GitHub as them. Control is taken at once (SPEC-510), or,
      // from an owner who chose to be asked, requested: they may hand it over, and asking again
      // takes control at once once the owner can no longer act.
      const mine = request && request.by.login === me();
      // A playground's guest takes no one's task (TKC-007): they ask, as of an owner who asks first.
      const guest = Boolean(ctx.guest && ctx.guest());
      const asksFirst = Boolean(view.task.owner_asks_first) || guest;
      const take = h('button', { type: 'button', class: 'btn btn-sm btn-primary', title: `It acts on GitHub as you from then on; @${owner()} is told and can take it back`, onClick: () => takeControl(ctx, view.task) }, 'Take control');
      control = [icon('lock', { size: 16 }), h('span', { class: 'attention-text' },
        mine ? [h('strong', null, `You asked @${owner()} for control. `), 'Until they hand it over, the task acts on GitHub as them.']
          : [h('strong', null, `You are watching @${owner()}'s task. `), guest ? `To type in it or change it, ask @${owner()} for control.` : asksFirst ? `You can stop, archive or delete it; to type in it or change it, ask @${owner()} for control.` : 'You can stop, archive or delete it; to type in it or change it, take control.', request ? ` @${request.by.login} asked for control.` : '']),
      mine && asksFirst ? h('button', { type: 'button', class: 'btn btn-sm', title: `Takes control at once when @${owner()} can no longer act`, onClick: () => requestControl(ctx, view.task) }, 'Ask again') : null,
      mine ? h('button', { type: 'button', class: 'btn btn-sm', onClick: () => dropControlRequest(ctx, view.task) }, 'Withdraw') : null,
      !asksFirst ? take : mine || request ? null : h('button', { type: 'button', class: 'btn btn-sm btn-primary', onClick: () => requestControl(ctx, view.task) }, 'Request control')];
    } else if (!owner() && request && allows(access, 'write')) {
      control = [icon('st-attention', { size: 16 }), h('span', { class: 'attention-text' }, h('strong', null, `@${request.by.login} asks to take control of this task: `), 'it will act on GitHub as them.'),
        h('button', { type: 'button', class: 'btn btn-sm btn-primary', onClick: () => handOverTask(ctx, view.task) }, 'Hand over'),
        h('button', { type: 'button', class: 'btn btn-sm', onClick: () => dropControlRequest(ctx, view.task) }, 'Decline')];
    }
    if (view.task.status === 'chained') {
      // Waiting in a chain (TSK-012): the way out is always here.
      const after = view.task.after;
      const label = after && after.blocked
        ? [h('strong', null, 'Waiting for you. '), after.blocked]
        : after && after.rule ? [h('strong', null, 'Queued by a rule. '), `It starts by itself when ${after.rule}.`]
        : [h('strong', null, after ? `Queued after #${after.number}. ` : 'Queued. '), after ? `It starts by itself when #${after.number} is done.` : ''];
      content = [icon(after && after.blocked ? 'st-attention' : 'clock', { size: 16 }), h('span', { class: 'attention-text' }, label),
        // Not started yet: how it starts can change (SPEC-126).
        can.startNow ? waitingStartChip(ctx, sandbox, view.task) : null,
        can.startNow ? h('button', { type: 'button', class: 'btn btn-sm btn-primary', onClick: () => startNow(ctx, view.task) }, 'Start now') : null,
        can.stop ? h('button', { type: 'button', class: 'btn btn-sm', onClick: () => stopTask(ctx, view.task) }, 'Cancel') : null];
    } else if (view.task.status === 'prepared') {
      // Written now, started later (SPEC-105): Start now, a time, or Cancel.
      content = [icon(view.task.start_at ? 'clock' : 'st-prepared', { size: 16 }), h('span', { class: 'attention-text' },
        h('strong', null, view.task.start_at ? 'Scheduled. ' : 'Prepared. '), preparedLine(view.task)),
      can.startNow ? waitingStartChip(ctx, sandbox, view.task) : null,
      can.startNow ? h('button', { type: 'button', class: 'btn btn-sm btn-primary', onClick: () => startNow(ctx, view.task) }, 'Start now') : null,
      can.schedule ? h('button', { type: 'button', class: 'btn btn-sm', onClick: () => rescheduleTask(ctx, view.task) }, view.task.start_at ? 'Change time…' : 'Schedule…') : null,
      can.stop ? h('button', { type: 'button', class: 'btn btn-sm', onClick: () => stopTask(ctx, view.task) }, 'Cancel') : null];
    } else if (view.task.status === 'queued' && heldBy(view.task).length) {
      // Held by a supertask (SPEC-071): it starts by itself; Cancel is the way out. The
      // server's sentence says what each holder is doing and what clears the wait (SPEC-689
      // QWT-004).
      const held = heldBy(view.task);
      content = [icon('clock', { size: 16 }), h('span', { class: 'attention-text' }, ...(view.task.queue_reason
        ? [view.task.queue_reason]
        : [h('strong', null, view.task.supertask ? 'Supertask. ' : `Queued after supertask #${held[0]}. `), supertaskLine(view.task)])),
      can.stop ? h('button', { type: 'button', class: 'btn btn-sm', onClick: () => stopTask(ctx, view.task) }, 'Cancel') : null];
    } else if (info.paused) {
      // Its run is paused (SPEC-191): by an update, which ends by itself, or by a person, who
      // resumes it here. What is typed meanwhile waits in the terminal.
      const byPerson = info.paused.by === 'person';
      content = [icon('st-paused', { size: 16 }), h('span', { class: 'attention-text' }, h('strong', null, `${pauseLine(info.paused).replace(/\.?$/, '.')} `),
        byPerson ? 'What you type waits until it resumes.' : ''),
      can.resume ? h('button', { type: 'button', class: 'btn btn-sm btn-primary', onClick: () => resumeTask(ctx, view.task) }, 'Resume') : null];
    } else if (info.held) {
      content = null; // the held-prompt card says it
    } else if (info.needsYou) {
      // The agent asked a person to act (`needs_you`, SPEC-134): what happened, the problem, what to
      // do, and where (SPEC-327).
      const asked = info.needsYou;
      // The request stays while the agent asks something in the terminal (a permission menu): text
      // typed there would pick the menu's options unseen, so Reply goes to the terminal then.
      // A live browser handoff also sets `activity = needs_attention` via a Yulius flag and still
      // accepts an inline Reply unless a terminal prompt took over (SPEC-578).
      const isBrowserAttention = Boolean(asked.browser_tab && (!view.task.attention || view.task.attention.kind !== 'terminal'));
      const asksInTerminal = view.task.activity === 'needs_attention' && !isBrowserAttention;
      // Someone else's task: anyone who may work there but a guest answers it without taking
      // control (SPEC-516), while it runs and unless the agent asks in its terminal.
      // A request that names people is theirs and its owner's (SPEC-512 ANS-002).
      const named = asked.named === true;
      const who = Array.isArray(asked.who) ? asked.who : [];
      const forMe = !named || who.includes(String(me() || '').toLowerCase());
      // A parked task's question stays open: an answer resumes it (SPEC-512 ANS-002).
      const answers = !owner() || (['running', 'parked'].includes(view.task.status) && allows(access, 'write') && !(ctx.guest && ctx.guest()) && !asksInTerminal && forMe);
      textAnswer = answers && !asksInTerminal;
      asksPerson = true;
      replyButton.title = owner() ? 'Answers the agent without taking control of the task' : '';
      // Whom it asks besides the owner, whom the owner withdraws (SPEC-512 ANS-005).
      const asks = who.length ? h('div', { class: 'needs-you-who small' }, `Asks ${who.map((login) => `@${login}`).join(', ')}`,
        owner() ? null : who.map((login) => h('button', { type: 'button', class: 'btn btn-sm btn-ghost', 'aria-label': `Withdraw @${login}`, title: `@${login} no longer answers this question`, onClick: () => withdrawNeedsYou(ctx, view.task, login) }, `Withdraw @${login}`))) : null;
      content = [icon('st-attention', { size: 16 }), needsYouText(asked), asks,
        asked.browser_tab && ctx.openBrowserTab
          ? h('button', { type: 'button', class: 'btn btn-sm', onClick: () => ctx.openBrowserTab(sandbox, asked.browser_tab) }, 'Open browser tab')
          : (asked.link ? openLink(asked.link) : null),
        !answers ? null : asksInTerminal ? terminalReply : replying ? null : replyButton];
    } else if (info.request) {
      content = [icon('globe', { size: 16 }), h('span', { class: 'attention-text' }, h('strong', null, 'Action needed in the browser: '), info.request.reason || 'the agent asked you to do something there.'),
        h('button', { type: 'button', class: 'btn btn-sm', onClick: () => ctx.openBrowserTab && ctx.openBrowserTab(sandbox, info.request.tab_id) }, 'Open browser tab')];
    } else if (view.task.status === 'running' && view.task.activity === 'needs_attention') {
      // Why the task was flagged (SPEC-472). A reason of Yulius's own reads as a request does,
      // with the page where it is answered: the terminal shows no question for it. Reply still
      // goes to the terminal, never to a field: a menu may have opened there since (RPL-006).
      // A watcher has no terminal and cannot type (SPEC-179): the answer is the owner's (#576).
      const why = view.task.attention;
      if (why && why.kind === 'yulius' && (why.problem || why.action)) {
        asksPerson = true;
        content = [icon('st-attention', { size: 16 }), needsYouText({ problem: why.problem, action: why.action }),
          why.link ? openLink(why.link) : null,
          owner() ? null : terminalReply];
      } else {
        // Only Claude Code's own question is in the terminal, in its words when it gave any; a
        // flag with no reason (raised before reasons were kept) claims none.
        const asks = Boolean(why) && why.kind === 'terminal';
        content = [icon('st-attention', { size: 16 }), h('span', { class: 'attention-text' }, owner()
          ? h('strong', null, `The agent needs @${owner()}'s attention.`)
          : [h('strong', null, 'The agent needs your attention. '), asks && why.problem ? `${sentence(why.problem)} ` : null,
            asks ? 'Its question is in the terminal below.' : 'Look at its terminal below.']),
          owner() ? null : terminalReply];
      }
    } else if (info.group === 'needs' && view.task.needs_you_notice) {
      // Every Needs You state — including stopped open-step tasks, parked tasks, and failing PR
      // checks — shows what happened, what to do, and where to do it (SPEC-578).
      const notice = view.task.needs_you_notice;
      asksPerson = true;
      const canParkedAct = view.task.status === 'parked' && !owner() && can.continue;
      const canLiveReply = view.task.status === 'running' && !owner();
      textAnswer = canParkedAct || canLiveReply;
      replyButton.title = '';
      const targetBtn = notice.browser_tab && ctx.openBrowserTab
        ? h('button', { type: 'button', class: 'btn btn-sm', onClick: () => ctx.openBrowserTab(sandbox, notice.browser_tab) }, 'Open browser tab')
        : isExternalTarget(notice.link, sandbox, view.task)
          ? openLink(notice.link, notice.link.includes('/ci?run=') ? 'Inspect CI' : 'Open')
          : null;
      content = [
        icon(view.task.status === 'parked' ? 'st-paused' : 'st-attention', { size: 16 }),
        needsYouText(notice),
        targetBtn,
        canParkedAct ? h('button', { type: 'button', class: 'btn btn-sm btn-primary', onClick: () => continueTask(ctx, view.task) }, 'Resume') : null,
        textAnswer ? (replying ? null : replyButton) : null,
      ];
    } else if (waitingForReply) {
      content = [icon('st-input', { size: 16 }), h('span', { class: 'attention-text' }, owner()
        ? h('strong', null, `The agent is waiting for @${owner()}'s reply.`)
        : [h('strong', null, 'The agent is waiting for your reply. '), 'Type it in the terminal below.']),
        owner() ? null : replying ? null : replyButton];
      replyButton.title = '';
      textAnswer = !owner();
    } else if (parkedWaiting) {
      // Idle parked session waiting for input (SPEC-553 PRK-101, PRK-102): distinguished from a
      // crash and offers Resume / Reply to the owner only.
      content = [icon('st-paused', { size: 16 }), h('span', { class: 'attention-text' }, owner()
        ? [h('strong', null, `This idle session was parked while waiting for @${owner()}. `), 'Its session and worktree are intact.']
        : [h('strong', null, 'This idle session was parked (your turn). '), 'Resume it or reply to continue in the same session.']),
      !owner() && can.continue ? h('button', { type: 'button', class: 'btn btn-sm btn-primary', onClick: () => continueTask(ctx, view.task) }, 'Resume') : null,
      !owner() && can.continue ? (replying ? null : replyButton) : null];
      replyButton.title = '';
      textAnswer = !owner() && can.continue;
    }
    attention.hidden = !content && !control;
    // A request's buttons go under it when the bar is too narrow for both (SPEC-327 review).
    attention.classList.toggle('needs-you', asksPerson);
    attention.classList.toggle('waiting', !control && !info.request && (waitingForReply || parkedWaiting));
    attention.classList.toggle('stacked', Boolean(control && content));
    // A waiting task's start chip and buttons go below its words (SPEC-126).
    const waits = (view.task.status === 'chained' || view.task.status === 'prepared') && can.startNow;
    attention.classList.toggle('wrap', waits && !control);
    // No text answer asked any more: the field closes (its words wait for the next Reply).
    if (!textAnswer) replying = false;
    attention.classList.toggle('replying', replying);
    const typing = replyForm.contains(document.activeElement);
    // A control kept across rebuilds (Reply) keeps the keyboard: taking it out of the page drops
    // the focus to the body, on every task update (#506).
    const kept = !typing && attention.contains(document.activeElement) ? document.activeElement : null;
    // A request's list is rebuilt on every task update while the agent works on: it keeps where it
    // was scrolled and the keyboard (SPEC-327 review).
    const oldList = attention.querySelector('.needs-you-parts');
    const listScroll = oldList ? oldList.scrollTop : 0;
    const listFocused = Boolean(oldList) && oldList === kept;
    // Everything but the reply field is rebuilt; the field stays last.
    for (const child of [...attention.childNodes]) if (child !== replyForm) child.remove();
    attention.insertBefore(append(document.createDocumentFragment(), control && content
      ? [h('div', { class: 'attention-row' }, control), h('div', { class: 'attention-row' }, content)]
      : control || content), replyForm.parentNode === attention ? replyForm : null);
    if (replyForm.parentNode !== attention) attention.append(replyForm);
    replyForm.hidden = !replying;
    if (kept && kept.isConnected && document.activeElement !== kept) kept.focus({ preventScroll: true });
    const list = attention.querySelector('.needs-you-parts');
    if (list) {
      fitNeedsYou(attention);
      list.scrollTop = listScroll;
      if (listFocused && list.tabIndex === 0) list.focus({ preventScroll: true });
    }
    // A field closed under someone typing (or Escape) leaves the keyboard on the bar, which does
    // nothing with keys: never the terminal, where a permission menu may have opened.
    if (typing && !replying) attention.focus({ preventScroll: true });
  }
  return { el: attention, render: renderAttention };
}
