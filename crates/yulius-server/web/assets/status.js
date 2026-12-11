// Task status presentation and permitted actions (SPEC-001 §6.1, §6.3, §7.1; SPEC-002 §6.1).

import { BRAND } from './brand.js';
import { resetLabel, whenLabel } from './format.js';
import { aName, agentOfHarness } from './agents.js';

/** Statuses with a live process or pending start. */
export const LIVE_STATUSES = new Set(['queued', 'starting', 'running', 'switching', 'waiting_capacity', 'stopping']);

const STOP_LABELS = {
  stopped_cancelled: 'Stopped',
  stopped_crashed: 'Stopped (crashed)',
  stopped_killed: 'Stopped (process ended)',
  stopped_lost: 'Stopped (process lost)',
  stopped_switch_failed: 'Stopped (switch failed)',
  stopped_switch_timeout: 'Stopped (switch timed out)',
  stopped_server_lost: 'Stopped (server restarted)',
};

/** The agent a task runs, by name: Codex, Antigravity, else Claude (SPEC-503 CDX-013, SPEC-505). */
export const agentOf = (task) => agentOfHarness(task && task.harness).name;

/** The CLI a task runs, by name: Claude Code, Codex or Antigravity. */
export const cliOf = (task) => agentOfHarness(task && task.harness).cli;

const FAIL_LABELS = {
  failed_spawn_error: 'Failed to start',
  failed_precondition: 'Failed (precondition)',
  failed_no_account: 'Failed (no Claude account)',
};

const SAFE = 'Its branch and changes are safe.';
const ENDED_MESSAGES = {
  closed: { tone: 'info', text: 'This task is closed. Its branch and changes are kept.' },
  // Its idle session was ended to free its place and memory (SPEC-512 PRK-003): it goes on in the
  // same session when resumed.
  parked: { tone: 'info', text: `${BRAND.name} parked this idle session to free its place and memory. Resume it, or write to it, and it goes on in the same session with its history.`, resume: true },
  stopped_cancelled: { tone: 'info', text: `You stopped this task. ${SAFE}` },
  stopped_crashed: { tone: 'warn', text: `The agent stopped unexpectedly. ${SAFE}` },
  stopped_killed: { tone: 'warn', text: `The agent's process was ended outside ${BRAND.name} (for example killed). ${SAFE}` },
  stopped_lost: { tone: 'warn', text: `The agent's process was lost. ${SAFE}` },
  stopped_switch_failed: { tone: 'warn', text: `The session couldn’t continue on another subscription, so the agent stopped. ${SAFE}`, accounts: true },
  stopped_switch_timeout: { tone: 'warn', text: `Restarting the session took too long, so the agent stopped. ${SAFE}`, accounts: true },
  // Idle sessions end too (a reboot ends every one): it does not say the agent was working.
  stopped_server_lost: { tone: 'warn', text: `${BRAND.name} restarted, which ended this session. ${SAFE}` },
  failed_spawn_error: { tone: 'error', text: 'Claude Code couldn’t start — usually a subscription must sign in again, or no slot is free.', accounts: true, retry: true },
  failed_precondition: { tone: 'error', text: 'The task couldn’t start because the sandbox is not ready yet.', retry: true },
  failed_no_account: { tone: 'error', text: 'The task couldn’t start because no Claude account was usable. An instance administrator connects one, or signs one in again, in Subscriptions; then try again.', accounts: true, retry: true },
};

// A session that ended by itself while the sandbox was at a limit (SPEC-268 PID-006).
const LIMIT_MESSAGES = {
  pids: `The agent stopped: the sandbox hit its process limit while it ran (too many processes and threads in this project’s tasks at once). ${SAFE}`,
  memory: `The agent stopped: the sandbox ran out of memory while it ran. ${SAFE}`,
};

/** The limit a run's recorded exit reason names (`… limit=pids`), or null (SPEC-268 PID-005). */
export function limitCause(exitReason) {
  const found = /(?:^| )limit=(pids|memory)$/.exec(String(exitReason || ''));
  return found ? found[1] : null;
}

/**
 * What to tell the user when a task's session has ended (UX-02): a plain sentence with a `tone`
 * ('info' | 'warn' | 'error'), whether checking the subscriptions may help (`accounts`), and
 * whether the next step is to try again rather than continue (`retry`). `cause` is the limit the
 * sandbox was at when a crashed or killed run ended (`pids`, `memory`); `harness` the task's agent.
 */
export function endedMessage(status, cause, harness) {
  if ((status === 'stopped_crashed' || status === 'stopped_killed') && LIMIT_MESSAGES[cause]) {
    return { tone: 'warn', text: LIMIT_MESSAGES[cause] };
  }
  const message = ENDED_MESSAGES[status] || { tone: 'info', text: `The agent's session ended. ${SAFE}` };
  // A Codex or Antigravity task's messages name its own agent (SPEC-503 CDX-013, SPEC-505).
  const agent = agentOfHarness(harness);
  return agent.harness !== 'claude' ? { ...message, text: message.text.replaceAll('Claude Code', agent.cli).replaceAll('Claude', agent.name) } : message;
}

