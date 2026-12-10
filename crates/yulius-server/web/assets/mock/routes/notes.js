// Note and presence routes.

import { fail, ID, json, route } from '../base.js';
import { emit, need, sandboxOf } from '../helpers.js';
import { repoPath, repoTree } from './automations.js';

// ---- Notes (SPEC-041): one notepad per sandbox, one for the team and one per person
// (`me:<user id>`, SPEC-103); a save names the revision it
// started from and a stale one is refused (409). Kept in sessionStorage so a reload finds them, as
// it would on the server. Tests edit as a teammate (`editNote`), fail saves (`failNoteSaves`) and
// loads (`failNoteLoads`), hold loads (`holdNoteLoad`), lose a stored save's answer (`loseNoteResponse`) and see which requests
// were sent to outlive the page (`keepaliveRequests`).

const NOTES_KEY = 'yulius.mock.notes';

function notesOf(db) {
  if (!db.notes) {
    let saved = null;
    try { saved = JSON.parse(sessionStorage.getItem(NOTES_KEY) || 'null'); } catch { /* none */ }
    db.notes = saved && typeof saved === 'object' ? saved : {};
  }
  return db.notes;
}

function noteView(db, scope) {
  const note = notesOf(db)[scope];
  return {
    scope: scope === 'team' ? 'team' : scope.startsWith('me:') ? 'me' : 'sandbox',
    body: note ? note.body : '',
    revision: note ? note.revision : 0,
    updated_at: note ? note.updated_at : null,
    updated_by: note ? note.updated_by : null,
  };
}

/** Stores `body` as the next revision of `scope` and announces it unless `announce` is false. */
function putNote(db, scope, body, by, { announce = true } = {}) {
  const notes = notesOf(db);
  const revision = (notes[scope] ? notes[scope].revision : 0) + 1;
  notes[scope] = { body, revision, updated_by: by, updated_at: new Date().toISOString() };
  try { sessionStorage.setItem(NOTES_KEY, JSON.stringify(notes)); } catch { /* memory only */ }
  if (announce) {
    const sandboxId = scope.startsWith('sandbox:') ? scope.slice('sandbox:'.length) : null;
    // The mock has one person: their own notepad's events reach them (on the server, only them).
    emit(db, { type: 'note.updated', scope: noteView(db, scope).scope, sandbox_id: sandboxId, revision, updated_by: by });
  }
  return noteView(db, scope);
}

function saveNote(db, scope, body) {
  if (db.failNoteSaves) fail(503, 'unavailable', 'The mock server is unavailable on purpose');
  if (typeof body.body !== 'string' || !Number.isInteger(body.revision)) fail(422, 'invalid', 'body and revision are required');
  if (new TextEncoder().encode(body.body).length > 256 * 1024) fail(422, 'invalid', 'notes hold at most 256 KiB');
  if (noteView(db, scope).revision !== body.revision) fail(409, 'conflict', 'someone else changed these notes; load them again');
  // Like the server: the GitHub login, else the display name.
  const note = putNote(db, scope, body.body, db.me.user.github_linked ? db.me.user.login : db.me.user.display_name);
  // Stored, but the answer does not arrive (a timeout or a dropped connection).
  if (db.loseNoteResponse) fail(503, 'unavailable', 'The answer was lost on purpose');
  return note;
}

function loadNote(db, scope) {
  db.noteLoads = (db.noteLoads || 0) + 1;
  // Each notepad's own loads (`sandbox:<id>`, `team`, `me:<id>`): a resync loads all three.
  db.noteLoadsBy = db.noteLoadsBy || {};
  db.noteLoadsBy[scope] = (db.noteLoadsBy[scope] || 0) + 1;
  if (db.failNoteLoads) fail(503, 'unavailable', 'The mock server is unavailable on purpose');
  // A test can hold reads (`__yuliusMock.holdNoteLoad = promise`): they answer what is stored then.
  if (db.holdNoteLoad) return db.holdNoteLoad.then(() => noteView(db, scope));
  return noteView(db, scope);
}

route('GET', '/api/notes', ({ db }) => loadNote(db, 'team'));
route('PUT', '/api/notes', ({ db, body }) => saveNote(db, 'team', body));
route('GET', '/api/me/notes', ({ db }) => loadNote(db, `me:${db.me.user.id}`));
route('PUT', '/api/me/notes', ({ db, body }) => saveNote(db, `me:${db.me.user.id}`, body));
route('GET', `/api/sandboxes/${ID}/notes`, ({ db, p }) => loadNote(db, `sandbox:${sandboxOf(db, p[0]).id}`));
route('PUT', `/api/sandboxes/${ID}/notes`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  return saveNote(db, `sandbox:${sandbox.id}`, body);
});

