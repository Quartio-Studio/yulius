// Routes of the move to another host.

import { clone, fail, HOUR, ID, iso, json, MIN, ORIGIN, route } from '../base.js';
import { later } from '../helpers.js';
import { limitOf, limitsView } from './host.js';

// The move to another host (SPEC-470 MVB-020, MVB-021): the root helper and its command are played
// here. A request is taken after half a step, a checklist grows a line every half step, and a
// move freezes the mock at its cutover (nothing answers, as `goOffline`) until the page has
// asked twice in vain; then the new instance answers at this address, or (`move=redirect`) this
// address redirects, or (`move=rollback`) the old instance answers again.
const MOVE_API = '/api/admin/instance/migration';
const MOVE_ID = '7c1e09ab';
const MOVE_KEY = `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIE9mVGhlTW9ja0tleUZvclRoZU1vdmVPbmx5 yulius-migrate-${MOVE_ID}`;
const MOVE_ADDRESS = '185.189.47.160';
const moveLine = (name, outcome, detail) => ({ name, outcome, detail });

function migrationState(mode) {
  return {
    mode, helper: mode !== 'nohelper', stepMs: 500, ackMs: 20000, plans: 0, serial: 0,
    request: null,
    // `lost`: a move whose helper was killed while it prepared the new host.
    run: mode === 'lost' ? {
      id: 'mock-0-move', action: 'move', target: 'root@new.yulius.example', ssh_port: 22, public_url: null, data_disks: [], max_downtime: null,
      state: 'lost', exit_code: null, error: null, started_at: iso(9 * MIN), updated_at: iso(4 * MIN), ended_at: null,
    } : null,
    moving: mode === 'cli' || mode === 'lost' ? {
      id: MOVE_ID, target: 'root@new.yulius.example', phase: 'Prepare', public_key: null, new_url: 'https://new.yulius.example',
      updated_at: iso(4 * MIN), by_command: mode === 'cli',
      lines: [moveLine('old host', 'ok', 'ubuntu 24.04, x86_64, 12 CPUs, 47.0 GiB of memory'), moveLine('packages', 'changed', 'installed 43 packages of the old host')],
    } : null,
    arrived: mode === 'arrived' ? {
      id: MOVE_ID, target: `root@${MOVE_ADDRESS}`, from: 'https://old.yulius.example', to: ORIGIN, finished_at: iso(2 * HOUR),
      lines: movePlanLines({ target: `root@${MOVE_ADDRESS}`, public_url: ORIGIN, data_disks: [] }).concat(moveFinishLines(ORIGIN)),
    } : null,
    frozen: false, redirects: false, missed: 0,
    // What the page has read of a running command, by phase: a move goes on to its freeze only
    // once its Prepare phase was read, so a test sees it whatever the pace.
    seen: {},
    // `holdReads = true`: each read answers what it saw when it arrived, once `releaseReads()`
    // lets it go (`holds` are those waiting).
    holdReads: false, holds: [],
    // `holdAt = 'Prepare' | 'Copy' | 'frozen'`: a move stays in its preparation, in its copy
    // (the instance answers), or frozen, for as long as a test looks at that state; any other
    // value lets it go on.
    holdAt: null,
    // `probeHangs = true`: while frozen, a request that follows no redirect is never answered.
    probeHangs: false,
  };
}

