// Views and rules the mock's routes share.

import { counter, taskInfo } from '../status.js';
import { fail, iso, LIVE, MIN } from './base.js';
import { seededDb } from './seed.js';
import { usableOf } from './routes/auth.js';
import { providerOfTask } from './routes/tasks.js';

// ------------------------------------------------------------------ helpers

function stepsSummary(task) {
  const list = task.stepsList;
  const current = list.find((s) => s.status === 'in_progress');
  // Skipped steps count as finished (STP-005); progress is weighted by declared effort (STP-006).
  const finished = list.filter((s) => s.status === 'done' || s.status === 'skipped');
  const effort = (s) => Math.min(3, Math.max(1, s.effort || 1));
  const total = list.reduce((sum, s) => sum + effort(s), 0);
  const finishedEffort = finished.reduce((sum, s) => sum + effort(s), 0);
  const percent = total ? Math.floor((finishedEffort * 100) / total) : 0;
  // The share in progress ends at the cumulative floor, as the server computes it (SPEC-159).
  const activeEffort = list.filter((s) => s.status === 'in_progress').reduce((sum, s) => sum + effort(s), 0);
  const active_percent = total ? Math.min(100, Math.floor(((finishedEffort + activeEffort) * 100) / total)) - percent : 0;
  // The plan's size when its first step was finished, sent where the plan has more steps now.
  const first = Number.isInteger(task.stepsFirst) && task.stepsFirst > 0 && task.stepsFirst < list.length ? { first_total: task.stepsFirst } : {};
  return { done: finished.length, total: list.length, current: current ? current.title : null, percent, active_percent, ...first };
}


/** The email of the subscription named `label` (SPEC-244), `null` while unknown. */
function accountEmailOf(label) {
  const account = label && seededDb ? seededDb.accounts.find((a) => a.label === label) : null;
  return account ? account.email ?? null : null;
}

