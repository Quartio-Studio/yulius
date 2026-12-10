// Editor file, shared text and dropped file routes.

import { apply as applyOp, transform as transformOp, isNoop as noopOp, replacement } from '../../livetext.js';
import { DAY, fail, HOUR, ID, iso, isoIn, json, LIVE, MOCK_UPLOADS, route } from '../base.js';
import { chainAfter, emit, mockHeldBy, need, needTaskWrite, ownerOf, recount, sandboxOf, summary, taskOf } from '../helpers.js';
import { automationHarness, taskModelSettings } from './tasks.js';
import { isDir, mockSha, parentOf, repoPath, repoTree } from './automations.js';

// ---- Built-in editor files API (EDT-001..004): list, read, write (atomic, base_sha256), create, delete.
route('GET', `/api/sandboxes/${ID}/files`, ({ db, p, query }) => {
  sandboxOf(db, p[0]);
  const tree = repoTree(db, p[0], query.get('root') || 'sandbox');
  const dir = repoPath(query.get('path'));
  if (!isDir(tree, dir)) fail(404, 'not_found', 'not found');
  const prefix = dir ? `${dir}/` : '';
  const entries = new Map();
  for (const path of [...tree.dirs, ...tree.files.keys()]) {
    if (!path.startsWith(prefix) || path === dir) continue;
    const rest = path.slice(prefix.length);
    const name = rest.split('/')[0];
    const isFile = !rest.includes('/') && tree.files.has(path);
    if (!entries.has(name) || !isFile) entries.set(name, { name, path: prefix + name, kind: isFile ? 'file' : 'dir', size: isFile ? tree.files.get(path).length : 0 });
  }
  const list = [...entries.values()].sort((a, b) => (a.kind === b.kind ? a.name.localeCompare(b.name) : a.kind === 'dir' ? -1 : 1));
  return { path: dir, entries: list, truncated: false };
});
// The folders the editor opens (SPEC-340 EWT-001): the sandbox repository on its integration
// branch, then each task with a worktree, newest first; a task has one from its start until it is
// closed. A task's worktree is its owner's to change (SPEC-070).
const NO_WORKTREE = new Set(['queued', 'prepared', 'chained', 'closed']);
route('GET', `/api/sandboxes/${ID}/files/roots`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  const tasks = db.tasks.filter((t) => t.sandbox_id === sandbox.id && t.branch && !NO_WORKTREE.has(t.status)).sort((a, b) => b.number - a.number);
  return {
    roots: [
      { root: 'sandbox', branch: (sandbox.profile && sandbox.profile.integration_branch) || sandbox.default_branch, task_number: null, task_title: null, writable: true },
      ...tasks.map((t) => ({ root: `task:${t.id}`, branch: t.branch, task_number: t.number, task_title: t.title, writable: ownerOf(t).login === db.me.user.login })),
    ],
  };
});
route('GET', `/api/sandboxes/${ID}/files/content`, ({ db, p, query }) => {
  sandboxOf(db, p[0]);
  const tree = repoTree(db, p[0], query.get('root') || 'sandbox');
  const path = repoPath(query.get('path'));
  if (!tree.files.has(path)) fail(404, 'not_found', 'not found');
  const content = tree.files.get(path);
  const known = query.get('known');
  if (known !== null && !/^[0-9a-f]{64}$/.test(known)) fail(422, 'invalid', 'known is 64 lowercase hex digits');
  if (known === mockSha(content)) return json(204);
  if (tree.binary && tree.binary.has(path)) return { path, content: null, binary: true, too_large: false, size: content.length, sha256: mockSha(content) };
  if (tree.tooLarge && tree.tooLarge.has(path)) return { path, content: null, binary: false, too_large: true, size: content.length, sha256: mockSha(content) };
  return { path, content, binary: false, too_large: false, size: content.length, sha256: mockSha(content) };
});
route('PUT', `/api/sandboxes/${ID}/files/content`, async ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  const tree = repoTree(db, p[0], body.root || 'sandbox');
  const path = repoPath(body.path);
  if (typeof body.content !== 'string') fail(422, 'invalid', 'content is required');
  if (!isDir(tree, parentOf(path))) fail(404, 'not_found', 'the folder does not exist');
  // `holdSave = promise`: the save waits there, the file still as it was (SPEC-181).
  if (db.holdSave) await db.holdSave;
  const exists = tree.files.has(path);
  if (body.base_sha256 ? !exists || mockSha(tree.files.get(path)) !== body.base_sha256 : exists) fail(409, 'conflict', exists ? 'the file changed since it was read' : 'the file no longer exists');
  tree.files.set(path, body.content);
  return { path, sha256: mockSha(body.content), size: body.content.length };
});
route('POST', `/api/sandboxes/${ID}/files`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  const tree = repoTree(db, p[0], body.root || 'sandbox');
  const path = repoPath(body.path);
  if (!path) fail(422, 'invalid', 'path is required');
  if (tree.files.has(path) || isDir(tree, path)) fail(409, 'conflict', 'it already exists');
  if (!isDir(tree, parentOf(path))) fail(404, 'not_found', 'the folder does not exist');
  if (body.kind === 'dir') tree.dirs.add(path); else tree.files.set(path, '');
  return json(201, { name: path.split('/').pop(), path, kind: body.kind === 'dir' ? 'dir' : 'file', size: 0 });
});
// ---- The Editor's shared text (SPEC-411): one document per file, kept like the server keeps it.
// The hub (`db.live`) is the first window's: a window it opens (a teammate, `as=<login>`) shares
// it and the repository's files, so two windows edit one text as two browsers do on the server.
// Tests: `liveDoc(path)` reads a document, `dropLive()` forgets them all (a restart),
// `db.live.holdEdits = true` keeps edits unanswered and unapplied until `releaseEdits()`, and
// `db.live.holdSaves = true` saves until `releaseSaves()`; `db.live.edits`, `saveAsks` and
// `saves` (the writes) record what was asked.
function liveKey(sid, root, path) { return `${sid}|${root}|${path}`; }
function livePublish(db, sid, root, path, doc, client, op, userId = '') {
  const event = { type: 'file.live', sandbox_id: sid, root, path, session: doc.session, revision: doc.revision, user_id: userId, client, op, sha256: doc.sha, saved: doc.savedRevision === doc.revision, disk_sha256: doc.diskSha, eol: doc.eol };
  for (const sink of [...db.live.sinks]) { try { sink(event); } catch { db.live.sinks.delete(sink); } }
}
function liveEol(text, fallback) {
  const crlf = (text.match(/\r\n/g) || []).length;
  const all = (text.match(/\r\n|\r|\n/g) || []).length;
  const lone = (text.match(/\r(?!\n)/g) || []).length;
  return fallback || (all && (crlf + lone) * 2 > all ? '\r\n' : '\n');
}
const inEol = (text, eol) => text.replace(/^﻿/, '').replace(/\r\n|\r|\n/g, eol);
function liveWhole(doc, steps = null) {
  return { session: doc.session, revision: doc.revision, text: steps ? null : doc.text, steps, eol: doc.eol, sha256: doc.sha, saved: doc.savedRevision === doc.revision, disk_sha256: doc.diskSha };
}
const liveState = (doc) => ({ session: doc.session, revision: doc.revision, sha256: doc.sha, saved: doc.savedRevision === doc.revision, disk_sha256: doc.diskSha });
function livePlace(db, sid, body, write) {
  const sandbox = sandboxOf(db, sid);
  need(sandbox, 'write');
  const root = body.root || 'sandbox';
  const path = repoPath(body.path);
  if (!path) fail(422, 'invalid', 'a live document is a file');
  if (write && root.startsWith('task:')) {
    const task = db.tasks.find((t) => `task:${t.id}` === root);
    if (task && ownerOf(task).login !== db.me.user.login) fail(403, 'forbidden', 'only the task’s owner changes its worktree');
  }
  return { sid: sandbox.id, root, path, tree: repoTree(db, sandbox.id, root), key: liveKey(sandbox.id, root, path) };
}
function liveDocOf(db, place, session) {
  const doc = db.live.docs.get(place.key);
  if (!doc || (session !== undefined && doc.session !== session)) fail(409, 'conflict', 'the live document ended; join it again');
  return doc;
}
route('POST', `/api/sandboxes/${ID}/files/live`, async ({ db, p, body }) => {
  const place = livePlace(db, p[0], body, false);
  db.live.joins.push({ path: place.path, root: place.root, text: body.text ?? null });
  if (db.live.holdJoins) await new Promise((resolve) => db.live.heldJoins.push(resolve));
  const existing = db.live.docs.get(place.key);
  if (existing) return liveWhole(existing);
  if (!place.tree.files.has(place.path)) fail(404, 'not_found', 'not found');
  if ((place.tree.binary && place.tree.binary.has(place.path)) || (place.tree.tooLarge && place.tree.tooLarge.has(place.path))) fail(422, 'invalid', 'the file is not text the editor opens');
  const content = place.tree.files.get(place.path);
  const diskSha = mockSha(content);
  const eol = liveEol(content, body.eol);
  const onDisk = inEol(content, eol);
  let writable = true;
  try { livePlace(db, p[0], body, true); } catch { writable = false; }
  const own = writable && typeof body.text === 'string' && !(body.saved && body.sha256 !== diskSha);
  const text = own ? inEol(body.text, eol) : onDisk;
  const sha = own ? body.sha256 || diskSha : diskSha;
  db.live.next += 1;
  const doc = { session: `live${db.live.next}`, text, eol, revision: 0, steps: [], sha, savedRevision: !own || (sha === diskSha && text === onDisk) ? 0 : null, diskSha: own && sha !== diskSha ? diskSha : null };
  db.live.docs.set(place.key, doc);
  return liveWhole(doc);
});
route('GET', `/api/sandboxes/${ID}/files/live`, ({ db, p, query }) => {
  const place = livePlace(db, p[0], { root: query.get('root'), path: query.get('path') }, false);
  const doc = liveDocOf(db, place);
  const since = Number(query.get('since'));
  const oldest = doc.steps.length ? doc.steps[0].revision - 1 : doc.revision;
  if (doc.session !== query.get('session') || since > doc.revision || since < oldest) return liveWhole(doc);
  return liveWhole(doc, doc.steps.filter((step) => step.revision > since));
});
route('POST', `/api/sandboxes/${ID}/files/live/edit`, async ({ db, p, body }) => {
  const place = livePlace(db, p[0], body, true);
  // A test's access withdrawn mid-edit (SPEC-483 LVE-001): the server's answer to an edit then.
  if (db.live.refuseEdits) fail(403, 'forbidden', 'you may no longer change this folder');
  db.live.edits.push({ path: place.path, client: body.client, revision: body.revision, op: body.op, save: Boolean(body.save), at: Date.now() });
  if (db.live.holdEdits) await new Promise((resolve) => db.live.held.push(resolve));
  const doc = liveDocOf(db, place, body.session);
  const oldest = doc.steps.length ? doc.steps[0].revision - 1 : doc.revision;
  if (body.revision > doc.revision || body.revision < oldest) fail(409, 'conflict', 'the live document ended; join it again');
  // The same edit sent again (its answer lost): its step, as the server answers it.
  const userId = db.me.user.id;
  const sent = doc.steps.find((step) => step.revision > body.revision && step.user_id === userId && step.client === body.client);
  if (sent) {
    if (body.save) liveSave(db, place, doc, false);
    return { revision: sent.revision };
  }
  let op = body.op;
  let text;
  try {
    for (const step of doc.steps) if (step.revision > body.revision) [op] = transformOp(op, step.op);
    text = applyOp(doc.text, op);
  } catch { fail(422, 'invalid', 'the edit does not fit the text; catch up first'); }
  const wasSaved = doc.savedRevision === doc.revision;
  doc.text = text;
  doc.revision += 1;
  if (wasSaved && noopOp(op)) doc.savedRevision = doc.revision;
  doc.steps.push({ revision: doc.revision, user_id: userId, client: body.client, op });
  if (doc.steps.length > 256) doc.steps.shift();
  livePublish(db, place.sid, place.root, place.path, doc, body.client, op, userId);
  if (body.save) liveSave(db, place, doc, false);
  return { revision: doc.revision };
});
route('POST', `/api/sandboxes/${ID}/files/live/save`, async ({ db, p, body }) => {
  const place = livePlace(db, p[0], body, true);
  liveDocOf(db, place, body.session);
  db.live.saveAsks.push({ path: place.path, force: Boolean(body.force), at: Date.now() });
  if (db.live.holdSaves) await new Promise((resolve) => db.live.heldSaves.push(resolve));
  return liveSave(db, place, liveDocOf(db, place, body.session), Boolean(body.force));
});
/** Writes a document's text as the server's save does (`force`: over a disk that moved on). */
function liveSave(db, place, doc, force) {
  const body = { force };
  const conflict = doc.diskSha != null;
  if ((doc.savedRevision === doc.revision && !conflict) || (conflict && !body.force)) return liveState(doc);
  const exists = place.tree.files.has(place.path);
  const current = exists ? mockSha(place.tree.files.get(place.path)) : '';
  if (!body.force && current !== doc.sha) {
    doc.diskSha = current;
  } else {
    place.tree.files.set(place.path, doc.text);
    db.live.saves.push({ path: place.path, text: doc.text, force: Boolean(body.force) });
    doc.sha = mockSha(doc.text);
    doc.savedRevision = doc.revision;
    doc.diskSha = null;
  }
  livePublish(db, place.sid, place.root, place.path, doc, '', null);
  return liveState(doc);
}
route('POST', `/api/sandboxes/${ID}/files/live/disk`, ({ db, p, body }) => {
  const place = livePlace(db, p[0], body, Boolean(body.force));
  db.live.diskAsks.push({ path: place.path, force: Boolean(body.force) });
  const doc = liveDocOf(db, place, body.session);
  if (!place.tree.files.has(place.path)) {
    if (body.force) fail(404, 'not_found', 'not found');
    if (doc.diskSha !== '') { doc.diskSha = ''; livePublish(db, place.sid, place.root, place.path, doc, '', null); }
    return liveState(doc);
  }
  if ((place.tree.binary && place.tree.binary.has(place.path)) || (place.tree.tooLarge && place.tree.tooLarge.has(place.path))) fail(422, 'invalid', 'the file on disk is no longer text the editor opens');
  const content = place.tree.files.get(place.path);
  const sha = mockSha(content);
  if (sha === doc.sha && !body.force) {
    if (doc.diskSha != null) { doc.diskSha = null; livePublish(db, place.sid, place.root, place.path, doc, '', null); }
    return liveState(doc);
  }
  if (doc.savedRevision !== doc.revision && !body.force) {
    if (doc.diskSha !== sha) { doc.diskSha = sha; livePublish(db, place.sid, place.root, place.path, doc, '', null); }
    return liveState(doc);
  }
  // The disk's line ending too, as the server takes it.
  doc.eol = liveEol(content);
  const theirs = inEol(content, doc.eol);
  const ordered = replacement(doc.text, theirs);
  doc.sha = sha;
  doc.diskSha = null;
  if (noopOp(ordered)) {
    doc.savedRevision = doc.revision;
    livePublish(db, place.sid, place.root, place.path, doc, '', null);
    return liveState(doc);
  }
  doc.text = theirs;
  doc.revision += 1;
  doc.savedRevision = doc.revision;
  doc.steps.push({ revision: doc.revision, user_id: '', client: '', op: ordered });
  livePublish(db, place.sid, place.root, place.path, doc, '', ordered);
  return liveState(doc);
});
// ---- Dropped files (EDT-006, UI-048): a raw file into the repository or a worktree (never
// replacing one unless asked), and terminal attachments with safe, unique names.
const uploadTooLarge = (db, size) => {
  const limit = db.me.instance.upload_max_bytes;
  if (size > limit) fail(422, 'invalid', `the file is larger than the upload limit of ${limit >= 1024 ** 3 && limit % 1024 ** 3 === 0 ? `${limit / 1024 ** 3} GB` : `${Math.round(limit / (1024 * 1024))} MB`}`);
};
route('PUT', `/api/sandboxes/${ID}/files/upload`, ({ db, p, query, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  const tree = repoTree(db, p[0], query.get('root') || 'sandbox');
  const path = repoPath(query.get('path'));
  if (!path || path.split('/').some((part) => !part || /[\u0000-\u001f\u007f]/.test(part))) fail(422, 'invalid', 'a file path is required');
  if (!body.blob) fail(422, 'invalid', 'the request body is the file');
  uploadTooLarge(db, body.size);
  const name = path.split('/').pop();
  const parents = path.split('/').slice(0, -1).map((_, i, parts) => parts.slice(0, i + 1).join('/'));
  const blocker = parents.find((dir) => tree.files.has(dir));
  if (blocker) fail(409, 'conflict', `${blocker.split('/').pop()} is a file, not a folder`);
  if (isDir(tree, path)) fail(409, 'conflict', `a folder named ${name} exists`);
  const replaced = tree.files.has(path);
  if (replaced && query.get('overwrite') !== 'true') fail(409, 'conflict', `${name} exists`);
  const text = /^(text\/|application\/(json|javascript|xml))/.test(body.type || '') || (!body.type && body.text.indexOf('\u0000') < 0);
  tree.binary = tree.binary || new Set();
  if (text) tree.binary.delete(path); else tree.binary.add(path);
  tree.files.set(path, text ? body.text : body.text.slice(0, 64));
  return json(201, { path, name, size: body.size, sha256: mockSha(body.text), replaced });
});
function mockAttachmentName(raw) {
  let out = '';
  for (const c of String(raw || '').split(/[\\/]/).pop()) {
    if (/[A-Za-z0-9._+]/.test(c) || (c.codePointAt(0) > 127 && !/\s/u.test(c))) { if (c === '.' && out.endsWith('-')) out = out.slice(0, -1); out += c; }
    else if (!out.endsWith('-')) out += '-';
  }
  out = out.replace(/^[.-]+/, '').replace(/-+$/, '');
  return out && !/^\.+$/.test(out) ? out : 'attachment';
}
function storeAttachment(db, sid, folder, query, body, dir = `${MOCK_UPLOADS}/${sid}/attachments/${folder}`) {
  if (!body.blob) fail(422, 'invalid', 'the request body is the file');
  uploadTooLarge(db, body.size);
  db.attachments = db.attachments || new Map();
  const names = db.attachments.get(folder) || new Set();
  const base = mockAttachmentName(query.get('name'));
  const dot = base.lastIndexOf('.');
  const [stem, ext] = dot > 0 ? [base.slice(0, dot), base.slice(dot)] : [base, ''];
  let name = base;
  for (let n = 2; names.has(name); n += 1) name = `${stem}-${n}${ext}`;
  names.add(name);
  db.attachments.set(folder, names);
  return json(201, { path: `${dir}/${name}`, name, size: body.size, sha256: mockSha(body.text || ''), replaced: false });
}
route('POST', `/api/tasks/${ID}/attachments`, async ({ db, p, query, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  // A test can hold the answer (`__yuliusMock.holdUpload = promise`), as for the composer's uploads.
  if (db.holdUpload) await db.holdUpload;
  return storeAttachment(db, task.sandbox_id, `tasks/${task.id}`, query, body);
});
route('POST', `/api/sandboxes/${ID}/attachments`, async ({ db, p, query, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  // A test can hold the answer (`__yuliusMock.holdUpload = promise`) to leave the composer meanwhile,
  // and make it fail then (`__yuliusMock.failUpload = true`).
  if (db.holdUpload) await db.holdUpload;
  if (db.failUpload) fail(500, 'internal', 'The upload failed on purpose.');
  return storeAttachment(db, p[0], `drafts/${db.me.user.id}`, query, body);
});
route('POST', `/api/sandboxes/${ID}/shells/${ID}/attachments`, ({ db, p, query, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  const shell = db.shells.get(p[1]);
  if (!shell || shell.sandbox_id !== p[0]) fail(404, 'not_found', 'not found');
  return storeAttachment(db, p[0], `shells/${shell.id}`, query, body);
});
// SPEC-433: an image pasted into the running Global Superagent, kept in its own folder.
route('POST', '/api/superagent/attachments', ({ db, query, body }) => {
  // How many reached the server: the page sends images only (review round 1).
  db.globalUploads = (db.globalUploads || 0) + 1;
  if (![...db.shells.values()].some((s) => s.global)) fail(404, 'not_found', 'not found');
  // Keep this list in sync with IMAGE_EXTENSIONS in uploads.rs and GLOBAL_IMAGE in filedrop.js.
  if (!/\.(png|jpe?g|gif|webp)$/i.test(mockAttachmentName(query.get('name')))) fail(422, 'invalid', 'the Global Superagent takes images only (PNG, JPEG, GIF or WebP): it has no file tools to open other files');
  return storeAttachment(db, null, 'superagent', query, body, '/srv/yulius/users/you/superagent/attachments');
});
route('DELETE', `/api/sandboxes/${ID}/files`, ({ db, p, query }) => {
  need(sandboxOf(db, p[0]), 'write');
  const tree = repoTree(db, p[0], query.get('root') || 'sandbox');
  const path = repoPath(query.get('path'));
  if (!path) fail(403, 'forbidden', 'the folder itself cannot be deleted');
  for (const f of [...tree.files.keys()]) if (f === path || f.startsWith(`${path}/`)) tree.files.delete(f);
  for (const d of [...tree.dirs]) if (d === path || d.startsWith(`${path}/`)) tree.dirs.delete(d);
  return json(204);
});

route('GET', `/api/sandboxes/${ID}/workflows`, ({ db, p }) => db.workflows.filter((w) => w.scope === 'instance' || w.sandbox === p[0]).map(({ sandbox: _s, ...w }) => w));
route('POST', `/api/sandboxes/${ID}/workflows`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  if (body.scope === 'instance' && !db.me.user.is_instance_admin) fail(403, 'forbidden', 'instance workflows are managed by instance administrators');
  db.nextId += 1;
  const wf = { id: `wf_${db.nextId}`, sandbox: body.scope === 'instance' ? null : p[0], name: body.name, description: body.description || '', when_to_use: '', steps: body.steps || [], instructions: body.instructions || '', gates: { require_spec: Boolean(body.gates && body.gates.require_spec), require_tests: Boolean(body.gates && body.gates.require_tests) }, scope: body.scope === 'instance' ? 'instance' : 'sandbox', builtin: false };
  db.workflows.push(wf);
  const { sandbox: _s, ...out } = wf;
  return json(201, out);
});
// Default workflows are kept current by the server: duplicate one to customise it.
function mutableWorkflow(db, id) {
  const wf = db.workflows.find((w) => w.id === id);
  if (!wf) fail(404, 'not_found', 'not found');
  if (wf.builtin) fail(409, 'conflict', `${wf.name} is a default workflow kept current by Yulius: duplicate it to customise`);
  return wf;
}
route('PUT', `/api/workflows/${ID}`, ({ db, p, body }) => {
  const wf = mutableWorkflow(db, p[0]);
  Object.assign(wf, { name: body.name, description: body.description, steps: body.steps, instructions: body.instructions, gates: body.gates });
  const { sandbox: _s, ...out } = wf;
  return out;
});
route('DELETE', `/api/workflows/${ID}`, ({ db, p }) => { mutableWorkflow(db, p[0]); db.workflows = db.workflows.filter((w) => w.id !== p[0]); return json(204); });

// Shipped (default) automations (SPEC-042, SPEC-197): the catalog, matched to a sandbox's automations by name.
const AUTOMATION_TEMPLATES = [
  { id: 'docs-up-to-date', name: 'Keep the docs up to date', description: 'Every night, the documentation is brought in line with what changed in the code during the last day.', cron: '0 3 * * *', utc_offset_minutes: 120, prompt: 'Bring this project’s documentation in line with the code, for the changes made since the last run of this automation.', workflow_id: 'wf-docs' },
  { id: 'open-issues', name: 'Work through open issues', description: 'Every night, the core team’s open GitHub issues are ranked and the 5 most important actionable ones get a task each.', cron: '0 3 * * *', utc_offset_minutes: 120, prompt: 'Get the 5 most important actionable open GitHub issues of this repository solved, among those written by the core team or their agents that no running task owns.', workflow_id: null },
  { id: 'nightly-dev-deploy', name: 'Deploy dev every night', description: 'Every night, dev is deployed from the integration branch with the project’s CD and tested; a failure becomes an issue.', cron: '0 3 * * *', utc_offset_minutes: 120, prompt: 'Deploy dev with `cd_deploy` and test it.', workflow_id: null },
];
const sameName = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();
route('GET', `/api/sandboxes/${ID}/automation-templates`, ({ db, p }) => AUTOMATION_TEMPLATES.map((t) => {
  const own = db.automations.find((a) => a.sandbox === p[0] && sameName(a.name, t.name));
  return { ...t, automation_id: own ? own.id : null };
}));
function requireAutomationCreator(db, automation) {
  if (automation.owner_id !== db.me.user.id) fail(403, 'forbidden', 'only the automation creator can change or start it');
}
route('POST', `/api/sandboxes/${ID}/automation-templates/${ID}/enable`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const t = AUTOMATION_TEMPLATES.find((x) => x.id === p[1]);
  if (!t) fail(404, 'not_found', 'not found');
  let a = db.automations.find((x) => x.sandbox === p[0] && sameName(x.name, t.name));
  const created = !a;
  if (created) {
    db.nextId += 1;
    const { id: _id, description: _d, ...fields } = t;
    a = { id: `aut_${db.nextId}`, sandbox: p[0], ...fields, owner_id: db.me.user.id, owner_login: db.me.user.login, harness: 'auto', created_via: 'ui', last_run: null };
    db.automations.push(a);
  }
  if (!a.enabled) {
    requireAutomationCreator(db, a);
    Object.assign(a, { enabled: true, next_run_at: isoIn(5 * HOUR) });
  }
  const { sandbox: _s, ...out } = a;
  return json(created ? 201 : 200, out);
});
/** The start choice of an automation body, checked like the server (SPEC-078 AUT-014, SPEC-155). */
function automationStart(db, sandbox, body) {
  const after = body.after_task_id || null;
  const rule = (body.start_rule || '').trim() || null;
  if (body.prepared && (body.supertask || after || rule)) fail(422, 'invalid', 'a prepared task starts when you decide or at its time: it cannot also run after a task, by a rule or as a supertask');
  if (body.supertask && (after || rule)) fail(422, 'invalid', 'a supertask starts after the running tasks: it cannot also run after a task or a rule');
  if (after && rule) fail(422, 'invalid', 'give a task to run after or a start rule, not both');
  const task = after ? db.tasks.find((t) => t.id === after && t.sandbox_id === sandbox) : null;
  if (after && !task) fail(422, 'invalid', 'the task to run after does not exist');
  // The server parses the full rule language; the mock knows the editor's sentences.
  let canonical = null;
  if (rule) {
    const words = rule.toLowerCase().replace(/\s+/g, ' ');
    if (!/^#\d+ (done|merged|ended)( (and|or) #\d+ (done|merged|ended))*$/.test(words)) fail(422, 'invalid', `the rule cannot be read: ${rule}`);
    for (const [, n] of words.matchAll(/#(\d+)/g)) {
      if (!db.tasks.some((t) => t.sandbox_id === sandbox && t.number === Number(n))) fail(422, 'invalid', `the rule names #${n}, which does not exist in this project`);
    }
    canonical = words;
  }
  return { supertask: Boolean(body.supertask), after_task_id: after, after_task_number: task ? task.number : null, start_rule: canonical, prepared: Boolean(body.prepared) };
}
route('GET', `/api/sandboxes/${ID}/automations`, ({ db, p }) => db.automations.filter((a) => a.sandbox === p[0]).map(({ sandbox: _s, ...a }) => a));
route('POST', `/api/sandboxes/${ID}/automations`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  if (Math.abs(Number(body.utc_offset_minutes) || 0) > 1080) fail(422, 'invalid', 'utc_offset_minutes must be within ±1080');
  db.nextId += 1;
  const a = { id: `aut_${db.nextId}`, sandbox: p[0], ...body, harness: !body.harness || body.harness === 'auto' ? 'auto' : body.harness, ...automationStart(db, p[0], body), owner_id: db.me.user.id, owner_login: db.me.user.login, created_via: 'ui', next_run_at: body.enabled ? isoIn(5 * HOUR) : null, last_run: null };
  db.automations.push(a);
  const { sandbox: _s, ...out } = a;
  return json(201, out);
});
route('PUT', `/api/automations/${ID}`, ({ db, p, body }) => {
  const a = db.automations.find((x) => x.id === p[0]);
  if (!a) fail(404, 'not_found', 'not found');
  need(sandboxOf(db, a.sandbox), 'write');
  requireAutomationCreator(db, a);
  // The stored choice sent back unchanged is kept unchecked, as the server does (SPEC-078).
  const same = Boolean(body.supertask) === Boolean(a.supertask) && (body.after_task_id || null) === (a.after_task_id || null) && (body.start_rule || null) === (a.start_rule || null) && Boolean(body.prepared) === Boolean(a.prepared);
  const start = same ? { supertask: Boolean(a.supertask), after_task_id: a.after_task_id || null, after_task_number: a.after_task_number ?? null, start_rule: a.start_rule || null, prepared: Boolean(a.prepared) } : automationStart(db, a.sandbox, body);
  Object.assign(a, body, start, { owner_id: a.owner_id, owner_login: a.owner_login, harness: !body.harness ? (a.harness || 'auto') : body.harness, next_run_at: body.enabled ? isoIn(5 * HOUR) : null });
  const { sandbox: _s, ...out } = a;
  return out;
});
route('DELETE', `/api/automations/${ID}`, ({ db, p }) => { db.automations = db.automations.filter((a) => a.id !== p[0]); return json(204); });
// Run now: one run, also when disabled; 200 with the AutomationRun. A body is this run's start
// choice, checked like a save and not stored (SPEC-093); without one, the stored choice.
route('POST', `/api/automations/${ID}/run`, ({ db, p, body }) => {
  const a = db.automations.find((x) => x.id === p[0]);
  if (!a) fail(404, 'not_found', 'not found');
  need(sandboxOf(db, a.sandbox), 'write');
  requireAutomationCreator(db, a);
  const stored = { supertask: Boolean(a.supertask), after_task_id: a.after_task_id || null, start_rule: a.start_rule || null, prepared: Boolean(a.prepared) };
  const same = !body || (Boolean(body.supertask) === stored.supertask && (body.after_task_id || null) === stored.after_task_id && (body.start_rule || null) === stored.start_rule && Boolean(body.prepared) === stored.prepared);
  const start = same ? stored : automationStart(db, a.sandbox, body);
  const previous = a.last_run && a.last_run.task_id ? db.tasks.find((t) => t.id === a.last_run.task_id) : null;
  const run = previous && (LIVE.has(previous.status) || previous.status === 'chained' || previous.status === 'prepared')
    ? { scheduled_for: new Date().toISOString(), state: 'skipped_previous_active', task_id: null, error: null }
    : { scheduled_for: new Date().toISOString(), state: 'task_created', task_id: automationTask(db, a, start).id, error: null };
  a.last_run = run;
  emit(db, { type: 'automation.run', automation_id: a.id, state: run.state, task_id: run.task_id });
  return run;
});
/** The task a run of automation `a` creates, started as `start` says (SPEC-078 AUT-015). */
function automationTask(db, a, start) {
  const number = Math.max(0, ...db.tasks.filter((t) => t.sandbox_id === a.sandbox).map((t) => t.number)) + 1;
  const id = `tsk_${a.sandbox.slice(3)}_${number}`;
  const rule = start.start_rule;
  const before = rule ? db.tasks.find((t) => t.sandbox_id === a.sandbox && t.number === Number(rule.match(/#(\d+)/)[1]))
    : start.after_task_id ? db.tasks.find((t) => t.id === start.after_task_id) : null;
  const now = new Date().toISOString();
  const chosen = automationHarness(db, a);
  const task = {
    id, sandbox_id: a.sandbox, number, title: a.name, ...chosen, status: before ? 'chained' : start.prepared ? 'prepared' : 'queued', activity: null,
    branch: `feat/${number}-automation`, origin: 'automation', created_by: { login: db.me.user.login }, created_at: now, updated_at: now,
    archived: false, account_label: null, stepsList: [],
    ...taskModelSettings(chosen.harness), prompt: a.prompt,
    delivery: null, mode: 'goal', auto: null, supertask: start.supertask,
  };
  db.tasks.push(task);
  if (before) chainAfter(task, before, rule);
  else if (!start.prepared) task.heldBy = mockHeldBy(db, task);
  recount(db);
  emit(db, { type: 'task.updated', task: summary(task) });
  return task;
}
route('GET', `/api/automations/${ID}/runs`, ({ db, p }) => {
  const a = db.automations.find((x) => x.id === p[0]);
  if (!a) fail(404, 'not_found', 'not found');
  return [0, 1, 2, 3, 4].map((i) => ({ scheduled_for: iso((i + 1) * DAY - 10 * HOUR), state: i === 2 ? 'skipped_previous_active' : i === 4 ? 'failed' : 'task_created', task_id: i === 2 || i === 4 ? null : 'tsk_studio_8', error: i === 4 ? 'the task could not be created: capacity reached' : null }));
});

export { liveKey, liveWhole };
