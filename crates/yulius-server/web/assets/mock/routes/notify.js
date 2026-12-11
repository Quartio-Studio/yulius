// Telegram, digest and notice routes.

import { fail, ID, json, MIN, ORIGIN, route } from '../base.js';
import { isAdmin, need, ownerOf, sandboxOf, taskOf } from '../helpers.js';

// The personal Telegram channel (SPEC-498): the bot (instance administrators) and the person's chat.
function telegramBotView(db) {
  const t = db.telegram;
  const state = t.bot ? (t.starting ? 'starting' : 'polling') : 'off';
  return { configured: Boolean(t.bot), bot_username: t.bot, set_at: t.setAt, set_by: t.setBy, state, last_error: null, linked: t.linkedAt ? 1 : 0 };
}
function myTelegramView(db) {
  const t = db.telegram;
  const linked = Boolean(t.bot && t.linkedAt);
  return { available: Boolean(t.bot), bot_username: t.bot, linked, linked_at: linked ? t.linkedAt : null, choices: linked ? { ...t.choices } : { needs_you: true, done: false, failed: false, account: false, digest: true }, account_choice: isAdmin(db), intake: linked ? { ...(t.intake || { enabled: false, sandbox_id: null }) } : { enabled: false, sandbox_id: null } };
}
// The chat's intake (SPEC-512 TGI-001): refused without a link or, turned on, without a project.
route('PUT', '/api/me/telegram/intake', ({ db, body }) => {
  if (!db.telegram.linkedAt) fail(409, 'conflict', 'link a Telegram chat first');
  if (body.enabled && !body.sandbox_id) fail(422, 'invalid', 'choose the project a new message starts its task in');
  db.telegram.intake = { enabled: Boolean(body.enabled), sandbox_id: body.sandbox_id || null };
  return myTelegramView(db);
});
const instanceAdminOnly = (db) => { if (!isAdmin(db)) fail(403, 'forbidden', 'instance administrators only'); };
// A saved bot reads `starting` until the next read, as if Telegram's first poll answered then.
// A test can keep a read's answer back (`telegram.holdRead = promise`): it is read when asked and
// answered when the promise resolves, as a slow answer; `readsHeld` counts those kept back now,
// `lateAnswers` those answered after a hold.
route('GET', '/api/admin/telegram', async ({ db }) => {
  instanceAdminOnly(db);
  db.telegram.starting = false;
  const view = telegramBotView(db);
  const hold = db.telegram.holdRead;
  if (hold) {
    db.telegram.readsHeld = (db.telegram.readsHeld || 0) + 1;
    try { await hold; } finally { db.telegram.readsHeld -= 1; }
    db.telegram.lateAnswers = (db.telegram.lateAnswers || 0) + 1;
  }
  return view;
});
route('PUT', '/api/admin/telegram', ({ db, body }) => {
  instanceAdminOnly(db);
  const token = String(body.token || '').trim();
  if (!/^\d+:[A-Za-z0-9_-]+$/.test(token)) fail(422, 'invalid', 'this is not a Telegram bot token (it looks like 123456789:ABC…, from @BotFather)');
  if (token.includes('refused')) fail(422, 'invalid', 'Telegram refused this token. Copy it again from @BotFather.');
  Object.assign(db.telegram, { bot: 'yulius_mock_bot', setAt: new Date().toISOString(), setBy: db.me.user.login, starting: true });
  return telegramBotView(db);
});
route('DELETE', '/api/admin/telegram', ({ db }) => {
  instanceAdminOnly(db);
  Object.assign(db.telegram, { bot: null, setAt: null, setBy: null, linkedAt: null, code: null });
  return telegramBotView(db);
});
route('GET', '/api/me/telegram', ({ db }) => myTelegramView(db));
route('POST', '/api/me/telegram/link', ({ db }) => {
  if (!db.telegram.bot) fail(409, 'conflict', 'no Telegram bot is set up on this instance');
  db.telegram.code = 'k7mq2xw9tz4hb8np';
  return { code: db.telegram.code, link: `https://t.me/${db.telegram.bot}?start=${db.telegram.code}`, expires_at: new Date(Date.now() + 10 * MIN).toISOString() };
});
route('DELETE', '/api/me/telegram', ({ db }) => { db.telegram.linkedAt = null; return myTelegramView(db); });
route('PUT', '/api/me/telegram/choices', ({ db, body }) => {
  if (!db.telegram.linkedAt) fail(409, 'conflict', 'link a Telegram chat first');
  db.telegram.choices = { needs_you: Boolean(body.needs_you), done: Boolean(body.done), failed: Boolean(body.failed), account: Boolean(body.account) && isAdmin(db), digest: body.digest !== false };
  return myTelegramView(db);
});

