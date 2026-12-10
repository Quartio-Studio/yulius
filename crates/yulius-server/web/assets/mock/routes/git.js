// Git and delivery routes.

import { clone, fail, HOUR, ID, iso, MIN, PRESETS, route } from '../base.js';
import { advanceEnvironment, announcePulls, checksAccess, delivery, later, need, needTaskWrite, position, pullOf, sandboxOf, taskOf, touch } from '../helpers.js';
import { worktreeOf } from './automations.js';

// ---- Git and delivery

route('GET', '/api/delivery/presets', () => [clone(PRESETS.standard), clone(PRESETS.product), clone(PRESETS.studio)]);
route('GET', `/api/sandboxes/${ID}/git`, async ({ db, p }) => {
  // A test can hold these reads, the page's first included (`window.__yuliusHoldGit = promise`,
  // set by an init script), to show a view drawn before its pull requests are known.
  if (window.__yuliusHoldGit) await window.__yuliusHoldGit;
  const sandbox = sandboxOf(db, p[0]);
  const tasks = db.tasks.filter((t) => t.sandbox_id === sandbox.id && !t.archived && t.branch);
  const pull = pullOf;
  const overview = {
    integration_branch: sandbox.profile.integration_branch, production_branch: sandbox.profile.production_branch, default_branch: sandbox.default_branch,
    tasks: tasks.map((t) => ({ task_id: t.id, title: t.title, branch: t.branch, ahead: (t.number * 3) % 11 + 1, behind: t.number % 3, files_changed: (t.number * 7) % 23 + 1, insertions: (t.number * 131) % 900 + 12, deletions: (t.number * 37) % 200, pr: pull(t), worktree: worktreeOf(t) })),
    recent_commits: [
      { sha: '9f3c2a17b0e4d5c6a7b8c9d0e1f2a3b4c5d6e7f8', subject: 'feat(checkout): cart totals with tax rules', author: 'task #12 (claude)', at: iso(25 * MIN) },
      { sha: '4b1d9e0c7a6f5e4d3c2b1a0f9e8d7c6b5a4f3e2d', subject: 'docs: restructure architecture section', author: 'task #5 (claude)', at: iso(5 * HOUR) },
      { sha: 'c0ffee1234567890abcdef1234567890abcdef12', subject: 'fix(viewer): dispose WebGL context on unmount', author: 'task #11', at: iso(7 * HOUR) },
    ],
    // Open pull requests only.
    pulls: tasks.map(pull).filter((pr) => pr && pr.state === 'open'),
    // Reads degrade: a GitHub failure becomes a note instead of an error.
    notes: sandbox.id === 'sb_three' ? ['Pull requests can\u2019t be listed: GitHub rate limit exceeded; lists may be incomplete.'] : [],
    checks_access: checksAccess(db, sandbox),
  };
  // `__yuliusMock.holdGitReads = true`: each read waits on its own until `releaseGit()`, answering
  // what it saw when it started, as a server read that began before a change (SPEC-108).
  if (db.holdGitReads) await new Promise((resolve) => db.gitHolds.push(resolve));
  return overview;
});
route('GET', `/api/tasks/${ID}/delivery`, ({ db, p }) => delivery(db, taskOf(db, p[0])));
// The server has no task changes API yet (GET /api/tasks/{tid}/changes and /commits are proposed in
// docs/api.md): the mock answers 404 like it, so the Git review shows its Branch-only view here too.

route('POST', `/api/tasks/${ID}/delivery/pr`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  const d = delivery(db, task);
  const refusal = d.blocked.find((b) => b.action === 'open_pr');
  if (refusal) fail(409, 'conflict', refusal.reason);
  if (!d.next_actions.includes('open_pr')) fail(409, 'conflict', 'a pull request is already open');
  db.nextId += 1;
  const sandbox = sandboxOf(db, task.sandbox_id);
  const number = 300 + db.nextId;
  task.delivery = { stage: 'pr_open', environment: null, pr: { number, url: `${sandbox.repo.url}/pull/${number}`, title: body.title || task.title, state: 'open', base: sandbox.profile.integration_branch, head: task.branch, checks: 'pending' } };
  later(() => { if (task.delivery && task.delivery.pr) { task.delivery.pr.checks = 'success'; announcePulls(db, task.sandbox_id); } }, 4000);
  announcePulls(db, task.sandbox_id);
  return delivery(db, task);
});
route('POST', `/api/tasks/${ID}/delivery/merge`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  const d = delivery(db, task);
  const refusal = d.blocked.find((b) => b.action === 'merge');
  if (refusal) fail(409, 'conflict', refusal.reason);
  if (!d.next_actions.includes('merge')) fail(409, 'conflict', 'no open pull request to merge');
  const sandbox = sandboxOf(db, task.sandbox_id);
  task.delivery = { stage: 'merged_integration', environment: null, pr: { ...task.delivery.pr, state: 'merged' } };
  const notes = [];
  const pos = position(sandbox.profile, 'merged_integration', null);
  if (sandbox.profile.auto_promote && pos.kind === 'promote') {
    const production = (sandbox.profile.environments || []).filter((e) => e.after === 'production');
    task.delivery.stage = production.length ? 'promoted' : 'production_done';
  }
  touch(db, task);
  announcePulls(db, task.sandbox_id);
  return { ...delivery(db, task), notes };
});
route('POST', `/api/sandboxes/${ID}/delivery/promote`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  const waiting = db.tasks.filter((t) => t.sandbox_id === sandbox.id && t.delivery && position(sandbox.profile, t.delivery.stage, t.delivery.environment).kind === 'promote');
  const pendingEnv = db.tasks.some((t) => t.sandbox_id === sandbox.id && t.delivery && ['merged_integration', 'env_done'].includes(t.delivery.stage) && position(sandbox.profile, t.delivery.stage, t.delivery.environment).kind === 'env' && position(sandbox.profile, t.delivery.stage, t.delivery.environment).env.after === 'integration');
  if (pendingEnv) fail(409, 'conflict', 'a merged task still has an integration environment pending');
  if (waiting.length === 0) fail(409, 'conflict', `${sandbox.profile.production_branch} already equals ${sandbox.profile.integration_branch}`);
  if (sandbox.profile.promote === 'merge_commit' && !db.promotionPr.has(sandbox.id)) {
    db.nextId += 1;
    const url = `${sandbox.repo.url}/pull/${600 + db.nextId}`;
    db.promotionPr.set(sandbox.id, url);
    return { result: 'pr_opened', sha: url };
  }
  db.promotionPr.delete(sandbox.id);
  const production = (sandbox.profile.environments || []).filter((e) => e.after === 'production');
  for (const task of waiting) {
    task.delivery = { ...task.delivery, stage: production.length ? 'promoted' : 'production_done', environment: null };
    touch(db, task);
  }
  announcePulls(db, sandbox.id);
  return { result: 'promoted', sha: 'e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3' };
});

