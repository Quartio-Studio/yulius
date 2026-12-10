// CD routes.

import { clone, fail, ID, ORIGIN, route } from '../base.js';
import { need, RANK, sandboxOf } from '../helpers.js';
import { ciOf } from './ci.js';

// ---- CD (deployment), SPEC-134: studio defines dev (a script with a secret) and production
// (promotion, then a script); product has dev empty and production not defined yet.
function cdRun(id, environment, branch, sha, state, minutesAgo, by, extra = {}) {
  const started = Date.now() - minutesAgo * 60000;
  const ended = state === 'running' ? null : started + 95000;
  return {
    run_id: id, kind: extra.kind || 'deploy', steps: extra.steps || [], environment, stage: extra.stage || (environment === 'dev' ? 'dev' : 'prod'), state, branch, commit: sha, requested_by: by,
    deploy: `scripts/cd/deploy.sh ${environment}`,
    verify: `scripts/cd/verify.sh ${environment}`,
    note: extra.note || null, reason: extra.reason || null, exit_code: state === 'passed' ? 0 : (state === 'failed' ? 3 : null),
    started_at: new Date(started).toISOString(), ended_at: ended ? new Date(ended).toISOString() : null, created: Date.now(),
    output: extra.output || `[yulius] deploying ${branch} at ${sha} to ${environment === 'prod' ? 'production' : environment}\n[yulius] deploy: scripts/cd/deploy.sh ${environment}\nrsync to app-dev… done\n[yulius] verify: scripts/cd/verify.sh ${environment}\nGET /health 200\n[yulius] done\n`,
  };
}

/** A kept release of the mock (SPEC-415): `ago` minutes since its deploy. */
function cdRelease(release, commit, ago, by, extra = {}) {
  return { release, commit, deployed_at: new Date(Date.now() - ago * 60000).toISOString(), requested_by: by, current: false, blocked: null, barrier: null, ...extra };
}

/** An environment's rollback: one part whose releases are given newest first, the first deployed. */
function cdRollback(command, releases, extra = {}) {
  const list = releases.map((r, i) => ({ ...r, current: i === 0 }));
  return {
    command, migrations: 'expand and contract: the previous release reads the new schema; a destructive step prints a barrier',
    parts: [{ name: '', current: list.length ? list[0].release : null, previous: list.length > 1 ? list[1].release : null, releases: list }],
    drill_environment: 'dev', drill: null, blocked: null, ...extra,
  };
}

const NO_ROLLBACK = { command: null, migrations: null, parts: [], drill_environment: 'dev', drill: null, blocked: null, not_needed: null };

/**
 * Why each environment needs no rollback, as the server marks it (SPEC-418): no rollback and no deploy
 * command, a table that was read, and no deploying production drilling on it.
 */
function cdNotNeeded(envs) {
  const integration = (envs.find((e) => e.stage === 'dev') || {}).branch || 'dev';
  const drilled = envs.filter((e) => e.stage === 'prod' && (e.deploy || e.problem)).map((e) => (e.rollback || {}).drill_environment || 'dev');
  return envs.map((env) => {
    const rb = env.rollback || {};
    const needed = rb.command || env.deploy || env.problem || (env.stage === 'dev' && drilled.includes(env.name));
    const why = needed ? null : env.stage === 'prod' && env.promote
      ? `promoting is the release: nothing deployed here can be redeployed; undo a release by reverting it on ${integration} and promoting again`
      : 'it runs no deploy command; add rollback and migrations with one';
    return { ...env, rollback: { ...rb, not_needed: why } };
  });
}