/** True while a task has (or is about to have) a running session. */
export function isLive(status) {
  return LIVE_STATUSES.has(status);
}

/**
 * Background work the agent left running while idle (TSK-014): shells, and the background agents
 * Claude Code waits for (SPEC-032); 0 when none or not known. The field keeps its API name.
 */
export function backgroundShells(task) {
  return Number.isInteger(task.background_shells) && task.background_shells > 0 ? task.background_shells : 0;
}

/** "1 background task still running" (TSK-014). */
export function shellsLine(count, since) {
  // How long they have run (complaint 1: a wait that never ends shows its age).
  const minutes = since ? Math.floor((Date.now() - Date.parse(since)) / 60000) : NaN;
  const age = minutes >= 1 ? ` · ${minutes < 120 ? `${minutes} min` : `${Math.floor(minutes / 60)} h`}` : '';
  return `${count} background task${count === 1 ? '' : 's'} still running${age}`;
}

/** A finished task that still has background shells reads as Working, with them said (TSK-014). */
function stillWorking(count, since) {
  return { glyph: '●', icon: 'st-working', tone: 'working', label: 'Working', group: 'working', shells: count, shellsSince: since, detail: shellsLine(count, since) };
}

/** What an idle agent waiting in `yulius wait` is doing, in words (SPEC-085 STT-002). */
export const WAITS_LINE = 'Waits for its checks or merge; goes on by itself';

/**
 * An idle agent that waits in `yulius wait` for its checks, its delivery or an armed merge goes on
 * by itself when Yulius has news: it is not the person's turn (SPEC-085 STT-002), so nobody is
 * notified of it. Its branch stands still in the muted tone of the other waits (SPEC-100): the
 * Working tone turns its icon like the ring and colours it green.
 */
const WAITING_ON_YULIUS = { glyph: '⧗', icon: 'branch', tone: 'queued', label: 'Waiting for checks or merge', group: 'working', waits: true, detail: WAITS_LINE };

/** What a merge held by the integration branch's red gate waits for, in words (SPEC-688 GHW-004). */
export const GATE_WAIT_LINE = 'Its merge stays armed and merges by itself once the gate is green';

/** What a task waiting for its provider waits for, in words (SPEC-712). */
export const PROVIDER_WAIT_LINE = `The provider did not answer; ${BRAND.name} resumes the task once it does`;

/**
 * "Waiting for the gate repair by #450": the tasks the red gate's failures are attributed to
 * (SPEC-688 GHW-004); without them when Yulius names none.
 */
export function gateWaitLabel(wait) {
  const tasks = (wait && wait.tasks) || [];
  return tasks.length ? `Waiting for the gate repair by ${tasks.map((n) => `#${n}`).join(', ')}` : 'Waiting for the gate repair';
}

/**
 * Whether the idle agent goes on by itself (SPEC-085 STT-003): its background work wakes it, or
 * Yulius does when its `yulius wait` returns.
 */
export function goesOn(task) {
  return backgroundShells(task) > 0 || task.yulius_wait === true;
}

const YOUR_TURN = { glyph: '○', icon: 'st-input', tone: 'waiting', label: 'Your turn', group: 'needs' };
const DONE = { glyph: '✓', icon: 'check', tone: 'done', label: 'Done', group: 'done' };

/**
 * An idle agent that stopped with nothing open (no step left, no unfinished goal) and nothing
 * asked answered: nobody has to act, so it is with the Done tasks, but its activity stays
 * `waiting` and a prompt makes it Working again (SPEC-429, ADR-0273).
 */
const ANSWERED = { glyph: '✓', icon: 'check', tone: 'done', label: 'Answered', group: 'done', answered: true };

/**
 * What a plan that grew says beside its count (SPEC-484 PLN-010): `first_total` is how many steps
 * it had when its first step was finished, sent only where it has more now. `null` otherwise.
 */
export function planGrowth(steps) {
  const first = steps && steps.first_total;
  const total = steps && steps.total;
  if (!Number.isInteger(first) || !Number.isInteger(total) || first < 1 || first >= total) return null;
  const added = total - first;
  return { text: `${first} at first`, title: `The plan had ${first} step${first === 1 ? '' : 's'} when its first step was finished; ${added} ${added === 1 ? 'was' : 'were'} added since.` };
}

/** Whether the task's plan has steps not done or skipped yet (STP-001, STP-005); a blocked step
 * a person decided to leave undone is no work left (SPEC-702 FB-001). */
export function planOpen(task) {
  const steps = task.steps || {};
  return Boolean(steps.total) && (steps.done || 0) + (steps.decided || 0) < steps.total;
}

