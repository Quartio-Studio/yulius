// Instance update, restart and sandbox Docker routes.

import { clone, fail, HOUR, iso, isoIn, json, MIN, route } from '../base.js';
import { emit, later } from '../helpers.js';

// ------------------------------------------------------------------ instance updates (ADR-18)

const UPDATE_COMMITS = [
  { title: 'An update banner and update now', author: 'MrFishPL' },
  { title: 'A solid wordmark beside the mark, with a quiet tagline', author: 'MrFishPL' },
  { title: 'Keep the streamed browser live over a real link', author: 'BartlomiejNowak04' },
  { title: 'Drag and drop files into the editor and Claude', author: 'MrFishPL' },
];
/** How long each phase of a mock update takes (ms). */
const UPDATE_STEP_MS = 1500;
const UPDATE_STATES = ['building', 'pausing', 'restarting', 'resuming'];
const short7 = (sha) => (sha ? sha.slice(0, 7) : null);

function updateView(db) {
  const u = db.update;
  const superadmin = Boolean(db.me.user.is_superadmin);
  const running = u.run && UPDATE_STATES.includes(u.run.state);
  const view = { current: { commit: u.current, short: short7(u.current) }, phase: running ? u.run.state : null, helper_installed: null, available: null, check: null, run: null };
  if (!superadmin) return view;
  view.helper_installed = u.helper;
  view.check = u.checkedAt ? { checked_at: u.checkedAt, error: null, via: 'app', relation: u.offer ? 'behind' : 'up_to_date', head: u.offer || u.current } : { checked_at: null, error: null, via: null, relation: null, head: null };
  if (u.offer && u.checkedAt) {
    view.available = {
      commit: u.offer, short: short7(u.offer), relation: 'behind', count: UPDATE_COMMITS.length,
      summary: `${UPDATE_COMMITS.slice(0, 3).map((c) => c.title).join(' · ')} and ${UPDATE_COMMITS.length - 3} more`,
      commits: UPDATE_COMMITS.map((c, i) => ({ sha: `${i}${u.offer.slice(1)}`, short: `${i}${u.offer.slice(1, 7)}`, title: c.title, author: c.author, date: iso(i * HOUR) })),
    };
  }
  if (u.run) view.run = clone(u.run);
  return view;
}

function moveUpdate(db, state, patch = {}) {
  const run = db.update.run;
  if (!run) return;
  Object.assign(run, { state, state_since: new Date().toISOString(), progress: null, tasks: null, deploys: [], step: null }, patch);
  run.can_cancel = state === 'building' || state === 'pausing';
  run.can_proceed = state === 'pausing';
  if (!UPDATE_STATES.includes(state)) run.finished_at = new Date().toISOString();
  emit(db, { type: 'update.updated', phase: UPDATE_STATES.includes(state) ? state : null });
}

function enterRestarting(db) {
  moveUpdate(db, 'restarting', db.update.run.restart
    ? { step: 'stopping', message: 'Stopping the server. Agent sessions keep running.' }
    : { step: 'installing', message: 'Installing the new version.' });
}

