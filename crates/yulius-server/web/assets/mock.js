// Mock backend for ?mock=1: an in-memory implementation of docs/api.md with fake
// WebSockets (events, task/shell/login terminals, sandbox browser). It lets the UI be
// exercised without `yulius serve` and documents the real response shapes (the routes
// here are checked against the server router by crates/yulius/tests/ui_contract.rs).
// Everything here is synthetic data. This entry holds the fetch dispatch and the transport; the
// seed, the routes by area and the fake terminals are in mock/.
//
// Like the real server it sends `resync` (not `sandbox.updated`) after sandbox changes,
// answers 404 for the GitHub App admin endpoints that the server does not route yet, and
// keeps unknown usage `null`.
//
// URL options (with ?mock=1): setup=1 (setup required), signedout=1 (start signed out),
// role=member|admin|superadmin (default superadmin), contained=0 (not isolated), github=0,
// recovery=1 (setup issues a recovery code), update=1|fail (an update is on offer | its install rolls back), helper=0 (no update helper),
// jev=config (a Jev key file is configured), vidoc=config (a Vidoc key file), vidoc_repo=off|bad (studio's .config/vidoc.toml), vidoc_patch_fail=1 (a sandbox's Vidoc switch is refused), protect_patch_fail=1 (a sandbox's production protection switch is refused), fail=<path> (GETs of that path answer 500),
// vault=unlocked (two-factor is on and the code was just entered),
// browser=locked (the sandbox browser refuses clicks and keys: the host's browser policy is missing),
// failpost=<path> (POSTs of that path answer 500), holdpost=<path> (POSTs, PATCHes and PUTs of that path wait for
// `__yuliusMock.release()`, as hold= does for GETs; `heldWaiting` counts those waiting), claude_hold_read=1 (the Claude Code
// card's reads are answered late, once `__yuliusMock.claude.releaseRead()` is called), as=<login> (signed in as another member, a
// teammate in a second window: mock pages of one origin relay presence to each other, SPEC-127).
// guestlink=1|dead (signed out, holding a live or an ended guest link to the playground `lab`, SPEC-410;
// guestlink=mine: signed in as its maker),
// guest=1 (signed in as Carol, a guest of the playground `lab`: the server's guest fence applies),
// labtask=1 (with guest=1: the maker's stopped task in `lab`, SPEC-490),
// controlask=1 (anna-q's request for control of studio #12 waits, SPEC-490).
// move=nohelper|key|planfail|fail|rollback|redirect|arrived|cli|lost|unanswered|refused (the move to another host, SPEC-470:
// no move helper | the first plan ends with the key line to add | the plan finds a problem | the move fails while
// preparing | it freezes and the old instance answers again | after it this address redirects | the instance arrived
// here by a move | a move run on the host is recorded | a move whose helper stopped reporting | the helper never
// takes a request | the helper refuses it),
// movepoll=<ms> (how often the card reads a move in flight; 3 s without it).

import { delay, json, MOCK_GONE, MockError, ORIGIN, R } from './mock/base.js';
import { seed } from './mock/seed.js';
import { announcePulls, CONNECTIONS_KEY, emit, manualClock, ownerOf, recount, resync, touch } from './mock/helpers.js';
import './mock/routes/auth.js';
import { finishOnboarding, GUEST_FENCE, guestMayReach, preparationTask } from './mock/routes/sandboxes.js';
import './mock/routes/tasks.js';
import './mock/routes/git.js';
import './mock/routes/ci.js';
import './mock/routes/cd.js';
import { repoTree } from './mock/routes/automations.js';
import { liveKey, liveWhole } from './mock/routes/editor.js';
import './mock/routes/watches.js';
import { audit, PRODUCTION_SECRET, vaultOf } from './mock/routes/secrets.js';
import { commandsOf } from './mock/routes/commands.js';
import './mock/routes/shells.js';
import { notesOf, putNote } from './mock/routes/notes.js';
import { addBacklog } from './mock/routes/backlog.js';
import { withBilling } from './mock/routes/admin.js';
import './mock/routes/stages.js';
import './mock/routes/update.js';
import './mock/routes/host.js';
import { MOVE_API } from './mock/routes/move.js';
import { mockDigest } from './mock/routes/notify.js';
import './mock/routes/capacity.js';
import { sessionDocs } from './mock/routes/sessions.js';
import { BrowserSession, MockSocket, ShellSession, startLogin, TermSession } from './mock/terminals.js';

// ------------------------------------------------------------------ fetch

const PUBLIC = ['/api/setup/status', '/api/setup', '/api/auth/password', '/api/auth/mock-github', '/api/auth/recovery', '/api/auth/recover'];
// A guest link is its own credential (SPEC-410).
const isPublic = (path) => PUBLIC.includes(path) || /^\/api\/guest-invites\//.test(path);

// `unanswered`: the page's requests not answered yet, so a test reads what they did once they settled.
async function handleFetch(db, url, init = {}) {
  db.unanswered = (db.unanswered || 0) + 1;
  try { return await handleFetchCounted(db, url, init); } finally { db.unanswered -= 1; }
}