/** "N left by a decision" for a plan with steps a person decided to leave undone, else "". */
export function decidedLabel(steps) {
  const n = (steps && steps.decided) || 0;
  return n ? `${n} left by a decision` : '';
}

/**
 * Whether work the task declared is left (SPEC-491 DON-004): steps of its plan, or a spec that
 * does not say done (`spec_unfinished`), however complete the plan reads. Such a task is not Done.
 */
export function workLeft(task) {
  return planOpen(task) || task.spec_unfinished === true;
}

/** Why an idle task whose plan reads complete is still the person's turn. */
const SPEC_UNFINISHED = 'Every step is finished, but its spec does not say done: work it declared is left.';

/**
 * How a task's status reads: an SVG `icon` (one distinct shape per state, dom.js), a colour
 * `tone`, a plain `label`, and the sidebar `group` — `needs` (waiting for the user), `working`
 * (running or on its way), `done` (finished, TSK-014) or `ended` (stopped or failed). `glyph` is
 * the text fallback.
 */
export function statusInfo(task) {
  // A parked task reads as the idle running task it was (SPEC-512 PRK-004): nothing of a session
  // goes on in it, so no background shell, `yulius wait` or pause counts.
  if (task.status === 'parked') {
    // Without an idle activity (the Dashboard's Outcomes bucket counts statuses alone) it reads
    // what it is: parked, waiting for a person to resume it.
    if (task.activity !== 'waiting' && task.activity !== 'done') return { glyph: '◐', icon: 'st-paused', tone: 'queued', label: 'Parked', group: 'needs', parked: true };
    return { ...parkedWorkStatus(task, statusInfo(asIdleRun(task))), parked: true };
  }
  const status = task.status;
  const activity = task.activity;
  // Its live run is paused (SPEC-191): an update holds it, or a person paused it. Whatever the
  // agent was doing, it does nothing now; nothing is for anyone to do unless a person resumes it.
  if ((status === 'running' || status === 'switching') && task.pause) return { glyph: '⏸', icon: 'st-paused', tone: 'queued', label: 'Paused', group: 'working', paused: task.pause };
  if (status === 'running') {
    // needs_attention: blocked mid-turn (a permission prompt, a browser request, failing gates);
    // waiting: the agent finished its turn — unless its background shells still run (it wakes by
    // itself when they report, TSK-014) or it waits in `yulius wait` (Yulius wakes it, SPEC-085).
    // Stopped with work left (steps open, a spec that does not say done, or a goal set, not met or
    // failed) the next move is the user's; with nothing open it answered (SPEC-429);
    // done: the goal is achieved and the turn ended — Done once no background shell is left.
    if (activity === 'needs_attention') return { glyph: '!', icon: 'st-attention', tone: 'attention', label: 'Needs your action', group: 'needs' };
    if (task.staging_wait && (activity === 'waiting' || activity === 'done')) {
      return { ...WAITING_ON_YULIUS, label: task.staging_wait, detail: task.staging_wait, staging: true };
    }
    // Its armed merge waits only for the repair of the integration branch's red gate (SPEC-688
    // GHW-004): nobody is asked, and Yulius merges it once the gate is green.
    if (task.gate_wait && (activity === 'waiting' || activity === 'done')) {
      return { ...WAITING_ON_YULIUS, label: gateWaitLabel(task.gate_wait), detail: task.gate_wait.text || GATE_WAIT_LINE, gate: true };
    }
    // Claude Code stopped retrying its goal after API errors: Yulius asks the provider and
    // resumes the task once it answers, and nobody is asked (SPEC-712).
    if (task.provider_wait && activity === 'waiting') {
      return { ...WAITING_ON_YULIUS, label: 'Waiting for the provider', detail: task.provider_wait.text || PROVIDER_WAIT_LINE, provider: true };
    }
    if (activity === 'done') {
      const shells = backgroundShells(task);
      if (shells) return stillWorking(shells, task.background_shells_since);
      // Its merge is armed: Yulius merges it and tells the agent, an achieved goal's too
      // (SPEC-487 CHN-001). Nor while its integration failure is not cleared (SPEC-621 FIN-004).
      return task.merge_armed === true || task.candidate_pending === true ? { ...WAITING_ON_YULIUS } : { ...DONE };
    }
    if (activity === 'waiting') {
      // Background shells keep the agent going: it wakes by itself when they report, so the next
      // move is not the user's yet. Nor while it waits for Yulius (`yulius wait`, SPEC-085).
      const shells = backgroundShells(task);
      if (shells) return stillWorking(shells, task.background_shells_since);
      if (task.yulius_wait === true) return { ...WAITING_ON_YULIUS };
      if (!workLeft(task) && task.goal_unfinished !== true) return { ...ANSWERED };
      return !planOpen(task) && task.spec_unfinished === true ? { ...YOUR_TURN, detail: SPEC_UNFINISHED } : { ...YOUR_TURN };
    }
    if (activity === 'working') return { glyph: '●', icon: 'st-working', tone: 'working', label: 'Working', group: 'working' };
    return { glyph: '●', icon: 'st-working', tone: 'running', label: 'Running', group: 'working' };
  }
  // Each waiting state has its own shape (#147): an hourglass in line for a slot, a ring being
  // drawn while the session starts, pause bars, and a chain link after another task.
  if (status === 'queued') {
    // Held by a supertask (SPEC-071): a supertask waits for the project's running tasks, any
    // other task for the supertask.
    // What it waits for, in the server's sentence (SPEC-512 PRK-007; a hold's too, with what each
    // holder is doing and what clears it: SPEC-689 QWT-004).
    const detail = task.queue_reason || undefined;
    const held = heldBy(task);
    if (held.length && task.supertask) return { glyph: '⧗', icon: 'st-queued', tone: 'queued', label: `Supertask · waits for ${numbers(held)}`, group: 'working', detail };
    if (held.length) return { glyph: '⧗', icon: 'st-queued', tone: 'queued', label: `Queued after supertask #${held[0]}`, group: 'working', detail };
    return { glyph: '⧗', icon: 'st-queued', tone: 'queued', label: 'Queued', group: 'working', detail };
  }
  if (status === 'starting') return { glyph: '◌', icon: 'st-starting', tone: 'queued', label: 'Starting', group: 'working' };
  // The pool moves the session to another subscription at a turn end (ROT-003): under the hood,
  // the task goes on (F 2026-10-10: tasks are subscription-agnostic).
  if (status === 'switching') return { glyph: '↻', icon: 'refresh', tone: 'switching', label: 'Continuing', group: 'working' };
  // No subscription has capacity left (every one at 98 % or limited, ROT-010): Yulius paused the
  // task at its turn boundary without telling the agent. Nothing is for the user to do: it
  // continues by itself. A task never pauses while another subscription has room.
  if (status === 'waiting_capacity') return { glyph: '⏸', icon: 'st-paused', tone: 'queued', label: 'Paused', group: 'working' };
  // A stop was asked for: the task is on its way out, so it sits with the ended ones rather than
  // flashing under Working until the process is gone.
  if (status === 'stopping') return { glyph: '■', icon: 'st-stopped', tone: 'stopping', label: 'Stopping', group: 'ended' };
  // Waiting for another task to be Done (TSK-012); when that task ended otherwise, a person
  // decides: Start now or Cancel. It never starts by itself then.
  if (status === 'chained') {
    const after = task.after;
    if (after && after.blocked) return { glyph: '!', icon: 'st-attention', tone: 'attention', label: after.rule ? 'Needs you · start rule' : `Needs you · after #${after.number}`, group: 'needs', detail: after.blocked };
    if (after && after.rule) return { glyph: '⛓', icon: 'st-chained', tone: 'queued', label: 'Queued by a rule', group: 'working' };
    return { glyph: '⛓', icon: 'st-chained', tone: 'queued', label: after ? (after.rule ? `Queued: when ${after.rule}` : `Queued after #${after.number}`) : 'Queued after another task', group: 'working' };
  }
  // Written now, started later (SPEC-105): by a person's Start now, or by itself at its time. In
  // line with the queued tasks, never "Needs you".
  if (status === 'prepared') {
    if (task.start_at) return { glyph: '◷', icon: 'clock', tone: 'queued', label: `Scheduled · ${whenLabel(task.start_at)}`, group: 'working' };
    return { glyph: '◇', icon: 'st-prepared', tone: 'queued', label: 'Prepared', group: 'working' };
  }
  // A task that never ran is not Closed (SPEC-153 OLC-006). The onboarding task of a `pending`
  // sandbox waits for a person's Start onboarding, as a prepared task waits for Start now (in line
  // with the queued tasks); any other will not start by itself and sits with the stopped ones.
  if (status === 'closed' && task.not_started) {
    if (task.awaits_start_onboarding) return { glyph: '◇', icon: 'st-prepared', tone: 'queued', label: 'Waits for Start onboarding', group: 'working', notStarted: true };
    return { glyph: '◇', icon: 'st-prepared', tone: 'stopped', label: 'Not started', group: 'ended', notStarted: true };
  }
  if (status === 'closed') return { glyph: '✓', icon: 'st-closed', tone: 'closed', label: 'Closed', group: 'ended' };
  if (status === 'stopped_cancelled') return { glyph: '■', icon: 'st-stopped', tone: 'stopped', label: STOP_LABELS[status], group: 'ended' };
  if (status in STOP_LABELS) return { glyph: '▲', icon: 'st-crashed', tone: 'stopped-abnormal', label: STOP_LABELS[status], group: 'ended' };
  if (status in FAIL_LABELS) return { glyph: '✕', icon: 'st-failed', tone: 'failed', label: FAIL_LABELS[status].replace('Claude', agentOf(task)), group: 'ended' };
  return { glyph: '?', icon: 'st-stopped', tone: 'stopped', label: 'Unknown state', group: 'ended', detail: status };
}