function summary(task) {
  const idleRun = ['running', 'parked'].includes(task.status) && ['waiting', 'done'].includes(task.activity);
  return {
    id: task.id, sandbox_id: task.sandbox_id, number: task.number, title: task.title, harness: task.harness,
    harness_choice: task.harness_choice || 'chosen',
    status: task.status, activity: ['running', 'waiting_capacity', 'parked'].includes(task.status) ? task.activity : null,
    branch: task.branch, origin: task.origin, created_by: task.created_by, created_at: task.created_at, updated_at: task.updated_at,
    // Since when it is in its state and working (SPEC-087).
    state_since: task.state_since || task.updated_at, working_since: task.working_since ?? null,
    // The owner, whose GitHub token the task uses, and a waiting request for control (SPEC-070).
    owner: { ...ownerOf(task) }, control_request: task.controlRequest ? { by: { ...task.controlRequest.by }, at: task.controlRequest.at } : null,
    // Who handed it over on request and may take it back (SPEC-490 OWN-009).
    control_from: task.controlFrom ? { ...task.controlFrom } : null,
    // Whether its owner wants to be asked before anyone takes control (SPEC-510 TKC-005).
    owner_asks_first: Boolean(task.ownerAsksFirst),
    // What the agent asked a person to do (`needs_you`, SPEC-134).
    needs_you: task.needs_you ? { ...task.needs_you } : null,
    ...(task.status === 'parked' && typeof task.parked_needs_you === 'boolean' ? { parked_needs_you: task.parked_needs_you, parked_pr: task.parked_pr } : {}),
    ...(task.staging_outcome ? { staging_outcome: task.staging_outcome } : {}),
    ...(task.staging_wait ? { staging_wait: task.staging_wait } : {}),
    ...(task.needs_you_notice ? { needs_you_notice: { ...task.needs_you_notice } } : {}),
    // Why it reads needs_attention (SPEC-472): the flag's reason, only while it reads that flag.
    attention: task.status === 'running' && task.activity === 'needs_attention' && task.attention ? { ...task.attention } : null,
    steps: stepsSummary(task), archived: task.archived, account_label: task.account_label,
    ...(task.account_id ? { account_id: task.account_id } : {}),
    resumes_at: task.status === 'waiting_capacity' ? task.resumes_at || null : null,
    // No account of its provider usable (SPEC-246, SPEC-503): it waits for one, not for capacity.
    waits_for_account: task.status === 'waiting_capacity' && Boolean(seededDb) && !usableOf(seededDb, providerOfTask(task)),
    // Chained tasks (TSK-012) and a held prompt (TSK-013).
    after: task.afterLink ? { ...task.afterLink } : null,
    next: (task.nextLinks || []).map((link) => ({ ...link })),
    // Forks (SPEC-628 FRK-008): where this one came from, and its forks.
    ...(task.forkedFrom ? { forked_from: { ...task.forkedFrom } } : {}),
    ...(task.forkLinks && task.forkLinks.length ? { forks: task.forkLinks.map((link) => ({ ...link })) } : {}),
    held_prompt: task.heldPrompt ? { ...task.heldPrompt } : null,
    ...(task.mode ? { mode: task.mode } : {}),
    // How Auto chose the mode and workflow (TSK-015).
    auto: task.auto ? { ...task.auto } : null,
    // A supertask, and what a queued task waits for because of one (SPEC-071).
    supertask: Boolean(task.supertask),
    held_by: task.status === 'queued' ? [...(task.heldBy || [])] : [],
    // What a queued task waits for (SPEC-512 PRK-007): a test sets it with `touchTask`; a
    // supertask's hold says what each holder is doing and what clears it (SPEC-689 QWT-002).
    // Never empty for a queued task, as on the server: one nothing holds starts at the queue's
    // next pass.
    queue_reason: task.status !== 'queued' ? null : task.queue_reason || ((task.heldBy || []).length ? mockHoldReason(seededDb, task) : 'Starting: a session is free'),
    // A prepared task's time (SPEC-105).
    start_at: task.status === 'prepared' ? task.start_at || null : null,
    // Background shells an idle agent left running (TSK-014).
    background_shells: task.status === 'running' ? task.background_shells ?? null : null,
    background_shells_since: task.status === 'running' && task.background_shells ? task.background_shells_since ?? null : null,
    // The idle agent waits in `yulius wait` (SPEC-085 STT-002).
    yulius_wait: task.status === 'running' && (task.activity === 'waiting' || task.activity === 'done') && task.yulius_wait === true,
    merge_armed: task.status === 'running' && (task.activity === 'waiting' || task.activity === 'done') && task.merge_armed === true,
    // An achieved goal's integration failure not cleared yet (SPEC-621 FIN-004): absent when false, as the server sends it.
    ...(task.status === 'running' && task.activity === 'done' && task.candidate_pending === true ? { candidate_pending: true } : {}),
    // Claude Code last recorded the goal as set, not met or failed (SPEC-429).
    goal_unfinished: idleRun && task.goal_unfinished === true,
    // Its spec says its work is not finished (SPEC-491 DON-004).
    spec_unfinished: idleRun && task.spec_unfinished === true,
    // A resting task that never ran, and the onboarding task a `pending` sandbox waits for (SPEC-153).
    not_started: task.status === 'closed' && task.neverRan === true,
    awaits_start_onboarding: task.status === 'closed' && task.neverRan === true && task.awaitsStart === true,
    // Why its live run is paused (SPEC-191 PAU-001): an update holds it, or a person paused it.
    pause: (task.status === 'running' || task.status === 'switching') && task.pause ? { ...task.pause } : null,
    // Its open pull request made no progress for an hour (SPEC-444 PRN-009).
    pr_stalled: task.status === 'running' ? task.pr_stalled ?? null : null,
    // Other live tasks whose scope claims overlap this one's (SPEC-493 SCO-002).
    overlaps: task.status === 'running' ? (task.overlaps ?? []).map((o) => ({ ...o })) : [],
    // Its armed merge waits for the repair of the integration branch's red gate (SPEC-688 GHW-004).
    gate_wait: task.status === 'running' && task.gate_wait ? { ...task.gate_wait } : null,
  };
}

/**
 * What a new queued task waits for because of a supertask (SPEC-071), by the server's rule: any
 * task waits for the project's pending supertasks (a supertask only for earlier ones), and a
 * supertask also for the project's working tasks. Done tasks hold nothing.
 */
function mockHeldBy(db, task) {
  const done = (t) => t.status === 'running' && t.activity === 'done';
  const pending = (t) => t.supertask && ['queued', 'starting', 'running', 'switching', 'waiting_capacity'].includes(t.status) && !done(t);
  const working = (t) => ['starting', 'running', 'switching', 'stopping'].includes(t.status) && !done(t);
  return db.tasks
    .filter((t) => t.sandbox_id === task.sandbox_id && t.id !== task.id && !t.archived)
    .filter((t) => (pending(t) && (!task.supertask || t.number < task.number)) || (task.supertask && working(t)))
    .map((t) => t.number)
    .sort((a, b) => a - b);
}