async function handleFetchCounted(db, url, init) {
  // Counted as the page asks, before the simulated latency (SPEC-108 tests); `asked` counts every
  // GET by path (SPEC-197).
  if ((init.method || 'GET') === 'GET') {
    const asked = new URL(url, ORIGIN).pathname;
    db.asked = db.asked || {};
    db.asked[asked] = (db.asked[asked] || 0) + 1;
  } else {
    // `sent` counts the other requests by method and path (SPEC-209: nothing sent while settling).
    const sent = `${init.method} ${new URL(url, ORIGIN).pathname}`;
    db.sent = db.sent || {};
    db.sent[sent] = (db.sent[sent] || 0) + 1;
  }
  if ((init.method || 'GET') === 'GET' && /^\/api\/sandboxes\/[^/]+\/git$/.test(new URL(url, ORIGIN).pathname)) db.gitRequests += 1;
  // The Editor's file reads, as asked, and whether a save of a file was on its way (SPEC-181).
  const fileContent = /^\/api\/sandboxes\/[^/]+\/files\/content$/.test(new URL(url, ORIGIN).pathname);
  if (fileContent && (init.method || 'GET') === 'GET') {
    const asked = new URL(url, ORIGIN).searchParams;
    (db.fileReads = db.fileReads || []).push({ path: asked.get('path'), known: asked.get('known'), whileSaving: (db.savesOnTheirWay || 0) > 0 });
    // `holdReads = []`: each read waits there, as on a slow connection, until the test calls its
    // resolver (in the order asked), so the test says which answer comes first (#571).
    if (db.holdReads) await new Promise((resolve) => db.holdReads.push(resolve));
  }
  if (fileContent && init.method === 'PUT') {
    db.saveRequests = (db.saveRequests || 0) + 1;
    db.savesOnTheirWay = (db.savesOnTheirWay || 0) + 1;
    try { return await handleFetchAfterLatency(db, url, init); } finally { db.savesOnTheirWay -= 1; }
  }
  return handleFetchAfterLatency(db, url, init);
}

async function handleFetchAfterLatency(db, url, init) {
  await delay(50 + Math.random() * 150);
  if (db.offline) {
    // A frozen instance answers nothing; once the old address redirects (SPEC-470 MVB-036), a
    // request that does not follow redirects sees an opaque one.
    const m = db.migration;
    if (m.frozen && new URL(url, ORIGIN).pathname === MOVE_API) m.missed += 1;
    if (init.redirect === 'manual' && m.frozen) {
      // Without a proxy in front, a frozen instance takes the connection and never answers
      // (`probeHangs`): the request ends only when the page gives it up.
      if (m.probeHangs && !m.redirects) return new Promise(() => {});
      // The old host's proxy still answers: with its redirect once the move ended there, else
      // that its upstream (the frozen instance) does not answer.
      return m.redirects ? { type: 'opaqueredirect', status: 0, ok: false, text: async () => '' } : json(502, {});
    }
    throw new TypeError('Failed to fetch'); // simulated outage (__yuliusMock.goOffline())
  }
  const u = new URL(url, ORIGIN);
  const method = (init.method || 'GET').toUpperCase();
  let body = {};
  if (init.body instanceof Blob) {
    // An upload (EDT-006, UI-048): the raw file; small ones are kept as text.
    const blob = init.body;
    body = { blob, size: blob.size, type: blob.type, text: blob.size <= 2 * 1024 * 1024 ? await blob.text() : '' };
  } else if (init.body) {
    try { body = JSON.parse(init.body); } catch { return json(422, { error: { code: 'invalid', message: 'Malformed JSON' } }); }
  }
  // `hold=<path>` keeps GET requests of that path waiting, to look at a view while it loads (SPEC-092).
  // `heldWaiting`: the requests waiting at the hold now, so a test releases them once they are there.
  if (db.held && ((method === 'GET' && u.pathname === db.holdPath) || (['POST', 'PATCH', 'PUT'].includes(method) && u.pathname === db.holdPostPath))) {
    db.heldWaiting = (db.heldWaiting || 0) + 1;
    try { await db.held; } finally { db.heldWaiting -= 1; }
  }
  if (!isPublic(u.pathname) && !db.signedIn) return json(401, { error: { code: 'unauthenticated', message: 'Sign in first.' } });
  // The server's guest fence (SPEC-410 GST-004): a guest reaches only their playground's routes.
  // `guestRefusals` lists what was refused, so a test sees a guest's page ask for nothing fenced.
  if (!isPublic(u.pathname) && db.me.user.guest && !guestMayReach(method, u.pathname)) {
    (db.guestRefusals = db.guestRefusals || []).push(`${method} ${u.pathname}`);
    return json(403, { error: { code: 'forbidden', message: GUEST_FENCE } });
  }
  if (db.failPath && method === 'GET' && u.pathname === db.failPath) {
    db.failedReads += 1;
    return json(500, { error: { code: 'internal', message: 'The mock server failed on purpose' } });
  }
  // Tests count archive requests (`__yuliusMock.archiveRequests`), also those failed on purpose.
  if (method === 'POST' && /^\/api\/tasks\/[^/]+\/archive$/.test(u.pathname)) db.archiveRequests = (db.archiveRequests || 0) + 1;
  if (db.failPostPath && method === 'POST' && u.pathname === db.failPostPath) {
    db.failedPosts += 1;
    return json(500, { error: { code: 'internal', message: 'The mock server failed on purpose' } });
  }
  const headers = init.headers || {};
  // Like the server, a stale token has its own code (SPEC-337 CSR-001). A test changes the token
  // under an open page (`__yuliusMock.me.csrf_token`), as another tab's sign-in does, or makes every
  // token wrong (`refuseCsrf`); `csrfRefusals` counts the refusals.
  if (method !== 'GET' && !isPublic(u.pathname) && (db.refuseCsrf || headers['X-Yulius-CSRF'] !== db.me.csrf_token)) {
    db.csrfRefusals = (db.csrfRefusals || 0) + 1;
    return json(403, { error: { code: 'csrf_invalid', message: 'missing or invalid CSRF token' } });
  }
  for (const [m, re, handler] of R) {
    if (m !== method) continue;
    const match = u.pathname.match(re);
    if (!match) continue;
    try {
      // A handler may be async (one that takes a while, like Jev or Claude on the server).
      const result = await handler({ db, p: match.slice(1).map(decodeURIComponent), body, query: u.searchParams });
      return result instanceof Response ? result : json(200, result);
    } catch (error) {
      if (error instanceof MockError) return json(error.status, { error: { code: error.code, message: error.message } });
      console.error(error);
      return json(500, { error: { code: 'internal', message: String(error) } });
    }
  }
  return json(404, { error: { code: 'not_found', message: `No mock route for ${method} ${u.pathname}` } });
}