/** The plan's checklist for `values`. */
function movePlanLines(values) {
  const url = values.public_url || 'https://185-189-47-160.sslip.io';
  const host = url.replace('https://', '');
  const disks = values.data_disks || [];
  return [
    moveLine('old host', 'ok', 'ubuntu 24.04, x86_64, 12 CPUs, 47.0 GiB of memory; yulius.service runs as yulius with 275.8 GiB used where its data is'),
    moveLine('one-time key', 'ok', `signs in to ${values.target} (its host key: SHA256:abcDEF123 (ED25519))`),
    moveLine('yulius build', 'changed', 'copied this build to /var/lib/yulius-migrate/yulius'),
    moveLine('new host', 'ok', `ubuntu 26.04, x86_64, systemd 259, 64 CPUs, 755.0 GiB of memory, at ${MOVE_ADDRESS}`),
    moveLine('disk space', 'ok', disks.length
      ? `will make ${disks.length === 2 ? 'a mirror' : 'ext4'} of ${disks.join(' and ')} for the data directory (275.8 GiB to copy)`
      : '1.8 TiB free where the data directory goes, at most 275.8 GiB to copy'),
    moveLine('link', 'ok', '112.0 MiB/s to the new host'),
    moveLine('downtime', 'ok', 'the instance runs during the copy (about 42 min for up to 275.8 GiB at that rate); then it is frozen for about 9 min: up to 6388083 entries are counted four times (about 55000 a second here, twice on each host), what changed during the last pass is sent, and the new instance starts. It is measured again before the freeze'),
    moveLine('public URL', 'manual', `${url} (was ${ORIGIN}): ${host} leads to nowhere, not to ${MOVE_ADDRESS}. Change its DNS record when the checklist says the new instance runs (lower its TTL now)`),
    moveLine('GitHub App', 'manual', `GitHub does not accept the new sign-in address yet: open https://github.com/organizations/Quartio-Studio/settings/apps/yulius-quartio-studio and add the callback URL ${url}/api/auth/github/callback and the homepage ${url}`),
    moveLine('packages', 'ok', '43 packages of the old host are installed while preparing'),
    moveLine('settings', 'ok', 'carries the unit with 2 drop-ins and 3 key, environment and other files'),
    moveLine('update helper', 'ok', 'its units and the installed commit are carried'),
    moveLine('move helper', 'ok', 'its units are carried, and its path unit is enabled on the new host as it is here'),
    moveLine('reverse proxy', 'ok', `Caddy’s configuration is carried for ${host}`),
    moveLine('firewall', 'ok', 'ufw’s rules are carried and enabled at the end'),
  ];
}

const MOVE_PREPARE = [
  moveLine('packages', 'changed', 'installed 43 packages of the old host'),
  moveLine('software', 'changed', 'copied 1.2 GiB outside apt'),
  moveLine('unit', 'changed', 'wrote the unit, 2 drop-ins and the environment file'),
  moveLine('reverse proxy', 'changed', 'Caddy serves the new host name'),
];
// The warm copy (SPEC-465): passes while the instance runs, then the estimate it measured.
const MOVE_COPY = [
  moveLine('copy', 'changed', 'pass 1: 6388083 of 6388083 entries sent (275.8 GiB) in 42 min while the instance runs; the new host: 6388083 changed entries installed; checksum as announced'),
  moveLine('copy', 'changed', 'pass 2: 1204 of 6388083 entries sent (310.4 MiB) in 2 min while the instance runs; the new host: 1204 changed entries installed; checksum as announced'),
  moveLine('downtime', 'ok', 'about 9 min frozen: the entries are counted four times (116 s each, twice on each host), what changes meanwhile takes about 6 s to send, the new host’s sync 3 s, and the start about 20 s'),
];
const MOVE_CUTOVER = [
  moveLine('old instance', 'changed', 'yulius.service is frozen: every Yulius process is paused until the new one runs'),
  moveLine('copy', 'changed', 'the frozen pass: 37 of 6388083 entries sent (2.1 MiB); the new host: 37 changed entries installed, 0 removed that the old host no longer holds; checksum and length as announced'),
  moveLine('copy proven', 'ok', '6388083 entries and 275.8 GiB in 14 folders, the same on both hosts'),
  moveLine('new instance', 'changed', 'yulius.service runs build 9c1e7d3'),
  moveLine('old instance', 'changed', 'yulius.service stays frozen and is disabled: it never runs beside the new one'),
];
function moveFinishLines(url) {
  return [
    moveLine('HTTPS', 'ok', `${url} answers from the new host`),
    moveLine('tasks', 'ok', '7 tasks that were live are back in the queue'),
    moveLine('one-time key', 'changed', 'removed from the new host’s authorized_keys'),
    moveLine('one-time key (old host)', 'changed', 'deleted'),
    moveLine('remote clients', 'manual', `laptops point at the old URL: \`yulius remote\` follows the old URL’s redirect by itself while the old host answers; in Claude Code \`claude mcp remove yulius\`, then \`claude mcp add --transport http yulius ${url}/mcp\``),
    moveLine('old host', 'manual', 'it keeps a frozen copy with master.key and every secret. `sudo yulius instance migrate --abort` here goes back, once the new instance is stopped on the new host'),
  ];
}