/** A parked task as the idle running task it was, with no live overlay (SPEC-512 PRK-004). */
function asIdleRun(task) {
  return { ...task, status: 'running', staging_wait: null, gate_wait: null, provider_wait: null, background_shells: 0, yulius_wait: false, merge_armed: false, candidate_pending: false, pause: null };
}

// Keep the more specific reason already shown for a person's decision or failing PR.
function parkedWorkStatus(task, shown) {
  if (shown.group !== 'done') return shown;
  if (workLeft(task) || task.goal_unfinished === true) {
    return statusInfo({ ...asIdleRun(task), activity: 'waiting' });
  }
  return task.parked_needs_you === true ? YOUR_TURN : shown;
}

/** What a parked task's row says (SPEC-512 PRK-005). */
export const PARKED_LINE = 'Parked to free its session · resumes when you write to it';

/** What a queued task waits for because of a supertask (SPEC-071): task numbers, or []. */
export function heldBy(task) {
  return Array.isArray(task.held_by) ? task.held_by.filter(Number.isInteger) : [];
}

/** "#3", "#3 and #5", "#3, #5 and #8"; past four, "#3, #5, #8 and 2 more". */
export function numbers(list) {
  const named = list.slice(0, list.length > 4 ? 3 : 4).map((n) => `#${n}`);
  const rest = list.length - named.length;
  if (rest) return `${named.join(', ')} and ${rest} more`;
  return named.length > 1 ? `${named.slice(0, -1).join(', ')} and ${named[named.length - 1]}` : named.join('');
}

