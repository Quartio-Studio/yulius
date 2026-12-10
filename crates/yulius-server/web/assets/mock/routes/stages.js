// Analytics, status and stage routes.

import { DAY, fail, HOUR, ID, json, MIN, route } from '../base.js';
import { hashString, isAdmin } from '../helpers.js';
import { cdOf } from './cd.js';

// ---- Analytics and status

const tokenTotals = (runs, tasks, input, output, cacheRead, cacheWrite, unknown) => ({ runs, tasks, input, output, cache_read: cacheRead, cache_write: cacheWrite, unknown_usage_runs: unknown });

// GET /api/analytics/reviews (SPEC-493 REV-006): the review of the pull requests merged in the
// range; `db.reviews` replaces the mock's figures, and `db.failReviews` fails the read.
route('GET', '/api/analytics/reviews', ({ db, query }) => {
  if (db.failReviews) fail(500, 'internal', 'the mock failed this read');
  if (query.get('sandbox') && !db.sandboxes.some((s) => s.id === query.get('sandbox'))) fail(404, 'not_found', 'not found');
  return db.reviews || {
    range: { sandbox: query.get('sandbox'), from: query.get('from'), to: query.get('to') },
    pull_requests: 12, first_rounds_requesting_changes: 5, first_rounds_without_report: 1, median_rounds: 2,
    rounds_by_model: [{ model: 'claude-fable-5-2', rounds: 21 }, { model: 'claude-opus-5-5', rounds: 6 }], no_fable_rounds: 2,
    re_reviews_after_changes: 8, re_reviews_asking_again: 3, rounds_after_approval: 4, rounds_after_approval_asking: 1,
  };
});

// GET /api/analytics/merge-queue (SPEC-493 MQC-005): `db.mergeQueue` replaces the mock's
// figures, and `db.failMergeQueue` fails the read.
route('GET', '/api/analytics/merge-queue', ({ db, query }) => {
  if (db.failMergeQueue) fail(500, 'internal', 'the mock failed this read');
  if (query.get('sandbox') && !db.sandboxes.some((s) => s.id === query.get('sandbox'))) fail(404, 'not_found', 'not found');
  return db.mergeQueue || {
    range: { sandbox: query.get('sandbox'), from: query.get('from'), to: query.get('to') },
    days: [], formed: 9, merged: 6, dissolved: 3, dissolved_by: { member_left: 2, bisected: 1 },
    dissolved_recent: [
      { at: '2026-11-16T15:02:00Z', sandbox: 'app', why: 'member_failed', reason: "merge train #12, #14 (run r9): #14's own run at 1a2b3c4 ended failed: it leaves the candidate" },
      { at: '2026-11-16T13:40:00Z', sandbox: 'app', why: 'bisected', reason: 'merge train #10, #11 (run r7): its CI run failed; the first 1 are tested again without the rest' },
    ],
    merges: 14, median_arm_to_merge_minutes: 31.5,
    ci_minutes: { passed: 588, failed: 120, failed_outside: 406, cancelled: 114, rerun: 12, outside_share: 0.423 },
    ci_minutes_by_day: [],
  };
});

// GET /api/analytics/ci-load (SPEC-497): `db.ciLoad` replaces the mock's figures.
route('GET', '/api/analytics/ci-load', ({ db, query }) => db.ciLoad || {
  range: { sandbox: null, from: query.get('from'), to: query.get('to') },
  hours: [
    { hour: '2026-11-16T18', minutes: 60, wait_job_minutes: 648, busy_percent: 27.5, held_cpus: 52.3, measured_cpus: 17.1 },
    { hour: '2026-11-16T19', minutes: 60, wait_job_minutes: 904, busy_percent: 29.0, held_cpus: 55.8, measured_cpus: 18.4 },
  ],
  wait_job_minutes: 1552, peak_wait_job_minutes: 904, busy_percent: 28.3,
});

