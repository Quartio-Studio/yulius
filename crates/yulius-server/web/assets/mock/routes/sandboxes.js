// Sandbox, playground, onboarding and guest routes.

import { clone, DAY, fail, ID, isoIn, json, ORIGIN, PRESETS, relabel, route, validateProfile } from '../base.js';
import { later, need, recount, resync, sandboxOf, summary, touch } from '../helpers.js';
import { needClaude, shown } from './auth.js';

/** A playground as the server answers it (SPEC-099): no GitHub owner, its Git on the server. */
function addPlayground(db, rawName) {
  let slug = String(rawName || '').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 40) || 'project';
  const base = slug;
  for (let n = 2; db.sandboxes.some((s) => s.slug === slug); n += 1) slug = `${base}-${n}`;
  db.nextId += 1;
  const sandbox = {
    id: `sb_${db.nextId}`, slug, name: slug, playground: true,
    repo: { owner: '', name: slug, url: '' },
    access: 'admin', default_branch: 'main', profile: clone(PRESETS.standard), onboarding: 'not_needed',
    port_base: 20000 + db.sandboxes.length * 20, port_count: 20, counts: { running: 0, needs_attention: 0, queued: 0 },
  };
  db.sandboxes.push(sandbox);
  recount(db);
  resync(db);
  return sandbox;
}

/** The entry names of a gzip tar (PAX `path` records applied), as the server reads a folder. */
async function tarNames(blob) {
  const data = new Uint8Array(await new Response(blob.stream().pipeThrough(new DecompressionStream('gzip'))).arrayBuffer());
  const text = (from, length) => new TextDecoder().decode(data.subarray(from, from + length)).replace(/\0.*$/s, '');
  const names = [];
  let pax = null;
  for (let at = 0; at + 512 <= data.length;) {
    if (data.subarray(at, at + 512).every((b) => b === 0)) break;
    const size = parseInt(text(at + 124, 12), 8) || 0;
    const type = text(at + 156, 1);
    const body = at + 512;
    if (type === 'x') {
      const record = text(body, size);
      const match = /\d+ path=([^\n]*)\n/.exec(record);
      pax = match ? match[1] : null;
    } else {
      names.push(pax || text(at, 100));
      pax = null;
    }
    at = body + Math.ceil(size / 512) * 512;
  }
  return names;
}

// A folder packed by the browser becomes a playground (SPEC-099); the mock keeps the names it got
// (`__yuliusMock.playgroundUploads`) so tests see what the browser sent.
route('POST', '/api/playgrounds', async ({ db, body, query }) => {
  if (!body.blob) fail(422, 'invalid', 'the request body is the packed folder');
  let names;
  try { names = await tarNames(body.blob); } catch { fail(422, 'invalid', 'unreadable folder archive: not a gzip tar'); }
  if (!names.some((name) => name.startsWith('files/'))) fail(422, 'invalid', 'the folder holds no files to start a playground with');
  (db.playgroundUploads = db.playgroundUploads || []).push({ name: query.get('name'), names });
  return json(201, addPlayground(db, query.get('name')));
});

