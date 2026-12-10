// Shell routes.

import { clone, fail, ID, json, route } from '../base.js';
import { emit, need, RANK, recount, sandboxOf, summary } from '../helpers.js';
import { needClaude } from './auth.js';
import { chosenHarness, drawHarness, taskModelSettings } from './tasks.js';
import { BrowserSession } from '../terminals.js';

// ---- Shells (UI-016): the user's terminals per sandbox; at most 8 live ones per user and sandbox.
/** Where a shell started, as its processes see it (the sandbox repository or the task's worktree). */
function shellFolder(db, shell) {
  const slug = (db.sandboxes.find((s) => s.id === shell.sandbox_id) || { slug: 'sandbox' }).slug;
  const task = shell.task_id ? db.tasks.find((t) => t.id === shell.task_id) : null;
  return task ? `/srv/yulius/sandboxes/${slug}/worktrees/${task.number}` : `/srv/yulius/sandboxes/${slug}/repo`;
}
const shellDto = (shell) => ({ id: shell.id, name: shell.name, task_id: shell.task_id, folder: shell.folder, created_at: shell.created_at });
route('POST', `/api/sandboxes/${ID}/browser/restart`, async ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (db.browserRestartFails) fail(502, 'upstream', 'Chrome could not restart.');
  const previous = db.browsers.get(sandbox.id);
  const next = new BrowserSession(db, sandbox);
  if (previous) {
    next.tabs = previous.tabs.map((tab) => ({ ...tab, action_requested: null }));
    for (const ws of previous.viewers.keys()) ws.serverClose(1011, 'browser stopped');
  }
  if (db.browserLockMessage) next.inputLocked = false;
  db.browsers.set(sandbox.id, next);
  if (db.holdBrowserRestartReply) await db.holdBrowserRestartReply;
  return json(204);
});
route('GET', `/api/sandboxes/${ID}/shells`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  return [...db.shells.values()].filter((shell) => shell.sandbox_id === p[0] && !shell.cockpit).map(shellDto);
});
route('POST', `/api/sandboxes/${ID}/shells`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  if (body.task_id) {
    const task = db.tasks.find((t) => t.id === body.task_id && t.sandbox_id === p[0]);
    if (!task) fail(404, 'not_found', 'not found');
  }
  const own = [...db.shells.values()].filter((shell) => shell.sandbox_id === p[0] && !shell.cockpit);
  if (own.length >= 8) fail(429, 'capacity', 'at most 8 terminals per sandbox; close one first');
  const name = typeof body.name === 'string' && body.name.trim() ? body.name.trim().slice(0, 40)
    : `Terminal ${[1, 2, 3, 4, 5, 6, 7, 8, 9].find((n) => !own.some((shell) => shell.name === `Terminal ${n}`))}`;
  db.nextId += 1;
  const shell = { id: `sh_${p[0]}_${db.nextId}`, sandbox_id: p[0], name, task_id: body.task_id || null, created_at: new Date().toISOString(), session: null };
  shell.folder = shellFolder(db, shell);
  db.shells.set(shell.id, shell);
  return json(201, shellDto(shell));
});
// The user's Cockpit (SPEC-021): one plain Claude Code session per sandbox, started on demand,
// never listed, renamed or closed as a terminal. `&cockpit=fail` makes it fail to start;
// `&cockpit=gone` answers the first call with a Cockpit whose process is already gone (a reboot);
// a test can hold the answer (`__yuliusMock.holdCockpit = promise`) to act while it starts;
// `__yuliusMock.rebootCockpits()` ends running ones abruptly; `switchCockpits()` moves them to
// another subscription (SPEC-074).
route('POST', `/api/sandboxes/${ID}/cockpit`, async ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  needClaude(db);
  const scenario = new URLSearchParams(location.search).get('cockpit');
  if (scenario === 'fail') fail(429, 'capacity', 'no subscription has capacity right now');
  // Held first, so a test acts while a start that then fails is under way.
  if (db.holdCockpit) await db.holdCockpit;
  if (db.cockpitFailsOnce) { db.cockpitFailsOnce = false; fail(429, 'capacity', 'no subscription has capacity right now'); }
  if (scenario === 'gone' && !db.cockpitGone) {
    db.cockpitGone = true;
    return { id: `ck_${p[0]}_gone`, name: 'Cockpit', task_id: null, folder: `/srv/yulius/sandboxes/studio/repo`, created_at: new Date().toISOString() };
  }
  let shell = [...db.shells.values()].find((s) => s.sandbox_id === p[0] && s.cockpit && !s.global);
  if (!shell) {
    db.nextId += 1;
    db.cockpitStarts = (db.cockpitStarts || 0) + 1;
    shell = { id: `ck_${p[0]}_${db.nextId}`, sandbox_id: p[0], name: 'Cockpit', task_id: null, created_at: new Date().toISOString(), session: null, cockpit: true, resumed: db.cockpitStarts > 1 };
    shell.folder = shellFolder(db, shell);
    db.shells.set(shell.id, shell);
  }
  return shellDto(shell);
});
// The person's Global Superagent (SPEC-427): one per person outside every sandbox, hosted by a
// sandbox they can work in; without one it is refused, as the server refuses it.
route('POST', '/api/superagent', async ({ db }) => {
  const host = db.sandboxes.find((s) => (RANK[s.access] || 0) >= RANK.write);
  if (!host) fail(409, 'conflict', 'the Global Superagent needs a sandbox you can work in (write access)');
  needClaude(db);
  // How often the page asked for it: one shared view asks once (SPEC-428 SAT-004).
  db.globalOpens = (db.globalOpens || 0) + 1;
  let shell = [...db.shells.values()].find((s) => s.global);
  if (!shell) {
    db.nextId += 1;
    shell = { id: `gs_${db.nextId}`, sandbox_id: host.id, name: 'Cockpit', task_id: null, created_at: new Date().toISOString(), session: null, cockpit: true, global: true, folder: '/srv/yulius/users/you/superagent/work' };
    db.shells.set(shell.id, shell);
  }
  return shellDto(shell);
});
// The Superagent's link to Yulius (SPEC-355): a test sets it with
// `__yuliusMock.setCockpitLink('sb_studio', 'lost' | 'recovered' | 'ok', lostAt)`; a restart
// ends the running Cockpit as `switched` and starts it again resuming its conversation.
route('GET', `/api/sandboxes/${ID}/cockpit/link`, async ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  return clone((db.cockpitLinks || {})[p[0]] || { state: 'unknown', lost_at: null });
});
route('POST', `/api/sandboxes/${ID}/cockpit/restart`, async ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  needClaude(db);
  if (db.cockpitRestartFails) fail(409, 'conflict', 'The Superagent could not restart: its process could not be ended, so it keeps running.');
  const old = [...db.shells.values()].find((s) => s.sandbox_id === p[0] && s.cockpit && !s.global);
  db.nextId += 1;
  db.cockpitStarts = (db.cockpitStarts || 0) + 1;
  const shell = { id: `ck_${p[0]}_${db.nextId}`, sandbox_id: p[0], name: 'Cockpit', task_id: null, created_at: new Date().toISOString(), session: null, cockpit: true, resumed: true };
  shell.folder = shellFolder(db, shell);
  if (old) {
    db.shells.delete(old.id);
    if (old.session) old.session.end(null, 'switched');
  }
  db.shells.set(shell.id, shell);
  db.cockpitLinks = { ...(db.cockpitLinks || {}), [p[0]]: { state: 'ok', lost_at: null } };
  return shellDto(shell);
});
// What the person's Superagent asks them to approve (SPEC-335): a test asks with
// `__yuliusMock.askSuperagent('sb_studio', { sandbox: 'product', prompt, title, options })`; an
// approval creates the task in that sandbox, as the server's `task_create` would. SPEC-442: with
// `action` ('update', 'message', 'stop') and `number`, it asks about that sandbox's task #number;
// an approval starts it (an update without options), adds the message (`prompt`) to its request
// or stops it.
const superagentRequests = (db, sid) => (db.superagentRequests || []).filter((r) => r.source === sid);
// A test can hold the reads (`__yuliusMock.holdList = promise`): an answered card then stays on screen.
route('GET', `/api/sandboxes/${ID}/superagent/requests`, async ({ db, p }) => {
  if (db.holdList) { const held = db.holdList; await held; if (db.holdList === held) db.holdList = null; }
  return superagentRequests(db, p[0]).map((r) => clone(r.view));
});
route('POST', `/api/sandboxes/${ID}/superagent/requests/${ID}`, async ({ db, p, body }) => {
  // A test can hold the answer (`__yuliusMock.holdAnswer = promise`) to look at the card meanwhile.
  if (db.holdAnswer) await db.holdAnswer;
  const request = superagentRequests(db, p[0]).find((r) => r.view.id === p[1]);
  if (!request) fail(404, 'not_found', 'not found');
  if ((body.revision ?? 0) !== request.view.revision) fail(409, 'conflict', 'the Superagent changed this request since you read it: read it again');
  // A secret's value the vault would refuse leaves the request waiting (SPEC-487 SEC-002).
  if (body.approve && request.view.action === 'secret' && String(body.value || '').trim().length < 8) fail(422, 'invalid', 'the value cannot be stored: it is shorter than 8 characters');
  // A production release takes the slug typed, checked before the request is taken (SPEC-487 REL-001).
  if (body.approve && ['deploy', 'rollback', 'promote'].includes(request.view.action) && String(body.confirm || '').trim() !== request.view.sandbox.slug) fail(422, 'invalid', `type the project's slug \`${request.view.sandbox.slug}\` to confirm`);
  db.superagentRequests = db.superagentRequests.filter((r) => r !== request);
  emit(db, { type: 'superagent.requests', sandbox_id: p[0] });
  // A secret's value typed on the panel (SPEC-487 SEC-002): stored, never answered back.
  if (request.view.action === 'secret') {
    if (!body.approve) return { outcome: 'declined' };
    db.superagentSecrets = [...(db.superagentSecrets || []), { name: request.view.title, value: body.value }];
    return { outcome: 'approved', secret: request.view.title, stored: 'created' };
  }
  // A production release or onboarding (SPEC-487 REL-001): the slug typed, as the server checks it.
  if (['deploy', 'rollback', 'promote', 'onboard'].includes(request.view.action)) {
    if (!body.approve) return { outcome: 'declined' };
    db.superagentReleases = [...(db.superagentReleases || []), { action: request.view.action, confirm: body.confirm ?? null }];
    // The merge-first staging target's deploy records the person's request (SPEC-650 PST-004).
    const env = request.view.options && request.view.options.environment;
    if (request.view.action === 'deploy' && env === 'staging') {
      return { outcome: 'approved', staging: { id: 'sr_panel', revision: '9f3c2a1b7e4d5f6a', state: 'testing', asked_by: db.me.user.login, waiting: 'Waiting for green tests on 9f3c2a1' }, note: 'The person approved.' };
    }
    return { outcome: 'approved', note: 'The person approved.' };
  }
  // A decision the Superagent left to its person (SPEC-487 XRQ-005): the answer is kept for it.
  if (request.view.action === 'ask') {
    db.superagentAnswers = [...(db.superagentAnswers || []), body.approve ? 'yes' : 'no'];
    return body.approve ? { outcome: 'approved', answer: 'yes' } : { outcome: 'declined', answer: 'no' };
  }
  if (!body.approve) return { outcome: 'declined' };
  const target = db.sandboxes.find((s) => s.id === request.view.sandbox.id);
  if (!target || !['write', 'admin'].includes(target.access)) fail(404, 'not_found', 'not found');
  if (request.view.task) {
    const task = db.tasks.find((t) => t.sandbox_id === target.id && t.number === request.view.task.number);
    if (!task) fail(404, 'not_found', 'not found');
    if (request.view.action === 'update' && request.view.starts_now) task.status = 'queued';
    if (request.view.action === 'message') task.prompt = `${task.prompt}\n\nMessage from ${db.me.user.login}:\n${request.view.prompt}`;
    if (request.view.action === 'stop') task.status = 'stopped_cancelled';
    task.updated_at = new Date().toISOString();
    recount(db);
    emit(db, { type: 'task.updated', task: summary(task) });
    return { outcome: 'approved', sandbox: target.slug, task: { task_id: task.id, number: task.number, title: task.title, status: task.status } };
  }
  const number = Math.max(0, ...db.tasks.filter((t) => t.sandbox_id === target.id).map((t) => t.number)) + 1;
  const title = request.view.title || request.view.prompt.split('\n')[0].slice(0, 60);
  const id = `tsk_${target.id.slice(3)}_${number}`;
  const opts = request.view.options || {};
  const prepared = opts.prepared === true;
  const model = opts.model?.trim();
  // With neither agent nor model, Claude Code (SPEC-620 CDM-001).
  const named = opts.harness?.trim() || (model ? undefined : 'claude');
  const drawn = named === 'auto' && !model;
  const harness = drawn ? drawHarness(db) : chosenHarness(named, model);
  const task = {
    id, sandbox_id: target.id, number, title, harness, harness_choice: drawn ? 'random' : 'chosen',
    status: prepared ? 'prepared' : 'queued', activity: null,
    branch: `feat/${number}-${title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 40)}`,
    origin: 'agent', created_by: { login: db.me.user.login, id: db.me.user.id }, created_at: new Date().toISOString(), updated_at: new Date().toISOString(),
    archived: false, account_label: null, stepsList: [],
    ...taskModelSettings(harness, { model, effort: opts.effort }), prompt: request.view.prompt,
    delivery: null, mode: request.view.options.mode || 'goal', auto: null, supertask: false,
  };
  db.tasks.push(task);
  recount(db);
  emit(db, { type: 'task.updated', task: summary(task) });
  return { outcome: 'approved', sandbox: target.slug, task: { task_id: id, number, title, status: task.status } };
});
route('PATCH', `/api/sandboxes/${ID}/shells/${ID}`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  const shell = db.shells.get(p[1]);
  if (!shell || shell.sandbox_id !== p[0] || shell.cockpit) fail(404, 'not_found', 'not found');
  const name = typeof body.name === 'string' ? body.name.trim() : '';
  if (!name || name.length > 40) fail(422, 'invalid', 'a shell name has 1 to 40 characters and no control characters');
  shell.name = name;
  return shellDto(shell);
});
route('DELETE', `/api/sandboxes/${ID}/shells/${ID}`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const shell = db.shells.get(p[1]);
  if (!shell || shell.sandbox_id !== p[0] || shell.cockpit) fail(404, 'not_found', 'not found');
  if (shell.session) shell.session.end(null);
  db.shells.delete(shell.id);
  return json(204);
});
