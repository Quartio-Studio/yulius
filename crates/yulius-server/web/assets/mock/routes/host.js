// Claude Code, leftover, resource limit and address routes.

import { clone, fail, isoIn, json, MIN, ORIGIN, route } from '../base.js';
import { CLI_BEHIND, later } from '../helpers.js';
import { sandboxDockerView, SMOKE_CHECKS } from './update.js';
import { superadminOnly } from './move.js';

// The Claude Code sandboxes run (SPEC-461 CCM-008..CCM-010).
const CLAUDE_DEFAULT_MODEL = 'claude-opus-5-5';
const CLAUDE_HOST_FIX = 'Yulius installs a release that knows it at its next check (every hour, or "Check now" in Settings, Instance, Claude Code); to fix it at once, install one on the host: `sudo npm install -g @anthropic-ai/claude-code@latest`.';

function claudeState(mode) {
  const base = { mode, channel: 'latest', chosen: null, configChannel: 'latest', version: '2.1.322', previous: '2.1.311', source: 'yulius', host: '2.1.311', latest: '2.1.322', stable: '2.1.311', checkedAt: Date.now() - 12 * MIN, checking: false, result: 'installed', unknown: [], refused: [], error: null, movesStopped: null };
  if (mode === 'incident') return { ...base, version: '2.1.311', previous: '2.1.292', source: 'host', result: null, checkedAt: null, latest: null, stable: null, unknown: [CLAUDE_DEFAULT_MODEL] };
  if (mode === 'ahead') return { ...base, version: '2.1.311', previous: '2.1.292', source: 'host', result: 'refused', unknown: [CLAUDE_DEFAULT_MODEL], refused: [{ version: '2.1.322', missing: [CLAUDE_DEFAULT_MODEL] }] };
  if (mode === 'gap') return { ...base, version: '2.1.400', previous: '2.1.322', latest: '2.1.400', unknown: ['claude-haiku-4-5'], result: 'up_to_date', movesStopped: 'Running tasks are no longer moved to 2.1.400: the session of task #9 ended as it restarted on it. Sessions that start or continue still get it; choose Off to run the host’s Claude Code instead.' };
  if (mode === 'failed') return { ...base, result: 'failed', error: 'registry.npmjs.org is unreachable' };
  if (mode === 'unread') return { ...base, result: 'up_to_date', unread: true };
  return base;
}