/** The onboarding task's title and plan, as `onboarding.rs` creates them (`ONBOARDING_TITLE`, `onboarding_steps`; `ENVIRONMENT_TITLE`, `environment_steps`). */
const ONBOARDING_KINDS = {
  prepare: {
    title: 'Prepare this repository for Yulius',
    steps: [
      "Read the repository's instructions and conventions",
      'Install the toolchains and run the repository\'s own checks',
      'Reverse-engineer the product, architecture and decisions into the docs',
      'Map existing documents and commands in yulius.toml',
      'Move GitHub Actions into Yulius CI and delete them',
      'Add the missing documents and check the format',
    ],
  },
  environment: {
    title: "Set up this sandbox's environment",
    steps: [
      "Read the repository's instructions and conventions",
      'Install the toolchains and run the repository\'s own checks',
      'Record the working commands in yulius.toml [commands]',
    ],
  },
};
route('POST', '/api/sandboxes', ({ db, body }) => {
  let repoName;
  if (body.mode === 'playground') {
    if (!/[A-Za-z0-9]/.test(body.name || '')) fail(422, 'invalid', 'a playground needs a name');
    if (!['empty', 'web', 'python-data', 'rust-service'].includes(body.template)) fail(422, 'invalid', `unknown template ${body.template}`);
    return json(201, addPlayground(db, body.name));
  }
  if (body.mode === 'import') {
    if (!body.repo || !body.repo.includes('/')) fail(422, 'invalid', 'repo must be owner/name');
    const [owner, name] = body.repo.split('/');
    if (owner !== 'Quartio-Studio') fail(422, 'invalid', 'only repositories of the instance owner can be imported');
    if (['infra', 'handbook'].includes(name)) fail(403, 'forbidden', 'importing needs admin or maintain permission on the repository');
    repoName = name;
    if (db.sandboxes.some((s) => s.repo.name === repoName)) fail(409, 'conflict', 'That repository is already a sandbox.');
  } else if (body.mode === 'create') {
    if (!db.me.user.is_instance_admin) fail(403, 'forbidden', 'only instance administrators can create projects');
    if (!/^[A-Za-z0-9._-]{1,100}$/.test(body.name || '')) fail(422, 'invalid', 'Invalid repository name.');
    repoName = body.name;
  } else {
    fail(422, 'invalid', 'mode must be import, create or playground');
  }
  db.nextId += 1;
  const sandbox = {
    id: `sb_${db.nextId}`, slug: repoName.toLowerCase(), name: repoName,
    repo: { owner: 'Quartio-Studio', name: repoName, url: `https://github.com/Quartio-Studio/${repoName}` },
    // #1749: the server makes a project's creator its admin on GitHub; `createGrant` (`invited`,
    // `refused`, `failed`) stands in for a grant that left them what the organization gives.
    access: body.mode === 'create' && db.createGrant ? 'write' : 'admin', default_branch: 'main',
    ...(body.mode === 'create' && db.createGrant ? { admin_grant: db.createGrant } : {}),
    // SPEC-338 VOF-004: added switched off when the person unchecked Vidoc.
    profile: { ...clone(PRESETS.standard), vidoc: body.vidoc !== false },
    // Like the server, a project added switched off is audited as its first change.
    vidocChanged: body.vidoc === false ? { by: db.me.user.login, at: new Date().toISOString() } : null,
    // An imported repository is onboarded; created projects start from a conforming template.
    // The real server starts a browser import's onboarding at once; the mock leaves it `pending`,
    // standing in for a repository added with `yulius onboard` (SPEC-051), so Start onboarding can
    // be tested. Like the server it has no task until onboarding starts (SPEC-097).
    onboarding: body.mode === 'import' ? 'pending' : 'not_needed',
    port_base: 20000 + db.sandboxes.length * 20, port_count: 20, counts: { running: 0, needs_attention: 0, queued: 0 },
  };
  db.sandboxes.push(sandbox);
  recount(db);
  resync(db);
  return json(201, sandbox);
});
route('GET', `/api/sandboxes/${ID}`, ({ db, p }) => shown(sandboxOf(db, p[0])));
// SPEC-359 VSB-001: the sandbox's Vidoc view. `vidoc_repo=off|bad` stands for studio's committed
// `.config/vidoc.toml` (`enabled = false`, or a value the scanner refuses).
route('GET', `/api/sandboxes/${ID}/vidoc`, async ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  db.vidocReads = (db.vidocReads || 0) + 1;
  if (sandbox.playground) fail(422, 'invalid', 'a playground runs no Vidoc scan: it has no switch to turn');
  const file = sandbox.slug === 'studio' ? db.vidoc.repo : null;
  const repository = file === 'off' ? 'off' : file === 'bad' ? 'unreadable' : 'on';
  const project = sandbox.profile.vidoc !== false;
  const instance = !db.vidoc.offAt;
  const view = {
    project, instance, key: Boolean(db.vidoc.key || db.vidoc.config), repository,
    repository_problem: repository === 'unreadable' ? '.config/vidoc.toml must set enabled = true or enabled = false (line 1)' : null,
    branch: sandbox.profile.integration_branch, scans: project && instance && repository !== 'off',
    can_change: sandbox.access === 'admin', changed_by: sandbox.vidocChanged ? sandbox.vidocChanged.by : null, changed_at: sandbox.vidocChanged ? sandbox.vidocChanged.at : null,
  };
  // `__yuliusMock.holdVidocReads = true`: each read waits until `releaseVidoc()`, answering what it
  // saw when it started (SPEC-359 review round 5).
  if (db.holdVidocReads) await new Promise((resolve) => db.vidocHolds.push(resolve));
  return view;
});
route('PATCH', `/api/sandboxes/${ID}`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'admin');
  // SPEC-338 VOF-001: the Vidoc switch is set on its own; a profile update keeps it.
  // The server writes both switches in one write: a refused protection switch changes neither.
  const setsProtection = body.protect_production !== undefined && body.protect_production !== null;
  if (setsProtection && sandbox.playground) fail(422, 'invalid', 'a playground has no GitHub production branch: it has no protection switch to turn');
  if (setsProtection && db.protectPatchFail) fail(500, 'internal', 'the store is busy');
  if (body.vidoc !== undefined && body.vidoc !== null) {
    if (sandbox.playground) fail(422, 'invalid', 'a playground runs no Vidoc scan: it has no switch to turn');
    if (db.vidoc.patchFail) fail(500, 'internal', 'the store is busy');
    if ((sandbox.profile.vidoc !== false) !== Boolean(body.vidoc)) sandbox.vidocChanged = { by: db.me.user.login, at: new Date().toISOString() };
    sandbox.profile = { ...sandbox.profile, vidoc: Boolean(body.vidoc) };
  }
  // SPEC-423 PPR-002: the production protection switch, set on its own like the Vidoc one; a
  // refused profile changes nothing.
  if (body.profile) validateProfile(body.profile);
  if (setsProtection) {
    sandbox.profile = { ...sandbox.profile, protect_production: Boolean(body.protect_production) };
  }
  if (body.profile) {
    const vidoc = sandbox.profile.vidoc !== false;
    const protectProduction = sandbox.profile.protect_production !== false;
    sandbox.profile = { ...relabel({ ...body.profile, environments: (body.profile.environments || []).map((e) => ({ ...e, command: e.command && e.command.trim() ? e.command : null })) }), vidoc, protect_production: protectProduction };
  }
  return shown(sandbox);
});
/**
 * The server's two kinds of onboarding (onboarding.rs): `mobile-app` already follows the format, so
 * its onboarding only sets up the environment; any other repository gets the whole preparation.
 */