/** Whether a running task's turn ended with nothing left going on by itself (the server's `goes_on`): no background shell, no `yulius wait`, no armed merge. It holds as before; only its words differ. */
function mockTurnEnded(t) {
  return t.status === 'running' && (t.activity === 'waiting' || t.activity === 'done') && !t.background_shells && !t.yulius_wait && !t.merge_armed;
}

/** "#3", "#3 and #5", "#3, #5 and #8"; past four, "#3, #5, #8 and 2 more" (the server's `numbers_text`). */
function mockNumbers(list) {
  const named = list.slice(0, list.length > 4 ? 3 : 4).map((n) => `#${n}`);
  const rest = list.length - named.length;
  if (rest) return `${named.join(', ')} and ${rest} more`;
  return named.length > 1 ? `${named.slice(0, -1).join(', ')} and ${named[named.length - 1]}` : named.join('');
}

/** The server's sentence for a supertask's hold (SPEC-689 QWT-002, `hold_reason` in `supertask.rs`). */
function mockHoldReason(db, task) {
  const held = task.heldBy || [];
  if (!held.length) return null;
  // What each holder is doing.
  const says = (n) => {
    const t = db && db.tasks.find((x) => x.sandbox_id === task.sandbox_id && x.number === n);
    if (!t) return `#${n} is working`;
    if (t.status === 'starting') return `#${n} is starting`;
    if (t.status === 'stopping') return `#${n} is being stopped`;
    if (t.status === 'switching') return `#${n} is moving to another subscription`;
    if (t.status === 'waiting_capacity') return `#${n} waits for a subscription with capacity`;
    if (t.status === 'queued' && (t.heldBy || []).length) return `#${n} itself waits for ${mockNumbers(t.heldBy)}`;
    // A queued supertask that nothing holds: what its own reason says (the server's `Unheld`).
    if (t.status === 'queued') {
      const own = t.queue_reason || '';
      if (own.startsWith('Waiting for the Yulius update')) return `#${n} waits for the Yulius update to finish`;
      if (own.startsWith('Waiting for a free session')) return `#${n} waits for a free session`;
      if (own.startsWith('A session is free, but')) return `#${n} waits for a start of the queue that has not returned for over 5 min`;
      return `#${n} is next to start`;
    }
    const who = (t.owner || t.created_by).login;
    if (mockTurnEnded(t)) return `#${n} waits for its person, @${who}`;
    if (t.pause && t.pause.by === 'person') return `#${n} is paused by a person`;
    return t.activity === 'needs_attention' ? `#${n} needs its person, @${who}` : `#${n} is working`;
  };
  const said = held.slice(0, held.length > 4 ? 3 : 4).map(says);
  if (held.length > said.length) said.push(`${held.length - said.length} more hold it too`);
  const named = mockNumbers(held);
  const ends = 'done, parked, stopped or closed';
  if (task.supertask) return `Supertask: it starts once ${named} ${held.length === 1 ? 'is' : 'are'} ${ends}, then runs alone. ${said.join('; ')}.`;
  return held.length === 1
    ? `Queued after supertask ${named}, which runs alone in this project. ${said.join('; ')}. It starts when ${named} is ${ends}.`
    : `Queued after supertasks ${named}, which run alone in this project, one after the other. ${said.join('; ')}. It starts when they are ${ends}.`;
}

/** Links `task` to run after `before` (TSK-012); both summaries show the chain. */
function chainAfter(task, before, rule = null) {
  task.afterLink = { task_id: before.id, number: before.number, title: before.title, status: before.status, blocked: null, rule };
  before.nextLinks = [...(before.nextLinks || []), { task_id: task.id, number: task.number, title: task.title, status: task.status, blocked: null }];
}

