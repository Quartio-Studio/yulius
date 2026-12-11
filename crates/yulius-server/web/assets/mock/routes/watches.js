// Script watch routes.

import { DAY, fail, HOUR, ID, isoIn, json, MIN, route } from '../base.js';
import { emit, need, sandboxOf } from '../helpers.js';

// ------------------------------------------------------------------ script watches (SPEC-630)
const watchOf = (db, id) => {
  const w = db.watches.find((x) => x.id === id);
  if (!w) fail(404, 'not_found', 'not found');
  return w;
};
const watchesChanged = (db, sandbox) => emit(db, { type: 'watches.updated', sandbox_id: sandbox });
function watchDefinition(body) {
  if (!body.script || !String(body.script).trim()) fail(422, 'invalid', 'a watch needs a script');
  if (Boolean(body.every) === Boolean(body.cron)) fail(422, 'invalid', 'a watch runs either every interval (every) or on a cron schedule (cron)');
  if (body.every && !/^\d+[smhd]$/.test(body.every)) fail(422, 'invalid', 'an interval is a number and s, m, h or d, like 15m, from 1 minute to 7 days');
  return { script: body.script, every: body.every || null, cron: body.cron || null, utc_offset_minutes: Number(body.utc_offset_minutes) || 0, expiry: body.expiry || null, timeout_seconds: body.timeout_seconds || 300, secrets: body.secrets || [] };
}
route('GET', `/api/sandboxes/${ID}/watches`, ({ db, p }) => db.watches.filter((w) => w.sandbox_id === p[0]));
route('POST', `/api/sandboxes/${ID}/watches`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  if (!/^[a-z0-9][a-z0-9-]{0,39}$/.test(body.name || '')) fail(422, 'invalid', 'a watch\'s name is 1 to 40 lowercase letters, digits and dashes, starting with a letter or a digit, like disk-report');
  if (db.watches.some((w) => w.sandbox_id === p[0] && w.name === body.name)) fail(409, 'conflict', 'this project already has a watch of that name');
  db.nextId += 1;
  const w = { id: `wt_${db.nextId}`, sandbox_id: p[0], name: body.name, ...watchDefinition(body), owner_id: db.me.user.id, owner: db.me.user.login, created_via: 'ui', created_at: new Date().toISOString(), state: 'active', ended_reason: null, next_run_at: isoIn(MIN), last_started_at: null, last_ended_at: null, last_exit: null, last_failure: null, last_output: null, last_errors: null, failures: 0, runs: 0, posts: 0, pending_posts: 0, can_edit: true, can_remove: true };
  db.watches.push(w);
  watchesChanged(db, p[0]);
  return json(201, w);
});
route('PUT', `/api/watches/${ID}`, ({ db, p, body }) => {
  const w = watchOf(db, p[0]);
  if (!w.can_edit) fail(403, 'forbidden', 'only its owner changes a watch');
  if (body.name && body.name !== w.name) fail(422, 'invalid', 'a watch\'s name is the key of its notices and does not change: remove it and create one with the new name');
  Object.assign(w, watchDefinition(body));
  watchesChanged(db, w.sandbox_id);
  return w;
});
route('DELETE', `/api/watches/${ID}`, ({ db, p }) => {
  const w = watchOf(db, p[0]);
  if (!w.can_remove) fail(403, 'forbidden', 'only its owner or a project administrator removes a watch');
  db.watches = db.watches.filter((x) => x.id !== w.id);
  watchesChanged(db, w.sandbox_id);
  return json(204);
});
// Run now: the mock's run ends at once, exit 0, and posts its last line.
route('POST', `/api/watches/${ID}/run`, ({ db, p }) => {
  const w = watchOf(db, p[0]);
  if (!w.can_edit) fail(403, 'forbidden', 'only its owner runs a watch now');
  const now = new Date().toISOString();
  Object.assign(w, { last_started_at: now, last_ended_at: now, last_exit: 0, last_failure: null, failures: 0, runs: w.runs + 1, posts: w.posts + 1, last_output: `ran now (${w.runs + 1})` });
  watchesChanged(db, w.sandbox_id);
  return json(202, w);
});
function watchPaused(db, id, paused) {
  const w = watchOf(db, id);
  if (paused ? !(w.can_edit || w.can_remove) : !w.can_edit) fail(403, 'forbidden', paused ? 'only its owner or a project administrator pauses a watch' : 'only its owner resumes a watch');
  Object.assign(w, paused ? { state: 'paused', next_run_at: null } : { state: 'active', ended_reason: null, next_run_at: isoIn(w.every === '1d' ? DAY : HOUR) });
  watchesChanged(db, w.sandbox_id);
  return w;
}
route('POST', `/api/watches/${ID}/pause`, ({ db, p }) => watchPaused(db, p[0], true));
route('POST', `/api/watches/${ID}/resume`, ({ db, p }) => watchPaused(db, p[0], false));