/** "resets ~14:20" (or "~Tuesday 14:20", "~Oct 12") from a reset time; '' when unknown. */
export function resetAround(iso) {
  const label = iso ? resetLabel(iso) : '';
  if (!label) return '';
  return label === 'Resetting now' ? 'resets now' : label.replace(/^Resets (at )?/, 'resets ~');
}

/**
 * "Paused: no subscription has capacity left (resets ~14:20)" for a paused task (ROT-010): it
 * pauses only when every subscription is used up, and continues by itself.
 */
export function pausedLine(task) {
  // Not capacity: no account of its agent is usable (none connected, or every one must sign in
  // again), so it waits for one (SPEC-246, SPEC-503).
  if (task.waits_for_account) return `Waiting for ${aName(agentOfHarness(task.harness))} account: none is usable (Subscriptions)`;
  const reset = resetAround(task.resumes_at);
  return `Paused: no subscription has capacity left${reset ? ` (${reset})` : ''}`;
}

/**
 * Why a live run is paused, in words (SPEC-191 PAU-003): "Paused for a Yulius update. It
 * continues by itself." or "Paused by @alice", and "pausing at the end of its turn" while the
 * pause has not taken hold (its run could not be frozen).
 */
export function pauseLine(pause) {
  if (pause.by === 'update') return pause.pending ? `Pausing for a ${BRAND.name} update at the end of its turn` : `Paused for a ${BRAND.name} update. It continues by itself.`;
  const who = pause.user && pause.user.login ? `@${pause.user.login}` : 'a person';
  return `Paused by ${who}${pause.pending ? ' · pausing at the end of its turn' : ''}`;
}

/**
 * The second line of a task row (sidebar, Tasks page): what the agent is doing, or what the user
 * should do, in words — the reason of a browser request, the current step, or the state.
 */
