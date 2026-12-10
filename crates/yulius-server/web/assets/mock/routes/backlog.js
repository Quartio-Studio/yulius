import { fail, ID, json, route } from '../base.js';
import { emit, need, sandboxOf } from '../helpers.js';

// A sandbox's Backlog (SPEC-703), kept in this tab's sessionStorage like the notes, so a reload
// keeps it. `backlogTeammate(sandboxId, text)` adds an item as a teammate would, with its event;
// `failBacklog` makes every Backlog request fail (503).
const BACKLOG_KEY = 'yulius.mock.backlog';
function backlogOf(db) {
  if (db.failBacklog) fail(503, 'unavailable', 'The mock server is unavailable on purpose');
  if (!db.backlog) {
    let saved = null;
    try { saved = JSON.parse(sessionStorage.getItem(BACKLOG_KEY) || 'null'); } catch { /* none */ }
    db.backlog = saved && typeof saved === 'object' ? saved : {};
  }
  return db.backlog;
}
function putBacklog(db, sandboxId, items) {
  backlogOf(db)[sandboxId] = items;
  try { sessionStorage.setItem(BACKLOG_KEY, JSON.stringify(db.backlog)); } catch { /* memory only */ }
  emit(db, { type: 'backlog.changed', sandbox_id: sandboxId });
}
function addBacklog(db, sandboxId, text, by) {
  const items = backlogOf(db)[sandboxId] || [];
  if (items.length >= 200) fail(409, 'conflict', 'this backlog is full (200 items); remove done ones first');
  const item = { id: `bl_${Math.random().toString(16).slice(2, 10).padEnd(16, '0')}`, text, created_by: by, created_at: new Date().toISOString() };
  putBacklog(db, sandboxId, [...items, item]);
  return item;
}
route('GET', `/api/sandboxes/${ID}/backlog`, ({ db, p }) => backlogOf(db)[sandboxOf(db, p[0]).id] || []);
route('POST', `/api/sandboxes/${ID}/backlog`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (Object.keys(body || {}).some((k) => k !== 'text') || typeof body.text !== 'string') fail(422, 'invalid', 'text is required');
  const text = body.text.trim();
  if (!text) fail(422, 'invalid', 'write what is to be done');
  if ([...text].length > 2000) fail(422, 'invalid', 'a backlog item holds at most 2000 characters');
  return json(201, addBacklog(db, sandbox.id, text, db.me.user.github_linked ? db.me.user.login : db.me.user.display_name));
});
route('DELETE', `/api/sandboxes/${ID}/backlog/${ID}`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  const items = backlogOf(db)[sandbox.id] || [];
  if (!items.some((item) => item.id === p[1])) fail(404, 'not_found', 'no such backlog item');
  const done = () => { putBacklog(db, sandbox.id, (backlogOf(db)[sandbox.id] || []).filter((item) => item.id !== p[1])); return json(204); };
  // A test can hold the answer (`holdBacklogRemove = promise`).
  return db.holdBacklogRemove ? db.holdBacklogRemove.then(done) : done();
});

export { addBacklog };
