// Setup, sign-in, API tokens and GitHub routes.

import { agentOfProvider, aName } from '../../agents.js';
import { clone, fail, ID, json, ORIGIN, route } from '../base.js';
import { vaultOf } from './secrets.js';


// The server's validate_new_password (SPEC-242 PWM-001): the repeat matches, 8 code points.
function checkNewPassword(body) {
  if (body.password !== body.password_confirm) fail(422, 'invalid', 'passwords do not match');
  if ([...(body.password || '')].length < 8) fail(422, 'invalid', 'the password needs at least 8 characters');
}
route('GET', '/api/setup/status', ({ db }) => {
  const missing = db.me.instance.github_configured && db.address.state === 'missing';
  if (missing && db.address.fixedOnRead) db.address.state = 'registered';
  return { setup_required: db.setupRequired, github_configured: db.me.instance.github_configured, github_callback_missing: missing };
});
route('POST', '/api/setup', ({ db, body }) => {
  if (!db.setupRequired) fail(403, 'forbidden', 'This instance is already set up.');
  if (body.token !== 'YUL-SETUP-1234') fail(403, 'forbidden', 'Wrong setup token. (Mock token: YUL-SETUP-1234)');
  if (!body.confirm_saved) fail(422, 'invalid', 'Confirm that the password is stored safely.');
  checkNewPassword(body);
  db.setupRequired = false;
  db.signedIn = true;
  db.me.user = { id: 'usr_root', login: 'superadmin', display_name: 'Superadmin', avatar_url: null, is_superadmin: true, is_instance_admin: true, github_linked: false };
  db.me.instance.github_configured = false;
  return json(201, db.setupRecoveryCode ? { ...db.me, recovery_code: db.setupRecoveryCode } : db.me);
});
route('POST', '/api/auth/password', ({ db, body }) => {
  if (body.password !== 'correct horse battery') fail(401, 'unauthenticated', 'Wrong password. (Mock password: correct horse battery)');
  db.signedIn = true;
  db.me.user = { ...db.me.user, is_superadmin: true };
  return db.me;
});
// Mock only: stands in for the GitHub OAuth round trip (/api/auth/github/start → callback).
route('POST', '/api/auth/mock-github', ({ db }) => { db.signedIn = true; return db.me; });
route('POST', '/api/auth/logout', ({ db }) => { db.signedIn = false; for (const s of db.eventSockets) s.serverClose(1000); return json(204); });
// Whether agents can start (SPEC-246 CLA-001): an account signed in and `ok` or `limited`.
const usableOf = (db, provider) => db.accounts.some((a) => (a.provider || 'anthropic') === provider && (a.status === 'ok' || a.status === 'limited'));
const claudeUsable = (db) => usableOf(db, 'anthropic');
// A person's start of an agent without one is refused, with where to connect one (CLA-002); a
// Codex task needs a Codex account (SPEC-503), an Antigravity task an Antigravity one (SPEC-505).
const needClaude = (db, provider = 'anthropic') => {
  const agent = agentOfProvider(provider);
  if (!usableOf(db, provider)) fail(409, 'claude_account_required', `Connect ${aName(agent)} account first: no ${agent.name} account is connected, so no agent can start. An instance administrator connects one in Subscriptions (/admin/accounts).`);
};
route('GET', '/api/me', ({ db }) => ({ ...db.me, instance: { ...db.me.instance, claude_connected: claudeUsable(db), codex_connected: usableOf(db, 'openai'), antigravity_connected: usableOf(db, 'google'), vidoc: Boolean(db.vidoc.key || db.vidoc.config) && !db.vidoc.offAt } }));
// Superadmin recovery (ACC-011): a code is set, three attempts left. A test can hold the answers
// (`__yuliusMock.holdRecovery = promise`; `recoveryWaiting` counts the reads waiting there), so a
// page that asked can be left before it answers (#581). `recoveryAnswered` counts the answers: a
// read asked earlier (`asked`) and still on its way would wait at a hold set now.
route('GET', '/api/auth/recovery', async ({ db }) => {
  if (db.holdRecovery) {
    db.recoveryWaiting = (db.recoveryWaiting || 0) + 1;
    try { await db.holdRecovery; } finally { db.recoveryWaiting -= 1; }
  }
  db.recoveryAnswered = (db.recoveryAnswered || 0) + 1;
  return clone(db.recovery);
});
route('POST', '/api/auth/recover', ({ db, body }) => {
  checkNewPassword(body || {});
  if (db.recovery.locked) fail(403, 'forbidden', 'recovery is locked');
  if (!body || body.code !== '123456') {
    db.recovery.attempts_left = Math.max(0, db.recovery.attempts_left - 1);
    if (db.recovery.attempts_left === 0) { db.recovery.locked = true; db.recovery.available = false; }
    fail(422, 'invalid', `wrong code (${db.recovery.attempts_left} attempts left; mock code: 123456)`);
  }
  return { recovery_code: '654321' };
});
route('POST', '/api/admin/recovery-code', ({ db, body }) => {
  if (!body || body.password !== 'correct horse battery') fail(403, 'forbidden', 'Wrong password. (Mock password: correct horse battery)');
  db.recovery = { available: true, locked: false, attempts_left: 3 };
  return { recovery_code: '482913' };
});
// The instance's GitHub App (ACC-006).
// A test can hold the reads (`__yuliusMock.holdGithub = promise`) to act while one is on its way (SPEC-283);
// `githubAnswered` counts the reads answered, past the hold, so a test can wait for a held read's answer (SPEC-380).
route('GET', '/api/admin/github', async ({ db }) => {
  if (db.holdGithub) await db.holdGithub;
  db.githubAnswered = (db.githubAnswered || 0) + 1;
  return db.me.instance.github_configured
    ? { configured: true, app_slug: 'yulius-quartio-studio', owner_login: db.me.instance.owner_login, install_url: 'https://github.com/apps/yulius-quartio-studio/installations/new', installed: true }
    : { configured: false, app_slug: null, owner_login: null, install_url: null, installed: false };
});
route('POST', '/api/admin/github/manifest', ({ db, body }) => {
  if (db.me.instance.github_configured) fail(409, 'conflict', 'a GitHub App is already configured');
  const owner = (body && body.owner_login) || 'Quartio-Studio';
  return { post_url: `https://github.com/organizations/${owner}/settings/apps/new?state=mock`, manifest: { name: 'Yulius (mock)', url: ORIGIN } };
});
route('POST', '/api/device/approve', ({ body }) => {
  if (!/^[A-Z0-9]{4}-?[A-Z0-9]{4}$/.test(body.user_code || '')) fail(404, 'not_found', 'not found');
  return json(204);
});