const onboardingKind = (sandbox) => ONBOARDING_KINDS[sandbox.repo.name === 'mobile-app' ? 'environment' : 'prepare'];
/** `GET /api/sandboxes/{sid}/onboarding/plan` (SPEC-097): its task's plan, or the one it would get. */
route('GET', `/api/sandboxes/${ID}/onboarding/plan`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  const task = db.tasks.find((t) => t.sandbox_id === sandbox.id && t.origin === 'onboarding');
  return task
    ? { title: task.title, steps: task.stepsList.map((step) => step.title), task_number: task.number }
    : { ...clone(onboardingKind(sandbox)), task_number: null };
});
/**
 * The preparation task of a sandbox, created resting when it has none yet: like the server, it is
 * created when onboarding starts or a new task waits after it, never at import (SPEC-097).
 */
function preparationTask(db, sandbox) {
  const found = db.tasks.find((t) => t.sandbox_id === sandbox.id && t.origin === 'onboarding');
  if (found) return found;
  const number = Math.max(0, ...db.tasks.filter((t) => t.sandbox_id === sandbox.id).map((t) => t.number)) + 1;
  const id = `tsk_${sandbox.id.slice(3)}_${number}`;
  const kind = onboardingKind(sandbox);
  const task = {
    id, sandbox_id: sandbox.id, number, title: kind.title, harness: 'claude', status: 'closed', activity: null,
    branch: null, origin: 'onboarding', created_by: { login: db.me.user.login }, created_at: new Date().toISOString(), updated_at: new Date().toISOString(),
    archived: false, account_label: null,
    stepsList: kind.steps.map((title, i) => ({ id: `${id}-s${i + 1}`, ordinal: i + 1, title, status: 'pending', note: '', updated_by: null, updated_at: null })),
    model: 'claude-opus-4', effort: 'high', delivery: null, prompt: 'Adapt this repository to the Yulius documentation format.',
    // Created resting: it has not run, and its sandbox waits for Start onboarding (SPEC-153).
    neverRan: true, awaitsStart: true,
  };
  db.tasks.push(task);
  recount(db);
  return task;
}
/** Starts the tasks that waited for a sandbox's preparation (U-08): it is ready or skipped. */
function releaseWaiting(db, sandbox) {
  const preparation = db.tasks.find((t) => t.sandbox_id === sandbox.id && t.origin === 'onboarding');
  if (!preparation) return;
  for (const task of db.tasks.filter((t) => t.status === 'chained' && t.afterLink && t.afterLink.task_id === preparation.id)) {
    touch(db, task, { status: 'queued' });
    later(() => touch(db, task, { status: 'starting' }), 700);
    later(() => touch(db, task, { status: 'running', activity: 'working', account_label: 'Claude #1' }), 1800);
  }
}
route('POST', `/api/sandboxes/${ID}/onboarding/skip`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'admin');
  if (!['pending', 'preparing'].includes(sandbox.onboarding)) fail(409, 'conflict', 'nothing awaits preparation');
  sandbox.onboarding = 'skipped';
  // Its onboarding task, if it never ran, no longer waits for Start onboarding (SPEC-153).
  const preparation = db.tasks.find((t) => t.sandbox_id === sandbox.id && t.origin === 'onboarding');
  if (preparation) preparation.awaitsStart = false;
  releaseWaiting(db, sandbox);
  resync(db);
  return sandbox;
});
/** The onboarding task finished and the repository passes the format check: the sandbox is ready. */
function finishOnboarding(db, sandbox) {
  if (sandbox.onboarding !== 'preparing') return;
  const task = db.tasks.find((t) => t.sandbox_id === sandbox.id && t.origin === 'onboarding');
  if (task) {
    task.stepsList = task.stepsList.map((s) => ({ ...s, status: 'done', updated_by: `task #${task.number} (claude)`, updated_at: new Date().toISOString() }));
    touch(db, task, { status: 'closed', activity: null, account_label: null });
  }
  sandbox.onboarding = 'ready';
  releaseWaiting(db, sandbox);
  resync(db);
}
route('POST', `/api/sandboxes/${ID}/onboarding/approve`, async ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (sandbox.onboarding !== 'pending') fail(409, 'conflict', 'nothing awaits approval');
  needClaude(db);
  // In the server's order (`start_onboarding`): the task is created and its run started, and only
  // then is the sandbox `preparing`. A test can hold the start in between
  // (`__yuliusMock.holdApprove = promise`), while the task's events have already gone out.
  const task = preparationTask(db, sandbox);
  touch(db, task, { status: 'starting', branch: 'yulius/prepare-repository' });
  if (db.holdApprove) await db.holdApprove;
  // …and make the run's start fail then (`__yuliusMock.failApprove = true`), as `start_run` can.
  if (db.failApprove) fail(409, 'conflict', 'the onboarding task could not start');
  sandbox.onboarding = 'preparing';
  later(() => touch(db, task, { status: 'running', activity: 'working', account_label: 'Claude #1' }), 1200);
  // A test that sets `__yuliusMock.manualOnboarding` ends it itself (`finishOnboarding(slug)`).
  if (!db.manualOnboarding) later(() => finishOnboarding(db, sandbox), 9000);
  resync(db);
  return sandbox;
});
route('DELETE', `/api/sandboxes/${ID}`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'admin');
  db.sandboxes = db.sandboxes.filter((s) => s.id !== sandbox.id);
  // Removed with its files kept (`__yuliusMock.kept`, SPEC-276).
  (db.kept = db.kept || []).push(sandbox.slug);
  resync(db);
  return json(204);
});
// Purging a sandbox (SPEC-171, SPEC-276): removes it and deletes its files once nothing of it
// runs; the mock keeps the requests (`__yuliusMock.purges`), and `purgeWaitsFor` makes it wait.
route('POST', `/api/sandboxes/${ID}/purge`, ({ db, p }) => {
  // A removed sandbox with kept files: the superadmin deletes them (SPEC-276 RDA-012).
  const kept = (db.leftovers.items || []).find((i) => i.kind === 'removed-sandbox' && `removed-${i.sandbox}` === p[0]);
  if (kept) {
    if (!db.me.user.is_superadmin) fail(404, 'not_found', 'No such sandbox');
    db.leftovers.items = db.leftovers.items.filter((i) => i.sandbox !== kept.sandbox || !i.kind.startsWith('removed-'));
    (db.purges = db.purges || []).push(kept.sandbox);
    return { state: 'purged', waiting_for: [] };
  }
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'admin');
  db.sandboxes = db.sandboxes.filter((s) => s.id !== sandbox.id);
  (db.purges = db.purges || []).push(sandbox.slug);
  resync(db);
  const waiting = db.purgeWaitsFor || [];
  return { state: waiting.length ? 'waiting' : 'purged', waiting_for: waiting };
});