// GET /api/analytics/docker (SPEC-494 DFJ-013): `db.dockerAnalytics` replaces the mock's figures.
route('GET', '/api/analytics/docker', ({ db, query }) => {
  if (query.get('sandbox') && !db.sandboxes.some((s) => s.id === query.get('sandbox'))) fail(404, 'not_found', 'not found');
  return db.dockerAnalytics || {
    range: { sandbox: query.get('sandbox'), from: query.get('from'), to: query.get('to') },
    weeks: [
      { week: '2026-11-09', restarts: 2, gave_way: 38, needs_you: 2, ci_containers: 22, ci_networks: 13, ci_swept: 35 },
      { week: '2026-11-16', restarts: 1, gave_way: 3, needs_you: 0, ci_containers: 4, ci_networks: 1, ci_swept: 0 },
    ],
    restarts: 3, gave_way: 41, needs_you: 2, ci_containers: 26, ci_networks: 14, ci_swept: 35,
  };
});

route('GET', '/api/analytics/summary', ({ db, query }) => {
  if (query.get('sandbox') && !db.sandboxes.some((s) => s.id === query.get('sandbox'))) fail(404, 'not_found', 'not found');
  if (db.failAnalyticsSummary) fail(500, 'internal', 'the mock failed this read');
  if (db.analyticsSummary) return db.analyticsSummary;
  const fromDay = query.get('from');
  const toDay = query.get('to');
  const to = Date.parse(toDay || new Date().toISOString().slice(0, 10));
  const from = Date.parse(fromDay || new Date(to - 29 * DAY).toISOString().slice(0, 10));
  const days = Math.max(1, Math.round((to - from) / DAY) + 1);
  const perDay = [];
  for (let i = 0; i < days; i += 1) {
    const date = new Date(from + i * DAY).toISOString().slice(0, 10);
    const weekday = new Date(date).getUTCDay();
    const base = weekday === 0 || weekday === 6 ? 0 : 3;
    const count = (hashString(date + query.get('sandbox')) % 5) + base;
    // The cohort's runs and switches that day (SPEC-110): about 31 min of agent work a task.
    const vary = (hashString(`${date}w`) % 7) / 10 + 0.7;
    perDay.push({ date, count, active_ms: count ? Math.round(count * 31 * MIN * vary) : null, median_active_ms: count ? Math.round(26 * MIN * vary) : null,
      input: count ? Math.round(count * 340e3 * vary) : null, output: count ? Math.round(count * 43e3 * vary) : null, switches: Math.round(count * 0.15 * vary * 2) });
  }
  const total = perDay.reduce((a, d) => a + d.count, 0);
  const scale = total / 120;
  const runs = Math.round(total * 1.3);
  const unknown = Math.round(total * 0.1);
  const n = (v) => Math.round(v * scale);
  const codexTasks = Math.round(total * 0.3);
  const googleTasks = Math.round(total * 0.2);
  const codexRuns = Math.round(runs * 0.3);
  const googleRuns = Math.round(runs * 0.2);
  const harnessUsage = (harness, median, p90, tokens) => ({
    harness, ...tokens, finished_runs: tokens.runs,
    median_wall_ms: tokens.runs ? median * MIN : null, p90_wall_ms: tokens.runs ? p90 * MIN : null,
  });
  return {
    range: { sandbox: query.get('sandbox') || null, from: fromDay || null, to: toDay || null },
    tasks: {
      total,
      closed: Math.round(total * 0.62),
      by_status: { closed: Math.round(total * 0.62), stopped_cancelled: Math.round(total * 0.12), running: 3, done: 2, failed_spawn_error: 1, stopped_crashed: 2 },
      by_harness: { claude: total - codexTasks - googleTasks, codex: codexTasks, antigravity: googleTasks },
      by_origin: { ui: Math.round(total * 0.8), automation: Math.round(total * 0.15), import: Math.round(total * 0.05) },
    },
    tasks_per_day: perDay,
    duration_ms: { median: 47 * MIN, p90: 3.2 * HOUR, total_wall: total * 58 * MIN, total_active: total * 31 * MIN, median_active: 26 * MIN, p90_active: 1.4 * HOUR },
    tokens: tokenTotals(runs, total, n(41e6), n(5.2e6), n(310e6), null, unknown),
    tokens_by_model: [
      { model: 'claude-opus-4', ...tokenTotals(Math.round(runs * 0.6), Math.round(total * 0.6), n(26e6), n(3.1e6), n(200e6), null, 0) },
      { model: 'claude-sonnet-4', ...tokenTotals(Math.round(runs * 0.3), Math.round(total * 0.3), n(12e6), n(1.7e6), n(90e6), null, 0) },
      { model: 'unknown', ...tokenTotals(unknown, unknown, null, null, null, null, unknown) },
    ],
    tokens_by_harness: [
      harnessUsage('claude', 30, 80, tokenTotals(runs - codexRuns - googleRuns, total - codexTasks - googleTasks, n(25e6), n(3e6), n(250e6), null, 0)),
      harnessUsage('codex', 18, 45, tokenTotals(codexRuns, codexTasks, n(10e6), n(1.2e6), n(60e6), null, 0)),
      harnessUsage('antigravity', 24, 64, tokenTotals(googleRuns, googleTasks, n(6e6), n(1e6), null, null, unknown)),
    ].filter((row) => row.runs),
    tokens_by_account: [
      ...db.accounts.filter((a) => a.status !== 'pending_login').map((a, i) => ({ account_id: a.id, account_label: a.label, ...(isAdmin(db) && a.email ? { account_email: a.email } : {}), ...tokenTotals(Math.round(runs / (i + 2)), Math.round(total / (i + 2)), n(14e6 / (i + 1)), n(1.8e6 / (i + 1)), null, null, 0) })),
      { account_id: 'acc_deleted', account_label: null, ...tokenTotals(2, 1, n(1e6), n(0.1e6), null, null, 0) },
    ],
    switches: { total: Math.round(total * 0.15) },
    feedback: { correct: Math.round(total * 0.3), incorrect: Math.round(total * 0.06) },
    truncated: false,
  };
});
// ---- Stages (SPEC-137): the Pipeline page, waterfalls and the Dashboard's overview.

