// CI routes.

import { clone, fail, ID, route } from '../base.js';
import { need, RANK, sandboxOf } from '../helpers.js';

// ---- Yulius-run CI and repository hygiene (docs/api.md "CI")

const CI_JOBS = [
  { name: 'lint', command: 'cargo clippy --all-targets -- -D warnings', matrix: null },
  { name: 'test (1/2)', command: 'cargo nextest run --partition "count:$YULIUS_CI_MATRIX"', matrix: '1/2' },
  { name: 'test (2/2)', command: 'cargo nextest run --partition "count:$YULIUS_CI_MATRIX"', matrix: '2/2' },
];

function ciOutput(job, ok) {
  const lines = [`$ ${job.command}`, '   Compiling yulius-domain v0.1.0', '   Compiling yulius-app v0.1.0', '    Finished `test` profile in 41.2s'];
  if (job.name.startsWith('lint')) lines.push(ok ? 'lint: no warnings' : 'error: unused variable `x`');
  else lines.push(ok ? 'Summary: 214 tests run: 214 passed, 0 skipped' : 'test delivery::merge_waits_for_ci ... FAILED\nSummary: 213 tests run: 212 passed, 1 failed');
  return `${lines.join('\n')}\n`;
}

function ciRun(id, reference, sha, state, minutesAgo, { failJob = null, skipJob = null, reason = null, by = 'yulius' } = {}) {
  const queued = Date.now() - minutesAgo * 60000;
  const started = queued + 4000;
  const ended = state === 'running' || state === 'queued' ? null : started + 3 * 60000 + 12000;
  const jobs = CI_JOBS.map((job, i) => {
    const failed = failJob === job.name;
    const jobState = skipJob === job.name ? 'skipped' : state === 'passed' ? 'passed' : state === 'failed' ? (failed ? 'failed' : 'passed') : state === 'running' ? (i === 0 ? 'passed' : 'running') : state;
    return {
      id: `${id}_j${i}`, name: job.name, command: job.command, matrix: job.matrix, state: jobState, reason: null,
      exit_code: jobState === 'passed' ? 0 : jobState === 'failed' ? 101 : jobState === 'skipped' ? 78 : null,
      duration_ms: jobState === 'passed' || jobState === 'failed' ? 120000 + i * 30000 : jobState === 'skipped' ? 2000 : null,
      // SPEC-435: the second job waited for its turn behind another run of it; the others hardly.
      waited_ms: jobState === 'queued' ? null : i === 1 ? 6 * 60000 : 300,
      output: jobState === 'queued' ? '' : jobState === 'running' ? `$ ${job.command}\n   Compiling yulius-app v0.1.0\n`
        : jobState === 'skipped' ? `$ ${job.command}\nSecurity scan not run: No Vidoc API key.\n` : ciOutput(job, !failed),
    };
  });
  const pr = reference.startsWith('pr/') ? Number(reference.slice(3)) : null;
  return {
    id, reference, label: pr ? `PR #${pr}` : reference.slice(7), pr_number: pr, sha, state, source: 'yulius_toml', jobs, reason,
    queued_at: new Date(queued).toISOString(), started_at: state === 'queued' ? null : new Date(started).toISOString(),
    ended_at: ended ? new Date(ended).toISOString() : null, duration_ms: ended ? ended - started : null,
    requested_by: by, status: state === 'running' || state === 'queued' ? 'pending' : 'published', created: Date.now(),
  };
}