/** Walks a started update through its phases, like the server and helper do. */
function runUpdate(db, id) {
  const live = () => db.update.run && db.update.run.id === id && UPDATE_STATES.includes(db.update.run.state);
  if (db.update.build === 'hold') {
    Object.assign(db.update.run, { step: 'compiling', progress: { done: 120, total: 340 }, message: 'Building the new version. Tasks keep working meanwhile.' });
    return;
  }
  const steps = 4;
  // A running deploy holds the update one more step after its build (SPEC-342).
  const wait = db.update.deploying === '1' ? UPDATE_STEP_MS : 0;
  if (wait) {
    later(() => {
      if (!live() || db.update.run.state !== 'building') return;
      Object.assign(db.update.run, {
        step: 'built', progress: { done: 340, total: 340 },
        message: 'Built. Waiting for 2 deploy(s) to finish before pausing tasks; new deploys are refused until the update installed.',
        deploys: [{ sandbox: 'studio', environment: 'dev', kind: 'cd', run: 'cdr_waiting' }, { sandbox: 'studio', environment: 'dev-vm', kind: 'environment', run: 'env_waiting' }],
      });
      emit(db, { type: 'update.updated', phase: 'building' });
    }, UPDATE_STEP_MS + 100);
  }
  // The helper checks the release signature after fetching, before compiling (SPEC-700).
  const signature = {
    verified: { state: 'verified', ed25519: 'valid', ml_dsa_65: 'valid', key: '009674df0f8bdbe5', reason: 'Signed with key 009674df0f8bdbe5: Ed25519 and ML-DSA-65 both verify.' },
    unsigned: { state: 'unsigned', ed25519: 'valid', ml_dsa_65: 'missing', key: '009674df0f8bdbe5', reason: 'Not hybrid-signed: the ML-DSA-65 half is missing.' },
    refused: { state: 'invalid', ed25519: 'valid', ml_dsa_65: 'invalid', key: '009674df0f8bdbe5', reason: 'The ML-DSA-65 half of the signature does not verify.', required: true },
  }[db.update.signature];
  if (signature) {
    Object.assign(db.update.run, { signature: { id: `${id}-build`, commit: db.update.run.target.commit, required: false, checked_at: Date.now(), ...signature } });
  }
  if (signature && signature.required) {
    later(() => {
      if (!live()) return;
      moveUpdate(db, 'failed', { message: 'The update failed; nothing changed.', error: `Refused: ${signature.reason} This instance requires a verified release signature (YULIUS_UPDATE_REQUIRE_SIGNATURE); nothing was built.` });
    }, UPDATE_STEP_MS / 2);
    return;
  }
  for (let i = 1; i <= steps; i += 1) {
    later(() => {
      if (!live() || db.update.run.state !== 'building') return;
      db.update.run.progress = { done: Math.round((340 * i) / steps), total: 340 };
      db.update.run.step = 'compiling';
      db.update.run.message = 'Building the new version. Tasks keep working meanwhile.';
      emit(db, { type: 'update.updated', phase: 'building' });
    }, (UPDATE_STEP_MS * i) / steps);
  }
  later(() => {
    if (!live()) return;
    moveUpdate(db, 'pausing', { step: 'pausing', message: 'Pausing tasks: 2 of 3 paused.', tasks: { paused: 2, total: 3, waiting: [{ id: 'tsk_x', number: 4, title: 'Fix the flaky export test', sandbox: 'studio' }], deadline: new Date(Date.now() + 30 * MIN).toISOString() } });
    if (db.update.deploying === 'drain') {
      Object.assign(db.update.run, { message: 'Waiting for 1 deploy(s) to finish before restarting.', can_proceed: false, deploys: [{ sandbox: 'studio', environment: 'dev', kind: 'cd', run: 'cdr_late' }] });
    }
  }, UPDATE_STEP_MS + 100 + wait);
  later(() => {
    if (!live()) return;
    enterRestarting(db);
  }, UPDATE_STEP_MS * 2 + wait);
  later(() => {
    if (!live()) return;
    if (!db.update.fail) db.update.current = db.update.run.target.commit;
    moveUpdate(db, 'resuming', { step: 'resuming', message: 'Resuming tasks: 1 of 3.', progress: { done: 1, total: 3 } });
  }, UPDATE_STEP_MS * 3 + wait);
  later(() => {
    if (!live()) return;
    if (db.update.fail) {
      moveUpdate(db, 'rolled_back', { message: 'The update was rolled back; the previous version runs.', error: 'The new server did not become healthy within 120 s (HTTP 500). The previous version and its database were restored.', log_tail: ['yulius update-helper: checking', 'yulius update-helper: rolling_back'] });
    } else {
      db.update.offer = null;
      // The new version's re-check of sandboxes' Docker (SPEC-203 HST-012).
      const docker = db.docker.mode === 'rebuild'
        ? { ok: false, commit: db.update.current, checked_at: Date.now(), error: null, lines: [{ name: 'kernel modules', outcome: 'failed', detail: 'cannot load overlay: modprobe: FATAL: Module overlay not found' }, { name: 'sandbox Docker', outcome: 'failed', detail: 'the kernel lacks overlay, which a sandbox engine needs' }] }
        : db.docker.mode === 'kept'
          ? keptHostCheck(db.update.current, Date.now())
          : { ok: true, commit: db.update.current, checked_at: Date.now(), error: null, lines: [] };
      if (db.docker.mode === 'kept') db.docker.hostCheck = docker;
      moveUpdate(db, 'succeeded', { message: `Updated to ${short7(db.update.current)}.`, docker });
    }
  }, UPDATE_STEP_MS * 4 + wait);
}