// A playground's guests (SPEC-410): its admins' expiring links (`__yuliusMock.guestInvites`, each with
// its `code` and `guests`), and joining through one, which signs the page in as that guest.
const MOCK_GUEST_CODE = 'c0ffee'.repeat(10) + 'c0de';
const GUEST_FENCE = 'a guest reaches only the playground they were let into';
const GUEST_PAGES = ['attachments', 'backlog', 'browser', 'ci', 'files', 'git', 'intake', 'notes', 'previews', 'sessions', 'shells', 'stages', 'tasks', 'workflows'];

/** The server's `guest_may_reach` (crates/yulius-server/src/auth.rs). */
function guestMayReach(method, path) {
  path = path.replace(/\/$/, '');
  if (['/api/me', '/api/me/notes', '/api/me/digest', '/api/me/notices', '/api/auth/logout', '/api/events', '/api/archived-tasks', '/api/previews/authorize'].includes(path)) return true;
  if (method === 'DELETE' && /^\/api\/me\/notices\/[^/]+$/.test(path)) return true;
  if (path === '/api/sandboxes') return method === 'GET';
  if (/^\/api\/(tasks|sessions|shells)\/.+/.test(path)) return true;
  const match = /^\/api\/sandboxes\/([^/]+)(?:\/([^/]+))?/.exec(path);
  return Boolean(match) && (!match[2] || GUEST_PAGES.includes(match[2]));
}