function seedCi(params) {
  const studioGate = { source: 'yulius_toml', jobs: CI_JOBS.map(({ name, command, matrix }) => ({ name, command, matrix })) };
  return {
    sb_studio: {
      gate: studioGate, gate_problem: null, status_access: null, actions_workflows: [],
      gate_notices: params.get('gate_notice') === '1' ? [
        { revision: '7713224a587f', run_id: 'ci_gate', merge_task: 12, test: 'delivery::gate' },
        { revision: 'ef02b192abba', run_id: 'ci_gate', merge_task: 15, test: 'queue::serve' },
      ] : [],
      // SPEC-676: a red after-merge gate stops the merge queue.
      // `merge_stop=1` holds two armed merges; `one`, while the failure is still narrowed, one
      // with no pull request; `none` nothing.
      merge_stop: { 1: {
        failures: [{ test: 'delivery::gate', revision: '7713224a587f', merge_task: 12 }, { test: 'queue::serve', revision: 'ef02b192abba', merge_task: 15 }],
        run_id: 'ci_gate',
        waiting: [{ task: 14, pull_request: 231 }, { task: 16, pull_request: 236 }],
      }, one: {
        failures: [{ test: 'tests (2/4)', revision: 'ef02b192abba', merge_task: null }],
        run_id: 'ci_gate',
        waiting: [{ task: 14, pull_request: null }],
      }, none: {
        failures: [{ test: 'delivery::gate', revision: '7713224a587f', merge_task: 12 }],
        run_id: 'ci_gate',
        waiting: [],
      } }[params.get('merge_stop')] || null,
      runs: [
        ...(params.get('gate_notice') === '1' || params.get('merge_stop') ? [ciRun('ci_gate', 'branch/quartio', 'ef02b192abba', 'failed', 3, { failJob: 'test (2/2)' })] : []),
        ciRun('ci_s4', 'branch/quartio', '9f3c2a1b7e4d', 'running', 1),
        // SPEC-162: a passed run whose "test (2/2)" exited with the skip code.
        ciRun('ci_s3', 'pr/221', '4be81c0d2a9f', 'passed', 22, { skipJob: 'test (2/2)' }),
        ciRun('ci_s2', 'pr/218', '0d7e5f3a1c2b', 'failed', 47, { failJob: 'test (2/2)' }),
        ciRun('ci_s1', 'pr/218', 'a1b2c3d4e5f6', 'cancelled', 63, { reason: 'superseded by 0d7e5f3' }),
      ],
      hygiene: {
        scanned_at: new Date(Date.now() - 2 * 3600000).toISOString(), notes: [],
        last_cleanup: null, next_cleanup_at: new Date(Date.now() + 4 * 3600000).toISOString(),
        items: [
          { kind: 'remote_branch', name: 'feat/12-old-landing', reason_code: 'pull_merged', reason: 'pull request #12 was merged', safe: true },
          { kind: 'local_branch', name: 'feat/12-old-landing', reason_code: 'local_copy', reason: 'no worktree uses it and its commits are on GitHub', safe: true },
          { kind: 'worktree', name: 'worktrees/tsk_studio_9', reason_code: 'task_archived', reason: 'task #9 is archived', safe: true },
          { kind: 'remote_branch', name: 'spike/websocket-pool', reason_code: 'idle', reason: 'no pull request and no commit for 21 days', safe: false },
        ],
      },
    },
    sb_product: {
      gate: null, gate_problem: null, status_access: null, actions_workflows: ['ci.yml', 'deploy.yml'], runs: [],
      hygiene: { scanned_at: new Date(Date.now() - 3600000).toISOString(), notes: [], items: [] },
    },
    sb_three: {
      gate: { source: 'profile', jobs: [{ name: 'gate', command: 'make ci', matrix: null }] }, gate_problem: null, status_access: null, actions_workflows: [],
      gate_notices: params.get('gate_notice') === 'reader' ? [{ key: 'gate:store::retry', revision: '77aa01bc3d4e', run_id: 'ci_t1', merge_task: null, test: 'store::retry' }] : [],
      merge_stop: params.get('merge_stop') === 'reader' ? { failures: [{ test: 'store::retry', revision: '77aa01bc3d4e', merge_task: null }], run_id: 'ci_t1', waiting: [] } : null,
      runs: [params.get('gate_notice') === 'reader' || params.get('merge_stop') === 'reader'
        ? ciRun('ci_t1', 'branch/dev', '77aa01bc3d4e', 'failed', 180, { failJob: 'test (1/2)' })
        : ciRun('ci_t1', 'branch/dev', '77aa01bc3d4e', 'passed', 180)],
      hygiene: { scanned_at: null, notes: [], items: [] },
    },
  };
}

function ciOf(db, sid) {
  sandboxOf(db, sid);
  if (!db.ci[sid]) db.ci[sid] = { gate: null, gate_problem: null, status_access: null, actions_workflows: [], runs: [], hygiene: { scanned_at: null, notes: [], items: [] } };
  return db.ci[sid];
}

/** A running mock run finishes about 20 s after it was created (`__yuliusMock.ciRunMs` changes it). */
function progressCi(run, ms = 20000) {
  if (run.state === 'running' && Date.now() - run.created > ms) {
    run.state = 'passed';
    run.status = 'published';
    run.ended_at = new Date().toISOString();
    run.duration_ms = Date.now() - Date.parse(run.started_at);
    for (const job of run.jobs) {
      job.state = 'passed';
      job.exit_code = 0;
      job.duration_ms = job.duration_ms || 90000;
      job.output = ciOutput(job, true);
    }
  }
  return run;
}

const ciSummary = (run) => ({ ...run, created: undefined, jobs: run.jobs.map((j) => ({ ...j, output: undefined })) });

function ciOverview(db, sid) {
  const sandbox = sandboxOf(db, sid);
  const ci = ciOf(db, sid);
  return {
    gate: clone(ci.gate), gate_problem: ci.gate_problem, gate_fallback: ci.gate_fallback || null, runs: ci.runs.map((r) => ciSummary(progressCi(r, db.ciRunMs))),
    gate_notices: ci.gate_notices || [], merge_stop: ci.merge_stop || null, can_run: (RANK[sandbox.access] || 0) >= RANK.write, status_access: ci.status_access, actions_workflows: ci.actions_workflows.slice(),
  };
}

route('GET', `/api/sandboxes/${ID}/ci`, ({ db, p }) => { db.ciReads = (db.ciReads || 0) + 1; return ciOverview(db, p[0]); });
route('POST', `/api/sandboxes/${ID}/ci/sync`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  return ciOverview(db, p[0]);
});
route('GET', `/api/sandboxes/${ID}/ci/runs/${ID}`, ({ db, p }) => {
  const run = ciOf(db, p[0]).runs.find((r) => r.id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  return { ...progressCi(run, db.ciRunMs), created: undefined };
});
route('POST', `/api/sandboxes/${ID}/ci/runs/${ID}/cancel`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const run = ciOf(db, p[0]).runs.find((r) => r.id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  if (run.state !== 'running' && run.state !== 'queued') fail(409, 'conflict', 'this run has already ended');
  run.state = 'cancelled';
  run.reason = `cancelled by ${db.me.user.login}`;
  run.ended_at = new Date().toISOString();
  for (const job of run.jobs) if (job.state === 'running' || job.state === 'queued') { job.state = 'cancelled'; job.reason = run.reason; }
  return ciSummary(run);
});
route('POST', `/api/sandboxes/${ID}/ci/runs/${ID}/rerun`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const ci = ciOf(db, p[0]);
  const run = ci.runs.find((r) => r.id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  if (ci.runs.some((r) => r.sha === run.sha && (r.state === 'running' || r.state === 'queued'))) fail(409, 'conflict', 'a run of this commit is already queued or running');
  db.nextId += 1;
  const fresh = ciRun(`ci_${db.nextId}`, run.reference, run.sha, 'running', 0, { by: db.me.user.login });
  ci.runs.unshift(fresh);
  return ciSummary(fresh);
});

export { ciOf, seedCi };