// Presence (SPEC-112): the browser's own selection is recorded (`presenceSent`) and relayed like
// the server does (its own echo included, which the page leaves out); tests act as a teammate with
// `notePresence(event)`, refuse updates (`failPresence`) and lose events (`resyncNow()`).
function relayPresence(db, scope, sandboxId, body) {
  for (const key of Object.keys(body)) if (!['revision', 'selection', 'hello', 'client', 'seq'].includes(key)) fail(422, 'invalid', `unknown field ${key}`);
  if (body.client !== undefined && (typeof body.client !== 'string' || !/^[A-Za-z0-9]{0,32}$/.test(body.client))) fail(422, 'invalid', 'a client is at most 32 letters and digits');
  if (body.seq !== undefined && !(Number.isInteger(body.seq) && body.seq >= 0)) fail(422, 'invalid', 'seq is a number from 0');
  // `failPresence`: the server refuses it as too many (429).
  if (db.failPresence) fail(429, 'capacity', 'too many presence updates; slow down');
  const selection = body.selection;
  const offset = (n) => Number.isInteger(n) && n >= 0 && n <= 1 << 20;
  if (!Number.isInteger(body.revision) || selection === undefined
    || (selection !== null && (typeof selection !== 'object' || Object.keys(selection).some((k) => k !== 'anchor' && k !== 'head') || !offset(selection.anchor) || !offset(selection.head)))) {
    fail(422, 'invalid', 'revision and selection are required');
  }
  const client = body.client || '';
  const seq = body.seq || 0;
  (db.presenceSent = db.presenceSent || []).push({ scope, sandbox_id: sandboxId, revision: body.revision, selection, hello: Boolean(body.hello), client, seq });
  const user = db.me.user;
  emit(db, { type: 'note.presence', scope, sandbox_id: sandboxId, user_id: user.id, client, name: user.github_linked ? user.login : user.display_name, revision: body.revision, selection, hello: Boolean(body.hello), seq });
  return json(204);
}

route('PUT', '/api/notes/presence', ({ db, body }) => relayPresence(db, 'team', null, body));

// File presence (SPEC-127): recorded (`filePresenceSent`) and relayed like the server does, to this
// page and to the other mock pages of this origin (a teammate's window, `as=<login>`); tests act
// as a teammate with `filePresence(event)`.
route('PUT', `/api/sandboxes/${ID}/files/presence`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  for (const key of Object.keys(body)) if (!['root', 'path', 'sha256', 'selection', 'hello', 'client', 'seq', 'session', 'revision'].includes(key)) fail(422, 'invalid', `unknown field ${key}`);
  if (body.client !== undefined && (typeof body.client !== 'string' || !/^[A-Za-z0-9]{0,32}$/.test(body.client))) fail(422, 'invalid', 'a client is at most 32 letters and digits');
  if (body.seq !== undefined && !(Number.isInteger(body.seq) && body.seq >= 0)) fail(422, 'invalid', 'seq is a number from 0');
  if (body.sha256 !== undefined && !/^([0-9a-f]{64})?$/.test(body.sha256)) fail(422, 'invalid', 'sha256 is 64 lowercase hex digits');
  if (db.failPresence) fail(429, 'capacity', 'too many presence updates; slow down');
  const path = repoPath(body.path);
  const selection = body.selection;
  const offset = (n) => Number.isInteger(n) && n >= 0 && n <= 2 << 20;
  if (!path || selection === undefined
    || (selection !== null && (typeof selection !== 'object' || Object.keys(selection).some((k) => k !== 'anchor' && k !== 'head') || !offset(selection.anchor) || !offset(selection.head)))) {
    fail(422, 'invalid', 'path and selection are required');
  }
  const root = body.root || 'sandbox';
  if (String(body.path).length > 4096) fail(422, 'invalid', 'a path is at most 4096 bytes');
  // Someone is in a file that is there; leaving one may come after it was deleted.
  if (selection !== null && !repoTree(db, sandbox.id, root).files.has(path)) fail(404, 'not_found', 'not found');
  const client = body.client || '';
  const sha256 = body.sha256 || '';
  const seq = body.seq || 0;
  (db.filePresenceSent = db.filePresenceSent || []).push({ sandbox_id: sandbox.id, root, path, sha256, selection, hello: Boolean(body.hello), client, seq });
  const user = db.me.user;
  const live = body.session ? { session: body.session, revision: body.revision ?? 0 } : {};
  db.filePresenceSent[db.filePresenceSent.length - 1] = { ...db.filePresenceSent[db.filePresenceSent.length - 1], ...live };
  const event = { type: 'file.presence', sandbox_id: sandbox.id, root, path, user_id: user.id, client, name: user.github_linked ? user.login : user.display_name, sha256, selection, hello: Boolean(body.hello), seq, ...live };
  emit(db, event);
  if (db.presenceChannel) db.presenceChannel.postMessage(event);
  // `holdPresence = true`: answers wait for `releasePresence()` (an update still on its way).
  if (db.holdPresence) return new Promise((resolve) => { (db.presenceHolds = db.presenceHolds || []).push(() => resolve(json(204))); });
  return json(204);
});
route('PUT', `/api/sandboxes/${ID}/notes/presence`, ({ db, p, body }) => relayPresence(db, 'sandbox', sandboxOf(db, p[0]).id, body));

export { notesOf, putNote };