/** The playground `lab`, made by mkarp, that guest links open. */
function guestPlayground(db) {
  let lab = db.sandboxes.find((s) => s.slug === 'lab');
  if (!lab) {
    lab = {
      id: 'sb_lab', slug: 'lab', name: 'lab', playground: true, repo: { owner: '', name: 'lab', url: '' },
      access: 'admin', default_branch: 'main', profile: clone(PRESETS.standard), onboarding: 'not_needed',
      port_base: 20000 + db.sandboxes.length * 20, port_count: 20, counts: { running: 0, needs_attention: 0, queued: 0 },
    };
    db.sandboxes.push(lab);
  }
  return lab;
}

const liveInvite = (invite) => !invite.revoked && Date.parse(invite.expires_at) > Date.now();
const inviteView = (invite) => ({ id: invite.id, created_by: invite.created_by, created_at: invite.created_at, expires_at: invite.expires_at, guests: invite.guests.map((g) => ({ ...g })) });
const ended = () => fail(410, 'gone', 'this guest link has ended; ask whoever sent it for a new one');

/** The page signs in as `name`, a guest of `invite`'s playground, as the server's join answers. */
function becomeGuest(db, invite, name) {
  const lab = db.sandboxes.find((s) => s.id === invite.sandbox_id);
  invite.guests.push({ name, joined_at: new Date().toISOString() });
  db.signedIn = true;
  db.me = {
    ...db.me,
    user: { id: `usr_guest_${invite.guests.length}`, login: `${name} (guest)`, display_name: name, avatar_url: null, is_superadmin: false, is_instance_admin: false, github_linked: false, guest: { sandbox_id: lab.id, slug: lab.slug, expires_at: invite.expires_at } },
  };
  lab.access = 'write';
  db.sandboxes = [lab];
  db.tasks = db.tasks.filter((t) => t.sandbox_id === lab.id);
  return lab;
}

function playgroundAdmin(db, sid) {
  const sandbox = sandboxOf(db, sid);
  if (db.me.user.guest) fail(403, 'forbidden', 'a guest works on this playground\u2019s tasks; its settings are its admins\u2019');
  need(sandbox, 'admin');
  return sandbox;
}