// One stage row: subject, kind, name, job, environment, ended, failed, p50 and p90 minutes, and for
// CI jobs and CD runs what they used (SPEC-154): CPU p50/p90 minutes and peak memory p50/p90 MiB.
const STAGE_ROWS = [
  ['ci_run', 'run', 'run', null, null, 46, 5, 14, 23],
  ['ci_run', 'queue', 'queue', null, null, 49, 0, 1.5, 9],
  ['ci_run', 'queue', 'queue · waiting for a lane', null, null, 12, 0, 4, 11],
  ['ci_run', 'queue', 'queue · waiting for disk', null, null, 3, 0, 7, 12],
  ['ci_run', 'job', 'quality', null, null, 46, 3, 12, 19, [31, 52, 2048, 3584]],
  ['ci_run', 'stage', 'lint', 'quality', null, 44, 1, 2.5, 3.5],
  ['ci_run', 'stage', 'unit', 'quality', null, 43, 2, 6, 9],
  ['ci_run', 'job', 'e2e', null, null, 46, 2, 9, 13, [14, 20, 1536, 2304]],
  ['task', 'state', 'queued', null, null, 31, 0, 6, 48],
  ['task', 'state', 'needs_you', null, null, 18, 0, 22, 190],
  ['task', 'step', 'step', null, null, 212, 4, 18, 55],
  ['task', 'delivery', 'pr_open', null, null, 27, 0, 52, 240],
  ['task', 'wait', 'merge_armed', null, null, 24, 2, 19, 41],
  ['cd_run', 'run', 'run', null, 'dev', 14, 3, 3.2, 6, [2.5, 4, 512, 900]],
  ['cd_run', 'deploy', 'deploy', null, 'dev', 14, 2, 2.4, 4.5],
  ['cd_run', 'verify', 'verify', null, 'dev', 12, 1, 0.4, 0.9],
  ['cd_run', 'run', 'run', null, 'prod', 4, 0, 5, 7],
  ['cd_run', 'wait', 'confirmation', null, 'prod', 4, 0, 0.3, 0.8],
];

function stageRows(query) {
  const want = (key, value) => !query.get(key) || query.get(key) === value;
  return STAGE_ROWS
    .filter(([subject, , , job, env]) => want('subject', subject) && want('environment', env) && want('job', job))
    .map(([subject, kind, name, job, env, count, failed, p50, p90, used]) => ({
      subject_kind: subject, kind, name, job, environment: env, count, failed, running: name === 'run' && subject === 'ci_run' ? 1 : 0,
      backfilled: subject === 'ci_run' ? 6 : 0, p50_ms: Math.round(p50 * MIN), p90_ms: Math.round(p90 * MIN), max_ms: Math.round(p90 * 1.6 * MIN), total_ms: Math.round(count * p50 * 1.2 * MIN),
      ...(used ? { cpu_p50_ms: Math.round(used[0] * MIN), cpu_p90_ms: Math.round(used[1] * MIN), memory_peak_p50_mb: used[2], memory_peak_p90_mb: used[3] } : {}),
    }))
    .sort((a, b) => b.total_ms - a.total_ms);
}