function seedCd() {
  const drill = cdRun('cd_s3', 'dev', 'quartio', '3c5a7e9b1d2f4a6c', 'passed', 70, 'yulius', { kind: 'drill', steps: [{ part: '', release: 'v41' }, { part: '', release: 'v42' }], note: 'rollback drill after deploy cd_s0 by task #12', output: '[yulius] rollback: v41\nswitching to v41\n[yulius] verify: scripts/cd/verify.sh dev\nGET /health 200\n[yulius] rollback: v42\nswitching to v42\n[yulius] verify: scripts/cd/verify.sh dev\nGET /health 200\n[yulius] done\n' });
  return {
    sb_studio: {
      environments: [
        { name: 'dev', label: 'dev', stage: 'dev', state: 'ready', branch: 'quartio', head: '9f3c2a1b7e4d5f6a', problem: null, about: 'the team’s dev VM', deploy: 'scripts/cd/deploy.sh dev', verify: 'scripts/cd/verify.sh dev', promote: false, secrets: [{ name: 'DEV_SSH_KEY', state: 'ready' }, { name: 'DEV_HOST', state: 'not_allowed' }],
          rollback: cdRollback('scripts/cd/rollback.sh dev', [
            cdRelease('v42', '3c5a7e9b1d2f4a6c', 75, 'task #12'),
            cdRelease('v41', '8e2d4f6a1c3b5d7e', 3 * 60, 'mkarp', { barrier: 'orders.total split into two columns' }),
            cdRelease('v40', '1a2b3c4d5e6f7a8b', 26 * 60, 'mkarp', { blocked: 'rolling back past v41 is blocked: orders.total split into two columns' }),
          ], { drill: cdSummary(drill) }) },
        { name: 'prod', label: 'production', stage: 'prod', state: 'ready', branch: 'main', head: '4be81c0d2a9f1e2d', problem: null, about: 'customers', deploy: 'scripts/cd/deploy.sh prod', verify: 'scripts/cd/verify.sh prod', promote: true, promotes_from: '9f3c2a1b7e4d5f6a', secrets: [],
          rollback: cdRollback('scripts/cd/rollback.sh prod', [
            cdRelease('v41', '4be81c0d2a9f1e2d', 26 * 60, 'mkarp'),
            cdRelease('v39', '6f7e8d9c0b1a2f3e', 5 * 24 * 60, 'mkarp'),
          ], { drill: cdSummary(drill), blocked: 'rollback is not proven for this commit: the last rollback drill of dev ran at 3c5a7e9; get this commit deployed on dev first (Deploy dev on the CD page, or cd_deploy; a merge-first dev asks for the integration head): its rollback drill follows by itself' }) },
      ],
      runs: [
        drill,
        cdRun('cd_s2', 'dev', 'quartio', '7d1e0c9b8a7f6e5d', 'failed', 90, 'task #12', { reason: null, output: '[yulius] deploy: scripts/cd/deploy.sh dev\nssh: connect to host [secret:DEV_HOST] port 22: timed out\n[yulius] deploy failed with status 3; verify skipped\n' }),
        cdRun('cd_s1', 'prod', 'main', '4be81c0d2a9f1e2d', 'passed', 26 * 60, 'mkarp', { note: "promoted 'quartio' to 'main' at 4be81c0d2a9f1e2d" }),
      ],
    },
    sb_product: {
      environments: [
        { name: 'dev', label: 'dev', stage: 'dev', state: 'empty', branch: 'quartio', head: 'b7e9f01c2d3e4f5a', problem: null, about: 'no dev machine yet', deploy: null, verify: null, promote: false, secrets: [], rollback: { ...NO_ROLLBACK } },
        { name: 'prod', label: 'production', stage: 'prod', state: 'not_defined', branch: 'main', head: 'a0b1c2d3e4f5a6b7', problem: null, about: null, deploy: null, verify: null, promote: false, secrets: [], rollback: { ...NO_ROLLBACK } },
      ],
      runs: [],
    },
  };
}

function cdOf(db, sid) {
  sandboxOf(db, sid);
  if (!db.cd[sid]) {
    db.cd[sid] = { environments: ['dev', 'prod'].map((name) => ({ name, label: name === 'dev' ? 'dev' : 'production', stage: name, state: 'not_defined', branch: name === 'dev' ? 'dev' : 'main', head: null, problem: null, about: null, deploy: null, verify: null, promote: false, secrets: [], rollback: { ...NO_ROLLBACK } })), runs: [] };
  }
  return db.cd[sid];
}

/** A running mock deploy finishes about 15 s after it started (`__yuliusMock.cdRunMs` changes it). */
function progressCd(run, ms = 15000) {
  if (run.state === 'running' && Date.now() - run.created > ms) {
    run.state = 'passed';
    run.exit_code = 0;
    run.ended_at = new Date().toISOString();
  }
  return run;
}

const cdSummary = (run) => ({ ...run, created: undefined, output: undefined });