function claudeView(db) {
  const c = db.claude;
  if (c.mode === 'unmanaged') {
    return { managed: false, unmanaged: 'sandboxes are not isolated on this server, so they run the host’s Claude Code as it is and Yulius keeps nothing current: run Yulius contained (YULIUS_CONTAINED=true in yulius.service) with the isolation prerequisites, which `sudo yulius host setup` installs', channel: 'latest', channel_source: 'config', config_channel: 'latest', channel_set_by: null, channel_set_at: null, version: null, source: null, host_version: null, latest: null, stable: null, checked_at: null, checking: false, result: null, result_text: null, default_model: CLAUDE_DEFAULT_MODEL, models_read: false, models_unread: null, unknown_models: [], problem: null, fix: null, refused: [], behind: [], moves_stopped: null };
  }
  const lacksDefault = c.unknown.includes(CLAUDE_DEFAULT_MODEL);
  const gap = (version, missing) => `${version} does not know ${missing.map((m) => (m === CLAUDE_DEFAULT_MODEL ? `${m} (Yulius's default model)` : m)).join(', ')}`;
  const resultText = {
    installed: `Installed ${c.version}: new runs use it.`,
    up_to_date: `Up to date: runs get ${c.version}.`,
    refused: `Refused, nothing was installed: ${c.refused.map((r) => gap(r.version, r.missing)).join('; ')}.`,
    failed: `The check failed: ${c.error}.`,
  }[c.result] || null;
  const newestRefused = c.refused.length && c.refused[c.refused.length - 1].version === c.latest ? c.latest : null;
  const off = c.channel === 'off';
  return {
    managed: true, unmanaged: null,
    channel: c.channel, channel_source: c.chosen ? 'settings' : 'config', config_channel: c.configChannel,
    channel_set_by: c.chosen ? c.chosen.by : null, channel_set_at: c.chosen ? c.chosen.at : null,
    version: off ? c.host : c.version, source: off ? 'host' : c.source, host_version: c.host,
    latest: c.latest, stable: c.stable, checked_at: c.checkedAt ? new Date(c.checkedAt).toISOString() : null,
    checking: c.checking, result: off ? null : c.result, result_text: off ? null : resultText,
    default_model: CLAUDE_DEFAULT_MODEL, models_read: !c.unread, unknown_models: c.unknown,
    models_unread: c.unread ? `The binary of Claude Code ${c.version} could not be read for the models it knows, so whether it knows ${CLAUDE_DEFAULT_MODEL}, Yulius's default model, is not known. It is read again whenever this page is opened; \`yulius doctor --contained\` names the install.` : null,
    problem: lacksDefault ? `Claude Code ${c.version} does not know ${CLAUDE_DEFAULT_MODEL}, Yulius's default model: tasks still ask for it by id, but what a session picks by itself (its model picker, a model alias, its subagents) is an older model.` : null,
    fix: !lacksDefault ? null
      : newestRefused ? `No Claude Code release knows it yet (${newestRefused}, the newest, does not): the default model is ahead of Claude Code, so choose a model it knows for tasks until a release does.`
        : off ? 'Claude Code updates are off: choose Latest in Settings, Instance, Claude Code, or install a newer one on the host: `sudo npm install -g @anthropic-ai/claude-code@latest`.'
          : CLAUDE_HOST_FIX,
    refused: c.result === 'refused' ? c.refused : [],
    // Running tasks whose session started before the release (CCM-013).
    behind: db.tasks.filter((t) => CLI_BEHIND.has(t.id) && t.status === 'running' && c.previous !== c.version)
      .map((t) => ({ sandbox: t.sandbox_id.slice(3), number: t.number, title: t.title, version: c.previous })),
    moves_stopped: c.movesStopped,
  };
}

/** A mock check takes two seconds: the incident's ends with 2.1.322 installed, any other up to date. */
function claudeCheck(db) {
  const c = db.claude;
  if (c.checking || c.channel === 'off') return;
  c.checking = true;
  later(() => {
    c.checking = false;
    c.checkedAt = Date.now();
    c.latest = c.latest || '2.1.322';
    c.stable = c.stable || '2.1.311';
    if (c.mode === 'ahead') return;
    if (c.unknown.includes(CLAUDE_DEFAULT_MODEL)) {
      Object.assign(c, { previous: c.version, version: '2.1.322', source: 'yulius', unknown: [], refused: [], result: 'installed', error: null });
    } else {
      Object.assign(c, { result: 'up_to_date', error: null });
    }
  }, 2000);
}

route('GET', '/api/admin/claude-code', async ({ db }) => {
  superadminOnly(db);
  const view = claudeView(db);
  // A test can keep a read's answer back (`claude.holdRead = promise`, or `claude_hold_read=1`
  // with `claude.releaseRead()`): the view is read when it is asked and answered when the promise
  // resolves, as an answer that is slow on the wire; when the promise is rejected the read fails
  // (500). `readsHeld` counts the answers kept back now, and `lateAnswers` lists what each late
  // answer said (its channel, and whether a check ran), so a test sees that it is the older word.
  const hold = db.claude.holdRead;
  if (hold) {
    db.claude.readsHeld = (db.claude.readsHeld || 0) + 1;
    let lost = false;
    try { await hold; } catch { lost = true; } finally { db.claude.readsHeld -= 1; }
    if (lost) fail(500, 'internal', 'the mock failed this read');
    db.claude.lateAnswers = [...(db.claude.lateAnswers || []), `${view.channel}${view.checking ? ', checking' : ''}`];
  }
  return view;
});
route('POST', '/api/admin/claude-code/check', ({ db }) => {
  superadminOnly(db);
  if (db.claude.mode === 'unmanaged') fail(409, 'conflict', claudeView(db).unmanaged);
  claudeCheck(db);
  return json(202, claudeView(db));
});
route('PUT', '/api/admin/claude-code/channel', ({ db, body }) => {
  superadminOnly(db);
  if (db.claude.mode === 'unmanaged') fail(409, 'conflict', claudeView(db).unmanaged);
  // `claude_channel_fail=1`: the change is refused, until a test clears `claude.channelFails`.
  if (db.claude.channelFails) fail(500, 'internal', 'the mock refused this change');
  const channel = body ? body.channel : null;
  if (channel !== null && !['latest', 'stable', 'off'].includes(channel)) fail(422, 'invalid', 'the channel must be latest, stable or off');
  const c = db.claude;
  c.channel = channel || c.configChannel;
  c.chosen = channel ? { by: db.me.user.login, at: new Date().toISOString() } : null;
  // A channel change is checked at once.
  claudeCheck(db);
  return claudeView(db);
});

route('GET', '/api/admin/sandbox-docker', ({ db }) => { superadminOnly(db); return sandboxDockerView(db); });
route('POST', '/api/admin/sandbox-docker/smoke', ({ db }) => {
  superadminOnly(db);
  const d = db.docker;
  if (d.mode === 'legacy') fail(409, 'conflict', sandboxDockerView(db).detail);
  if (d.smoke && d.smoke.state === 'running') fail(409, 'conflict', 'a Docker smoke test is running already');
  const run = { state: 'running', started_by: db.me.user.login, started_at: new Date().toISOString(), finished_at: null, checks: [], error: null };
  d.smoke = run;
  const schedule = d.clock?.setTimeout ?? later;
  SMOKE_CHECKS.forEach(([name, detail], i) => {
    schedule(() => {
      if (d.smoke !== run || run.state !== 'running') return;
      const failed = d.smokeFails && i === 2;
      run.checks.push({ name, ok: !failed, detail: failed ? 'toomanyrequests: You have reached your pull rate limit' : detail });
      if (failed || i === SMOKE_CHECKS.length - 1) {
        run.state = failed ? 'failed' : 'passed';
        run.finished_at = new Date().toISOString();
      }
    }, 1000 * (i + 1));
  });
  return json(202, sandboxDockerView(db));
});

// Leftovers (SPEC-215): a removed product sandbox's parts, a done task's build cache, a worktree
// no task owns, everything else of the removed sandbox and the host's Docker data.
const GB = 1e9;
function leftoverItems() {
  const product = '/var/lib/yulius/sandboxes/6b76ccc7-0000-4000-8000-000000000001';
  const item = (id, kind, path, bytes, auto, reason, extra = {}) => ({ id, kind, path, bytes, auto, deletable: kind !== 'host-docker', reason, sandbox: null, task: null, ...extra });
  return [
    item('a1', 'removed-worktrees', `${product}/worktrees`, 48 * GB, true, 'the sandbox product was removed', { sandbox: 'product' }),
    item('a2', 'removed-system', '/var/lib/yulius/sysroots/6b76ccc7-0000-4000-8000-000000000001', 31 * GB, true, 'the sandbox product was removed', { sandbox: 'product' }),
    item('a3', 'task-cache', '/var/lib/yulius/sandboxes/d62be476/worktrees/de8d2402/target', 23 * GB, true, 'target of task #193: done, quiet for 30 minutes', { sandbox: 'yulius', task: 193 }),
    item('m1', 'removed-sandbox', product, 6 * GB, false, 'everything of the removed sandbox product: its clone, sessions, transcripts and export, kept unless a person deletes them', { sandbox: 'product' }),
    item('m2', 'orphan-worktree', '/var/lib/yulius/sandboxes/d62be476/worktrees/wt-206', 2.7 * GB, false, 'a worktree no task owns (it may hold uncommitted work)', { sandbox: 'yulius' }),
    item('h1', 'host-docker', '/var/lib/docker', null, false, 'the host’s own Docker data (docker-ce): Yulius does not use it; remove it on the host if nothing else does'),
  ];
}

function leftoversView(db) {
  const l = db.leftovers;
  const items = l.items || [];
  const deletable = items.filter((i) => i.deletable);
  return {
    items: clone(items), scanned_at: l.scannedAt, data_dir: '/var/lib/yulius',
    total_bytes: deletable.reduce((n, i) => n + (i.bytes || 0), 0),
    safe_bytes: deletable.filter((i) => i.auto).reduce((n, i) => n + (i.bytes || 0), 0),
    disk_used: 312 * 1024 ** 3, disk_total: 386 * 1024 ** 3,
    job: clone(l.job), next_auto_at: isoIn(40 * MIN),
    // Removed sandboxes whose files were kept (SPEC-276 RDA-012): one per removed-sandbox item.
    kept: items.filter((i) => i.kind === 'removed-sandbox').map((i) => ({
      id: `removed-${i.sandbox}`, slug: i.sandbox, removed_at: isoIn(-3 * 24 * 60 * MIN), bytes: i.bytes, purge_requested: false,
    })),
    // The automatic round 20 minutes ago (SPEC-276 RDA-009).
    last_auto: { action: 'delete', running: false, actor: 'yulius', total: 2, done: 2, deleted: 2, freed: 3 * 1024 ** 3, kept: [], failed: [], started_at: isoIn(-20 * MIN), ended_at: isoIn(-20 * MIN) },
  };
}

function leftoverJob(db, action, total) {
  const l = db.leftovers;
  if (l.job && l.job.running) fail(409, 'conflict', 'a leftovers scan or deletion runs');
  l.job = { action, running: true, actor: db.me.user.login, total, done: 0, deleted: 0, freed: 0, kept: [], failed: [], started_at: new Date().toISOString(), ended_at: null };
  return l.job;
}

route('GET', '/api/admin/leftovers', ({ db }) => { superadminOnly(db); return leftoversView(db); });
route('POST', '/api/admin/leftovers/scan', ({ db }) => {
  superadminOnly(db);
  const job = leftoverJob(db, 'scan', 0);
  later(() => {
    db.leftovers.items = db.leftovers.none ? [] : leftoverItems();
    db.leftovers.scannedAt = new Date().toISOString();
    Object.assign(job, { running: false, ended_at: new Date().toISOString() });
  }, 800);
  return leftoversView(db);
});
route('POST', '/api/admin/leftovers/delete', ({ db, body }) => {
  superadminOnly(db);
  const l = db.leftovers;
  const items = l.items || [];
  const chosen = body.all_safe ? items.filter((i) => i.auto) : items.filter((i) => (body.ids || []).includes(i.id));
  if (!body.all_safe && chosen.length !== (body.ids || []).length) fail(422, 'invalid', 'not in the last scan (scan again)');
  if (!chosen.length) fail(422, 'invalid', 'nothing to delete');
  const job = leftoverJob(db, 'delete', chosen.length);
  chosen.forEach((item, i) => {
    later(() => {
      job.done += 1;
      if (item.deletable) {
        job.deleted += 1;
        job.freed += item.bytes || 0;
        l.items = l.items.filter((x) => x.id !== item.id);
      } else {
        job.kept.push(`${item.path}: reported only: the host's own data`);
      }
      if (i === chosen.length - 1) Object.assign(job, { running: false, ended_at: new Date().toISOString() });
    }, 600 * (i + 1));
  });
  return leftoversView(db);
});

// Resource limits (SPEC-459): the server's formulas on this mock's host.
const LIMITS_HOST = { cpus: 64, memory_bytes: 755 * 1024 ** 3, disk_bytes: 3500e9 };
const LIMITS_OLD_HOST = { cpus: 12, memory_bytes: 47 * 1024 ** 3, disk_bytes: 387e9 };
const LIMITS = [
  { key: 'max_sessions', label: 'Live sessions', env: 'YULIUS_MAX_SESSIONS', suffix: '', min: 1, max: 1024, formula: 'half the CPUs plus 2, at most one per 2 GiB of memory, at least 2', sized: (c, m) => Math.max(2, Math.min(Math.floor(c / 2) + 2, Math.floor(m / 2))) },
  { key: 'ci_max_jobs', label: 'CI jobs at once', env: 'YULIUS_CI_MAX_JOBS', suffix: '', min: 1, max: 64, formula: 'a sixth of the CPUs plus 2, at most 64', sized: (c) => Math.min(64, Math.floor(c / 6) + 2) },
  { key: 'ci_lanes', label: 'CI runs at once per sandbox', env: 'YULIUS_CI_LANES', suffix: '', min: 1, max: 8, formula: 'one per 32 CPUs plus 2, at most 8', sized: (c) => Math.min(8, Math.floor(c / 32) + 2) },
  { key: 'sandbox_memory_gb', label: 'Sandbox memory', env: 'YULIUS_SANDBOX_MEMORY_GB', suffix: 'GiB', min: 1, max: 755, restart: true, formula: 'the host\u2019s memory minus an eighth (at least 4 GiB kept back), at least 2 GiB', sized: (c, m) => Math.max(2, Math.floor(m - Math.max(m / 8, 4))) },
  { key: 'sandbox_disk_gb', label: 'Sandbox disk quota', env: 'YULIUS_SANDBOX_DISK_GB', suffix: 'GB', min: 0, max: 1000000, formula: 'a quarter of the data disk, at least 100 GB, at most half the disk', sized: (c, m, d) => Math.max(1, Math.min(Math.max(Math.floor(d / 4), 100), Math.floor(d / 2))) },
  { key: 'cd_run_disk_gb', label: 'CD run disk', env: 'YULIUS_CD_RUN_DISK_GB', suffix: 'GB', min: 1, max: 10000, formula: 'a twentieth of the data disk, at least 20 GB, at most half the disk', sized: (c, m, d) => Math.max(1, Math.min(Math.max(Math.floor(d / 20), 20), Math.floor(d / 2))) },
];
function limitView(db, l) {
  const state = db.limits;
  const hostSized = l.sized(LIMITS_HOST.cpus, LIMITS_HOST.memory_bytes / 1024 ** 3, LIMITS_HOST.disk_bytes / 1e9);
  const saved = state.settings[l.key] || null;
  const unit = state.unit[l.key] ?? null;
  const pinned = saved ? saved.value : unit;
  const source = saved && saved.value !== null ? 'settings' : !saved && unit !== null ? 'unit' : 'default';
  const value = source === 'default' ? hostSized : pinned;
  // A unit value was recorded on the old host until it is kept; a setting is saved on this one.
  const configuredOn = source === 'unit' ? (state.kept ? LIMITS_HOST : LIMITS_OLD_HOST) : source === 'settings' ? LIMITS_HOST : null;
  return {
    key: l.key, label: l.label, env: l.env, suffix: l.suffix, value, source, host_sized: hostSized, formula: l.formula, unit_value: unit,
    setting: saved ? { value: saved.value, set_by: saved.by, set_at: saved.at } : null,
    configured_on: configuredOn, stale: configuredOn === LIMITS_OLD_HOST && value !== hostSized,
    min: l.min, max: l.max, live: !l.restart, restart_needed: Boolean(l.restart) && value !== state.runningMemory,
  };
}
const limitsView = (db) => ({ host: clone(LIMITS_HOST), limits: LIMITS.map((l) => limitView(db, l)) });
function limitOf(key) {
  const l = LIMITS.find((x) => x.key === key);
  if (!l) fail(404, 'not_found', 'no such limit');
  return l;
}
// The instance's address (SPEC-466 MVC-010): GitHub's answer about the sign-in callback, what to
// register in the App, and the last move.
const addressView = (db) => ({
  public_url: ORIGIN,
  github: db.me.instance.github_configured ? {
    state: db.address.state,
    reason: db.address.state === 'unknown' ? 'GitHub: timed out' : null,
    callback_url: `${ORIGIN}/api/auth/github/callback`,
    homepage_url: ORIGIN,
    settings_url: 'https://github.com/organizations/Quartio-Studio/settings/apps/yulius-quartio-studio',
    checked_at: new Date().toISOString(),
  } : null,
  moved: db.address.moved ? { from: 'https://old.yulius.example', to: ORIGIN, at: '2026-11-11T10:04:00Z', queued: 7, left: 2, failed: 1 } : null,
});
route('GET', '/api/admin/instance/address', ({ db }) => { superadminOnly(db); db.address.answered += 1; return addressView(db); });
route('POST', '/api/admin/instance/address/check', ({ db }) => { superadminOnly(db); db.address.answered += 1; return addressView(db); });

export { claudeState, limitOf, limitsView };