function stageDays(query) {
  const to = Date.parse(query.get('to') || new Date().toISOString().slice(0, 10));
  const from = Date.parse(query.get('from') || new Date(to - 29 * DAY).toISOString().slice(0, 10));
  const days = [];
  for (let at = from; at <= to; at += DAY) days.push(new Date(at).toISOString().slice(0, 10));
  return days;
}

route('GET', `/api/sandboxes/${ID}/stages/summary`, ({ db, p, query }) => {
  if (!db.sandboxes.some((s) => s.id === p[0])) fail(404, 'not_found', 'not found');
  const stages = stageRows(query);
  const [subject, kind, ...rest] = (query.get('trend') || 'ci_run:run:run').split(':');
  const name = rest.join(':');
  const row = STAGE_ROWS.find((r) => r[0] === subject && r[1] === kind && r[2] === name) || STAGE_ROWS[0];
  const days = stageDays(query).map((date) => {
    const weekday = new Date(date).getUTCDay();
    if (weekday === 0 || weekday === 6) return { date, count: 0, p50_ms: null, p90_ms: null };
    const vary = (hashString(date + name) % 9) / 10 + 0.6;
    return { date, count: 1 + (hashString(date) % 4), p50_ms: Math.round(row[7] * vary * MIN), p90_ms: Math.round(row[8] * vary * MIN) };
  });
  const delivery = [
    { environment: 'dev', deployments: 14, passed: 11, per_week: 2.6, lead_time_p50_ms: 5.5 * HOUR, lead_time_p90_ms: 19 * HOUR, lead_time_count: 23, change_failure_rate: 3 / 14, time_to_restore_p50_ms: 47 * MIN, restores: 3 },
    { environment: 'prod', deployments: 4, passed: 4, per_week: 0.9, lead_time_p50_ms: 2.1 * DAY, lead_time_p90_ms: 4.5 * DAY, lead_time_count: 23, change_failure_rate: 0, time_to_restore_p50_ms: null, restores: 0 },
  ];
  return {
    from: days[0], to: days[days.length - 1], stages, trend: { subject_kind: subject, kind, name, days }, delivery,
    options: { jobs: ['e2e', 'quality'], environments: ['dev', 'prod'], kinds: ['delivery', 'deploy', 'job', 'queue', 'run', 'stage', 'state', 'step', 'verify', 'wait'] },
    reused_runs: 3, truncated: false,
  };
});

function stageSpan(subjectKind, subjectId, key, kind, name, startMin, tookMin, extra = {}) {
  const start = Date.now() - startMin * MIN;
  const ended = tookMin === null ? null : start + tookMin * MIN;
  return {
    subject_kind: subjectKind, subject_id: subjectId, key, parent_key: null, kind, name, environment: null, job: null,
    started_at: new Date(start).toISOString(), ended_at: ended === null ? null : new Date(ended).toISOString(),
    duration_ms: ended === null ? null : Math.round(tookMin * MIN), outcome: ended === null ? null : 'passed', source: 'recorded', detail: {}, ...extra,
  };
}

// A busy running run (SPEC-165, the screenshot of task #155): eight jobs waited 6 to 9 min for a
// job slot (9.1 min in, so the 8 min tick would crowd "now"), as `ci::exec` records it (`wait:<job id>@…` beside the job's `job:<job id>@…`), each
// with its checkout; four are still running, one of them with a failed stage. Two more still wait
// for a slot (#536): `ci::exec` opened their waits when they began, and they have no job span yet.
// Jobs are listed in the order they began waiting: prototypes began before gateway, started after.
const BUSY_JOBS = [
  ['shared', 6, 0.5], ['engine', 6, null], ['prototypes', 6.5, 0.15], ['package (gateway)', 6.2, null],
  ['package (broker)', 6.8, 0.7], ['package (deployer)', 7.5, null], ['package (mcp/browser)', 8.2, 0.7], ['package (mcp/email)', 8.6, null],
];