function moveCan(m) {
  const waiting = Boolean(m.request && m.request.state === 'requested');
  const running = Boolean(m.run && m.run.state === 'running');
  const lines = m.moving ? m.moving.lines : [];
  const ended = m.run && m.run.state === 'ended';
  const planned = ended && m.run.action === 'plan' && m.run.exit_code === 0 && m.moving && !m.moving.public_key && !lines.some((l) => l.outcome === 'failed');
  const lost = Boolean(m.run && m.run.state === 'lost');
  const stopped = (ended && m.run.action === 'move' && m.run.exit_code !== 0) || (lost && m.run.action === 'move');
  const recorded = running ? m.run.action !== 'abort'
    : Boolean(lost || (m.moving && !['done', 'aborted'].includes(m.moving.phase)) || (ended && m.run.exit_code !== 0));
  return {
    plan: m.helper && !waiting && !running,
    move: m.helper && !waiting && !running && Boolean(planned || stopped) && !(m.moving && m.moving.by_command),
    abort: m.helper && !waiting && !(running && m.run.action === 'abort') && recorded,
  };
}

function migrationView(db) {
  const m = db.migration;
  // A request nobody took for long enough is said to be unanswered.
  if (m.request && m.request.state === 'requested' && Date.now() - m.request.at > m.ackMs) m.request.state = 'unanswered';
  const request = m.request ? { id: m.request.id, action: m.request.action, state: m.request.state, requested_at: new Date(m.request.at).toISOString() } : null;
  if (m.run && m.run.state === 'running' && m.moving) m.seen[m.moving.phase] = (m.seen[m.moving.phase] || 0) + 1;
  return clone({ public_url: ORIGIN, helper_installed: m.helper, update_running: false, request, run: m.run, move: m.moving, arrived: m.arrived, can: moveCan(m) });
}

/** Plays the helper: takes the request, then walks `steps` (functions) half a step apart while its run stands. */
function playMove(db, request, values, steps) {
  const m = db.migration;
  const live = () => m.run && m.run.id === request.id && m.run.state === 'running';
  later(() => {
    if (m.request !== request || m.mode === 'unanswered') return;
    m.request = null;
    const now = new Date().toISOString();
    m.run = { id: request.id, action: request.action, ...values, state: 'running', exit_code: null, error: null, started_at: now, updated_at: now, ended_at: null };
    if (m.mode === 'refused') {
      // A checklist that is there stays: it is an earlier run's.
      if (m.moving) m.moving = { ...m.moving, earlier: true };
      Object.assign(m.run, { target: null, ssh_port: null, public_url: null, data_disks: [], max_downtime: null, state: 'refused', ended_at: now, error: 'The request was refused: an update is running (yulius-update.service): ask again once it has finished.' });
      return;
    }
    // What an earlier run recorded is not this run's: it is not shown until the command wrote
    // its own checklist, and it is still there when the command refuses (it changes nothing).
    const recorded = m.moving;
    // An abort names no host: its checklist is of the move that was recorded.
    if (recorded && recorded.target) m.lastTarget = recorded.target;
    m.moving = null;
    m.seen = {};
    if (recorded && request.action !== 'abort' && values.target !== recorded.target && !['Plan', 'done', 'aborted'].includes(recorded.phase)) {
      later(() => {
        if (!live()) return;
        const at = new Date().toISOString();
        Object.assign(m.run, { state: 'ended', exit_code: 2, error: `a move to ${recorded.target} is recorded here: finish it with the same command`, updated_at: at, ended_at: at });
        m.moving = { ...recorded, earlier: true };
      }, m.stepMs / 2);
      return;
    }
    const next = (index) => {
      if (!live()) return;
      if (index >= steps.length) return;
      const wait = steps[index]();
      // A step may ask to be tried again (the freeze waits for the page).
      later(() => next(wait === 'again' ? index : index + 1), m.stepMs / 2);
    };
    later(() => next(0), m.stepMs / 2);
  }, m.stepMs / 2);
}

