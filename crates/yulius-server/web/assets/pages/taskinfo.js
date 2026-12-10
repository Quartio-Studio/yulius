// Tasks → a task's overview (SPEC-001 UI-032): everything about a task before you open its session —
// state and what it needs, times, usage, author and subscription, its plan, sessions, changes, pull
// request and delivery — with "Review changes" and "Go to task" at the top. Reads GET
// /api/tasks/{tid} (TaskDetail) and the sandbox's Git overview (through the store).

import { enc } from '../api.js';
import { h, icon, setChildren, placeholder, statusMark, prChip, loadError, bar } from '../dom.js';
import { href } from '../router.js';
import { relLong, dateTime, duration, compact, int, plural, accountRef, shortSha } from '../format.js';
import { taskTime } from '../tasktime.js';
import { taskInfo, activityLine, isLive, limitCause, planGrowth, cliOf, allows } from '../status.js';
import { openDeliveryDialog, stageLabel, openForkDialog, forkWhy } from '../actions.js';
import { initials } from '../layout.js';
import { modelLabel, findEffort } from '../models.js';
import { loadWaterfall } from '../stages.js';
import { handoffsInfo } from '../handoffs.js';
import { pipelineHref } from './pipeline.js';
import { worktreeMissing } from './git.js';

const ORIGINS = { ui: 'Started here', automation: 'Automation', import: 'Imported', onboarding: 'Onboarding', agent: 'Another task', telegram: 'From Telegram', handoff: 'Handed off' };
const STEP_MARK = { done: '✓', in_progress: '▸', pending: '·', skipped: '–', blocked: '✕' };
const STEP_LABEL = { done: 'Done', in_progress: 'In progress', pending: 'To do', blocked: 'Blocked', skipped: 'Skipped' };
const ATTEMPT_STATE = { live: 'Running', exited: 'Ended', failed: 'Failed', lost: 'Lost' };
// Why a session ended, in words (raw codes such as `spawn_failed` are not shown).
const EXIT_REASON = { exited: 'exited normally', cancelled: 'stopped by a person', switched: 'moved to another subscription', spawn_failed: 'couldn’t start', lost: 'process lost', switch_timeout: 'move timed out' };
const LAUNCH_KIND = { resume: 'resumed', continue: 'continued' };
const LIMIT_REASON = { pids: 'the sandbox hit its process limit', memory: 'the sandbox ran out of memory' };
const exitReason = (reason) => EXIT_REASON[reason] || LIMIT_REASON[limitCause(reason)] || (String(reason).startsWith('exited') ? 'exited with an error' : null);

/**
 * The request card (SPEC-709 ENG-004): the task namer's English brief, and the person's own
 * request as they wrote it, in any language, folded under it. Without a brief the request shows
 * open.
 */
function requestCard(detail) {
  const request = (detail.request || '').trim();
  if (!detail.brief && !request) return null;
  return h('section', { class: 'card ti-card', 'aria-labelledby': 'ti-request' },
    h('h2', { class: 'card-title', id: 'ti-request' }, icon('chat', { size: 14 }), 'Request'),
    detail.brief ? h('p', { class: 'ti-brief' }, detail.brief) : null,
    request ? h('details', { class: 'ti-request', open: !detail.brief },
      h('summary', { class: 'small' }, detail.brief ? 'Original request' : 'As written'),
      h('div', { class: 'ti-request-text small' }, request)) : null);
}

/** A person beside their initials, on one line: a name too long for the card ends in an ellipsis, whole in its title (SPEC-679). */
function person(login) {
  return h('span', { class: 'ti-person' }, h('span', { class: 'avatar ti-avatar', 'aria-hidden': 'true' }, initials(login)), h('span', { class: 'ti-person-name', title: login }, login));
}

/** A fact tile: label, value, an optional line under it. */
function tile(label, value, sub, extra) {
  return h('div', { class: 'stat ti-stat' }, h('span', { class: 'stat-label' }, label), h('span', { class: 'stat-value ti-value' }, value), sub ? h('span', { class: 'stat-sub' }, sub) : null, extra || null);
}

/**
 * The overview while it loads (SPEC-120, #449): the six figures (Plan with its bar; a figure's
 * line under it mostly takes two lines in the six-column grid), the Plan and Details cards, Stages
 * and Sessions.
 */