// Personal API tokens (SPEC-247): one `yulius login` token to start with; a new token is shown once.
const apiTokens = (db) => {
  if (!db.apiTokens) db.apiTokens = [{ id: 'tok_cli', label: 'yulius CLI', scope: 'cli', created_at: new Date(Date.now() - 3 * 86400000).toISOString(), last_used_at: new Date(Date.now() - 3600000).toISOString() }];
  return db.apiTokens;
};
route('GET', '/api/me/tokens', ({ db }) => apiTokens(db));
route('POST', '/api/me/tokens', ({ db, body }) => {
  const label = String((body && body.label) || '').trim();
  if (!label || label.length > 80) fail(422, 'invalid', 'a label of 1-80 characters is required');
  if (!['operate', 'read'].includes(body.scope)) fail(422, 'invalid', 'scope must be operate or read');
  const tokens = apiTokens(db);
  const view = { id: `tok_${tokens.length + 1}`, label, scope: body.scope, created_at: new Date().toISOString(), last_used_at: null };
  tokens.unshift(view);
  const token = `yul_mock${String(tokens.length).padStart(4, '0')}`;
  return json(201, {
    token,
    view,
    mcp_url: `${ORIGIN}/mcp`,
    claude_command: `claude mcp add --transport http yulius ${ORIGIN}/mcp --header "Authorization: Bearer ${token}"`,
    cli_command: `yulius remote login ${ORIGIN}`,
  });
});
route('DELETE', `/api/me/tokens/${ID}`, ({ db, p }) => {
  const tokens = apiTokens(db);
  const at = tokens.findIndex((t) => t.id === p[0]);
  if (at < 0) fail(404, 'not_found', 'not found');
  tokens.splice(at, 1);
  return json(204);
});

/**
 * A sandbox as the server shows it: `profile.vidoc` (SPEC-338 VOF-001) and
 * `profile.protect_production` (SPEC-423 PPR-001) always booleans.
 */
const shown = (sandbox) => {
  if (sandbox && sandbox.profile) {
    sandbox.profile.vidoc = sandbox.profile.vidoc !== false;
    sandbox.profile.protect_production = sandbox.profile.protect_production !== false;
  }
  return sandbox;
};
// Asari AI's models run where the project's ASARI_API_KEY is bound to api.asari.ai, or a global
// one is switched on for it (SPEC-704); a personal one does not count.
const asariIn = (db, sandbox) => vaultOf(db).agent.some((s) => s.name === 'ASARI_API_KEY' && s.hosts.includes('api.asari.ai')
  && (s.scope === 'sandbox' ? s.sandbox === sandbox.id : s.scope === 'instance' && (s.on || []).includes(sandbox.id)));
route('GET', '/api/sandboxes', ({ db }) => db.sandboxes.map((sandbox) => shown(Object.assign(sandbox, { asari: asariIn(db, sandbox) }))));
route('GET', '/api/github/repositories', ({ db }) => {
  if (!db.me.user.github_linked && !db.me.user.is_superadmin) fail(403, 'forbidden', 'sign in with GitHub to work with repositories');
  if (!db.me.instance.github_configured) fail(409, 'conflict', 'the GitHub App is not configured');
  return [
    ...db.sandboxes.map((s) => ({ owner: s.repo.owner, name: s.repo.name, private: true, access: s.access, already_sandbox: true })),
    { owner: 'Quartio-Studio', name: 'website', private: false, access: 'admin', already_sandbox: false },
    { owner: 'Quartio-Studio', name: 'mobile-app', private: true, access: 'admin', already_sandbox: false },
    { owner: 'Quartio-Studio', name: 'infra', private: true, access: 'write', already_sandbox: false },
    { owner: 'Quartio-Studio', name: 'handbook', private: true, access: 'read', already_sandbox: false },
  ];
});
route('GET', '/api/templates', () => [
  { id: 'empty', name: 'Empty project (Yulius format only)', description: 'Documentation format and rules only; the first task chooses the technology.' },
  { id: 'web', name: 'Web application', description: 'Node.js HTTP server with a testable request handler; no dependencies.' },
  { id: 'python-data', name: 'Python data project', description: 'Python package summarizing CSV data with unittest tests; standard library only.' },
  { id: 'rust-service', name: 'Rust service', description: 'Rust HTTP service on std::net with unit tests; no dependencies.' },
]);

export { asariIn, needClaude, shown, usableOf };