const BUSY_WAITING = ['package (mcp/slack)', 'package (mcp/github)'];

function busyTimeline(id) {
  const s = (...args) => stageSpan('ci_run', id, ...args);
  const spans = [
    s('queue@1', 'queue', 'queue', 9.1, 0.02, { detail: { reference: 'branch/quartio', reason: null } }),
    s('run@1', 'run', 'run', 9.08, null, { detail: { reference: 'branch/quartio', sha: '9f3c2a1b7e4d', requested_by: 'yulius' } }),
    s('prepare@1', 'prepare', 'commit', 9.08, 0.005),
  ];
  BUSY_JOBS.forEach(([name, waited, ran], i) => {
    const asked = 9.05 - i * 0.01;
    const at = asked - waited;
    const job = `job:j${i}@1`;
    // The last one just started: its job span is there, its wait not ended yet (SPEC-385 WSL-004).
    const just = i === BUSY_JOBS.length - 1;
    spans.push(s(`wait:j${i}@1`, 'wait', 'job slot', asked, just ? null : waited, { job: name, ...(just ? {} : { outcome: 'started' }), detail: { cpus: 4, memory_mb: 8192 } }));
    spans.push(s(job, 'job', name, at, ran, { job: name, detail: ran === null ? {} : { cpu_ms: Math.round(ran * 3 * MIN), memory_peak_mb: 900 } }));
    spans.push(s(`${job}/checkout`, 'prepare', 'checkout', at, 0.01, { parent_key: job, job: name }));
    if (name === 'engine') spans.push(s(`${job}/stage:1`, 'stage', 'build', at - 0.01, null, { parent_key: job, job: name }));
    // Still running, but a stage of it already failed.
    if (name === 'package (deployer)') spans.push(s(`${job}/stage:1`, 'stage', 'lint', at - 0.01, 0.5, { parent_key: job, job: name, outcome: 'failed' }));
  });
  // Asked 8.5 and 8.4 min ago: "waiting 8 min so far", 30 s from either rounding edge. As
  // `ci::exec` writes it: `job` the matrix job's definition, its display name in `detail.name`.
  BUSY_WAITING.forEach((name, i) => {
    spans.push(s(`wait:j${BUSY_JOBS.length + i}@1`, 'wait', 'job slot', 8.5 - i * 0.1, null, { job: 'package', detail: { cpus: 4, memory_mb: 8192, name } }));
  });
  return { spans, related: [] };
}

// A short run (about 2 min, SPEC-165 review): its axis steps by 30 s, "quality" was requeued after
// its process host was lost (two waits, two job spans), "e2e" was cancelled while it waited (its
// wait ended `cancelled`, no job span) and "security" was skipped.
function shortTimeline(id) {
  const s = (...args) => stageSpan('ci_run', id, ...args);
  return { spans: [
    s('queue@1', 'queue', 'queue', 2, 0.05, { detail: { reference: 'pr/221', reason: null } }),
    s('run@1', 'run', 'run', 1.95, 1.9, { detail: { reference: 'pr/221', sha: '4be81c0d2a9f', requested_by: 'yulius' } }),
    s('prepare@1', 'prepare', 'commit', 1.95, 0.01),
    s('wait:j0@1', 'wait', 'job slot', 1.94, 0.1, { job: 'quality', outcome: 'started' }),
    s('job:j0@1', 'job', 'quality', 1.84, 0.3, { job: 'quality', outcome: 'error', detail: { reason: 'the job’s process host was lost' } }),
    s('wait:j9@1', 'wait', 'job slot', 1.94, 0.2, { job: 'e2e', outcome: 'cancelled', detail: { name: 'e2e' } }),
    // Checked nothing (exit 78, ADR-0133): skipped, not passed.
    s('wait:j5@1', 'wait', 'job slot', 1.9, 0.05, { job: 'security', outcome: 'started' }),
    s('job:j5@1', 'job', 'security', 1.85, 0.1, { job: 'security', outcome: 'skipped', detail: { exit_code: 78 } }),
    s('wait:j0@2', 'wait', 'job slot', 1.54, 0.3, { job: 'quality', outcome: 'started' }),
    s('job:j0@2', 'job', 'quality', 1.24, 1.1, { job: 'quality' }),
  ], related: [] };
}