/** An environment's Deploy button for the caller, as the server decides it (SPEC-650 PST-007). */
function cdDeployAction(env, sandbox, runs) {
  const prod = env.stage ? env.stage === 'prod' : env.name === 'prod';
  const word = env.name === 'prod' ? 'production' : env.name;
  const rank = RANK[sandbox.access] || 0;
  const running = runs.some((r) => r.environment === env.name && r.state === 'running');
  const waiting = prod ? ((env.rollback || {}).waiting || null) : null;
  const [reason, why] = prod && rank < RANK.admin ? ['administrator', 'Only an administrator deploys production']
    : rank < RANK.write ? ['write', 'Requires write access']
      : env.state !== 'ready' ? ['nothing', 'Nothing to deploy yet']
        : running && !env.staging ? ['running', 'A deploy is running']
          : waiting ? ['waiting', waiting] : [null, null];
  return { label: prod ? `Deploy ${word}…` : `Deploy ${word}`, enabled: !why, ...(why ? { why, reason } : {}) };
}

function cdOverview(db, sid) {
  const sandbox = sandboxOf(db, sid);
  const cd = cdOf(db, sid);
  const runs = cd.runs.map((r) => progressCd(r, db.cdRunMs));
  return {
    slug: sandbox.slug,
    environments: cdNotNeeded(cd.environments).map((env) => {
      const mine = runs.filter((r) => r.environment === env.name);
      const deployed = mine.find((r) => r.state === 'passed');
      return { ...clone(env), deployed: deployed ? deployed.commit : null, last_run: mine.length ? cdSummary(mine[0]) : null, deploy_action: cdDeployAction(env, sandbox, runs) };
    }),
    runs: runs.map(cdSummary),
    can_deploy_dev: (RANK[sandbox.access] || 0) >= RANK.write,
    can_deploy_prod: (RANK[sandbox.access] || 0) >= RANK.admin,
  };
}