// `__yuliusMock.holdUpdateReads = true`: each read answers what it saw when it arrived, once
// `releaseUpdate()` lets it go (the newest first); `updateReadsTaken` counts the held answers the
// page has read, after which it handles them at once (#502).
route('GET', '/api/update', async ({ db }) => {
  const view = updateView(db);
  if (!db.holdUpdateReads) return view;
  await new Promise((resolve) => db.updateHolds.push(resolve));
  const response = json(200, view);
  const text = response.text.bind(response);
  response.text = async () => { const body = await text(); db.updateReadsTaken += 1; return body; };
  return response;
});
route('GET', '/api/disk', ({ db }) => clone(db.disk));
route('GET', '/api/connections', ({ db }) => clone(db.connections));
route('POST', '/api/admin/update/check', ({ db }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  db.update.checkedAt = new Date().toISOString();
  return updateView(db);
});
route('POST', '/api/admin/update', ({ db, body }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  if (body.confirm !== true) fail(422, 'invalid', 'confirm the update: tasks pause while the server restarts');
  const u = db.update;
  if (!u.helper) fail(409, 'conflict', 'the update helper is not installed on this server (see the operations guide)');
  if (u.run && UPDATE_STATES.includes(u.run.state)) fail(409, 'conflict', 'an update is already running');
  if (!u.offer || body.commit !== u.offer) fail(409, 'conflict', `${short7(body.commit || '')} is not the update on offer; check for updates again`);
  const now = new Date().toISOString();
  db.nextId += 1;
  u.run = {
    id: `upd_${db.nextId}`, target: { commit: u.offer, short: short7(u.offer) }, from: { commit: u.current, short: short7(u.current) },
    summary: updateView(db).available.summary, state: 'building', step: 'fetching', message: 'Fetching the new version from GitHub.',
    progress: null, tasks: null, deploys: [], error: null, log_tail: [], requested_by: db.me.user.login, started_at: now, state_since: now, finished_at: null, can_cancel: true, can_proceed: false,
  };
  emit(db, { type: 'update.updated', phase: 'building' });
  runUpdate(db, u.run.id);
  return json(202, updateView(db));
});
/** Walks a started restart through its phases: nothing to build (SPEC-432 RST-002). */
function runRestart(db, id) {
  const live = () => db.update.run && db.update.run.id === id && UPDATE_STATES.includes(db.update.run.state);
  later(() => {
    if (!live()) return;
    enterRestarting(db);
  }, UPDATE_STEP_MS);
  later(() => {
    if (!live()) return;
    moveUpdate(db, 'resuming', { step: 'resuming', message: 'Resuming tasks: 1 of 3.', progress: { done: 1, total: 3 } });
  }, UPDATE_STEP_MS * 2);
  later(() => {
    if (!live()) return;
    moveUpdate(db, 'succeeded', { message: 'Restarted.' });
  }, UPDATE_STEP_MS * 3);
}

route('POST', '/api/admin/restart', ({ db, body }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  if (body.confirm !== true) fail(422, 'invalid', 'confirm the restart: tasks pause while the server restarts');
  const u = db.update;
  if (!u.helper) fail(409, 'conflict', 'the update helper is not installed on this server (see the operations guide)');
  if (u.run && UPDATE_STATES.includes(u.run.state)) fail(409, 'conflict', 'an update or restart is already running');
  const now = new Date().toISOString();
  db.nextId += 1;
  u.run = {
    id: `upd_${db.nextId}`, restart: true, target: { commit: u.current, short: short7(u.current) }, from: { commit: u.current, short: short7(u.current) },
    summary: 'Restart', state: 'pausing', step: 'pausing', message: 'Pausing tasks: 2 of 3 paused.',
    progress: null, tasks: { paused: 2, total: 3, waiting: [{ id: 'tsk_x', number: 4, title: 'Fix the flaky export test', sandbox: 'studio' }], deadline: new Date(Date.now() + 30 * MIN).toISOString() },
    deploys: [], error: null, log_tail: [], requested_by: db.me.user.login, started_at: now, state_since: now, finished_at: null, can_cancel: true, can_proceed: true,
  };
  emit(db, { type: 'update.updated', phase: 'pausing' });
  runRestart(db, u.run.id);
  return json(202, updateView(db));
});
route('POST', '/api/admin/update/cancel', ({ db }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  const run = db.update.run;
  if (!run || !['building', 'pausing'].includes(run.state)) fail(409, 'conflict', 'no update can be cancelled now (it is restarting or done)');
  moveUpdate(db, 'cancelled', run.restart
    ? { error: `Cancelled by ${db.me.user.login}; Yulius was not restarted.`, message: 'Cancelled; Yulius was not restarted.' }
    : { error: `Cancelled by ${db.me.user.login}; nothing was installed.`, message: 'Cancelled; nothing was installed.' });
  return updateView(db);
});
route('POST', '/api/admin/update/proceed', ({ db }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  if (!db.update.run || db.update.run.state !== 'pausing') fail(409, 'conflict', 'the update is not pausing tasks');
  if (db.update.run.can_proceed) enterRestarting(db);
  return updateView(db);
});