function mockTimeline(kind, id) {
  const s = (...args) => stageSpan(kind, id, ...args);
  if (kind === 'ci_run' && id === 'ci_s4') return busyTimeline(id);
  if (kind === 'ci_run' && id === 'ci_s3') return shortTimeline(id);
  if (kind === 'ci_run') {
    const failed = id === 'ci_s2';
    return { spans: [
      s('queue@1', 'queue', 'queue', 47, 2, { detail: { reference: 'pr/218', reason: null } }),
      s('run@1', 'run', 'run', 45, 14, { outcome: failed ? 'failed' : 'passed', detail: { reference: 'pr/218', sha: '0d7e5f3a1c2b', requested_by: 'yulius' } }),
      s('prepare@1', 'prepare', 'commit', 45, 0.2),
      // A slot free at once: `ci::exec` still records the (0 ms) wait, which says nothing.
      s('wait:j1@1', 'wait', 'job slot', 44.8, 0, { job: 'quality', outcome: 'started' }),
      s('wait:j2@1', 'wait', 'job slot', 44.8, 0, { job: 'test', outcome: 'started' }),
      s('job:j1@1', 'job', 'quality', 44.8, 12, { job: 'quality', detail: { cpu_ms: 31 * MIN, memory_peak_mb: 2048, disk_written_mb: 640 } }),
      s('job:j1@1/checkout', 'prepare', 'checkout', 44.8, 0.5, { parent_key: 'job:j1@1', job: 'quality' }),
      s('job:j1@1/stage:1', 'stage', 'lint', 44.3, 3, { parent_key: 'job:j1@1', job: 'quality' }),
      s('job:j1@1/stage:2', 'stage', 'unit', 41.3, 8.5, { parent_key: 'job:j1@1', job: 'quality', detail: { tests_passed: 1234, tests_flaky: 2, tests_skipped: 3 } }),
      // The failed job's figures, as long as the reported screenshot's (#986): its tip wraps.
      s('job:j2@1', 'job', failed ? 'test (2/2)' : 'e2e', 44.8, 13.8, { job: 'test', outcome: failed ? 'failed' : 'passed', detail: failed ? { tests_passed: 1457, tests_skipped: 4, cpu_ms: 40, memory_peak_mb: 7, disk_written_mb: 0, exit_code: 101 } : {} }),
      s('job:j2@1/stage:1', 'stage', 'integration', 44.6, 13.6, { parent_key: 'job:j2@1', job: 'test', outcome: failed ? 'failed' : 'passed', detail: failed ? { tests_passed: 310, tests_failed: 1 } : {} }),
    ], related: [] };
  }
  if (kind === 'cd_run') {
    const e = { environment: 'dev' };
    return { spans: [
      s('prepare', 'prepare', 'checks', 92, 0.4, e),
      s('run', 'run', 'run', 91.6, 3.4, { ...e, outcome: 'failed', detail: { branch: 'quartio', sha: '7d1e0c9b8a7f', requested_by: 'task #12' } }),
      s('run/deploy', 'deploy', 'deploy', 91.5, 3.2, { ...e, parent_key: 'run', outcome: 'failed' }),
      s('run/deploy/stage:1', 'stage', 'build', 91.5, 2.1, { ...e, parent_key: 'run/deploy' }),
      s('run/deploy/stage:2', 'stage', 'upload', 89.4, 1.1, { ...e, parent_key: 'run/deploy', outcome: 'failed' }),
    ], related: [] };
  }
  return { spans: [
    s('state@1', 'state', 'queued', 300, 12),
    s('state@2', 'state', 'working', 288, 40),
    s('step:a', 'step', 'Spec written and validated', 285, 20, { detail: { output_tokens: 18400, input_tokens: 220000, active_ms: 17 * MIN } }),
    s('state@3', 'state', 'needs_you', 248, 22, { outcome: null }),
    s('state@4', 'state', 'working', 226, null),
    s('step:b', 'step', 'Spans stored for tasks, CI and CD', 224, 60),
    s('delivery@1', 'delivery', 'pr_open', 150, 52, { outcome: 'merged_integration', detail: { pr: 221 } }),
    s('wait@1', 'wait', 'merge_armed', 120, 22, { outcome: 'merged' }),
    s('wait@2', 'wait', 'merge_armed', 10, null, { outcome: null }),
  ], related: [
    stageSpan('ci_run', 'ci_s3', 'queue@1', 'queue', 'queue', 140, 4),
    stageSpan('ci_run', 'ci_s3', 'run@1', 'run', 'run', 136, 16, { detail: { reference: 'pr/221', sha: '4be81c0d2a9f', requested_by: 'yulius' } }),
  ] };
}