/** Where a stage sits in the profile: the next environment, promotion, or nothing (domain `position`). */
function position(profile, stage, environment) {
  const envs = Array.isArray(profile.environments) ? profile.environments : [];
  const integration = envs.filter((e) => e.after === 'integration');
  const production = envs.filter((e) => e.after === 'production');
  if (stage === 'none') return { kind: 'no_pr' };
  if (stage === 'pr_open') return { kind: 'pr_open' };
  if (stage === 'merged_integration') return integration[0] ? { kind: 'env', env: integration[0] } : { kind: 'promote' };
  if (stage === 'env_done') {
    const i = integration.findIndex((e) => e.name === environment);
    if (i >= 0) return integration[i + 1] ? { kind: 'env', env: integration[i + 1] } : { kind: 'promote' };
    const j = production.findIndex((e) => e.name === environment);
    if (j >= 0 && production[j + 1]) return { kind: 'env', env: production[j + 1] };
    return { kind: 'done' };
  }
  if (stage === 'promoted') return production[0] ? { kind: 'env', env: production[0] } : { kind: 'done' };
  return { kind: 'done' };
}

function specProblems(task) {
  return task.number === 12 && task.sandbox_id === 'sb_studio' ? ['Plan: 3 unchecked items without notes', 'Missing section: Verification'] : [];
}

/** `Delivery` of a task: next actions the domain accepts now, blocked ones with the reason. */
/**
 * Check results the GitHub App may not read (#111), as the server reports them: the studio
 * sandbox's App lacks "Commit statuses", so its results come from check runs alone. The link to
 * the App's permissions is for instance administrators only.
 */
function checksAccess(db, sandbox) {
  if (sandbox.id !== 'sb_studio') return null;
  const repo = `${sandbox.repo.owner}/${sandbox.repo.name}`;
  return {
    repo,
    missing: ['Commit statuses'],
    read_from: ['check runs'],
    message: `Yulius can't read commit statuses for ${repo}: the GitHub App needs the 'Commit statuses: read' permission. Results come from check runs only.`,
    settings_url: db.me.user.is_superadmin || db.me.user.is_instance_admin ? `https://github.com/organizations/${sandbox.repo.owner}/settings/apps/yulius-quartio-studio/permissions` : null,
  };
}

function delivery(db, task) {
  const sandbox = sandboxOf(db, task.sandbox_id);
  const profile = sandbox.profile;
  const state = task.delivery || { stage: 'none', environment: null, pr: null };
  const problems = specProblems(task);
  const stepsOpen = task.stepsList.filter((s) => s.status !== 'done' && s.status !== 'skipped').length;
  const next = [];
  const blocked = [];
  const pos = position(profile, state.stage, state.environment);
  if (sandbox.playground) {
    if (state.stage === 'none') {
      const reason = !task.branch ? 'the task has no branch yet' : problems.length ? problems[0] : stepsOpen ? `${stepsOpen} plan steps are still open` : null;
      if (reason) blocked.push({ action: 'merge', reason });
      else next.push('merge');
    }
  } else if (pos.kind === 'no_pr') {
    if (task.branch === null) blocked.push({ action: 'open_pr', reason: 'the task has no branch yet' });
    else if (problems.length) blocked.push({ action: 'open_pr', reason: `the task spec is not valid: ${problems[0]}` });
    else next.push('open_pr');
  } else if (pos.kind === 'pr_open') {
    const checks = state.pr ? state.pr.checks : 'none';
    // As the server: checks that can't be read never count as passed (#111).
    if (profile.require_checks !== false && checks === 'unknown') blocked.push({ action: 'merge', reason: 'the pull request\u2019s checks can\u2019t be read, so they don\u2019t count as passed' });
    else if (profile.require_checks !== false && checks !== 'success') blocked.push({ action: 'merge', reason: `checks are ${checks}; the profile requires green checks` });
    else if (stepsOpen) blocked.push({ action: 'merge', reason: `${stepsOpen} plan steps are still open` });
    else next.push('merge');
  } else if (pos.kind === 'env') {
    if (pos.env.command) next.push(`run_env:${pos.env.name}`);
    if (pos.env.verify === 'manual') next.push(`confirm_env:${pos.env.name}`);
  } else if (pos.kind === 'promote') {
    next.push('promote');
  }
  const pull = state.pr ? { ...state.pr, checks: state.pr.state === 'open' ? state.pr.checks : 'none' } : null;
  return {
    stage: state.stage,
    evidence: state.evidence,
    environment: state.stage === 'env_done' ? state.environment : null,
    pr: pull,
    spec_path: task.stepsList.length && task.branch ? `docs/specs/2026-10-07-${task.branch.replace('feat/', '')}.md` : null,
    spec_valid: problems.length === 0 && task.stepsList.length > 0,
    spec_problems: task.stepsList.length ? problems : ['No spec is registered and none under docs/specs names this task.'],
    steps_open: stepsOpen,
    next_actions: next,
    blocked,
    notes: [],
    checks_access: pull && pull.state === 'open' ? checksAccess(db, sandbox) : null,
  };
}

