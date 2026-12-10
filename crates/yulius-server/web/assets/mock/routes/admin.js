// Administration and subscription routes.

import { plausibleEmail } from '../../format.js';
import { fail, ID, json, route } from '../base.js';
import { emit, touch } from '../helpers.js';
import { kindOf, providerOfTask } from './tasks.js';
import { audit, needFresh } from './secrets.js';
import { poolSpend } from './capacity.js';
import { startLogin } from '../terminals.js';

// ---- Administration

const adminOnly = (db) => { if (!db.me.user.is_instance_admin && !db.me.user.is_superadmin) fail(403, 'forbidden', 'instance administrators only'); };
const superOnly = (db) => { if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only'); };
// Instance administrators read the people and their two-factor (SPEC-061); changing them is the superadmin's.
route('GET', '/api/admin/users', ({ db }) => { adminOnly(db); return db.users; });
// SPEC-061: an administrator resets another person's two-factor after their own code.
route('DELETE', `/api/users/${ID}/two-factor`, ({ db, p }) => {
  adminOnly(db);
  const locked = needFresh(db);
  if (locked) return locked;
  const user = db.users.find((u) => u.id === p[0]);
  if (!user) fail(404, 'not_found', 'not found');
  if (user.id === db.me.user.id) fail(403, 'forbidden', 'another administrator resets your own two-factor');
  if (user.two_factor !== 'missing') audit(db, 'vault.2fa.reset', null, user.github_login);
  user.two_factor = 'missing';
  return json(204);
});
route('POST', '/api/admin/users', ({ db, body }) => {
  superOnly(db);
  if (!/^[A-Za-z0-9-]{1,39}$/.test(body.github_login || '')) fail(422, 'invalid', 'not a valid GitHub login');
  if (db.users.some((u) => u.github_login.toLowerCase() === String(body.github_login).toLowerCase())) fail(409, 'conflict', 'Already admitted.');
  db.nextId += 1;
  const user = { id: `usr_${db.nextId}`, github_login: body.github_login, display_name: body.display_name || body.github_login, is_instance_admin: Boolean(body.is_instance_admin), disabled: false, github_linked: false, two_factor: 'missing' };
  db.users.push(user);
  return json(201, user);
});
route('PATCH', `/api/admin/users/${ID}`, ({ db, p, body }) => {
  superOnly(db);
  const user = db.users.find((u) => u.id === p[0]);
  if (!user) fail(404, 'not_found', 'not found');
  if (body.disabled !== undefined) user.disabled = Boolean(body.disabled);
  if (body.is_instance_admin !== undefined) user.is_instance_admin = Boolean(body.is_instance_admin);
  return user;
});
// Each subscription's tokens Yulius observed, with their cost at API list prices (SPEC-110).
route('GET', '/api/admin/accounts', ({ db }) => {
  adminOnly(db);
  const totals = (k, runs) => ({ runs, tasks: Math.max(1, runs - 1), ...poolSpend(k) });
  return db.accounts.map((a, i) => withBilling(a.status === 'pending_login' ? a : { ...a, tokens_24h: totals(0.3 / (i + 1), 2), tokens_7d: totals(2 / (i + 1), 9) }));
});
/**
 * A pasted token, as the server checks it (SPEC-502 TKP-003, TKP-004): the shape `claude
 * setup-token` prints, and one Claude accepts (a token ending in `-revoked` stands for Claude's
 * 401). The refusals never echo the token.
 */
function pastedToken(token) {
  const value = typeof token === 'string' ? token.trim() : '';
  if (value.length > 512 || !/^sk-ant-oat01-[A-Za-z0-9_-]{20,}$/.test(value)) fail(422, 'invalid', 'the token must be what claude setup-token prints: sk-ant-oat01- followed by letters, digits, - and _ (at most 512 characters)');
  if (value.endsWith('-revoked')) fail(422, 'invalid', 'Claude did not accept this token; make a new one with claude setup-token and paste it again');
  return value;
}
/** A subscription signed in with a pasted token: `ok` at once, its usage still unknown. */
function signedInByPaste(db, account) {
  db.unsignedAccounts.delete(account.id);
  // An email a person typed stays (SPEC-463 EML-004); one Claude gave was the old sign-in's.
  Object.assign(account, { status: 'ok', last_error: null, email: account.email_typed ? account.email : null });
  emit(db, { type: 'account.updated', account: withBilling(account) });
}
// 201 {account, login_id}: the account waits in `pending_login` until the login terminal finishes.
// With a pasted `token` it is `ok` at once and there is no `login_id` (SPEC-502 TKP-001).
route('POST', '/api/admin/accounts', ({ db, body }) => {
  adminOnly(db);
  if (!['anthropic', 'openai', 'google'].includes(body.provider)) fail(422, 'invalid', 'provider must be anthropic (Claude), openai (Codex) or google (Antigravity)');
  if (!body.label || body.label.length > 80) fail(422, 'invalid', 'label must be 1–80 characters');
  if (body.token !== undefined && body.token !== null) {
    if (body.provider !== 'anthropic') fail(422, 'invalid', 'a pasted token is only for an anthropic (Claude) account');
    if (body.api_key !== undefined || body.auth_json !== undefined) fail(422, 'invalid', 'give either a token, an API key or an auth.json, not more than one');
    pastedToken(body.token);
    db.nextId += 1;
    const account = { id: `acc_${db.nextId}`, provider: body.provider, label: body.label, email: null, email_typed: false, status: 'ok', usage: { primary: null, secondary: null, observed_at: null }, last_error: null, in_use_by: 0 };
    db.accounts.push(account);
    signedInByPaste(db, account);
    return json(201, { account });
  }
  // An OpenAI API key makes a Codex account at once, with no sign-in (SPEC-503 CDX-005).
  // So does the auth.json of a `codex login` made elsewhere (SPEC-503 CDX-011).
  if (body.api_key !== undefined && !String(body.api_key).trim()) fail(422, 'invalid', 'the API key is empty');
  if (body.auth_json !== undefined && !String(body.auth_json).trim()) fail(422, 'invalid', 'the auth.json is empty');
  if (body.api_key && body.auth_json) fail(422, 'invalid', 'give either an API key or an auth.json, not both');
  // A Gemini API key makes an Antigravity account at once (SPEC-505 AGY-008).
  if (body.api_key && body.provider === 'anthropic') fail(422, 'invalid', 'an API key is only for an openai (Codex) or google (Antigravity) account, an auth.json only for an openai one');
  if (body.auth_json && body.provider !== 'openai') fail(422, 'invalid', 'an API key is only for an openai (Codex) or google (Antigravity) account, an auth.json only for an openai one');
  if (body.api_key && body.provider === 'openai' && !/^sk-[A-Za-z0-9_-]{20,512}$/.test(body.api_key.trim())) fail(422, 'invalid', 'the API key is not an OpenAI API key (sk-…)');
  if (body.api_key && body.provider === 'google' && !/^[!-~]{16,256}$/.test(body.api_key.trim())) fail(422, 'invalid', 'the API key is not a Gemini API key');
  if (body.auth_json) mockCodexImport(body.auth_json);
  const immediate = Boolean(body.api_key || body.auth_json);
  db.nextId += 1;
  const account = { id: `acc_${db.nextId}`, provider: body.provider, label: body.label, email: null, email_typed: false, status: immediate ? 'ok' : 'pending_login', usage: { primary: null, secondary: null, observed_at: null }, last_error: null, in_use_by: 0 };
  db.accounts.push(account);
  if (immediate) {
    // A key's subscription has no usage windows to read (SPEC-503 CDX-008, SPEC-505).
    if (body.api_key) db.codexKeyAccounts.add(account.id);
    emit(db, { type: 'account.updated', account: withBilling(account) });
    return json(201, { account });
  }
  db.unsignedAccounts.add(account.id);
  return json(201, { account, login_id: startLogin(db, account.id) });
});
route('PATCH', `/api/admin/accounts/${ID}`, ({ db, p, body }) => {
  adminOnly(db);
  const account = db.accounts.find((a) => a.id === p[0]);
  if (!account) fail(404, 'not_found', 'not found');
  // The name, the email an administrator types, or both (SPEC-463 EML-003): the pool has no
  // priorities or switches (F 2026-10-10). Both are checked before either is written.
  if (Object.keys(body).some((key) => key !== 'label' && key !== 'email')) fail(422, 'invalid', 'unknown field; only `label` and `email` can change');
  const given = (key) => body[key] !== undefined && body[key] !== null;
  if (!given('label') && !given('email')) fail(422, 'invalid', 'nothing to change: give `label`, `email` or both');
  if (given('label') && (typeof body.label !== 'string' || !(body.label.trim().length >= 1 && body.label.length <= 80))) fail(422, 'invalid', 'label must be 1–80 characters');
  // An address by the server's rule; an empty email removes it.
  const email = given('email') && typeof body.email === 'string' ? body.email.trim() : null;
  if (given('email') && (email === null || (email !== '' && !plausibleEmail(email)))) fail(422, 'invalid', 'email must be an address like name@example.com, at most 254 characters (empty removes it)');
  if (given('label')) {
    // Tasks name their subscription by label here (the server joins by id): a rename follows.
    const previous = account.label;
    account.label = body.label.trim();
    for (const task of db.tasks) if (task.account_label === previous) task.account_label = account.label;
  }
  // A typed email is marked, so nothing says Claude confirmed it (EML-006).
  if (given('email')) Object.assign(account, { email: email || null, email_typed: Boolean(email) });
  emit(db, { type: 'account.updated', account: withBilling(account) });
  return withBilling(account);
});
/**
 * The first charge of a billing cycle on or after today, as the server counts it (SPEC-651
 * BIL-002): the anchor's day each month (or year), the month's last day when it has none. Today
 * is the page's own date here, so a test reads the same day the page shows.
 */
function nextCharge(anchor, period, now = Date.now()) {
  const [, am, ad] = anchor.split('-').map(Number);
  const t = new Date(now);
  const [ty, tm, td] = [t.getFullYear(), t.getMonth(), t.getDate()];
  const last = (y, m) => new Date(Date.UTC(y, m + 1, 0)).getUTCDate();
  const on = (y, m) => [y, m, Math.min(ad, last(y, m))];
  const month = period === 'year' ? am - 1 : tm;
  let [y, m, d] = on(ty, month);
  if (Date.UTC(y, m, d) < Date.UTC(ty, tm, td)) [y, m, d] = period === 'year' ? on(ty + 1, month) : on(tm === 11 ? ty + 1 : ty, (tm + 1) % 12);
  return `${y}-${String(m + 1).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
}
/** `billing` as the server gives it: the cycle and its next charge, counted now (BIL-004). */
function withBilling(account) {
  const { billing_cycle: cycle, ...view } = account;
  return { ...view, billing: cycle ? { ...cycle, next_charge_on: nextCharge(cycle.anchor, cycle.period) } : null };
}
// When a subscription charges its card (SPEC-651 BIL-003): a real `YYYY-MM-DD` in 2000..2100 and
// `month` or `year`; DELETE removes it, also when none is set.
route('PUT', `/api/admin/accounts/${ID}/billing`, ({ db, p, body }) => {
  adminOnly(db);
  const account = db.accounts.find((a) => a.id === p[0]);
  if (!account) fail(404, 'not_found', 'not found');
  if (!body || Object.keys(body).some((key) => key !== 'anchor' && key !== 'period')) fail(422, 'invalid', 'the body must be JSON like {"anchor": "2026-11-24", "period": "month"}');
  const anchor = typeof body.anchor === 'string' ? body.anchor : '';
  const [y, m, d] = anchor.split('-').map(Number);
  const real = /^\d{4}-\d{2}-\d{2}$/.test(anchor) && new Date(Date.UTC(y, m - 1, d)).getUTCDate() === d && m >= 1 && m <= 12;
  if (!real) fail(422, 'invalid', 'the charge date must be a calendar date written YYYY-MM-DD');
  if (y < 2000 || y > 2100) fail(422, 'invalid', 'the charge date must be between the years 2000 and 2100');
  if (body.period !== 'month' && body.period !== 'year') fail(422, 'invalid', 'the period must be `month` or `year`');
  account.billing_cycle = { anchor, period: body.period };
  const view = withBilling(account);
  emit(db, { type: 'account.updated', account: view });
  return view;
});
route('DELETE', `/api/admin/accounts/${ID}/billing`, ({ db, p }) => {
  adminOnly(db);
  const account = db.accounts.find((a) => a.id === p[0]);
  if (!account) fail(404, 'not_found', 'not found');
  delete account.billing_cycle;
  const view = withBilling(account);
  emit(db, { type: 'account.updated', account: view });
  return view;
});
route('DELETE', `/api/admin/accounts/${ID}`, ({ db, p }) => {
  adminOnly(db);
  const account = db.accounts.find((a) => a.id === p[0]);
  if (!account) fail(404, 'not_found', 'not found');
  for (const session of db.logins.values()) if (session.accountId === account.id && !session.done) session.end('cancelled', null);
  db.accounts = db.accounts.filter((a) => a.id !== p[0]);
  // Its tasks move to another subscription of their provider, or wait for one (SPEC-447 MOV-003,
  // MOV-006; SPEC-503 CDX-013).
  for (const task of db.tasks) {
    if (task.account_label !== account.label || !['running', 'waiting_capacity'].includes(task.status)) continue;
    const provider = providerOfTask(task);
    const other = db.accounts.find((a) => (a.provider || 'anthropic') === provider && (a.status === 'ok' || a.status === 'limited'));
    const session = db.sessions.get(task.id);
    if (other) {
      touch(db, task, { status: 'running', account_label: other.label });
      if (session) session.notice(`↻ ${account.label} was removed: this session continues on ${other.label}.`);
    } else {
      touch(db, task, { status: 'waiting_capacity', activity: null, account_label: null, waits_for_account: true });
      if (session) session.notice(`⏸ ${account.label} was removed. No ${kindOf(provider)} subscription is left to continue on: sign one in again or add one in Subscriptions, and the task continues by itself.`);
    }
  }
  return json(204);
});
// Reads the provider's usage windows again and asks about the limits stored for the account
// (SPEC-473); an account that does not work keeps its status and its reason. A test scripts what
// Claude answers per account in `db.usageAnswers[id]`: `{ fail: sentence }` (502, the sentence
// kept as the usage note unless `note: false`), `{ unread: true }` (no usage reading: the account
// as it is, `usage_read: false`), or `{ usage, status, at }` (what the reading and the answers
// leave stored, read at `at`: now when left out). A request
// waits for `db.usageGate` (a promise) when a test set one; `usageInFlight` and
// `usageMostInFlight` count the requests under way.
route('POST', `/api/admin/accounts/${ID}/usage`, async ({ db, p }) => {
  adminOnly(db);
  const account = db.accounts.find((a) => a.id === p[0]);
  if (!account) fail(404, 'not_found', 'not found');
  // Like the server: an account that never signed in has no credential to ask with (409), and
  // its sign-in error stays.
  if (db.unsignedAccounts.has(account.id)) fail(409, 'conflict', 'the account is not signed in yet');
  db.usageInFlight = (db.usageInFlight || 0) + 1;
  db.usageMostInFlight = Math.max(db.usageMostInFlight || 0, db.usageInFlight);
  try { await db.usageGate; } finally { db.usageInFlight -= 1; }
  const answer = (db.usageAnswers || {})[account.id] || {};
  if (answer.fail) {
    if (answer.note !== false) account.last_error = `usage: ${answer.fail}`;
    fail(502, 'upstream', answer.fail);
  }
  // Like the server: a reading changes neither the status nor the reason of a subscription
  // that does not work (SPEC-483 SGN-002).
  const working = account.status === 'ok' || account.status === 'limited';
  if (working) account.last_error = null;
  // An API-key Codex subscription has no windows to read, as on the server (SPEC-503 CDX-008).
  if (answer.unread || db.codexKeyAccounts.has(account.id)) return { ...account, usage_read: false };
  Object.assign(account, { status: working ? answer.status || account.status : account.status, usage: { ...(answer.usage || account.usage), observed_at: answer.at || new Date().toISOString() } });
  return { ...account, usage_read: true };
});
/**
 * Refuses an imported auth.json that is not a full ChatGPT sign-in of Codex, in the server's
 * order and words (`yulius_harness::login::validate_codex_import`, SPEC-503 CDX-011).
 */
function mockCodexImport(text) {
  const no = (why) => fail(422, 'invalid', `the auth.json cannot be imported: ${why}`);
  const trimmed = String(text).trim();
  if (!trimmed || new TextEncoder().encode(trimmed).length > 1024 * 1024) no('the Codex credentials are empty or too large');
  let auth = null;
  try { auth = JSON.parse(trimmed); } catch { /* refused below */ }
  if (!auth || typeof auth !== 'object' || Array.isArray(auth)) no('the Codex credentials are not valid JSON');
  const filled = (v) => typeof v === 'string' && v !== '';
  const tokens = auth.tokens && typeof auth.tokens === 'object' && !Array.isArray(auth.tokens) ? auth.tokens : null;
  if (!filled(auth.OPENAI_API_KEY) && !(tokens && (filled(tokens.access_token) || filled(tokens.refresh_token)))) no('the Codex credentials hold neither an API key nor sign-in tokens');
  if (auth.auth_mode !== 'chatgpt') no('the file is not a ChatGPT sign-in of Codex (its auth_mode is not "chatgpt")');
  if (!['id_token', 'access_token', 'refresh_token', 'account_id'].every((k) => tokens && typeof tokens[k] === 'string' && tokens[k].trim())) no('the ChatGPT sign-in lacks its id_token, access_token, refresh_token or account_id');
}
route('POST', `/api/admin/accounts/${ID}/import`, ({ db, p, body }) => {
  adminOnly(db);
  const account = db.accounts.find((a) => a.id === p[0]);
  if (!account) fail(404, 'not_found', 'not found');
  if (account.provider !== 'openai') fail(422, 'invalid', 'an auth.json is only for an openai (Codex) account');
  mockCodexImport(body.auth_json);
  // A ChatGPT sign-in now: its usage windows are read again (SPEC-503 CDX-008).
  db.codexKeyAccounts.delete(account.id);
  db.unsignedAccounts.delete(account.id);
  Object.assign(account, { status: 'ok', last_error: null });
  emit(db, { type: 'account.updated', account: withBilling(account) });
  return json(200, { account });
});
route('POST', `/api/admin/accounts/${ID}/relogin`, ({ db, p }) => {
  adminOnly(db);
  const account = db.accounts.find((a) => a.id === p[0]);
  if (!account) fail(404, 'not_found', 'not found');
  return { account, login_id: startLogin(db, account.id) };
});
// Signs a subscription in again with a pasted token (SPEC-502 TKP-002): its running sign-in is
// cancelled first.
route('PUT', `/api/admin/accounts/${ID}/token`, ({ db, p, body }) => {
  adminOnly(db);
  const account = db.accounts.find((a) => a.id === p[0]);
  if (!account) fail(404, 'not_found', 'not found');
  if ((account.provider || 'anthropic') !== 'anthropic') fail(422, 'invalid', 'a pasted token is only for an anthropic (Claude) account');
  pastedToken(body.token);
  for (const session of db.logins.values()) if (session.accountId === account.id && !session.done) session.end('cancelled', null);
  signedInByPaste(db, account);
  return account;
});
// Stops a running sign-in and says how it ended (SPEC-243 LGN-002); `loginCancels` records the
// cancelled ids.
route('POST', `/api/admin/accounts/login/${ID}/cancel`, ({ db, p }) => {
  adminOnly(db);
  const session = db.logins.get(p[0]);
  if (!session) fail(404, 'not_found', 'not found');
  if (!session.done) {
    db.loginCancels.push(p[0]);
    // Like the server, a sign-in that already holds its credential is sealed (SPEC-515).
    if (session.status === 'signed_in') session.succeed();
    else session.end('cancelled', null);
  }
  return { status: session.status };
});
// GET /api/admin/github and POST /api/admin/github/manifest are documented in docs/api.md but
// not routed by the server yet: like the server, the mock answers 404 (the page falls back
// to /api/me).

export { withBilling };