const OWN_ENGINE_FIX = 'to use Docker’s packages, as the base does, run in that sandbox `sudo apt-get install -y docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin` (apt replaces docker.io; the engine switches when it next starts, after it was idle); never `sudo apt-get remove docker.io`, which hides the base’s Docker too';
const SMOKE_CHECKS = [
  ['a run older than the engine gets the socket', '/var/run/docker.sock'],
  ['its refusal names the reason', 'the sandbox’s Docker engine is not available: Docker is turned off'],
  ['docker run --rm hello-world in the old run', 'Hello from Docker!'],
  ['docker build in the old run', 'built-in-the-sandbox'],
  ['docker compose up (two services) in the old run', 'probe-1 exited with code 0'],
];

/** `docker=kept`: a re-check whose safe fixes failed (a helper unit from before SPEC-203 keeps
 * /etc read-only) while its own "sandbox Docker" verdict holds (#674). */
function keptHostCheck(commit, checkedAt) {
  const lines = [
    { name: 'needrestart', outcome: 'failed', detail: 'cannot write /etc/needrestart/conf.d/yulius.conf: Read-only file system (os error 30)' },
    { name: 'host Docker units', outcome: 'ok', detail: 'not installed' },
    { name: 'kernel modules', outcome: 'failed', detail: 'cannot write /etc/modules-load.d/yulius-docker.conf: Read-only file system (os error 30)' },
    { name: 'update helper', outcome: 'failed', detail: 'cannot write /etc/modules-load.d after an update; run `sudo yulius host setup`' },
    { name: 'sandbox Docker', outcome: 'ok', detail: 'each isolated sandbox gets its own engine at /var/run/docker.sock (DOCKER_HOST) on first use' },
  ];
  return { ok: false, commit, checked_at: checkedAt, error: null, lines };
}

function sandboxDockerView(db) {
  const d = db.docker;
  const base = { own_engine_fix: OWN_ENGINE_FIX, smoke: clone(d.smoke), host_check: null, own_engines: [], rebuild: null };
  if (d.mode === 'legacy') {
    return { ...base, ok: false, isolated: false, base: null, host_dockerd: false, detail: 'sandboxes are not isolated on this server, so they get no Docker: run Yulius contained (YULIUS_CONTAINED=true in yulius.service) with the isolation prerequisites, which `sudo yulius host setup` installs; `sudo -u yulius yulius doctor --contained` says what is missing' };
  }
  if (d.mode === 'rebuild') {
    return {
      ...base, ok: false, isolated: true, host_dockerd: true, base: { id: 'base-3', dockerd: false },
      detail: 'the current sandbox base (base-3) has no `dockerd` though the host has one: a new base is being built; until then only a sandbox with Docker installed in it gets an engine',
      rebuild: { building_since: iso(2 * MIN), pending_since: null, starts_at: null, ready_by: isoIn(MIN), last_build_secs: 190, error: null },
      own_engines: [{ sandbox: '6b76ccc7-0000-4000-8000-000000000001', name: 'quartio/product', dockerd: 'usr/sbin/dockerd' }],
      host_check: { ok: false, commit: db.update.current, checked_at: Date.now() - 20 * MIN, error: null, lines: [{ name: 'host Docker units', outcome: 'changed', detail: 'disabled and stopped docker.service' }, { name: 'kernel modules', outcome: 'failed', detail: 'cannot load overlay: modprobe: FATAL: Module overlay not found' }, { name: 'sandbox Docker', outcome: 'failed', detail: 'the kernel lacks overlay, which a sandbox engine needs' }] },
    };
  }
  if (d.mode === 'kept' && d.hostCheck === undefined) d.hostCheck = db.update.fail || db.update.offer ? null : keptHostCheck(db.update.current, Date.now() - 41 * MIN);
  const hostCheck = d.mode === 'kept' ? d.hostCheck : null;
  return { ...base, ok: true, isolated: true, host_dockerd: true, base: { id: 'base-9', dockerd: true }, host_check: hostCheck, detail: 'each isolated sandbox gets its own engine at /var/run/docker.sock (DOCKER_HOST) on first use; `sudo yulius doctor --docker-smoke` proves it on this host' };
}

export { sandboxDockerView, SMOKE_CHECKS };