/** Advance every task of the sandbox for which `envName` is due (after a run or confirmation). */
function advanceEnvironment(db, sandbox, envName) {
  const envs = sandbox.profile.environments || [];
  const production = envs.filter((e) => e.after === 'production');
  for (const task of db.tasks.filter((t) => t.sandbox_id === sandbox.id && t.delivery)) {
    const pos = position(sandbox.profile, task.delivery.stage, task.delivery.environment);
    if (pos.kind !== 'env' || pos.env.name !== envName) continue;
    const last = production.length && production[production.length - 1].name === envName;
    task.delivery = { ...task.delivery, stage: last ? 'production_done' : 'env_done', environment: last ? null : envName };
    touch(db, task);
  }
}

/** Waiting states in which a task that never started takes queued messages (SPEC-052). */
const WAITING = new Set(['queued', 'chained', 'prepared', 'waiting_capacity']);

/** Whether a task ever had a run: in the mock, every task past waiting in a queue or a chain. */
const hasStarted = (task) => task.started ?? !['queued', 'chained', 'prepared'].includes(task.status);

/** Whether the mock's person administers the instance: subscription emails are theirs (UI-022). */
const isAdmin = (db) => Boolean(db.me.user.is_instance_admin || db.me.user.is_superadmin);

/** The Claude Code a mock task's session runs: studio's #12 and #10 started before the last
 * release (SPEC-461 CCM-013), every other on the version new runs get. */
const taskCli = (db, task) => (CLI_BEHIND.has(task.id) ? db.claude.previous : db.claude.version);
const CLI_BEHIND = new Set(['tsk_studio_12', 'tsk_studio_10']);

function detail(db, task) {
  const live = LIVE.has(task.status);
  const ran = hasStarted(task) && (task.origin !== 'onboarding' || task.stepsList.some((s) => s.status === 'done'));
  const cli = ran ? taskCli(db, task) : null;
  const answered = task.number === 6 ? null : task.model;
  return {
    ...summary(task),
    ...(isAdmin(db) && task.account_label && accountEmailOf(task.account_label) ? { account_email: accountEmailOf(task.account_label) } : {}),
    spec_path: task.stepsList.length && task.branch ? `docs/specs/2026-10-07-${task.branch.replace('feat/', '')}.md` : null,
    worktree: task.branch ? `/srv/yulius/sandboxes/${task.sandbox_id.slice(3)}/worktrees/${task.number}` : null,
    attempts: ran ? [{ seq: 1, harness: task.harness, account_label: task.account_label || 'Claude #1', ...(isAdmin(db) && accountEmailOf(task.account_label || 'Claude #1') ? { account_email: accountEmailOf(task.account_label || 'Claude #1') } : {}), launch_kind: 'new', state: live ? 'live' : 'exited', started_at: task.created_at, ended_at: live ? null : task.updated_at, exit_code: live || task.status === 'stopped_crashed' ? null : 0, exit_reason: live ? null : task.status === 'stopped_crashed' ? 'exited code=None signal=Some(6) limit=pids' : 'normal', ...(answered ? { model: answered } : {}), ...(cli ? { cli_version: cli } : {}) }] : [],
    steps_list: task.stepsList,
    // Unknown usage stays null (task #6 never reported tokens).
    metrics: task.number === 6
      ? { wall_ms: Date.now() - Date.parse(task.created_at), active_ms: null, input_tokens: null, output_tokens: null, cache_read_tokens: null, cache_write_tokens: null, models: [], switches: 0, turns: null }
      : { wall_ms: Date.now() - Date.parse(task.created_at), active_ms: 41 * MIN, input_tokens: 182340, output_tokens: 23410, cache_read_tokens: 1204000, cache_write_tokens: 90210, models: [task.model], switches: task.number === 9 ? 1 : 0, turns: 17 },
    feedback: [],
    delivery: delivery(db, task),
    switches: task.number === 9 ? [{ at: iso(2 * MIN), reason: 'account exhausted', from: 'Claude Code (Claude #2)', to: 'Claude Code (Claude #4)' }] : [],
    request: task.prompt ?? task.title,
    // The task namer's English brief (SPEC-709).
    ...(task.brief ? { brief: task.brief } : {}),
    started: hasStarted(task),
    // What the task asks for, and the Claude Code its latest session runs (SPEC-461 CCM-012).
    model: task.model || 'claude-opus-5-5',
    model_default: task.model_default ?? (!task.model || task.effort === 'default'),
    effort_default: task.effort_default ?? (!task.effort || task.effort === 'default'),
    // The model its run was launched with while no subscription could run its own (SPEC-482).
    ...(task.fallback_model ? { fallback_model: task.fallback_model } : {}),
    ...(task.effort && task.effort !== 'default' ? { effort: task.effort } : { effort: 'high' }),
    ...(cli ? { cli_version: cli } : {}),
    ...(cli && live && cli !== db.claude.version ? { cli_moves_to: db.claude.version } : {}),
    cli_moves_stopped: Boolean(cli && live && cli !== db.claude.version && db.claude.movesStopped),
    ...(Array.isArray(task.wait_history) && task.wait_history.length ? { wait_history: task.wait_history.map((e) => ({ ...e })) } : {}),
  };
}