route('GET', `/api/sandboxes/${ID}/stages/timeline`, ({ db, p, query }) => {
  if (!db.sandboxes.some((s) => s.id === p[0])) fail(404, 'not_found', 'not found');
  const [kind, ...rest] = (query.get('subject') || '').split(':');
  const id = rest.join(':');
  if (!['task', 'ci_run', 'cd_run'].includes(kind) || !id) fail(422, 'invalid', 'subject must be task:<id>, ci_run:<id> or cd_run:<id>');
  // A deploy still running (SPEC-238): its checks done, its deploy running its "build" stage.
  const deploying = kind === 'cd_run' && cdOf(db, p[0]).runs.find((r) => r.run_id === id && r.state === 'running');
  if (deploying) {
    const s = (...args) => stageSpan(kind, id, ...args);
    const e = { environment: deploying.environment };
    const since = (Date.now() - deploying.created) / MIN;
    return { subject_kind: kind, subject_id: id, related: [], spans: [
      s('prepare', 'prepare', 'checks', since, 0.01, e),
      s('run', 'run', 'run', since - 0.01, null, e),
      s('run/deploy', 'deploy', 'deploy', since - 0.01, null, { ...e, parent_key: 'run' }),
      s('run/deploy/stage:1', 'stage', 'build', since - 0.01, null, { ...e, parent_key: 'run/deploy' }),
    ] };
  }
  return { subject_kind: kind, subject_id: id, ...mockTimeline(kind, id) };
});