route('GET', `/api/sandboxes/${ID}/cd`, ({ db, p }) => cdOverview(db, p[0]));
// SPEC-650 PST-001: a person's request for the merge-first staging target, for its head; it waits
// for green tests (a test moves it on by editing the queue).
route('POST', `/api/sandboxes/${ID}/cd/${ID}/staging`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  const env = cdOf(db, p[0]).environments.find((e) => e.name === p[1]);
  if (!env || !env.staging) fail(409, 'conflict', `[cd.${p[1]}] is not the merge-first staging target: deploy it with its Deploy button or cd_deploy`);
  const existing = env.staging.requests.find((r) => r.revision === env.head && r.task_number == null && r.state !== 'superseded');
  if (existing) return existing;
  db.nextId += 1;
  const request = { id: `sr_${db.nextId}`, task_number: null, asked_by: db.me.user.login, revision: env.head, state: 'testing', ci_run_id: null, cd_run_id: null, note: null, waiting: `Waiting for green tests on ${String(env.head).slice(0, 7)}`, updated_at: new Date().toISOString() };
  env.staging.requests.unshift(request);
  env.staging.waiting = request.waiting;
  return request;
});
route('POST', `/api/sandboxes/${ID}/cd/${ID}/deploy`, async ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  const cd = cdOf(db, p[0]);
  const name = p[1] === 'production' ? 'prod' : p[1];
  const env = cd.environments.find((e) => e.name === name);
  if (!/^[a-z][a-z0-9-]{0,31}$/.test(name)) fail(422, 'invalid', "the environment is a [cd.<name>] of yulius.toml: dev, prod or another name of lowercase letters, digits and '-'");
  if (!env) fail(409, 'conflict', `CD ${name} is not defined: add [cd.${name}] to yulius.toml on the protected branch`);
  const prod = env.stage === 'prod';
  need(sandbox, prod ? 'admin' : 'write');
  db.lastCdDeploy = body || {}; // what the page sent (SPEC-137: `confirm_ms` of a production deploy)
  // A test can hold the answer (`__yuliusMock.holdCdDeploy = promise`): the checks and a promotion
  // take a while, and a refusal comes after them (SPEC-189).
  if (db.holdCdDeploy) { await db.holdCdDeploy; db.holdCdDeploy = null; }
  if (prod && String((body && body.confirm) || '').trim() !== sandbox.slug) fail(422, 'invalid', `type the project's slug '${sandbox.slug}' to confirm a production deploy`);
  if (env.state !== 'ready') fail(409, 'conflict', `CD ${env.label} is ${env.state === 'empty' ? 'empty' : 'not defined'}`);
  const used = env.secrets.filter((s) => s.state === 'agents_use').map((s) => s.name);
  const it = used.length === 1 ? 'it' : 'them';
  // The server names the others waiting for a person in the same refusal (SPEC-237 CAU-002).
  const others = env.secrets.filter((s) => s.state === 'not_allowed').map((s) => s.name);
  const also = others.length ? `. Also, a person who manages ${others.join(', ')} allows ${others.length === 1 ? 'it' : 'them'} for production deploys` : '';
  if (used.length) fail(409, 'conflict', `nothing ran: agents use ${used.join(', ')} (copies into .env files or hosts the proxy sends ${it} to), so production deploys never get ${it} and nobody can allow ${it} for them. Production names a separate secret of its own in [cd.${name}] secrets of yulius.toml, added on the Secrets page (${ORIGIN}/s/${encodeURIComponent(sandbox.slug)}/secrets?section=agents); or a person first revokes the .env copies and hosts of ${used.join(', ')}${also}`);
  if (env.secrets.some((s) => s.state !== 'ready')) fail(409, 'conflict', `nothing ran: a person who manages ${env.secrets.filter((s) => s.state !== 'ready').map((s) => s.name).join(', ')} allows using it outside the proxy on the Secrets page`);
  // A production deploy waiting for its proof on dev refuses another at once (SPEC-438).
  const rb = env.rollback || {};
  if (prod && rb.waiting) fail(409, 'conflict', `nothing ran: ${rb.waiting}`);
  if (cd.runs.some((r) => r.environment === name && progressCd(r, db.cdRunMs).state === 'running')) fail(409, 'conflict', `a deploy to ${env.label} is running`);
  // SPEC-438: production whose rollback is unproven for its commit deploys dev first and waits for
  // its drill (a test opts in with `__yuliusMock.cdProveOnDev`; the seed's production is blocked).
  if (prod && db.cdProveOnDev && rb.blocked) {
    const dev = cd.environments.find((e) => e.name === (rb.drill_environment || 'dev'));
    const login = db.me.user.login;
    const at = String(env.promote ? env.promotes_from : env.head).slice(0, 7);
    db.nextId += 1;
    const proving = cdRun(`cd_${db.nextId}`, dev.name, dev.branch, dev.head, 'running', 0, login, { stage: 'dev', note: `deployed to prove the rollback of production: production deploys at ${at} once this deploy's rollback drill passes (asked by ${login})` });
    cd.runs.unshift(proving);
    rb.waiting = `Production deploys at ${at} once the rollback drill of ${dev.name} passes (asked by ${login})`;
    return cdSummary(proving);
  }
  db.nextId += 1;
  const run = cdRun(`cd_${db.nextId}`, name, env.branch, env.head || '0000000', 'running', 0, db.me.user.login, { stage: env.stage, ...(prod && env.promote ? { note: `promoted the integration branch to '${env.branch}'` } : {}) });
  cd.runs.unshift(run);
  return cdSummary(run);
});
// A rollback to a kept release (SPEC-415): refused as the server refuses it, else a run of kind
// rollback whose release is deployed at once on the page.
route('POST', `/api/sandboxes/${ID}/cd/${ID}/rollback`, async ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  const cd = cdOf(db, p[0]);
  const name = p[1] === 'production' ? 'prod' : p[1];
  const env = cd.environments.find((e) => e.name === name);
  if (!env) fail(409, 'conflict', `CD ${name} is not defined: add [cd.${name}] to yulius.toml on the protected branch`);
  const prod = env.stage === 'prod';
  need(sandbox, prod ? 'admin' : 'write');
  db.lastCdRollback = body || {};
  // A test can hold the answer (`__yuliusMock.holdCdRollback = promise`): the server's checks
  // take a while, as a deploy's do (#1171).
  if (db.holdCdRollback) { await db.holdCdRollback; db.holdCdRollback = null; }
  if (prod && String((body && body.confirm) || '').trim() !== sandbox.slug) fail(422, 'invalid', `type the project's slug '${sandbox.slug}' to confirm a production deploy`);
  const rb = env.rollback || {};
  if (!rb.command && !env.deploy) fail(409, 'conflict', `nothing is deployed to ${env.label} that a rollback could redeploy: [cd.${name}] of yulius.toml on ${env.branch} runs no deploy command`);
  if (!rb.command) fail(409, 'conflict', `rollback is not configured for ${env.label}: add \`rollback\` and \`migrations\` to [cd.${name}] of yulius.toml on ${env.branch}`);
  const part = (rb.parts || []).find((x) => x.name === ((body && body.part) || ''));
  if (!part) fail(409, 'conflict', `${env.label} has no part '${body && body.part}'`);
  const wanted = (body && body.release) || part.previous;
  const target = part.releases.find((r) => r.release === wanted);
  if (!target) fail(409, 'conflict', wanted ? `${wanted} is not one of the releases Yulius keeps for ${env.label}` : `${env.label} has no earlier release to roll back to`);
  if (target.release === part.current) fail(409, 'conflict', `${target.release} is already deployed to ${env.label}`);
  if (target.blocked) fail(409, 'conflict', `nothing ran: ${target.blocked}`);
  if (cd.runs.some((r) => r.environment === name && progressCd(r, db.cdRunMs).state === 'running')) fail(409, 'conflict', `a deploy to ${env.label} is running`);
  db.nextId += 1;
  const run = cdRun(`cd_${db.nextId}`, name, env.branch, target.commit, 'running', 0, db.me.user.login, {
    stage: env.stage, kind: 'rollback', steps: [{ part: part.name, release: target.release }],
    note: `rolling ${env.label} from ${part.current} to ${target.release}`,
    output: `[yulius] rollback: ${target.release}\nswitching to ${target.release}\n[yulius] verify: scripts/cd/verify.sh ${name}\nGET /health 200\n[yulius] done\n`,
  });
  run.deploy = rb.command;
  cd.runs.unshift(run);
  const at = part.releases.indexOf(target);
  part.current = target.release;
  part.previous = part.releases[at + 1] ? part.releases[at + 1].release : null;
  for (const r of part.releases) r.current = r === target;
  return cdSummary(run);
});
route('GET', `/api/sandboxes/${ID}/cd/runs/${ID}`, ({ db, p }) => {
  const run = cdOf(db, p[0]).runs.find((r) => r.run_id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  return { ...progressCd(run, db.cdRunMs), created: undefined };
});
route('POST', `/api/sandboxes/${ID}/cd/runs/${ID}/cancel`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  const run = cdOf(db, p[0]).runs.find((r) => r.run_id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  need(sandbox, run.stage === 'prod' ? 'admin' : 'write');
  if (progressCd(run, db.cdRunMs).state !== 'running') fail(409, 'conflict', 'the run already ended');
  run.state = 'cancelled';
  run.reason = `cancelled by ${db.me.user.login}`;
  run.ended_at = new Date().toISOString();
  return cdSummary(run);
});

route('GET', `/api/sandboxes/${ID}/hygiene`, ({ db, p }) => clone(ciOf(db, p[0]).hygiene));
route('POST', `/api/sandboxes/${ID}/hygiene/scan`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const hygiene = ciOf(db, p[0]).hygiene;
  hygiene.scanned_at = new Date().toISOString();
  return clone(hygiene);
});
route('POST', `/api/sandboxes/${ID}/hygiene/cleanup`, async ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  // A test can hold the answer (`__yuliusMock.holdHygieneCleanup = promise`): the scans, GitHub's
  // deletions and the refetch take a while (SPEC-269), and make it fail (`failHygieneCleanup`).
  if (db.holdHygieneCleanup) { await db.holdHygieneCleanup; db.holdHygieneCleanup = null; }
  if (db.failHygieneCleanup) fail(502, 'upstream', db.failHygieneCleanup);
  const hygiene = ciOf(db, p[0]).hygiene;
  const force = Boolean(body && body.force);
  const wanted = body && Array.isArray(body.items) && body.items.length ? body.items : null;
  const removed = [];
  const skipped = [];
  hygiene.items = hygiene.items.filter((item) => {
    const chosen = wanted ? wanted.some((w) => w.kind === item.kind && w.name === item.name) : (item.safe || force);
    if (!chosen) return true;
    if (!item.safe && !force) { skipped.push({ kind: item.kind, name: item.name, reason: `${item.reason}; pass force to delete unmerged work` }); return true; }
    removed.push({ kind: item.kind, name: item.name });
    return false;
  });
  hygiene.scanned_at = new Date().toISOString();
  hygiene.last_cleanup = { at: hygiene.scanned_at, by: db.me.user.login, automatic: false, removed, skipped };
  return { removed, skipped, report: clone(hygiene) };
});

export { cdOf, seedCd };