function moveSay(db, phase, line) {
  const m = db.migration;
  const target = m.run.target || (m.moving && m.moving.target) || m.lastTarget || '';
  if (!m.moving) m.moving = { id: MOVE_ID, target, phase, lines: [], public_key: null, new_url: null, updated_at: new Date().toISOString(), by_command: false, earlier: false };
  m.moving.phase = phase;
  if (line) m.moving.lines.push(line);
  m.moving.updated_at = new Date().toISOString();
  m.run.updated_at = m.moving.updated_at;
}

function moveEnd(db, exitCode, phase) {
  const m = db.migration;
  const now = new Date().toISOString();
  Object.assign(m.run, { state: 'ended', exit_code: exitCode, updated_at: now, ended_at: now });
  if (phase && m.moving) m.moving.phase = phase;
}

function movePlanSteps(db, values, thenSteps) {
  const m = db.migration;
  const url = values.public_url || 'https://185-189-47-160.sslip.io';
  const first = m.mode === 'key' && m.plans === 0;
  const lines = movePlanLines(values);
  if (m.mode === 'planfail') lines[4] = moveLine('disk space', 'failed', '12.0 GiB and 800000 inodes free where the data directory goes; the copy needs up to 275.8 GiB and 6388083 inodes. Blank disks there: /dev/vdc (1.8 TiB), /dev/vdd (1.8 TiB): name one, or two for a mirror, with --data-disk');
  if (first) {
    // A move asked from the page never signs in as root does: the plan ends with the line to add.
    return [
      () => moveSay(db, 'Plan', lines[0]),
      () => {
        moveSay(db, 'Plan', moveLine('one-time key', 'manual', `is not on the new host yet (its host key: SHA256:abcDEF123 (ED25519)). This run never signs in as root does (root's keys, its ssh configuration, a password): add this line to root's ~/.ssh/authorized_keys on the new host, then ask again: ${MOVE_KEY}`));
        m.moving.public_key = MOVE_KEY;
        m.plans += 1;
        moveEnd(db, 0, 'Plan');
      },
    ];
  }
  const steps = lines.map((line) => () => {
    moveSay(db, 'Plan', line);
    // `newUrlSaid`: what the checklist names as the new URL instead (a test of what is linked).
    if (line.name === 'public URL') m.moving.new_url = m.newUrlSaid || url;
  });
  steps.push(thenSteps ? () => {} : () => { m.plans += 1; moveEnd(db, m.mode === 'planfail' ? 1 : 0, 'Plan'); });
  return thenSteps ? steps.concat(thenSteps) : steps;
}