route('GET', `/api/sandboxes/${ID}/guest-invites`, ({ db, p }) => {
  const sandbox = playgroundAdmin(db, p[0]);
  return { invites: db.guestInvites.filter((i) => i.sandbox_id === sandbox.id && liveInvite(i)).map(inviteView), max_live: 5, max_guests: 20 };
});
route('POST', `/api/sandboxes/${ID}/guest-invites`, ({ db, p, body }) => {
  const sandbox = playgroundAdmin(db, p[0]);
  if (!sandbox.playground) fail(409, 'conflict', 'only a playground takes guests; this project\u2019s access mirrors GitHub');
  const days = body.days === undefined ? 7 : body.days;
  if (![1, 7, 30].includes(days)) fail(422, 'invalid', 'a guest link lasts 1, 7 or 30 days');
  if (db.guestInvites.filter((i) => i.sandbox_id === sandbox.id && liveInvite(i)).length >= 5) fail(409, 'conflict', 'this playground already has 5 live guest links; revoke one first');
  db.nextId += 1;
  const code = Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) => b.toString(16).padStart(2, '0')).join('');
  const invite = { id: `inv_${db.nextId}`, sandbox_id: sandbox.id, code, created_by: db.me.user.login, created_at: new Date().toISOString(), expires_at: isoIn(days * DAY), guests: [] };
  db.guestInvites.push(invite);
  return json(201, { invite: inviteView(invite), url: `${ORIGIN}/join?code=${code}` });
});
route('DELETE', `/api/sandboxes/${ID}/guest-invites/${ID}`, ({ db, p }) => {
  const sandbox = playgroundAdmin(db, p[0]);
  const invite = db.guestInvites.find((i) => i.id === p[1] && i.sandbox_id === sandbox.id && liveInvite(i));
  if (!invite) fail(404, 'not_found', 'not found');
  invite.revoked = true;
  return json(204);
});
route('GET', `/api/guest-invites/${ID}`, ({ db, p }) => {
  const invite = db.guestInvites.find((i) => i.code === p[0] && liveInvite(i));
  const sandbox = invite && db.sandboxes.find((s) => s.id === invite.sandbox_id && s.playground);
  if (!sandbox) ended();
  return { playground: sandbox.slug, invited_by: invite.created_by, expires_at: invite.expires_at };
});
route('POST', `/api/guest-invites/${ID}/join`, ({ db, p, body }) => {
  const invite = db.guestInvites.find((i) => i.code === p[0] && liveInvite(i));
  if (!invite || !db.sandboxes.some((s) => s.id === invite.sandbox_id && s.playground)) ended();
  const name = String(body.name || '').trim();
  if (!name) fail(422, 'invalid', 'type your name to join');
  if ([...name].length > 60) fail(422, 'invalid', 'a name has at most 60 characters');
  if (invite.guests.length >= 20) fail(409, 'conflict', 'this link already let in 20 guests; ask for a new one');
  const lab = becomeGuest(db, invite, name);
  return json(201, { ...db.me, slug: lab.slug });
});

// Moving a playground to GitHub (SPEC-176): the mock keeps the moves (`__yuliusMock.moves`), and
// `moveRefusal` makes the server refuse with that sentence.
route('POST', `/api/sandboxes/${ID}/move-to-github`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'admin');
  if (!sandbox.playground) fail(409, 'conflict', 'only a playground moves to GitHub');
  if (!db.me.instance.github_configured) fail(409, 'conflict', 'connect this instance to GitHub first');
  const name = String((body && body.name) || '');
  if (!/^[A-Za-z0-9._-]{1,100}$/.test(name)) fail(422, 'invalid', `${name} is not a GitHub repository name`);
  if (db.moveRefusal) fail(409, 'conflict', db.moveRefusal);
  const owner = db.me.instance.owner_login;
  sandbox.playground = false;
  // The view names a GitHub sandbox by its repository; its slug stays.
  sandbox.name = name;
  sandbox.repo = { owner, name, url: `https://github.com/${owner}/${name}` };
  (db.moves = db.moves || []).push({ slug: sandbox.slug, name });
  resync(db);
  return sandbox;
});

// Live previews (ADR-14, "Open live in a new window"): the mock has no preview proxy, so a
// live page is a small data: page.
const MOCK_PREVIEW = ['<!doctype html><html lang="en"><title>Mock app</title><body><h1>Mock app on port ', '</h1><p>On a real server this tab shows the dev server live, running in your browser.</p></body></html>'];
route('GET', `/api/sandboxes/${ID}/previews`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  const first = sandbox.port_base || 20000;
  return {
    enabled: true,
    origin_template: `data:text/html;charset=utf-8,${encodeURIComponent(MOCK_PREVIEW[0])}{port}${encodeURIComponent(MOCK_PREVIEW[1])}`,
    first_port: first,
    last_port: first + (sandbox.port_count || 20) - 1,
    listening: [first + 3],
    excluded: [],
  };
});
route('GET', `/api/sandboxes/${ID}/tasks`, ({ db, p, query }) => {
  sandboxOf(db, p[0]);
  const archived = query.get('archived') === 'true';
  return db.tasks.filter((t) => t.sandbox_id === p[0] && t.archived === archived).map(summary);
});

export { becomeGuest, finishOnboarding, GUEST_FENCE, guestMayReach, guestPlayground, MOCK_GUEST_CODE, preparationTask };