const SPAN_COLUMNS = ['subject_kind', 'subject_id', 'key', 'parent_key', 'kind', 'name', 'environment', 'job', 'started_at', 'ended_at', 'duration_ms', 'outcome', 'source', 'detail'];
route('GET', `/api/sandboxes/${ID}/stages/spans`, ({ db, p, query }) => {
  if (!db.sandboxes.some((s) => s.id === p[0])) fail(404, 'not_found', 'not found');
  const format = query.get('format') || 'json';
  if (format !== 'json' && format !== 'csv') fail(422, 'invalid', 'format must be json or csv');
  const rows = [...mockTimeline('ci_run', 'ci_s2').spans, ...mockTimeline('cd_run', 'cd_s2').spans];
  if (format === 'json') return rows;
  const cell = (v) => {
    const text = v === null || v === undefined ? '' : typeof v === 'object' ? JSON.stringify(v) : String(v);
    return /[",\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
  };
  const csv = [SPAN_COLUMNS.join(','), ...rows.map((r) => SPAN_COLUMNS.map((c) => cell(r[c])).join(','))].join('\r\n');
  return new Response(`${csv}\r\n`, { status: 200, headers: { 'Content-Type': 'text/csv; charset=utf-8', 'Content-Disposition': `attachment; filename="yulius-stages-${query.get('from') || 'start'}-${query.get('to') || 'now'}.csv"` } });
});

const TASK_ROW_COLUMNS = ['task_id', 'sandbox', 'number', 'title', 'status', 'origin', 'harness', 'harnesses', 'models', 'accounts', 'created_at', 'closed_at', 'attempts', 'wall_ms', 'active_ms', 'input_tokens', 'output_tokens', 'cache_read_tokens', 'cache_write_tokens', 'unknown_usage_runs', 'switches', 'feedback', 'feedback_correct', 'feedback_incorrect'];
route('GET', '/api/analytics/tasks', ({ db, query }) => {
  const format = query.get('format') || 'json';
  if (format !== 'json' && format !== 'csv') fail(422, 'invalid', 'format must be json or csv');
  const sandboxFilter = query.get('sandbox');
  const rows = db.tasks.filter((t) => !sandboxFilter || t.sandbox_id === sandboxFilter).map((t) => {
    const known = t.number !== 6;
    return {
      task_id: t.id, sandbox: (db.sandboxes.find((s) => s.id === t.sandbox_id) || {}).slug || t.sandbox_id, number: t.number, title: t.title, status: t.status,
      origin: t.origin, harness: t.harness, harnesses: t.harness, models: known ? t.model : '', accounts: t.account_label || '',
      created_at: t.created_at, closed_at: t.status === 'closed' ? t.updated_at : null, attempts: 1, wall_ms: Date.now() - Date.parse(t.created_at),
      active_ms: known ? 41 * MIN : null, input_tokens: known ? 182340 : null, output_tokens: known ? 23410 : null, cache_read_tokens: known ? 1204000 : null,
      cache_write_tokens: null, unknown_usage_runs: known ? 0 : 1, switches: t.number === 9 ? 1 : 0, feedback: null, feedback_correct: 0, feedback_incorrect: 0,
    };
  });
  if (format === 'csv') {
    const cell = (v) => {
      if (v === null || v === undefined) return '';
      let text = String(v);
      if (typeof v === 'string' && /^[=+\-@\t\r]/.test(text)) text = `'${text}`;
      return /[",\r\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
    };
    const csv = [TASK_ROW_COLUMNS.join(','), ...rows.map((r) => TASK_ROW_COLUMNS.map((k) => cell(r[k])).join(','))].join('\r\n');
    return new Response(`${csv}\r\n`, { status: 200, headers: { 'Content-Type': 'text/csv; charset=utf-8', 'Content-Disposition': `attachment; filename="yulius-tasks-${query.get('from') || 'start'}-${query.get('to') || 'now'}.csv"` } });
  }
  return rows;
});
route('GET', '/api/status/github-reset', ({ db }) => db.githubReset);
route('GET', '/api/status', async ({ db }) => {
  const wobble = (Date.now() / 1000) % 60;
  const admin = db.me.user.is_instance_admin || db.me.user.is_superadmin;
  const view = {
    github_budget: db.githubBudget || { limit: 5000, remaining: 3700, used: 1300, unattributed_minimum: 169, resets_at: Math.floor(Date.now() / 1000) + 900,
      attempts: { display: 1200, ci_statuses: 48, merges: 56, staging: 100, imports: 3, other: 74 }, not_modified: 350, display_paused: false },
    github_reset_at_ms: db.githubReset,
    // Disk total unknown on purpose: unknown metrics are null, never zero.
    vm: { cpu_percent: 22 + Math.sin(wobble) * 9, cpu_count: 8, memory_used_bytes: 9.4 * 2 ** 30, memory_total_bytes: 16 * 2 ** 30, disk_used_bytes: 141 * 2 ** 30, disk_total_bytes: null, load: [1.21, 0.97, 0.74], load_1m: 1.21, uptime_s: 9 * 86400 + 3600 * 4 },
    sessions: { live: db.tasks.filter((t) => t.status === 'running').length, limit: db.sessionLimit, queued: db.tasks.filter((t) => t.status === 'queued').length + db.sessionQueue },
    // Tasks with a live process (TaskStatus::is_live), not the cards' "working" count (#170).
    sandboxes: db.sandboxes.map((s) => ({ id: s.id, slug: s.slug, name: s.name, gate_notices: db.ci[s.id]?.gate_notices || [], live_sessions: db.tasks.filter((t) => t.sandbox_id === s.id && !t.archived && ['starting', 'running', 'switching', 'stopping'].includes(t.status)).length })),
    accounts: db.accounts.map((a) => (admin
      ? { label: a.label, ...(a.email ? { email: a.email } : {}), provider: a.provider, status: a.status, usage: a.usage, id: a.id, last_error: a.last_error, in_use_by: a.in_use_by }
      : { label: a.label, provider: a.provider, status: a.status, usage: a.usage, id: a.id })),
    contained: db.me.instance.contained,
  };
  if (!db.holdNextStatus) return view;
  db.holdNextStatus = false;
  const response = json(200, view);
  await new Promise((resolve) => { db.releaseStatus = resolve; });
  const text = response.text.bind(response);
  response.text = async () => { const body = await text(); db.statusReadTaken = true; return body; };
  return response;
});