function openSocket(db, path) {
  const ws = new MockSocket(path);
  if (db.offline) {
    // Simulated outage: the connection never opens and fails as an unreachable server's would.
    ws.readyState = 3;
    setTimeout(() => { if (ws.onerror) ws.onerror({}); if (ws.onclose) ws.onclose({ code: 1006, reason: '', wasClean: false }); }, 30);
    return ws;
  }
  const fatal = (code, message, closeCode = 1008) => {
    ws.server = { open: () => { ws.push(JSON.stringify({ type: 'error', code, message })); ws.serverClose(closeCode, code); } };
  };
  if (!db.signedIn) { fatal('unauthenticated', 'Sign in first.'); return ws; }
  let m;
  // Terminal sockets may carry the viewer's size (`?cols=&rows=`), applied on hello here.
  const route_ = path.split('?')[0];
  if (route_ === '/api/events') {
    // Like the server, the stream beats every heartbeat (`heartbeat=<ms>`, SPEC-191 LIV-001).
    ws.server = {
      open: () => {
        db.eventSockets.add(ws);
        ws.beat = setInterval(() => { db.heartbeats += 1; ws.push(JSON.stringify({ type: 'heartbeat' })); }, db.heartbeatMs);
      },
      closed: () => { db.eventSockets.delete(ws); clearInterval(ws.beat); },
    };
    startAmbient(db);
  } else if ((m = route_.match(/^\/api\/tasks\/([^/]+)\/terminal$/))) {
    const task = db.tasks.find((t) => t.id === decodeURIComponent(m[1]));
    if (!task) { fatal('not_found', 'No such task.'); return ws; }
    let session = db.sessions.get(task.id);
    if (!session) { session = new TermSession(db, task); db.sessions.set(task.id, session); }
    ws.server = session;
  } else if ((m = route_.match(/^\/api\/shells\/([^/]+)\/terminal$/))) {
    const shell = db.shells.get(decodeURIComponent(m[1]));
    if (!shell) { fatal('not_found', 'not found'); return ws; }
    // One session per terminal: a reload or a second tab reattaches to the same screen.
    if (!shell.session) {
      const slug = (db.sandboxes.find((s) => s.id === shell.sandbox_id) || { slug: 'sandbox' }).slug;
      shell.session = new ShellSession(db, shell, slug);
    }
    ws.server = shell.session;
  } else if ((m = route_.match(/^\/api\/admin\/accounts\/login\/([^/]+)\/terminal$/))) {
    const session = db.logins.get(decodeURIComponent(m[1]));
    if (!session) { fatal('not_found', 'this sign-in has ended or expired', 4003); return ws; }
    ws.server = session;
  } else if ((m = route_.match(/^\/api\/sandboxes\/([^/]+)\/browser$/))) {
    const sandbox = db.sandboxes.find((s) => s.id === decodeURIComponent(m[1]));
    if (!sandbox) { fatal('not_found', 'No such sandbox.'); return ws; }
    let session = db.browsers.get(sandbox.id);
    if (!session) { session = new BrowserSession(db, sandbox); db.browsers.set(sandbox.id, session); }
    ws.server = session;
  } else {
    fatal('not_found', `No mock socket for ${path}`);
  }
  return ws;
}

/**
 * Ambient activity so live updates are visible: one bounded timer for the whole mock. The browser
 * request about 5 s after the start is awaited by task-done.e2e.ts ("…its pull request is read
 * late"): keep its delay well under 15 s and its reason, or change that test with it.
 * `browserask=0` leaves it out: its toast stays while pointed at and can cover the tool panel's
 * top, which tests that point there would hit on a slow machine (#349). `ambient=0` leaves all of
 * it out: the request (#10 into "Needs you") and the task changes regroup the sidebar's rows under
 * a resting pointer, which a test that hovers a row would race on a slow machine (#515).
 */