export function activityLine(task, info = statusInfo(task)) {
  const notice = info.group === 'needs' ? task.needs_you_notice : null;
  if (notice && (notice.happened || notice.action)) {
    return [notice.happened, notice.action].filter(Boolean).join(' · ').replaceAll('`', '');
  }
  if (info.staging && info.group === 'working' && !info.paused) return task.staging_wait;
  if (info.gate && info.group === 'working' && !info.paused) return GATE_WAIT_LINE;
  if (info.provider && info.group === 'working' && !info.paused) return PROVIDER_WAIT_LINE;
  if (task.status === 'parked') return PARKED_LINE;
  if (info.paused) return pauseLine(info.paused);
  if (info.request) return info.request.reason || 'Do something in the sandbox browser';
  if (info.held) return 'A prompt was held · choose what to do';
  if (info.shells) return shellsLine(info.shells, info.shellsSince);
  if (info.waits) return WAITS_LINE;
  if (info.pr) return info.label;
  const steps = task.steps || {};
  if (task.status === 'running') {
    if (task.activity === 'done') return steps.total ? `Goal achieved · ${steps.done || 0}/${steps.total} steps` : 'Goal achieved';
    if (task.activity === 'needs_attention') {
      // What Yulius asks for itself, Claude Code's question in the terminal, or a flag that says
      // nothing of why (SPEC-472).
      const why = task.attention;
      if (why && why.kind === 'yulius' && (why.action || why.problem)) return why.action || why.problem;
      if (why && why.kind === 'terminal') return 'Approve or answer in the terminal';
      // A flag whose request says it (a goal pause): the request, as the row's label does.
      if (task.needs_you && task.needs_you.action) return task.needs_you.action.replaceAll('`', '');
      return 'Look at its terminal';
    }
    if (task.activity === 'waiting') {
      if (steps.total && steps.done >= steps.total) return 'All steps done — review it';
      // Nothing open and nothing asked: not the person's turn (SPEC-429).
      return info.answered ? 'Agent answered — nothing asked of you' : 'Agent replied — your turn';
    }
    if (steps.total) return `Step ${Math.min((steps.done || 0) + 1, steps.total)}/${steps.total}${steps.current ? ` · ${steps.current}` : ''}`;
    return 'Working';
  }
  if (task.status === 'chained') {
    const after = task.after;
    if (after && after.blocked) return after.blocked;
    if (after && after.rule) return `Starts by itself when ${after.rule}`;
    return after ? `Starts by itself when #${after.number} is done` : info.label;
  }
  if (task.status === 'prepared') return preparedLine(task);
  if (task.status === 'waiting_capacity') return pausedLine(task);
  // The server's sentence first: it says what each holder is doing (SPEC-689 QWT-004).
  if (task.status === 'queued' && task.queue_reason) return task.queue_reason;
  if (task.status === 'queued' && heldBy(task).length) return supertaskLine(task);
  if (info.group === 'ended' && steps.total) return `${info.label} · ${steps.done || 0}/${steps.total} steps`;
  return info.label;
}

/** How a prepared task starts, in a sentence (SPEC-105). */
export function preparedLine(task) {
  return task.start_at ? `It starts by itself ${whenLabel(task.start_at)}.` : 'It starts when you press Start now.';
}

/** Why a queued task waits for a supertask, in a sentence (SPEC-071): what the page says when the server sent none. */
export function supertaskLine(task) {
  const held = heldBy(task);
  if (task.supertask) return `It starts once ${numbers(held)} ${held.length === 1 ? 'finishes' : 'finish'}, then runs alone; the project's other tasks wait for it.`;
  return `It starts once ${numbers(held)} ${held.length === 1 ? 'is' : 'are'} done: a supertask runs alone in this project.`;
}

/**
 * statusInfo plus what only the live store knows: a browser action request from the agent makes
 * a live task "Needs you in the browser", and the pull request of a finished turn makes it
 * "Done" (tested: checks green or not required and no conflict with its base, or merged), "In
 * review" (checks running, or a conflict) or "Needs you" (checks failing) (#35). `actionRequests` is store.state.actionRequests and `pr` the
 * task's pull request from store.pullsOf(). The sidebar, the Tasks page, the task header and the
 * Git page all use this, so they always agree.
 *
 * The one rule for Done (SPEC-001 TSK-014): the last turn ended cleanly, nothing needs the user,
 * no background shell is left, and the work is evidently complete — Claude Code recorded the goal
 * as achieved (activity `done`), or no declared work is left (the plan complete, the spec not
 * saying otherwise: SPEC-491) and the pull request is tested. Failing
 * checks need the user once the agent stopped; a background shell, or the agent waiting in
 * `yulius wait`, keeps it Working (SPEC-085); checks still running (without an achieved goal) are
 * In review. The group `needs` is what Home and the tabs count: "Needs you" means a person has to
 * act.
 */
export function taskInfo(task, actionRequests, pr) {
  // A parked task is shown where it was, as its idle run would be, marked parked (SPEC-512 PRK-004).
  if (task.status === 'parked') {
    const shown = parkedWorkStatus(task, taskInfo(asIdleRun(task), actionRequests, pr));
    // A parked task requires a person's action to resume.
    const waits = shown.group === 'working' ? { icon: 'st-attention', tone: 'attention', group: 'needs' } : {};
    const merged = { ...shown, ...waits, label: `${shown.label} · parked`, parked: true };
    if (merged.group === 'needs' && task.needs_you_notice) {
      merged.notice = task.needs_you_notice;
      if (!merged.detail) merged.detail = [task.needs_you_notice.happened, task.needs_you_notice.action].filter(Boolean).join(' — ');
    }
    return merged;
  }
  let info = taskInfoOf(task, actionRequests, pr);
  if (info.group === 'needs' && task.needs_you_notice) {
    info = {
      ...info,
      notice: task.needs_you_notice,
      detail: info.detail || [task.needs_you_notice.happened, task.needs_you_notice.action].filter(Boolean).join(' — '),
    };
  }
  // Another live task claims paths this one claims (SPEC-493 SCO-002): said beside the rest, a
  // stalled pull request's mark too; the detail names them when nothing else is said.
  const overlaps = (task.overlaps || []).filter((o) => o && o.task_number);
  if (overlaps.length && info.group !== 'ended') {
    const named = overlaps.map((o) => `#${o.task_number}`).join(', ');
    const detail = overlaps.map((o) => `#${o.task_number} ${o.task_title}: ${(o.patterns || []).join(', ')}`).join('; ');
    info = { ...info, label: `${info.label} · overlaps ${named}`, detail: info.detail || `Claims overlap ${detail}` };
  }
  // Its open pull request made no progress for an hour while its CI was idle (SPEC-444 PRN-009):
  // Yulius told the task; the list shows it until the pull request moves. Its group stays.
  if (task.pr_stalled && !info.paused && info.group !== 'ended') return { ...info, tone: 'attention', label: `${info.label} · PR stalled`, detail: task.pr_stalled, stalled: true };
  return info;
}