function loadingLayout() {
  const fact = (i) => h('div', { class: 'stat ti-stat' }, h('span', { class: 'stat-label' }, bar('md')), h('span', { class: 'stat-value ti-value' }, bar('lg')),
    h('span', { class: 'stat-sub' }, bar(80), bar(45)), i === 3 ? h('span', { class: 'ti-progress' }) : null);
  const card = (...lines) => h('div', { class: 'card ti-card' }, h('div', { class: 'card-title' }, bar('md')), lines);
  return h('div', { class: 'ti-body' },
    h('div', { class: 'stat-grid ti-facts' }, Array.from({ length: 6 }, (_, i) => fact(i))),
    h('div', { class: 'ti-columns' }, card(bar(70), bar(55), bar(62)), card(bar(60), bar(50), bar(64), bar(40))),
    card(h('div', { class: 'skeleton-field' })),
    card(bar(80), bar(70)));
}

/** Mount the overview of one task. */
export function mountTaskInfoView(ctx, sandbox, task) {
  const base = `/s/${encodeURIComponent(sandbox.slug)}`;
  const taskPath = `${base}/t/${task.number}`;
  const reviewPath = `${base}/git/t/${task.number}`;
  let current = task;
  let detail = null;
  let detailError = null;
  const reads = new AbortController();

  const meta = h('div', { class: 'gt-meta' });
  // Its stages (SPEC-137): states, steps, runs, pauses, delivery and its pull request's CI runs.
  const stagesHost = h('div', null, h('div', { class: 'skeleton-field' }));
  const stagesPath = pipelineHref(sandbox, `task:${task.id}`);
  const stagesCard = h('section', { class: 'card ti-card', 'aria-labelledby': 'ti-stages' },
    h('div', { class: 'row-wrap' }, h('h2', { class: 'card-title', id: 'ti-stages' }, icon('clock', { size: 14 }), 'Stages'), h('span', { class: 'spacer' }),
      h('a', { class: 'btn btn-sm', href: href(stagesPath), dataset: { route: stagesPath } }, 'In Pipeline')),
    stagesHost);
  const body = h('div', { class: 'ti-body' }, placeholder('Loading the task…', 'loading', loadingLayout));
  const titleEl = h('h1', { class: 'page-title gt-title' });
  // Only a worktree on disk has changes to read (SPEC-370): the button waits for the Git overview's
  // row and stays away without one, as the Changes tile's link does.
  const reviewButton = h('a', { class: 'btn', href: href(reviewPath), dataset: { route: reviewPath }, hidden: true }, icon('branch', { size: 14 }), 'Review changes');
  const reviewable = (git) => Boolean(git && !worktreeMissing(git));
  // Fork (SPEC-628 FRK-009): a new task continues a copy of this conversation.
  // Off, it says why in words beside it, which keyboard and touch users reach as well.
  const forkWhyEl = h('span', { class: 'muted small fork-why', id: `fork-why-${task.id}`, hidden: true });
  const forkButton = h('button', { type: 'button', class: 'btn fork-button', 'aria-describedby': forkWhyEl.id, onClick: () => { if (forkButton.getAttribute('aria-disabled') !== 'true') openForkDialog(ctx, current); } }, icon('branch', { size: 14 }), 'Fork…');
  const paintFork = () => {
    const why = forkWhy(current, allows((ctx.store.sandboxById(current.sandbox_id) || sandbox).access || 'read', 'write'));
    forkButton.setAttribute('aria-disabled', String(Boolean(why)));
    forkButton.title = why ? '' : 'A new task continues a copy of this conversation from its last commit; this one goes on';
    forkWhyEl.hidden = !why;
    forkWhyEl.textContent = why || '';
  };
  const head = h('header', { class: 'gt-head' },
    h('a', { class: 'gt-back', href: href(`${base}/tasks`), dataset: { route: `${base}/tasks`, restore: 'page' } }, icon('back', { size: 14 }), 'Tasks'),
    // The buttons wrap as one group, Fork with its reason (SPEC-679): never split around the title.
    h('div', { class: 'gt-title-row' }, titleEl,
      h('div', { class: 'gt-actions' }, reviewButton, h('span', { class: 'gt-fork' }, forkButton, forkWhyEl),
        h('a', { class: 'btn btn-primary gt-go', href: href(taskPath), dataset: { route: taskPath } }, 'Go to task', icon('forward', { size: 14 })))),
    meta);

  const statusInfo = () => taskInfo(current, ctx.store.state.actionRequests, ctx.store.pullForStatus(current));
  function renderHead() {
    const info = statusInfo();
    setChildren(titleEl, h('span', { class: 'muted' }, `#${current.number} `), current.title || `Task #${current.number}`);
    reviewButton.hidden = !reviewable(ctx.store.gitRowOf(sandbox.id, current.id));
    paintFork();
    const pr = ctx.store.pullsOf(sandbox.id).get(current.id);
    // The activity line starts with the state's label: show only what it adds.
    const line = activityLine(current, info) || '';
    const extra = line.startsWith(info.label) ? line.slice(info.label.length).replace(/^\s*·\s*/, '') : line;
    setChildren(meta,
      h('span', { class: 'gt-state' }, statusMark(info, 14), info.label),
      extra ? h('span', { class: info.group === 'needs' ? 'ti-what ti-needs' : 'ti-what' }, extra) : null,
      pr ? prChip(pr) : null);
  }

  function steps() {
    const list = detail && Array.isArray(detail.steps_list) ? [...detail.steps_list].sort((a, b) => a.ordinal - b.ordinal) : [];
    if (!list.length) return h('p', { class: 'muted small' }, 'The agent has not written a plan yet.');
    return h('ol', { class: 'ti-steps' }, list.map((step) => h('li', { class: ['ti-step', `st-${step.status}`] },
      h('span', { class: 'step-mark', role: 'img', 'aria-label': STEP_LABEL[step.status] || step.status }, STEP_MARK[step.status] || '·'),
      h('span', { class: 'ti-step-text' }, h('span', null, step.title), step.note ? h('span', { class: 'muted small' }, step.note) : null),
      h('span', { class: 'muted xs', title: dateTime(step.updated_at) }, [step.updated_by, step.updated_at ? relLong(step.updated_at) : null].filter(Boolean).join(' · ')))));
  }

  function sessions() {
    const list = detail && Array.isArray(detail.attempts) ? detail.attempts : [];
    if (!list.length) return h('p', { class: 'muted small' }, 'No session has started yet.');
    // A narrow page stacks each session's cells under its number (each cell names its column), so
    // the overview never scrolls sideways at 390 px (#147).
    // Explicit roles keep the table a table for screen readers when a narrow page stacks it.
    const cell = (label, content, attrs = {}) => h('td', { ...attrs, role: 'cell', dataset: { label } }, h('span', null, content));
    return h('table', { class: 'table ti-sessions', role: 'table', 'aria-label': 'Sessions' },
      h('thead', { role: 'rowgroup' }, h('tr', { role: 'row' }, ['#', 'Subscription', 'Ran on', 'Started', 'Ended', 'Open for', 'State'].map((label) => h('th', { scope: 'col', role: 'columnheader' }, label)))),
      h('tbody', { role: 'rowgroup' }, list.map((a) => h('tr', { role: 'row' },
        cell('#', String(a.seq)),
        cell('Subscription', [accountRef(a.account_label, a.account_email, { unknown: ctx.isInstanceAdmin() }) || '—', a.launch_kind && a.launch_kind !== 'new' ? h('span', { class: 'muted xs' }, ` · ${LAUNCH_KIND[a.launch_kind] || a.launch_kind}`) : null]),
        // What the session's transcript names: its Claude Code and the model that answered
        // (SPEC-461 CCM-012); unknown until a line says.
        cell('Ran on', [a.cli_version ? `Claude Code ${a.cli_version}` : null, a.model ? modelLabel(a.model) : null].filter(Boolean).join(' · ') || '—'),
        cell('Started', a.started_at ? relLong(a.started_at) : '—', { title: dateTime(a.started_at) }),
        cell('Ended', a.ended_at ? relLong(a.ended_at) : 'running', { title: a.ended_at ? dateTime(a.ended_at) : null }),
        cell('Open for', a.started_at ? duration(Math.max(0, (a.ended_at ? Date.parse(a.ended_at) : Date.now()) - Date.parse(a.started_at))) : '—'),
        cell('State', [ATTEMPT_STATE[a.state] || a.state || '—', a.exit_reason && exitReason(a.exit_reason) ? h('span', { class: 'muted xs' }, ` · ${exitReason(a.exit_reason)}`) : a.exit_code !== null && a.exit_code !== undefined ? h('span', { class: 'muted xs' }, ` · exit ${a.exit_code}`) : null])))));
  }

  function render() {
    renderHead();
    if (detailError) { setChildren(body, loadError(`Couldn’t load the task: ${detailError.message}`, () => { detailError = null; load(); })); return; }
    if (!detail) return;
    const m = detail.metrics || {};
    const git = ctx.store.gitRowOf(sandbox.id, current.id);
    const pr = ctx.store.pullsOf(sandbox.id).get(current.id);
    const stepsCount = current.steps || { done: 0, total: 0 };
    const planFirst = planGrowth(stepsCount);
    const tokens = [m.input_tokens, m.output_tokens].every((v) => v === null || v === undefined) ? null : (m.input_tokens || 0) + (m.output_tokens || 0);
    const login = current.created_by && current.created_by.login;
    const ownerLogin = (current.owner && current.owner.login) || login;
    const delivery = detail.delivery || null;
    const files = git && git.files_changed ? plural(git.files_changed, 'file') : null;
    const noWorktree = git ? worktreeMissing(git) : null;

    // Each time says what it measures (SPEC-087 TIM-003, MET-005): when the task was made, how
    // long it has been in its state, and the agent's work apart from the time its sessions stayed
    // open (idle included).
    const state = taskTime(current, statusInfo());
    const facts = h('div', { class: 'stat-grid ti-facts' },
      tile('Created', relLong(current.created_at), dateTime(current.created_at)),
      tile('Now', state.text, state.since === null ? null : `since ${dateTime(new Date(state.since).toISOString())}`),
      tile('Agent work', m.active_ms ? duration(m.active_ms) : '—', `${m.turns ? `${plural(m.turns, 'turn')} · ` : ''}sessions open ${duration(m.wall_ms)}${isLive(current.status) ? ' so far' : ''}`),
      tile('Plan', stepsCount.total ? [`${stepsCount.done}/${stepsCount.total}`, planFirst ? h('span', { class: 'step-first', title: planFirst.title }, ` · ${planFirst.text}`) : null] : '—', stepsCount.current || (stepsCount.total && stepsCount.done === stepsCount.total ? 'All steps done' : null),
        stepsCount.total ? h('span', { class: 'ti-progress', role: 'progressbar', 'aria-valuemin': 0, 'aria-valuemax': stepsCount.total, 'aria-valuenow': stepsCount.done, 'aria-label': 'Plan steps done' }, h('span', { class: 'ti-progress-fill', style: { width: `${Math.round((stepsCount.done / stepsCount.total) * 100)}%` } })) : null),
      tile('Changes', git && git.files_changed ? h('span', { class: 'gt-stat' }, h('span', { class: 'gt-add' }, `+${git.insertions ?? 0}`), ' ', h('span', { class: 'gt-del' }, `−${git.deletions ?? 0}`)) : '—',
        noWorktree ? [files, noWorktree].filter(Boolean).join(' · ')
          : files ? h('a', { href: href(reviewPath), dataset: { route: reviewPath } }, `${files} · review`) : 'No branch changes yet'),
      tile('Tokens', tokens === null ? 'unknown' : compact(tokens), tokens === null ? null : `in ${compact(m.input_tokens)} · out ${compact(m.output_tokens)} · cache ${compact((m.cache_read_tokens || 0) + (m.cache_write_tokens || 0))}`));

    // A linked task by number, or its number alone once it was deleted.
    const taskRef = (link, suffix) => {
      const path = `${base}/t/${link.number}`;
      return h('span', null, link.task_id ? h('a', { href: href(path), dataset: { route: path } }, `#${link.number} ${link.title || ''}`.trim()) : `#${link.number} (deleted)`, suffix);
    };
    const rows = [
      ['Author', login ? person(login) : '—'],
      // Who the task acts on GitHub as, and the only person who changes it (SPEC-070).
      ['Owner', ownerLogin ? person(ownerLogin) : '—'],
      ['Origin', ORIGINS[current.origin] || current.origin || '—'],
      // Where it was handed off from and what it handed off (SPEC-512 HOF-005).
      ['Handoffs', handoffsInfo(ctx, current)],
      ['Mode', current.mode === 'prompt' ? 'Prompt' : 'Goal (works until it is met)'],
      ['Subscription', accountRef(current.account_label, sameAccount(current, detail) ? detail.account_email : undefined, { unknown: ctx.isInstanceAdmin() }) || '—'],
      // What the task asks Claude Code for, what answered (its transcripts' word) and which
      // Claude Code runs it (SPEC-461 CCM-012); while running tasks are no longer moved to the
      // newer one, only its next start is promised (SPEC-468 CCF-003).
      // A session started while no subscription could run it runs the fallback until its next
      // start (SPEC-482 FBK-009).
      ['Model', detail.model ? [
        modelLabel(detail.model),
        detail.model_default ? h('span', { class: 'muted' }, ' (default)') : null,
        detail.effort ? h('span', { class: 'muted' }, ` · ${findEffort(detail.effort)?.name || detail.effort} effort${detail.effort_default ? ' (default)' : ''}`) : null,
        detail.fallback_model ? h('span', { class: 'muted' }, ` · this session runs on ${modelLabel(detail.fallback_model)} (${modelLabel(detail.model)} was used up when it started)`) : null,
      ] : '—'],
      ['Answered by', m.models && m.models.length ? m.models.map((id) => modelLabel(id)).join(', ') : '—'],
      // Whether the agent was drawn at creation (SPEC-505 RND-001).
      ['Agent', `${cliOf(current)}${current.harness_choice === 'random' ? ' (drawn at random)' : ''}`],
      [cliOf(current), detail.cli_version ? [detail.cli_version, detail.cli_moves_to ? h('span', { class: 'muted' }, detail.cli_moves_stopped ? ` · gets ${detail.cli_moves_to} at its next start` : ` · moves to ${detail.cli_moves_to} when its turn ends, or at its next start`) : null] : '—'],
      ['Turns', m.turns === null || m.turns === undefined ? '—' : int(m.turns)],
      ['Subscription switches', String(m.switches ?? (detail.switches || []).length ?? 0)],
      ['Branch', current.branch ? h('code', null, current.branch) : 'not created yet'],
      // Where a fork came from and its forks (SPEC-628 FRK-008).
      current.forked_from ? ['Forked from', taskRef(current.forked_from, ` at ${shortSha(current.forked_from.commit)}`)] : null,
      current.forks && current.forks.length ? ['Forks', h('span', null, ...current.forks.flatMap((fork, i) => [i ? ', ' : null, taskRef(fork, '')]))] : null,
      // The delivery record knows the pull request before the Git overview lists it.
      ['Pull request', pr || (delivery && delivery.pr) ? prChip(pr || delivery.pr) : 'none yet'],
      ['Delivery', delivery ? h('span', null, stageLabel(delivery.stage), ' ', h('button', { type: 'button', class: 'link-btn small', onClick: () => openDeliveryDialog(ctx, current) }, 'Details…')) : '—'],
      ['Spec', detail.spec_path ? h('code', null, detail.spec_path) : '—'],
      ['Worktree', detail.worktree ? h('code', null, detail.worktree) : '—'],
    ];
    const switches = Array.isArray(detail.switches) ? detail.switches : [];
    const waitHistory = Array.isArray(detail.wait_history) ? detail.wait_history : [];
    const linkRoute = (url) => {
      if (typeof url !== 'string' || !url.startsWith(location.origin)) return null;
      try {
        const parsed = new URL(url);
        return `${parsed.pathname}${parsed.search}`;
      } catch { return null; }
    };

    setChildren(body,
      facts,
      waitHistory.length ? h('section', { class: 'card ti-card', 'aria-labelledby': 'ti-wait-history' },
        h('h2', { class: 'card-title', id: 'ti-wait-history' }, icon('st-attention', { size: 14 }), 'Needs you history'),
        h('ul', { class: 'list-plain ti-wait-history' }, waitHistory.map((entry) => {
          const route = linkRoute(entry.link);
          return h('li', { class: ['ti-wait-item', entry.resolved_at && 'resolved'] },
            h('div', { class: 'ti-wait-head' },
              h('span', { class: 'badge' }, entry.source),
              h('span', { class: 'muted xs', title: dateTime(entry.at) }, relLong(entry.at)),
              entry.resolved_at
                ? h('span', { class: 'muted xs', title: dateTime(entry.resolved_at) }, `· resolved ${relLong(entry.resolved_at)}`)
                : h('span', { class: 'badge badge-warn' }, 'Open'),
              entry.link ? h('a', { class: 'link-btn small ti-wait-link', href: entry.link, target: route ? null : '_blank', rel: 'noopener', dataset: route ? { route } : null }, 'Open') : null),
            h('div', { class: 'small' }, entry.happened),
            entry.problem ? h('div', { class: 'muted small' }, `Problem: ${entry.problem}`) : null,
            entry.action ? h('div', { class: 'small' }, h('strong', null, entry.decision ? 'Decide: ' : 'To do: '), entry.action) : null);
        }))) : null,
      requestCard(detail),
      h('div', { class: 'ti-columns' },
        h('section', { class: 'card ti-card', 'aria-labelledby': 'ti-plan' }, h('h2', { class: 'card-title', id: 'ti-plan' }, icon('tasks', { size: 14 }), 'Plan'), steps()),
        h('section', { class: 'card ti-card', 'aria-labelledby': 'ti-details' }, h('h2', { class: 'card-title', id: 'ti-details' }, icon('target', { size: 14 }), 'Details'),
          h('dl', { class: 'kv ti-kv' }, rows.filter(Boolean).flatMap(([k, v]) => [h('dt', null, k), h('dd', null, v)])))),
      stagesCard,
      h('section', { class: 'card ti-card', 'aria-labelledby': 'ti-sessions' }, h('h2', { class: 'card-title', id: 'ti-sessions' }, icon('terminal', { size: 14 }), 'Sessions'), sessions()),
      switches.length ? h('section', { class: 'card ti-card', 'aria-labelledby': 'ti-switches' }, h('h2', { class: 'card-title', id: 'ti-switches' }, icon('refresh', { size: 14 }), 'Subscription switches'),
        h('ul', { class: 'list-plain small' }, switches.map((sw) => h('li', null, `${relLong(sw.at)}: ${sw.from} → ${sw.to}`, sw.reason ? h('span', { class: 'muted' }, ` (${sw.reason})`) : null)))) : null);
  }

  let alive = true;
  let latestRead = 0;
  let appliedRead = 0;
  let latestSummary = task;
  let publishing = false;
  const sameAccount = (a, b) => a.account_id === b.account_id && a.account_label === b.account_label;
  async function load() {
    const read = ++latestRead;
    const summaryAtStart = latestSummary;
    const publish = ctx.store.beginParkedDetail(current);
    try {
      const fresh = await ctx.api.get(`/api/tasks/${enc(task.id)}`, { signal: reads.signal });
      if (!alive || read < appliedRead) return;
      appliedRead = read;
      detail = fresh;
      detailError = null;
      // A summary received during this request owns public changes such as a rename.
      // Publishing echoes our own read synchronously. Its returned row already includes that update.
      publishing = true;
      current = publish(fresh, latestSummary === summaryAtStart ? fresh : current);
      publishing = false;
      loadWaterfall(ctx, sandbox, `task:${task.id}`, stagesHost, { title: 'Stages of this task' });
    } catch (error) {
      if (!alive || read !== latestRead || error.code === 'aborted') return;
      detailError = error;
    } finally {
      publishing = false;
      publish.release();
    }
    render();
  }

  const unwatchPulls = ctx.store.watchPulls(sandbox.id);
  const offs = [
    ctx.store.on('pulls', (sid) => { if (sid === sandbox.id) render(); }),
    // The task moves on while you read: its state, steps and times follow.
    ctx.store.on('task', (t) => {
      if (t.id !== task.id || publishing) return;
      latestSummary = t;
      // Summaries never carry the subscription's email (SPEC-244): a new subscription drops the
      // old one's until the detail is read again.
      const moved = !sameAccount(t, current);
      // A session that starts again may run another model on the same subscription (the
      // fallback, SPEC-482), and is a new entry of the sessions: the detail is read again.
      const restarted = t.status !== current.status;
      // The task namer's English title and brief come a few seconds after creation (SPEC-709):
      // a new title, or a task without a brief that has not started or was created in the
      // last two minutes, reads the detail again.
      const young = Date.now() - Date.parse(t.created_at) < 2 * 60 * 1000;
      const named = t.title !== current.title || Boolean(detail && !detail.brief && (!detail.started || young));
      // TaskSummary is a complete snapshot. Omitted owner notices and PRs have cleared.
      current = t;
      if (moved || restarted || named) load();
      render();
    }),
    ctx.store.on('steps', (taskId) => { if (taskId === task.id) load(); }),
  ];
  const el = h('div', { class: 'page ti-page' }, h('div', { class: 'page-inner ti-inner' }, head, body));
  renderHead();
  load();

  return {
    el,
    destroy() { alive = false; reads.abort(); unwatchPulls(); offs.forEach((off) => off()); },
  };
}