function startAmbient(db) {
  if (db.ambient || db.noAmbient) return;
  db.ambient = true;
  let tick = 0;
  setTimeout(() => db.askBrowserSignIn(), 5000);
  setInterval(() => {
    if (db.eventSockets.size === 0) return;
    tick += 1;
    // A task a supertask holds does not start (`tasks=graph`).
    const queued = db.tasks.find((t) => t.status === 'queued' && t.sandbox_id === 'sb_studio' && !t.archived && t.number === 8 && !(t.heldBy && t.heldBy.length));
    if (tick === 3 && queued) touch(db, queued, { status: 'starting' });
    if (tick === 5 && queued) touch(db, queued, { status: 'running', activity: 'working', account_label: 'Claude #1' });
    const switching = db.tasks.find((t) => t.id === 'tsk_studio_9');
    if (tick === 4 && switching && switching.status === 'switching') {
      touch(db, switching, { status: 'running', activity: 'waiting', account_label: 'Claude #4' });
      const session = db.sessions.get(switching.id);
      if (session) session.notice('↻ switched from Claude #2 to Claude #4 (account exhausted)');
    }
    const working = db.tasks.find((t) => t.id === 'tsk_studio_12');
    if (working && tick % 4 === 0 && working.status === 'running') touch(db, working);
  }, 4000);
}