function taskInfoOf(task, actionRequests, pr) {
  const info = statusInfo(task);
  // A paused run does nothing until it resumes: that is what it shows (SPEC-191).
  if (info.paused) return info;
  // A prompt typed into the session was held before it reached the agent (TSK-013).
  if (task.held_prompt && info.group !== 'ended') return { ...info, icon: 'st-attention', tone: 'attention', label: 'Prompt held · your choice', group: 'needs', held: task.held_prompt };
  // The agent asked a person to do something only a person can (`needs_you`, SPEC-134): it stays
  // here until someone writes to the task or the agent resolves it, whatever the agent does meanwhile.
  // Its label is plain text (a title, a notification): `backticks` around code are dropped (SPEC-327).
  const plain = (text) => text && text.replaceAll('`', '');
  if (task.needs_you && info.group !== 'ended') return { ...info, icon: 'st-attention', tone: 'attention', label: `${task.needs_you.decision ? 'Needs your decision' : 'Needs you'}: ${plain(task.needs_you.action)}`, group: 'needs', detail: plain(task.needs_you.problem) || undefined, needsYou: task.needs_you };
  const map = actionRequests && actionRequests.get(task.sandbox_id);
  if (map && info.group !== 'ended') {
    for (const [tabId, request] of map) {
      if (request.task_id === task.id) return { ...info, icon: 'globe', tone: 'attention', label: 'Needs you in the browser', group: 'needs', detail: request.reason, request: { ...request, tab_id: tabId } };
    }
  }
  // The agent finished and its pull request exists (#35): done once it is tested — checks green
  // or not required — or merged; in review while checks run; needs you when they fail.
  // Only after a finished turn: a task waiting for approval (needs_attention) or working is not done (#68).
  // A plan with open steps is not finished work, whatever its pull request says (#139), and nor is
  // a spec that does not say done (SPEC-491 DON-004): the task's own state shows ("Your turn");
  // failing checks still need you. The server counts the same way (`AttentionFacts` in
  // yulius-domain).
  const finished = task.status === 'running' && (task.activity === 'waiting' || task.activity === 'done');
  if (finished && info.staging) return { ...info, pr };
  // A merge the red gate holds waits for the gate's repair, whatever its own checks say
  // (SPEC-688 GHW-004).
  if (finished && info.gate) return { ...info, pr };
  // So does a wait for the provider (SPEC-712): its checks are told once the task is woken.
  if (finished && info.provider) return { ...info, pr };
  // Yulius settles an achieved goal's integration failure first, whatever its checks say, as
  // `AttentionFacts::group` does (SPEC-621 FIN-004).
  if (finished && task.activity === 'done' && task.candidate_pending === true) return { ...info, pr };
  if (pr && finished && (pr.state === 'open' || pr.state === 'merged')) {
    if (pr.state === 'open' && pr.checks === 'failure') {
      // Failing checks are the person's only once the agent stopped. While its background work
      // runs or it waits for Yulius, it goes on by itself and sees them (SPEC-085 STT-003).
      if (goesOn(task)) {
        const shells = backgroundShells(task);
        const going = shells ? stillWorking(shells, task.background_shells_since) : { ...WAITING_ON_YULIUS };
        return { ...info, ...going, label: `${going.label} · PR #${pr.number} checks failing`, pr };
      }
      return { ...info, icon: 'branch', tone: 'attention', label: `PR #${pr.number} · checks failing`, group: 'needs', pr };
    }
    // CI could not run (disk, a timeout, the host): not the code, and nothing for a person yet; the
    // agent is told to run it again (S5).
    if (pr.state === 'open' && pr.checks === 'error') return { ...info, icon: 'branch', tone: 'waiting', label: `In review · PR #${pr.number} · CI could not run (not the code)`, group: 'working', pr };
    if (workLeft(task)) return info;
    const shells = backgroundShells(task);
    if (shells) return { ...info, ...stillWorking(shells, task.background_shells_since), pr };
    const done = { ...info, ...DONE, label: pr.state === 'merged' ? `Done · PR #${pr.number} merged` : `Done · PR #${pr.number}`, pr };
    // An achieved goal is done whatever the checks are still doing (TSK-014), unless its merge
    // is armed (SPEC-487 CHN-001).
    if (task.activity === 'done' && task.merge_armed !== true) return done;
    // Its agent waits for its checks or the merge it armed: not done before that (SPEC-130 DMD-003).
    if (task.yulius_wait === true) return { ...info, pr };
    // Tested means it would merge as it is: known green (or no required checks) and no conflict
    // with its base (SPEC-491 DON-001); running or unreadable checks are not. Of a conflict the
    // pull request watch tells its agent, which goes on by itself.
    if (pr.state === 'open' && !['success', 'none'].includes(pr.checks)) return { ...info, icon: 'branch', tone: 'waiting', label: `In review · PR #${pr.number} · ${pr.checks === 'pending' ? 'checks running' : 'checks not known yet'}`, group: 'working', pr };
    if (pr.state === 'open' && pr.conflicts === true) return { ...info, icon: 'branch', tone: 'waiting', label: `In review · PR #${pr.number} · conflicts with ${pr.base || 'its base'}`, group: 'working', pr };
    return done;
  }
  return info;
}

