// Vidoc key, token and capacity routes.

import { DAY, fail, isoIn, MIN, route } from '../base.js';
import { superadminOnly } from './move.js';

// The instance Vidoc key (SPEC-195 VDK-002): the Jev key's routes, for Vidoc.
function vidocView(db) {
  const v = db.vidoc;
  const source = v.key ? 'settings' : v.config ? 'config' : null;
  return { configured: Boolean(source), source, set_at: v.key ? v.setAt : null, set_by: v.key ? v.setBy : null, config_present: v.config, config_error: null, enabled: !v.offAt, disabled_at: v.offAt, disabled_by: v.offBy };
}
route('GET', '/api/admin/vidoc', ({ db }) => { superadminOnly(db); return vidocView(db); });
route('PUT', '/api/admin/vidoc', ({ db, body }) => {
  superadminOnly(db);
  const key = String(body.key || '').trim();
  if (key.length < 8 || /\s/.test(key)) fail(422, 'invalid', 'the Vidoc key must be 8-4096 printable characters without spaces');
  Object.assign(db.vidoc, { key, setAt: new Date().toISOString(), setBy: db.me.user.login });
  return vidocView(db);
});
// The instance Vidoc switch (SPEC-356 VIO-001): off for every project, the key kept.
route('PUT', '/api/admin/vidoc/enabled', ({ db, body }) => {
  superadminOnly(db);
  if (typeof body.enabled !== 'boolean') fail(422, 'invalid', 'enabled must be true or false');
  if (db.vidoc.fail) fail(500, 'internal', 'the store is busy');
  if (body.enabled) Object.assign(db.vidoc, { offAt: null, offBy: null });
  else if (!db.vidoc.offAt) Object.assign(db.vidoc, { offAt: new Date().toISOString(), offBy: db.me.user.login });
  return vidocView(db);
});
route('DELETE', '/api/admin/vidoc', ({ db }) => { superadminOnly(db); db.vidoc.key = null; return vidocView(db); });
route('POST', '/api/admin/vidoc/adopt', ({ db }) => {
  superadminOnly(db);
  if (!db.vidoc.config) fail(409, 'conflict', 'YULIUS_VIDOC_API_KEY_FILE holds no usable key');
  Object.assign(db.vidoc, { key: 'from-config', setAt: new Date().toISOString(), setBy: db.me.user.login });
  return vidocView(db);
});
route('POST', '/api/admin/vidoc/test', ({ db }) => {
  superadminOnly(db);
  const key = db.vidoc.key || (db.vidoc.config ? 'from-config' : null);
  if (!key) return { ok: false, result: 'none', message: 'No Vidoc key is set.', latency_ms: null };
  if (key.includes('bad')) return { ok: false, result: 'refused', message: 'Vidoc refused this key. Check it and save it again.', latency_ms: 180 };
  return { ok: true, result: 'ok', message: 'Vidoc answered: the key works and vidoc-1 is available.', latency_ms: 160 };
});

// The pool's tokens over 7 rolling days (SPEC-110), priced as Opus 5.5 ($4 in, $20 out, $0.20
// cache read, $5 cache write per million).
const poolSpend = (k) => {
  const t = { input: Math.round(2.1e6 * k), output: Math.round(1.4e6 * k), cache_read: Math.round(310e6 * k), cache_write: Math.round(9e6 * k) };
  return { ...t, cost_usd: (t.input * 4 + t.output * 20 + t.cache_read * 0.2 + t.cache_write * 5) / 1e6 };
};
function poolTokens() {
  const perDay = [0.6, 0.9, 0.4, 1.1, 1.3, 0.8, 1.2].map(poolSpend);
  const sum = (key) => perDay.reduce((a, d) => a + d[key], 0);
  return {
    last_24h: perDay[6],
    last_7d: { input: sum('input'), output: sum('output'), cache_read: sum('cache_read'), cache_write: sum('cache_write'), cost_usd: sum('cost_usd') },
    per_day: perDay,
    unknown_usage_runs: 1,
    unpriced_runs: 0,
  };
}

// GET /api/capacity (`CapacityView`, ROT-013): the pool, burn rate and forecast. The mock's pool
// burns faster than it refills and tasks waited this week, so it recommends one more subscription.
route('GET', '/api/capacity', ({ db }) => {
  const admin = db.me.user.is_instance_admin || db.me.user.is_superadmin;
  const threshold = 98;
  const healthy = db.accounts.filter((a) => a.status === 'ok' || a.status === 'limited');
  const left = (key) => {
    const known = healthy.map((a) => a.usage && a.usage[key] && a.usage[key].used_percent).filter(Number.isFinite);
    return known.length ? known.reduce((sum, used) => sum + Math.max(0, threshold - used), 0) : null;
  };
  // `available` is for a task of the default model, Opus 5.5: its weekly window binds it too
  // (SPEC-464, SPEC-493). While no subscription can run Fable, a task set to it is placed with
  // its fallback, Opus 5.5 (SPEC-482): `fallback_model` says so.
  const runs = (own) => (a) => healthy.includes(a) && ['primary', 'secondary', own].every((key) => !(a.usage && a.usage[key] && a.usage[key].used_percent >= threshold));
  const fallback = !db.accounts.some(runs('weekly_fable')) && db.accounts.some(runs('weekly_opus'));
  const isAvailable = runs('weekly_opus');
  const paused = db.tasks.filter((t) => t.status === 'waiting_capacity');
  return {
    threshold,
    subscriptions: healthy.length,
    unknown_usage: healthy.filter((a) => !(a.usage && a.usage.secondary && Number.isFinite(a.usage.secondary.used_percent))).length,
    available: db.accounts.filter(isAvailable).length,
    weekly_left: left('secondary'),
    five_hour_left: left('primary'),
    burn_24h: 2.4,
    burn_7d: 1.9,
    burn_per_day: [1.2, 1.6, null, 1.9, 2.2, 2.0, 2.4],
    paused_hours_per_day: [0, 0, 1.5, 0, 2, 0.5, 2.5],
    runs_out_at: isoIn(1.6 * DAY),
    paused_hours_7d: 6.5,
    active_hours_7d: 118,
    needed: healthy.length + 1,
    add: 1,
    recommendation: 'Add about 1 subscription to stop pausing',
    paused_tasks: paused.length,
    resumes_at: null,
    fallback_model: fallback ? 'claude-opus-5-5' : null,
    accounts: db.accounts.map((a) => ({
      label: a.label, provider: a.provider || 'anthropic', status: a.status, usage: a.usage, available: isAvailable(a),
      ...(admin ? { id: a.id, in_use_by: a.in_use_by, ...(a.email ? { email: a.email } : {}) } : {}),
    })),
    tokens: poolTokens(),
    // The instance's sessions (SPEC-512 PRK-008): what the limit counts, and apart from it the
    // parked, idle (Done) and queued ones.
    sessions: {
      working: db.tasks.filter((t) => ['starting', 'running', 'switching', 'stopping'].includes(t.status) && t.activity !== 'done').length,
      limit: db.sessionLimit,
      idle: db.tasks.filter((t) => t.status === 'running' && t.activity === 'done').length,
      parked: db.tasks.filter((t) => t.status === 'parked').length,
      queued: db.tasks.filter((t) => t.status === 'queued').length,
      park_after_ms: 30 * MIN,
    },
  };
});

export { poolSpend };