/** A task's pull request as the Git overview shows it (`TaskBranch.pr`), or null. */
function pullOf(task) {
  const pr = task.branch && task.delivery && task.delivery.pr;
  return pr ? { ...pr, checks: pr.state === 'open' ? pr.checks : 'none' } : null;
}

/**
 * The sandbox counters: the sidebar's groups by its rule (status.js taskInfo and counter, the
 * server's `AttentionFacts::group`), so a card, a tab and the sidebar never disagree (#147, #170).
 */
function recount(db) {
  for (const sandbox of db.sandboxes) {
    const counts = { running: 0, needs_attention: 0, queued: 0 };
    for (const t of db.tasks.filter((task) => task.sandbox_id === sandbox.id && !task.archived)) {
      const task = summary(t);
      const kind = counter(task, taskInfo(task, null, pullOf(t)));
      if (kind === 'needs') counts.needs_attention += 1;
      else if (kind === 'working') counts.running += 1;
      else if (kind === 'queued') counts.queued += 1;
    }
    sandbox.counts = counts;
  }
}

function emit(db, event) {
  const data = JSON.stringify(event);
  for (const socket of db.eventSockets) socket.push(data);
}

/**
 * A sandbox's pull requests may have changed (a delivery stage moved, a CI run was queued or
 * ended): the server says so and watching browsers read the Git overview again (SPEC-108).
 */
function announcePulls(db, sandboxId) {
  emit(db, { type: 'pulls.updated', sandbox_id: sandboxId });
}

/**
 * A clock that moves only when a test says (`pullclock=manual`, SPEC-144): the store plans its pull
 * request reads on it, and `advanceClock(ms)` runs the timers that come due on the way, in order.
 */
function manualClock(start) {
  let now = start;
  let nextId = 1;
  const timers = new Map(); // id → { at, fn, every }
  const add = (fn, ms, every) => {
    const id = nextId;
    nextId += 1;
    timers.set(id, { at: now + (Number(ms) > 0 ? Number(ms) : 0), fn, every }); // like setTimeout: NaN or less is 0
    return id;
  };
  return {
    now: () => now,
    setTimeout: (fn, ms) => add(fn, ms, 0),
    clearTimeout: (id) => { timers.delete(id); },
    setInterval: (fn, ms) => add(fn, ms, Number(ms) > 1 ? Number(ms) : 1),
    clearInterval: (id) => { timers.delete(id); },
    advance(ms) {
      if (!(ms >= 0)) throw new Error(`advanceClock takes a time to move forward, not ${ms}`);
      const end = now + ms;
      for (;;) {
        let next = null;
        for (const [id, timer] of timers) if (timer.at <= end && (!next || timer.at < next[1].at)) next = [id, timer];
        if (!next) break;
        const [id, timer] = next;
        now = timer.at;
        if (timer.every) timer.at += timer.every;
        else timers.delete(id);
        try { timer.fn(); } catch (error) { now = end; throw error; }
      }
      now = end;
    },
  };
}

const CONNECTIONS_KEY = 'yulius.mock.connections';

/** The connection troubles a test set before a reload (SPEC-361). */
function savedConnections() {
  try {
    const saved = JSON.parse(sessionStorage.getItem(CONNECTIONS_KEY) || 'null');
    if (saved && Array.isArray(saved.troubles)) return saved;
  } catch { /* none */ }
  return { troubles: [] };
}