/**
 * The counter a task adds to on Home's cards and the sandbox tabs (#170), from its taskInfo:
 * `needs`, `queued` (queued, chained, prepared, or the onboarding task waiting for Start
 * onboarding: the Working group's tasks in line) or `working` (the rest of the Working group), or
 * null for Done and ended tasks. So a card's working + queued is the sidebar's Working count. The
 * server counts the same way (`AttentionFacts::group`).
 */
export function counter(task, info) {
  if (info.group === 'needs') return 'needs';
  if (info.group !== 'working') return null;
  const inLine = task.status === 'queued' || task.status === 'chained' || task.status === 'prepared' || info.notStarted === true;
  return inLine ? 'queued' : 'working';
}

const RANK = { read: 1, write: 2, admin: 3 };

/** Whether an access level satisfies a minimum ('read' | 'write' | 'admin'). */
export function allows(access, minimum) {
  return (RANK[access] || 0) >= (RANK[minimum] || 99);
}

/**
 * Who owns `task` when it is not `me` (the viewer's login), else null: only a task's owner steers
 * it, as it acts on GitHub with their token (SPEC-070, SPEC-490).
 */
export function otherOwner(task, me) {
  const owner = task && task.owner && task.owner.login;
  return owner && me && owner !== me ? owner : null;
}

/**
 * Actions available for a task given sandbox access (UI-013, §6.3) and the viewer's login `me`,
 * by the server's one rule (SPEC-490, ADR-0331): anyone who may work in the project tidies a task
 * (stop, archive, restore, delete), and everything that steers it is its owner's. `pr` is the
 * task's pull request (store.pullsOf()), so a task the sidebar shows as Done can be archived or
 * deleted. A playground's `guest` tidies only their own tasks there.
 */
export function taskActions(task, access, pr, me, guest = false) {
  const owner = otherOwner(task, me);
  const tidy = allows(access, 'write') && !(guest && owner);
  const write = tidy && !owner;
  const live = isLive(task.status);
  // A chained or prepared task waits to start (TSK-012, SPEC-105): Start now or Cancel.
  const prepared = task.status === 'prepared';
  const chained = task.status === 'chained' || prepared;
  const ended = !live && !chained;
  const finished = live && taskInfo(task, null, pr).group === 'done';
  return {
    // A stopping task can be stopped again: a stop whose session could not be ended is retried
    // (SPEC-065).
    stop: tidy && (live || chained || task.status === 'parked'),
    // A person pauses a running task and resumes it (SPEC-191 PER-006); an update's pause ends
    // by itself.
    pause: write && task.status === 'running' && !task.pause,
    resume: write && Boolean(task.pause && task.pause.by === 'person'),
    startNow: write && chained,
    schedule: write && prepared,
    continue: write && ended && !task.archived,
    // Run on another subscription (SPEC-447 MOV-001): a running or waiting task moves in its
    // session, an ended one continues there; a person's pause is resumed first (PER-005).
    // A parked task resumes where it ran (SPEC-512 PRK-005): no move.
    move: write && !task.archived && task.status !== 'parked' && ((['running', 'waiting_capacity'].includes(task.status) && !(task.pause && task.pause.by === 'person')) || ended),
    deliver: write && !task.archived,
    feedback: allows(access, 'read'),
    // A finished task (Done by the one rule of taskInfo: goal achieved, or plan complete with its
    // pull request merged or tested, and no shell left) is closed as it is archived (TSK-014) or
    // deleted (SPEC-039).
    archive: tidy && (ended || finished) && !task.archived,
    restore: tidy && task.archived,
    delete: tidy && (ended || chained || finished) && task.status !== 'stopping',
    // Someone else's task: control is taken, or asked of an owner who asks first (SPEC-070,
    // SPEC-510), from wherever its menu opens.
    askControl: tidy && Boolean(owner),
  };
}