function moveSteps(db, values) {
  const m = db.migration;
  const url = values.public_url || 'https://185-189-47-160.sslip.io';
  const steps = [];
  for (const line of MOVE_PREPARE) {
    steps.push(() => {
      if (m.mode === 'fail' && line.name === 'software') {
        moveSay(db, 'Prepare', moveLine('software', 'failed', 'the new host: tar: /usr/local: Cannot write: No space left on device'));
        moveEnd(db, 1, 'Prepare');
        return;
      }
      moveSay(db, 'Prepare', line);
    });
  }
  steps.push(() => {
    // The page reads the preparation before the copy begins.
    if (!m.seen.Prepare || m.holdAt === 'Prepare') return 'again';
    moveSay(db, 'Copy', MOVE_COPY[0]);
    return undefined;
  });
  for (const line of MOVE_COPY.slice(1)) steps.push(() => moveSay(db, 'Copy', line));
  steps.push(() => {
    // The instance answers during the copy: the page reads it before anything freezes.
    if (!m.seen.Copy || m.holdAt === 'Copy') return 'again';
    if (values.max_downtime != null && values.max_downtime < 9) {
      moveSay(db, 'Copy', moveLine('downtime', 'failed', `Estimated freeze of 9 min exceeds the ${values.max_downtime} min limit after five passes.`));
      moveEnd(db, 1, 'Copy');
      return undefined;
    }
    // The cutover freezes the instance: nothing answers until the new one runs.
    moveSay(db, 'Cutover', MOVE_CUTOVER[0]);
    m.frozen = true;
    m.missed = 0;
    db.goOffline();
    return undefined;
  });
  for (const line of MOVE_CUTOVER.slice(1, 3)) steps.push(() => moveSay(db, 'Cutover', line));
  if (m.mode === 'rollback') {
    steps.push(() => moveSay(db, 'Cutover', moveLine('new instance', 'failed', 'yulius.service did not report the old host’s build within 120 s (`journalctl -u yulius.service` says why)')));
    steps.push(() => moveSay(db, 'Cutover', moveLine('old instance', 'changed', 'thawed: it runs as before')));
    steps.push(() => moveSay(db, 'Cutover', moveLine('new host', 'manual', 'the copy in /var/lib/yulius there was started and is no longer a clean copy: remove it there before running the move again')));
    steps.push(() => {
      // The page asked in vain while it was frozen: now the old instance answers again.
      if (m.missed < 2 || m.holdAt === 'frozen') return 'again';
      moveEnd(db, 1, 'Cutover');
      m.frozen = false;
      db.goOnline();
      return undefined;
    });
    return steps;
  }
  for (const line of MOVE_CUTOVER.slice(3)) steps.push(() => moveSay(db, 'Cutover', line));
  for (const line of moveFinishLines(url)) steps.push(() => moveSay(db, 'Finish', line));
  steps.push(() => {
    if (m.missed < 2 || m.holdAt === 'frozen') return 'again';
    const lines = m.moving.lines;
    if (m.mode === 'redirect') {
      // The old instance stays frozen for good; its proxy redirects to the new URL.
      moveEnd(db, 0, 'done');
      m.redirects = true;
      return undefined;
    }
    // The name leads to the new host now: the new instance answers here, with the checklist
    // the move left it and nothing of the old host's helper.
    Object.assign(m, { run: null, request: null, moving: null, frozen: false, arrived: { id: MOVE_ID, target: values.target, from: ORIGIN, to: url, finished_at: new Date().toISOString(), lines } });
    db.goOnline();
    return undefined;
  });
  return steps;
}

function moveAbortSteps(db) {
  return [
    () => moveSay(db, 'Abort', moveLine('old instance', 'changed', 'yulius.service runs here again and is enabled')),
    () => moveSay(db, 'Abort', moveLine('one-time key', 'changed', 'removed from the new host’s authorized_keys')),
    () => { moveEnd(db, 0, 'aborted'); },
  ];
}