function newRun(db, sandbox, env, kind) {
  db.nextId += 1;
  const run = {
    run_id: `run_${db.nextId}`, sandbox_id: sandbox.id, environment: env.name, kind, state: kind === 'manual' ? 'succeeded' : 'running',
    command: kind === 'manual' ? null : env.command, commit: '9f3c2a17b0e4d5c6a7b8c9d0e1f2a3b4c5d6e7f8', requested_by: db.me.user.login,
    output: kind === 'manual' ? `${db.me.user.login} confirmed ${env.name}.` : '', exit_code: null,
    started_at: new Date().toISOString(), ended_at: kind === 'manual' ? new Date().toISOString() : null, startedMs: Date.now(),
  };
  db.runs.push(run);
  if (db.runs.length > 50) db.runs.shift();
  return run;
}

const RUN_LINES = ['Resolving target…', 'Uploading build artifact (12.4 MiB)…', 'Restarting service…', 'Health check: GET /healthz → 200', 'Smoke test: checkout flow ✓', 'Deploy finished.'];

/** Advance a command run with the clock (one line per second) and apply its outcome once. */
function progressRun(db, run) {
  if (run.state !== 'running') return run;
  const lines = [`$ ${run.command}`, ...RUN_LINES];
  const shown = Math.min(lines.length, Math.floor((Date.now() - run.startedMs) / 1000) + 1);
  run.output = lines.slice(0, shown).join('\n');
  if (shown >= lines.length) {
    Object.assign(run, { state: 'succeeded', exit_code: 0, ended_at: new Date().toISOString() });
    const sandbox = db.sandboxes.find((s) => s.id === run.sandbox_id);
    const env = sandbox && (sandbox.profile.environments || []).find((e) => e.name === run.environment);
    if (sandbox && env && env.verify === 'command') advanceEnvironment(db, sandbox, env.name);
  }
  return run;
}

const runView = (run) => {
  const { sandbox_id: _s, startedMs: _t, ...out } = run;
  return { ...out, output: out.output.slice(-2048) };
};

route('POST', `/api/sandboxes/${ID}/delivery/environments/${ID}/runs`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (body.confirm !== true) fail(422, 'invalid', 'environment runs need {"confirm": true}');
  const env = (sandbox.profile.environments || []).find((e) => e.name === p[1]);
  if (!env) fail(404, 'not_found', 'not found');
  if (!env.command) {
    const run = newRun(db, sandbox, env, 'manual');
    advanceEnvironment(db, sandbox, env.name);
    return runView(run);
  }
  if (db.runs.some((r) => r.sandbox_id === sandbox.id && progressRun(db, r).state === 'running')) fail(409, 'conflict', 'another environment run is in progress for this sandbox');
  return runView(newRun(db, sandbox, env, 'command'));
});
route('POST', `/api/sandboxes/${ID}/delivery/environments/${ID}/confirm`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (body.confirm !== true) fail(422, 'invalid', 'confirmation needs {"confirm": true}');
  const env = (sandbox.profile.environments || []).find((e) => e.name === p[1]);
  if (!env) fail(404, 'not_found', 'not found');
  if (env.command && env.verify !== 'manual') fail(409, 'conflict', `${env.name} is verified by its command`);
  const run = newRun(db, sandbox, env, 'manual');
  advanceEnvironment(db, sandbox, env.name);
  return runView(run);
});
route('GET', `/api/sandboxes/${ID}/delivery/runs`, ({ db, p }) => {
  sandboxOf(db, p[0]);
  return db.runs.filter((r) => r.sandbox_id === p[0]).map((r) => runView(progressRun(db, r))).reverse().slice(0, 20);
});
route('GET', `/api/sandboxes/${ID}/delivery/runs/${ID}`, ({ db, p }) => {
  const run = db.runs.find((r) => r.run_id === p[1] && r.sandbox_id === p[0]);
  if (!run) fail(404, 'not_found', 'not found');
  return runView(progressRun(db, run));
});