/** Sandbox changes: the server publishes `resync` (sandbox views differ per user). */
function resync(db) {
  emit(db, { type: 'resync' });
}

/**
 * The start of a task's working stretch after a change, as the server keeps it (SPEC-087 TIM-002):
 * it goes on while the task works, is on its way or is idle with background work that wakes it,
 * and ends when it waits for a person, is queued or has ended.
 */
function workingSince(task) {
  const idle = task.status === 'running' && (task.activity === 'waiting' || task.activity === 'done');
  const working = ['starting', 'switching', 'waiting_capacity'].includes(task.status)
    || (task.status === 'running' && (task.activity === 'working' || !task.activity))
    || (idle && task.background_shells > 0);
  if (working) return task.working_since || task.updated_at;
  return idle && task.background_shells == null ? task.working_since ?? null : null;
}

/**
 * Task change: `task.updated` only; sandbox counters are not pushed (clients refetch). It is dated
 * now, or `changes.updated_at`: the server dates to the second, so a change and a read answered
 * just before it may carry the same time (#506).
 */
function touch(db, task, changes = {}) {
  const [status, activity] = [task.status, task.activity];
  Object.assign(task, changes, { updated_at: changes.updated_at || new Date().toISOString() });
  // Out of `closed` it starts: it has had a run from then on, as on the server (SPEC-153).
  if (task.status !== 'closed') Object.assign(task, { neverRan: false, awaitsStart: false });
  if (task.status !== status || task.activity !== activity) {
    task.state_since = task.updated_at;
    // A flag's reason goes with its flag, as on the server (SPEC-472): a change of state that
    // brings no reason leaves none.
    if (!('attention' in changes)) delete task.attention;
  }
  task.working_since = workingSince(task);
  recount(db);
  emit(db, { type: 'task.updated', task: summary(task) });
  const session = db.sessions.get(task.id);
  if (session) session.taskChanged();
}

function sandboxOf(db, sid) {
  const sandbox = db.sandboxes.find((s) => s.id === sid);
  if (!sandbox) fail(404, 'not_found', 'No such sandbox');
  return sandbox;
}

function taskOf(db, tid) {
  const task = db.tasks.find((t) => t.id === tid);
  if (!task || !db.sandboxes.some((s) => s.id === task.sandbox_id)) fail(404, 'not_found', 'No such task');
  return task;
}

const RANK = { read: 1, write: 2, admin: 3 };
function need(sandbox, level) {
  if ((RANK[sandbox.access] || 0) < RANK[level]) fail(403, 'forbidden', `Requires ${level} permission on ${sandbox.repo.owner}/${sandbox.repo.name} (you have ${sandbox.access}).`);
}

/** Who owns `task` (SPEC-070): its creator until a hand-over. */
function ownerOf(task) {
  return task.owner || task.created_by;
}

/** Steering a task needs write access and its ownership, like the server's `load_task` (SPEC-490). */
function needTaskWrite(db, task) {
  need(sandboxOf(db, task.sandbox_id), 'write');
  const owner = ownerOf(task).login;
  if (owner !== db.me.user.login) fail(403, 'forbidden', `Task #${task.number} is @${owner}'s and only they steer it: it acts on GitHub as them. Ask them for control on the task's page. You can still stop, archive or delete it.`);
}

/** Stop, archive, restore and delete need write access alone (SPEC-490 OWN-002). */
function needTaskTidy(db, task) {
  need(sandboxOf(db, task.sandbox_id), 'write');
  const owner = ownerOf(task).login;
  if (db.me.user.guest && owner !== db.me.user.login) fail(403, 'forbidden', `Task #${task.number} is @${owner}'s: a guest stops, archives and deletes only their own tasks on this playground.`);
}

function hashString(s) {
  let h = 2166136261;
  for (let i = 0; i < s.length; i += 1) { h ^= s.charCodeAt(i); h = Math.imul(h, 16777619); }
  return h >>> 0;
}

function later(fn, ms) {
  setTimeout(fn, ms);
}

export { advanceEnvironment, announcePulls, chainAfter, checksAccess, CLI_BEHIND, CONNECTIONS_KEY, delivery, detail, emit, hashString, hasStarted, isAdmin, later, manualClock, mockHeldBy, need, needTaskTidy, needTaskWrite, ownerOf, position, pullOf, RANK, recount, resync, sandboxOf, savedConnections, summary, taskOf, touch, WAITING };