// The end-of-day digest (SPEC-512 DIG-001, DIG-005), validated as the server does.
function mockDigest(id) {
  const item = (number, title, detail) => ({ project: 'quartio/studio', number, title, detail, link: `https://yulius.example/s/studio/t/${number}` });
  return {
    id,
    created_at: new Date().toISOString(),
    waiting: [item(12, 'Ruleset for main', 'Add a ruleset on main')],
    parked: [item(7, 'Fix the export', 'Waits for your turn. Last message: Please promote dev to main.')],
    working_count: 2,
    working: [item(3, 'Billing page', null), item(4, 'Search index', null)],
  };
}
route('GET', '/api/admin/digest', ({ db }) => { instanceAdminOnly(db); return db.digest.setting; });
route('PUT', '/api/admin/digest', ({ db, body }) => {
  instanceAdminOnly(db);
  const m = /^(\d{1,2}):(\d{2})$/.exec(String(body.at || '').trim());
  if (!m || Number(m[1]) > 23 || Number(m[2]) > 59) fail(422, 'invalid', 'the time is HH:MM, in UTC');
  const hours = body.park_idle_hours;
  if (hours !== null && hours !== undefined && !(Number.isInteger(hours) && hours >= 1 && hours <= 720)) fail(422, 'invalid', 'the idle threshold is 1 to 720 hours, or none');
  db.digest.setting = { enabled: Boolean(body.enabled), at: `${m[1].padStart(2, '0')}:${m[2]}`, park_idle_hours: hours ?? null };
  return db.digest.setting;
});
// Tasks hand work to another sandbox (SPEC-512 HOF-001..HOF-005). `handoff=1` starts task #12
// with one request of its agent waiting for its owner, and #11 handed off from studio #12.
function handoffsOf(db) {
  return db.handoffs;
}
function mockHandoffs(seeded, long) {
  const handoffs = { setting: { mode: seeded ? 'ask' : 'off', max_depth: 3, per_day: 20 }, accept: {}, byTask: {} };
  if (seeded) {
    handoffs.byTask.tsk_studio_12 = { from: null, handoffs: [{ id: 'ho_1', target_sandbox_id: 'sb_web', target_sandbox: 'quartio/web', title: 'Add the items endpoint', prompt: long ? Array.from({ length: 60 }, (_, i) => `Step ${i + 1}: add part ${i + 1} of the items endpoint.`).join('\n') : 'Add GET /v1/items returning the catalog, with tests.', harness: null, model: null, effort: null, mode: 'goal', state: 'requested', reason: null, target_number: null, target_link: null, created_at: new Date().toISOString() }] };
    handoffs.byTask.tsk_studio_11 = { from: { sandbox: 'quartio/web', number: 4, link: `${ORIGIN}/s/web/t/4` }, handoffs: [] };
  }
  return handoffs;
}
route('GET', '/api/admin/handoffs', ({ db }) => { instanceAdminOnly(db); return handoffsOf(db).setting; });
route('PUT', '/api/admin/handoffs', ({ db, body }) => {
  instanceAdminOnly(db);
  if (!['off', 'ask', 'automatic'].includes(body.mode)) fail(422, 'invalid', 'the mode is off, ask or automatic');
  if (!(Number.isInteger(body.max_depth) && body.max_depth >= 1 && body.max_depth <= 5)) fail(422, 'invalid', 'a chain goes 1 to 5 deep');
  if (!(Number.isInteger(body.per_day) && body.per_day >= 1 && body.per_day <= 100)) fail(422, 'invalid', "an owner's handoffs a day are 1 to 100");
  handoffsOf(db).setting = { mode: body.mode, max_depth: body.max_depth, per_day: body.per_day };
  return handoffsOf(db).setting;
});
route('GET', `/api/sandboxes/${ID}/handoffs`, ({ db, p }) => ({ accept: handoffsOf(db).accept[p[0]] !== false }));
route('PUT', `/api/sandboxes/${ID}/handoffs`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  handoffsOf(db).accept[p[0]] = Boolean(body.accept);
  return { accept: Boolean(body.accept) };
});
route('GET', `/api/tasks/${ID}/handoffs`, ({ db, p }) => handoffsOf(db).byTask[p[0]] || { from: null, handoffs: [] });
route('POST', `/api/tasks/${ID}/handoffs/${ID}`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  if (ownerOf(task).login !== db.me.user.login) fail(403, 'forbidden', "only the task's owner answers its handoffs");
  const entry = handoffsOf(db).byTask[p[0]];
  const handoff = entry && entry.handoffs.find((x) => x.id === p[1]);
  if (!handoff) fail(404, 'not_found', 'not found');
  if (handoff.state !== 'requested') fail(409, 'conflict', `this handoff is ${handoff.state} already`);
  if (body.approve) {
    Object.assign(handoff, { state: 'created', target_number: 31, target_link: `${ORIGIN}/s/web/t/31` });
  } else {
    Object.assign(handoff, { state: 'declined', reason: 'declined by its owner' });
  }
  db.handoffAnswers = (db.handoffAnswers || 0) + 1;
  return entry;
});

// A person's notices (SPEC-624): keyed, expiring; `reads` counts the page's reads of them.
route('GET', '/api/me/notices', ({ db }) => {
  db.notices.reads += 1;
  const now = Date.now();
  return db.notices.list.filter((n) => !n.dismissed && (!n.expires_at || Date.parse(n.expires_at) > now));
});
route('DELETE', `/api/me/notices/${ID}`, ({ db, p }) => {
  const notice = db.notices.list.find((n) => n.id === p[0]);
  if (!notice) fail(404, 'not_found', 'not found');
  notice.dismissed = true;
  db.notices.dismissed.push(p[0]);
  return json(204);
});

// `reads` counts the page's reads of it, so a test knows the bell has read it.
route('GET', '/api/me/digest', ({ db }) => { db.digest.reads = (db.digest.reads || 0) + 1; return db.digest.latest; });

export { mockDigest, mockHandoffs };