route('GET', MOVE_API, async ({ db }) => {
  superadminOnly(db);
  const view = migrationView(db);
  const m = db.migration;
  if (m.holdReads) await new Promise((resolve) => m.holds.push(resolve));
  return view;
});
route('POST', MOVE_API, ({ db, body }) => {
  superadminOnly(db);
  const m = db.migration;
  const action = body.action;
  if (!['plan', 'move', 'abort'].includes(action)) fail(422, 'invalid', 'no such action');
  if (action === 'abort' && body.max_downtime != null) fail(422, 'invalid', 'an abort names no freeze limit');
  const values = action === 'abort' ? { target: null, ssh_port: null, public_url: null, data_disks: [], max_downtime: null } : {
    target: String(body.target || '').trim(),
    ssh_port: body.ssh_port === undefined || body.ssh_port === null ? 22 : body.ssh_port,
    public_url: body.public_url ? String(body.public_url).trim().replace(/\/$/, '') : null,
    max_downtime: body.max_downtime ?? null,
    data_disks: (body.data_disks || []).map((d) => String(d).trim()).filter(Boolean),
  };
  if (action !== 'abort') {
    if (!values.target) fail(422, 'invalid', 'the new host is missing');
    if (!/^[A-Za-z0-9._:[\]-]+(@[A-Za-z0-9._:[\]-]+)?$/.test(values.target) || values.target.startsWith('-')) fail(422, 'invalid', 'the new host must be `root@host` or `host`');
    if (values.target.includes('@') && !values.target.startsWith('root@')) fail(422, 'invalid', 'the new host is reached as root: `root@host`');
    if (values.max_downtime != null && (!Number.isSafeInteger(values.max_downtime) || values.max_downtime < 1)) fail(422, 'invalid', 'the longest freeze must be at least one whole minute');
    if (!Number.isInteger(values.ssh_port) || values.ssh_port < 1 || values.ssh_port > 65535) fail(422, 'invalid', 'the SSH port must be 1 to 65535');
    if (values.public_url && !/^https:\/\/[A-Za-z0-9][A-Za-z0-9.-]*$/.test(values.public_url)) fail(422, 'invalid', 'the public URL must be `https://host`, with nothing after it');
    if (values.data_disks.length > 2) fail(422, 'invalid', 'data disks: one, or two for a mirror');
    if (!values.data_disks.every((d) => /^\/dev\/[A-Za-z0-9._/-]+$/.test(d) && !d.includes('..'))) fail(422, 'invalid', 'a data disk must be a device of the new host: `/dev/…`');
  }
  const host = values.target ? values.target.split('@').pop() : null;
  if (action === 'move' && body.confirm !== host) fail(422, 'invalid', 'type the new host’s name to confirm: root on this host will give this instance’s data to it');
  if (!m.helper) fail(409, 'conflict', 'the move helper is not enabled on this server (the operations guide has its units)');
  const can = migrationView(db).can;
  if (m.request && m.request.state === 'requested') fail(409, 'conflict', 'another request is waiting for the move helper');
  if (action === 'plan' && !can.plan) fail(409, 'conflict', 'a move is running: wait for its end, or abort it');
  if (action === 'move') {
    const same = m.run && m.run.target === values.target && m.run.ssh_port === values.ssh_port && m.run.public_url === values.public_url
      && (m.run.max_downtime ?? null) === values.max_downtime && JSON.stringify(m.run.data_disks) === JSON.stringify(values.data_disks);
    if (!can.move || !same) fail(409, 'conflict', 'show the plan for these values first: a move is the plan you saw');
  }
  if (action === 'abort' && !can.abort) fail(409, 'conflict', 'no move is recorded on this host: nothing to abort');
  m.serial += 1;
  const request = { id: `mock-${m.serial}-${action}`, action, state: 'requested', at: Date.now() };
  (m.asked = m.asked || []).push({ action, ...values, confirm: body.confirm === undefined ? null : body.confirm });
  if (action === 'abort' && m.run && m.run.state === 'running') {
    // The helper sees the abort, stops the command (before it froze anything it just ends),
    // then runs the abort.
    const stopped = m.run;
    m.request = request;
    later(() => {
      if (m.run === stopped && stopped.state === 'running') Object.assign(stopped, { state: 'ended', exit_code: null, ended_at: new Date().toISOString() });
      playMove(db, request, values, moveAbortSteps(db));
    }, m.stepMs / 2);
    return json(202, migrationView(db));
  }
  m.request = request;
  const steps = action === 'plan' ? movePlanSteps(db, values, null)
    : action === 'move' ? movePlanSteps(db, values, moveSteps(db, values))
      : moveAbortSteps(db);
  playMove(db, request, values, steps);
  return json(202, migrationView(db));
});
route('GET', '/api/admin/limits', ({ db }) => { superadminOnly(db); return limitsView(db); });
route('PUT', `/api/admin/limits/${ID}`, ({ db, body, p }) => {
  superadminOnly(db);
  const l = limitOf(p[0]);
  if (!body || body.value === undefined) fail(422, 'invalid', 'missing field `value`');
  // As the server reads it: a whole number or null, never a number in a string.
  const { value } = body;
  if (value !== null && !(Number.isSafeInteger(value) && value >= 0)) fail(422, 'invalid', 'value: expected a whole number or null');
  if (value !== null && !(value >= l.min && value <= l.max)) fail(422, 'invalid', `${l.label} must be between ${l.min} and ${l.max}${l.suffix ? ` ${l.suffix}` : ''}`);
  db.limits.settings[l.key] = { value, by: db.me.user.login, at: new Date().toISOString() };
  if (db.limits.failAfterSave) fail(500, 'internal', 'the audit entry could not be written');
  return limitsView(db);
});
route('DELETE', `/api/admin/limits/${ID}`, ({ db, p }) => { superadminOnly(db); delete db.limits.settings[limitOf(p[0]).key]; return limitsView(db); });
route('POST', '/api/admin/limits/adapt', ({ db }) => {
  superadminOnly(db);
  for (const l of limitsView(db).limits.filter((x) => x.stale)) db.limits.settings[l.key] = { value: null, by: db.me.user.login, at: new Date().toISOString() };
  return limitsView(db);
});
route('POST', '/api/admin/limits/keep', ({ db }) => { superadminOnly(db); db.limits.kept = true; return limitsView(db); });