/** Create the mock transport used when the page URL has ?mock=1. */
export function createMockTransport(params) {
  const db = seed(params);
  window.__yuliusMock = db; // debugging aid in the browser console (mock mode only)
  db.backlogTeammate = (sandboxId, text) => addBacklog(db, sandboxId, text, 'bob');
  // A notice posted as the server does (SPEC-624): newest wins per project and key.
  db.postNotice = (notice) => {
    const full = { sandbox_id: null, category: 'needs_you', tone: 'info', detail: null, link: null, decision: false, personal: false, created_at: new Date(Date.now()).toISOString(), expires_at: null, ...notice };
    db.notices.list = db.notices.list.filter((n) => !(n.key === full.key && n.sandbox_id === full.sandbox_id && n.personal === full.personal));
    db.notices.list.push(full);
    emit(db, { type: 'notice.posted', notice: full });
  };
  db.removeNotice = (id) => {
    const notice = db.notices.list.find((n) => n.id === id);
    db.notices.list = db.notices.list.filter((n) => n.id !== id);
    if (notice) emit(db, { type: 'notice.removed', id, sandbox_id: notice.sandbox_id, key: notice.key });
  };
  db.sendDigest = (id = `dg_mock_${Date.now()}`) => {
    db.digest.latest = mockDigest(id);
    emit(db, { type: 'digest.ready', digest: db.digest.latest });
  };
  // The Editor's shared text (SPEC-411): a window this one opened shares its hub and files.
  let opener = null;
  try { opener = window.opener && window.opener.__yuliusMock && window.opener.__yuliusMock.live ? window.opener.__yuliusMock : null; } catch { opener = null; }
  if (opener) {
    opener.repoTrees = opener.repoTrees || {};
    db.repoTrees = opener.repoTrees;
    db.live = opener.live;
  } else {
    db.live = { docs: new Map(), sinks: new Set(), next: 0, joins: [], edits: [], saves: [], saveAsks: [], diskAsks: [], held: [], heldJoins: [], holdJoins: false, holdEdits: false, heldSaves: [], holdSaves: false };
  }
  // `liveMuted = true`: this window's stream loses the shared text's events (a lost connection).
  const liveSink = (event) => { if (!db.liveMuted) emit(db, event); };
  db.live.sinks.add(liveSink);
  window.addEventListener('pagehide', () => db.live.sinks.delete(liveSink));
  db.liveDoc = (path, root = 'sandbox') => { const doc = db.live.docs.get(liveKey('sb_studio', root, path)); return doc ? { ...liveWhole(doc), text: doc.text } : null; };
  db.dropLive = () => db.live.docs.clear();
  db.releaseEdits = () => { db.live.holdEdits = false; for (const resolve of db.live.held.splice(0)) resolve(); };
  db.releaseJoins = () => { db.live.holdJoins = false; for (const resolve of db.live.heldJoins.splice(0)) resolve(); };
  db.releaseSaves = () => { db.live.holdSaves = false; for (const resolve of db.live.heldSaves.splice(0)) resolve(); };
  // Tests change a task as the server would announce it (`touchTask('sb_studio', 12, {…})`).
  // The GitHub App was created in the other tab (SPEC-283): the connection now reads configured.
  db.finishGithubApp = () => { db.me.instance.github_configured = true; };
  // An attached file removed from the server after the page listed it (`removePromptFile(path)`).
  db.removePromptFile = (path) => { MOCK_GONE.add(path); };
  db.finishOnboarding = (slug) => finishOnboarding(db, db.sandboxes.find((s) => s.slug === slug));
  // Someone else presses Start onboarding (another person or tab): the approval, without its hold.
  db.startOnboarding = (slug) => {
    const sandbox = db.sandboxes.find((s) => s.slug === slug);
    touch(db, preparationTask(db, sandbox), { status: 'starting', branch: 'yulius/prepare-repository' });
    sandbox.onboarding = 'preparing';
    resync(db);
  };
  // A request from outside this page (the API, an agent's tool, an automation), as another client
  // sends it; the page hears of it as of any change the server makes (`request('POST', path, body)`).
  db.request = async (method, path, body = null) => {
    const response = await handleFetch(db, path, { method, body: body ? JSON.stringify(body) : undefined, headers: { 'X-Yulius-CSRF': db.me.csrf_token } });
    resync(db);
    return response.status;
  };
  // The session of a task writes more (SPEC-179): `appendTranscript('sb_studio', 12, [{ role,
  // text } | { role, blocks }])`, numbered on from its last line; a task without one gets one.
  db.appendTranscript = (sandboxId, number, items) => {
    const task = db.tasks.find((t) => t.sandbox_id === sandboxId && t.number === number);
    const docs = sessionDocs(db);
    let doc = docs.find((d) => d.kind === 'task' && d.task_id === task.id);
    if (!doc) {
      doc = { id: `ses_task_${number}`, sandbox_id: sandboxId, kind: 'task', task_id: task.id, harness: task.harness, session_id: `live-${number}`, title: task.title, author: task.created_by, git_branch: task.branch, started_at: new Date().toISOString(), ended_at: null, imported_at: null, bytes: 0, redactions: 0, continued_in: null, transcript: [] };
      docs.push(doc);
    }
    let line = doc.transcript.length ? doc.transcript[doc.transcript.length - 1].line + 1 : 0;
    for (const item of items) {
      const blocks = item.blocks || [{ type: 'text', text: item.text, truncated: false }];
      doc.transcript.push({ line, role: item.role, at: item.at || (item.role === 'user' ? new Date().toISOString() : null), sidechain: false, blocks });
      line += 1;
    }
  };
  // The task's session is another one now (a continue started it): its own lines from 0.
  db.newTranscriptSession = (sandboxId, number, sessionId, items) => {
    const task = db.tasks.find((t) => t.sandbox_id === sandboxId && t.number === number);
    const doc = sessionDocs(db).find((d) => d.kind === 'task' && d.task_id === task.id);
    doc.session_id = sessionId;
    doc.transcript = [];
    db.appendTranscript(sandboxId, number, items);
  };
  // The person who handed a task to the viewer takes it back (SPEC-490 OWN-010): the task changes
  // and the server tells the viewer, as `App::take_back_task_control` does.
  db.takeBack = (sandboxId, number, by) => {
    const task = db.tasks.find((t) => t.sandbox_id === sandboxId && t.number === number);
    touch(db, task, { owner: { login: by }, controlRequest: null, controlFrom: null });
    emit(db, { type: 'task.control_taken_back', task_id: task.id, sandbox_id: sandboxId, number, title: task.title, by });
  };
  // Someone takes control of the viewer's task without asking (SPEC-510 TKC-002): the task changes
  // and the server tells the viewer, as `App::take_task_control` does.
  db.takeControl = (sandboxId, number, by) => {
    const task = db.tasks.find((t) => t.sandbox_id === sandboxId && t.number === number);
    const from = ownerOf(task).login;
    touch(db, task, { owner: { login: by }, controlRequest: null, controlFrom: { login: from }, ownerAsksFirst: false });
    emit(db, { type: 'task.control_taken', task_id: task.id, sandbox_id: sandboxId, number, title: task.title, by });
  };
  db.touchTask = (sandboxId, number, changes) => touch(db, db.tasks.find((t) => t.sandbox_id === sandboxId && t.number === number), changes);
  // An administrator connects a Claude account elsewhere (another tab, SPEC-246): it is signed in.
  // A Codex account signed in elsewhere (`connectCodex()`, SPEC-503).
  db.connectCodex = () => {
    db.nextId += 1;
    const account = { id: `acc_${db.nextId}`, provider: 'openai', label: 'Codex', email: null, status: 'ok', usage: { primary: null, secondary: null, observed_at: null }, last_error: null, in_use_by: 0 };
    db.accounts.push(account);
    emit(db, { type: 'account.updated', account: withBilling(account) });
  };
  if (params.get('codex') === '1') db.connectCodex();
  // An Antigravity account signed in elsewhere (`connectAntigravity()`, SPEC-505).
  db.connectAntigravity = () => {
    db.nextId += 1;
    const account = {
      id: `acc_${db.nextId}`, provider: 'google', label: 'Antigravity', email: null, status: 'ok',
      usage: { primary: null, secondary: null, observed_at: null }, last_error: null, in_use_by: 0,
    };
    db.accounts.push(account);
    emit(db, { type: 'account.updated', account: withBilling(account) });
  };
  db.connectClaude = () => {
    db.nextId += 1;
    const account = { id: `acc_${db.nextId}`, provider: 'anthropic', label: 'Claude', email: 'signed-in@example.com', status: 'ok', usage: { primary: null, secondary: null, observed_at: null }, last_error: null, in_use_by: 0 };
    db.accounts.push(account);
    emit(db, { type: 'account.updated', account: withBilling(account) });
  };
  // A pull request changed on the server (`changePull('sb_studio', 520, { state: 'merged' })`):
  // announced like the server does, unless `announce` is false (a change Yulius did not see).
  db.changePull = (sandboxId, number, changes, announce = true) => {
    const task = db.tasks.find((t) => t.sandbox_id === sandboxId && t.delivery && t.delivery.pr && t.delivery.pr.number === number);
    Object.assign(task.delivery.pr, changes);
    if (changes.state === 'merged') task.delivery.stage = 'merged_integration';
    recount(db);
    if (announce) announcePulls(db, sandboxId);
  };
  db.announcePulls = (sandboxId) => announcePulls(db, sandboxId);
  // An agent asks for hosts of an agent secret (`secret_request_hosts`, SPEC-121): announced as
  // the server does (SPEC-209), unless `announce` is false (a change the page missed).
  db.askHosts = (name, hosts, by, announce = true) => {
    const secret = vaultOf(db).agent.find((s) => s.name === name);
    if (secret.cd_prod) throw new Error(PRODUCTION_SECRET); // refused, as by the server
    secret.requested_hosts = [...new Set([...secret.requested_hosts, ...hosts])];
    secret.requested_by = by;
    audit(db, 'vault.agent.request', secret.id, `${secret.name} → ${hosts.join(', ')}`);
    if (announce) db.announceSecrets(secret.sandbox);
  };
  // SPEC-440: an agent of `sandboxId` asks for a copy of a production secret (replacing one).
  db.askCopy = (name, sandboxId, request) => {
    const secret = vaultOf(db).agent.find((s) => s.name === name);
    if (!secret.cd_prod) throw new Error('not a production secret'); // refused, as by the server
    secret.copy_requests = { ...(secret.copy_requests || {}), [sandboxId]: request };
    audit(db, 'vault.agent.copy_request', secret.id, `${secret.name} → ${request.name} on ${request.hosts.join(', ')}`);
    db.announceSecrets(secret.sandbox);
  };
  db.announceSecrets = (sandboxId) => emit(db, { type: 'secrets.updated', sandbox_id: sandboxId });
  // SPEC-626: run `id` waits no more (its time ran out), as the server says.
  db.expireRun = (id) => {
    const run = db.commandRuns.find((r) => r.id === id);
    run.state = 'expired';
    run.ended_at = new Date().toISOString();
    emit(db, { type: 'commands.updated', sandbox_id: 'sb_studio' });
  };
  // SPEC-626: an agent of task `task` asks to run `deploy` with `line`, which waits for approval.
  db.askRun = (line, task) => {
    commandsOf(db);
    db.commandRuns.unshift({ id: `run_${db.commandRuns.length}`, sandbox: 'sb_studio', command: 'deploy', task_number: task, line, changes: true, state: 'waiting', reason: null, deadline: new Date(Date.now() + 600000).toISOString(), answered_by: null, exit_code: null, created_at: new Date().toISOString(), ended_at: null });
    emit(db, { type: 'commands.updated', sandbox_id: 'sb_studio' });
  };
  db.updateHolds = [];
  db.updateReads = () => db.updateHolds.length;
  db.updateReadsTaken = 0;
  // Releases the newest held update read.
  db.releaseUpdate = () => { const resolve = db.updateHolds.pop(); if (resolve) resolve(); };
  // The server says the update view changed (`update.updated`), as after a check.
  db.announceUpdate = () => emit(db, { type: 'update.updated', phase: null });
  // The data disk changes level (`disk.updated`, SPEC-276).
  db.setDisk = (level, used) => {
    db.disk = { level, used, total: db.disk.total };
    emit(db, { type: 'disk.updated', level, used, total: db.disk.total });
  };
  // Connection troubles begin or end (`connections.updated`, SPEC-361).
  // `announce: false` changes them without the event, as if it was lost; `resync()` then says so.
  db.setConnections = (troubles, announce = true) => {
    db.connections = { troubles };
    try { sessionStorage.setItem(CONNECTIONS_KEY, JSON.stringify(db.connections)); } catch { /* memory only */ }
    if (announce) emit(db, { type: 'connections.updated', sandbox_id: null });
  };
  db.resync = () => resync(db);
  db.gitHolds = [];
  db.gitReads = () => db.gitHolds.length;
  db.gitRequests = 0; // Git overview reads the page asked for
  // `pullclock=manual`: the store's pull request reads run on a clock only `advanceClock(ms)` moves.
  const pullClock = params.get('pullclock') === 'manual' ? manualClock(Date.now()) : undefined;
  db.advanceClock = (ms) => { if (!pullClock) throw new Error('advanceClock needs pullclock=manual'); pullClock.advance(ms); };
  // Releases the held Git overview reads, the newest first (an older read answering last).
  db.releaseGit = () => { for (const resolve of db.gitHolds.splice(0).reverse()) resolve(); };
  db.vidocHolds = [];
  db.releaseVidoc = () => { for (const resolve of db.vidocHolds.splice(0)) resolve(); };
  // Simulate an outage and its end: __yuliusMock.goOffline() / .goOnline().
  db.goOffline = () => {
    db.offline = true;
    for (const ws of [...db.eventSockets]) ws.serverClose(1006, '');
    for (const session of db.sessions.values()) for (const ws of [...(session.viewers || [])]) ws.serverClose(1006, '');
  };
  db.goOnline = () => { db.offline = false; };
  // Lets the held reads of the move go, the oldest first (SPEC-470).
  db.migration.releaseReads = () => { for (const resolve of db.migration.holds.splice(0)) resolve(); };
  // The event streams die without a close (a laptop asleep, a dropped proxy connection): nothing
  // more reaches them, heartbeats included; a new connection works (SPEC-191 LIV-002).
  db.silenceEvents = () => {
    for (const ws of [...db.eventSockets]) { db.eventSockets.delete(ws); clearInterval(ws.beat); }
  };
  db.heartbeatMs = params.has('heartbeat') ? Number(params.get('heartbeat')) : 20000;
  db.heartbeats = 0; // beats sent, so a test can silence the stream right after one
  // The sandbox browser's sign-in request that `startAmbient` sends 5 s after the start; a test
  // fires it at the moment it races (#978). Nothing under `browserask=0`; says whether it was sent.
  db.askBrowserSignIn = () => {
    // Like the server, events reach only viewers of the sandbox (none without GitHub).
    if (db.noBrowserAsk || !db.sandboxes.some((s) => s.id === 'sb_studio')) return false;
    emit(db, { type: 'browser.action_requested', sandbox_id: 'sb_studio', tab_id: 'tab-aws', reason: 'Sign in to AWS so task #10 can deploy', task_id: 'tsk_studio_10' });
    return true;
  };
  db.clearBrowserAction = (sandboxId, tabId, taskId = null) => {
    emit(db, { type: 'browser.action_cleared', sandbox_id: sandboxId, tab_id: tabId, task_id: taskId });
    return true;
  };
  // The bot receives `text` from the person's chat (SPEC-498): `/start <code>` with the shown code
  // links it, once. Says whether it linked.
  db.telegramStart = (text) => {
    const code = String(text).replace(/^\/start\s+/, '');
    if (!db.telegram.bot || !db.telegram.code || code !== db.telegram.code) return false;
    Object.assign(db.telegram, { code: null, linkedAt: new Date().toISOString() });
    return true;
  };
  // The person's Superagent in `source` asks to start a task in another sandbox (SPEC-335).
  db.askSuperagent = (source, { sandbox, prompt = null, title = null, options = {}, action = 'create', number = null, startsNow = null, replaces = false }) => {
    const target = db.sandboxes.find((s) => s.slug === sandbox);
    const task = number === null ? null : db.tasks.find((t) => t.sandbox_id === target.id && t.number === number);
    db.nextId += 1;
    const view = {
      id: `xr_${db.nextId}`, action, sandbox: { id: target.id, slug: target.slug, repository: `${target.repo.owner}/${target.repo.name}` },
      task: task ? { number: task.number, title: task.title, status: task.status } : null,
      // As the server says it: an update with no start option (or a supertask) starts the task now.
      starts_now: action === 'update' && (startsNow ?? !Object.keys(options).length),
      title, prompt, options, asked_at: new Date().toISOString(), revision: 0,
      ...(action === 'secret' ? { replaces } : {}),
    };
    db.superagentRequests = [...(db.superagentRequests || []), { source, view }];
    emit(db, { type: 'superagent.requests', sandbox_id: source });
    return view.id;
  };
  // The Superagent amended its request (SPEC-487 XRQ-003): new text, the next revision.
  db.amendSuperagentRequest = (source, id, prompt) => {
    const request = (db.superagentRequests || []).find((r) => r.view.id === id);
    request.view = { ...request.view, prompt, revision: request.view.revision + 1 };
    emit(db, { type: 'superagent.requests', sandbox_id: source });
  };
  // The Superagent withdrew its request (SPEC-487 XRQ-003): it goes.
  db.withdrawSuperagentRequest = (source, id) => {
    db.superagentRequests = (db.superagentRequests || []).filter((r) => r.view.id !== id);
    emit(db, { type: 'superagent.requests', sandbox_id: source });
  };
  // The Superagent's link to Yulius in `sid` was tested (SPEC-355).
  db.setCockpitLink = (sid, state, lostAt = null) => {
    db.cockpitLinks = { ...(db.cockpitLinks || {}), [sid]: { state, lost_at: lostAt } };
    emit(db, { type: 'superagent.link', sandbox_id: sid });
  };
  // The machine rebooted: every Cockpit's process is gone, its viewers lose the connection.
  db.rebootCockpits = () => {
    for (const shell of [...db.shells.values()]) {
      if (!shell.cockpit) continue;
      db.shells.delete(shell.id);
      for (const ws of [...((shell.session && shell.session.viewers) || [])]) ws.serverClose(1006, '');
    }
  };
  // A usage limit moved every Cockpit to another subscription (SPEC-074): each ends as `switched`
  // and a new one, resuming its conversation, is already running in its place.
  // `switchCockpits(true)`: the start on the other subscription failed, and the next start fails
  // once for lack of capacity.
  db.switchCockpits = (failed = false) => {
    for (const shell of [...db.shells.values()]) {
      if (!shell.cockpit) continue;
      db.nextId += 1;
      const next = { ...shell, id: `ck_${shell.sandbox_id}_${db.nextId}`, session: null, resumed: true };
      if (shell.session) shell.session.end(null, 'switched');
      db.shells.delete(shell.id);
      if (failed) db.cockpitFailsOnce = true;
      else db.shells.set(next.id, next);
    }
  };
  // A teammate's save of a notepad (`team` or `sandbox:<sid>`); `announce: false` holds back its
  // event, as if it were still on its way (SPEC-041).
  db.editNote = (scope, body, by = 'alice', options) => putNote(db, scope, body, by, options);
  db.notePresence = (event) => emit(db, { type: 'note.presence', sandbox_id: null, client: '', hello: false, seq: 0, ...event });
  db.releasePresence = () => { db.holdPresence = false; for (const resolve of (db.presenceHolds || []).splice(0)) resolve(); };
  db.filePresence = (event) => emit(db, { type: 'file.presence', sandbox_id: 'sb_studio', root: 'sandbox', client: '', hello: false, seq: 0, ...event });
  // The other mock windows of this origin are teammates on the same server (SPEC-127).
  db.presenceChannel = typeof BroadcastChannel === 'function' ? new BroadcastChannel('yulius-mock-presence') : null;
  if (db.presenceChannel) db.presenceChannel.onmessage = (message) => emit(db, message.data);
  // A file's text in the mock repository (`repoFile('sb_studio', 'long.md', text)`), before it is opened.
  db.repoFile = (sandboxId, path, text, root = 'sandbox') => { repoTree(db, sandboxId, root).files.set(path, text); };
  // Someone else deletes a file of the mock repository (#571).
  db.removeRepoFile = (sandboxId, path, root = 'sandbox') => { repoTree(db, sandboxId, root).files.delete(path); };
  // A file of the mock repository grows past the editor's limit: read without its text (#571).
  db.repoFileTooLarge = (sandboxId, path, root = 'sandbox') => { const tree = repoTree(db, sandboxId, root); (tree.tooLarge = tree.tooLarge || new Set()).add(path); };
  db.resyncNow = () => resync(db);
  // Another administrator signs a subscription in again: its running sign-in ends `cancelled`.
  db.startLogin = (accountId) => startLogin(db, accountId);
  // The server forgets the sign-ins of `accountId` (ended and expired, or a restart) and drops
  // their viewers, who reconnect to a terminal it no longer has.
  db.forgetLogins = (accountId) => {
    for (const [id, session] of db.logins) {
      if (session.accountId !== accountId) continue;
      db.logins.delete(id);
      if (session.ws) session.ws.serverClose(1001, 'going away');
    }
  };
  db.keepaliveRequests = [];
  // `noteloads=fail`: the notes cannot be loaded from the start (a server still restarting).
  db.failNoteLoads = params.get('noteloads') === 'fail';
  // `browserask=0`: no sign-in request from the sandbox browser 5 s after the start (startAmbient).
  db.noBrowserAsk = params.get('browserask') === '0';
  // `browser=locked`: the host's browser policy is not in force, so the sandbox browser refuses
  // viewers' clicks and keys (ADR-0318).
  db.browserLocked = params.get('browser') === 'locked';
  // `ambient=0`: no ambient activity at all (startAmbient): no task changes by themselves.
  db.noAmbient = params.get('ambient') === '0';
  // `sessionlimit=<n>`: the instance's session limit in the Status panel (default 8, SPEC-334).
  db.sessionLimit = params.has('sessionlimit') ? Number(params.get('sessionlimit')) : 8;
  // `sessionqueue=<n>`: that many more queued tasks in the Status panel's count (SPEC-334).
  db.sessionQueue = Number(params.get('sessionqueue')) || 0;
  notesOf(db);
  return {
    kind: 'mock',
    // How often the event stream beats (`heartbeat=<ms>`); the page's watchdog follows it.
    eventsHeartbeatMs: db.heartbeatMs,
    // `pullgap=<ms>`: the store's least time between announced pull request reads (SPEC-108).
    pullGapMs: params.has('pullgap') ? Number(params.get('pullgap')) : undefined,
    // `movepoll=<ms>`: how often the Move to another host card reads a move in flight (SPEC-470).
    movePollMs: params.has('movepoll') ? Number(params.get('movepoll')) : undefined,
    pullClock,
    // Like window.fetch, an aborted signal (a timeout, a view that went away) rejects the request.
    fetch: async (url, init = {}) => {
      if (init.keepalive) db.keepaliveRequests.push(url);
      const { signal } = init;
      signal?.throwIfAborted();
      const dispatch = () => handleFetch(db, url, init);
      // Exercise dispatch order before simulated latency, with the normal abort handler.
      const intercept = window.__yuliusTaskListReply;
      const work = intercept && String(url).includes('/tasks?archived=')
        ? Promise.resolve(intercept(url)).then(reply => { signal?.throwIfAborted(); return reply ?? dispatch(); })
        : dispatch();
      if (!signal) return work;
      return new Promise((resolve, reject) => {
        const abort = () => reject(new DOMException('The operation was aborted.', 'AbortError'));
        if (db.holdBrowserRestartReply && url.endsWith('/browser/restart')) db.expireRestart = abort;
        if (signal.aborted) { abort(); return; }
        signal.addEventListener('abort', abort, { once: true });
        work.then(resolve, reject);
      });
    },
    // Uploads report progress in a few steps, then answer like fetch (the real one uses XHR).
    upload: (url, init, onProgress) => new Promise((resolve, reject) => {
      const size = (init.body && init.body.size) || 0;
      let step = 0;
      const tick = () => {
        if (init.signal && init.signal.aborted) { reject(new DOMException('The operation was aborted.', 'AbortError')); return; }
        step += 1;
        onProgress(Math.round((size * step) / 4), size);
        if (step < 4) setTimeout(tick, 60);
        else handleFetch(db, url, init).then(resolve, reject);
      };
      setTimeout(tick, 30);
    }),
    // The browser's own download of a link (SPEC-325), as the real one: recorded in `downloads`
    // ([path, name]), then the file is read and saved from a blob link.
    download: (url, name) => {
      db.downloads = db.downloads || [];
      db.downloads.push([url, name]);
      handleFetch(db, url).then((response) => response.blob()).then((blob) => {
        const href = URL.createObjectURL(blob);
        const link = document.createElement('a');
        link.href = href;
        link.download = name;
        link.click();
        setTimeout(() => URL.revokeObjectURL(href), 1000);
      }).catch(() => {}); // offline: the browser's download would fail on its own
    },
    openSocket: (path) => openSocket(db, path),
  };
}