function jevView(db) {
  const j = db.jev;
  const source = j.key ? 'settings' : j.config ? 'config' : null;
  return { configured: Boolean(source), source, set_at: j.key ? j.setAt : null, set_by: j.key ? j.setBy : null, config_present: j.config, config_error: null };
}
const superadminOnly = (db) => { if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only'); };
route('GET', '/api/admin/jev', ({ db }) => { superadminOnly(db); return jevView(db); });
route('PUT', '/api/admin/jev', ({ db, body }) => {
  superadminOnly(db);
  const key = String(body.key || '').trim();
  if (key.length < 8 || /\s/.test(key)) fail(422, 'invalid', 'the Jev key must be 8-4096 printable characters without spaces');
  Object.assign(db.jev, { key, setAt: new Date().toISOString(), setBy: db.me.user.login });
  return jevView(db);
});
route('DELETE', '/api/admin/jev', ({ db }) => { superadminOnly(db); db.jev.key = null; return jevView(db); });
route('POST', '/api/admin/jev/adopt', ({ db }) => {
  superadminOnly(db);
  if (!db.jev.config) fail(409, 'conflict', 'YULIUS_JEV_API_KEY_FILE holds no usable key');
  Object.assign(db.jev, { key: 'from-config', setAt: new Date().toISOString(), setBy: db.me.user.login });
  return jevView(db);
});
route('POST', '/api/admin/jev/test', ({ db }) => {
  superadminOnly(db);
  const key = db.jev.key || (db.jev.config ? 'from-config' : null);
  if (!key) return { ok: false, result: 'none', message: 'No Jev key is set.', latency_ms: null };
  if (key.includes('bad')) return { ok: false, result: 'refused', message: 'Jev refused this key. Check it and save it again.', latency_ms: 210 };
  return { ok: true, result: 'ok', message: 'Jev answered: the key works.', latency_ms: 240 };
});

export { migrationState, MOVE_API, superadminOnly };
