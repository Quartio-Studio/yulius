// Secrets vault routes.

import { DAY, fail, HOUR, iso, json, MIN } from '../base.js';
import { need, RANK, sandboxOf } from '../helpers.js';
import { reservedVariable } from './commands.js';

// ------------------------------------------------------------------ secrets vault (VLT-001..009, SPEC-040)
// Synthetic values only. Reveals need a two-factor code within 10 minutes (the mock accepts the
// code below); setting two-factor up needs a sign-in or confirmation within 10 minutes (the mock
// session signed in when the page loaded; mock password below).

const REAUTH_MS = 10 * MIN;
const MOCK_SUPERADMIN_PASSWORD = 'correct horse battery';
const MOCK_TWO_FACTOR_CODE = '123456';
const MOCK_TWO_FACTOR_SEED = 'JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP';

function vaultOf(db) {
  if (!db.vault) {
    db.vault = {
      reauthAt: Date.now(),
      // vault=unlocked: two-factor is on and the code was just entered.
      unlockAt: db.vaultUnlocked ? Date.now() : 0,
      twoFactor: db.vaultUnlocked ? 'on' : 'missing',
      team: [{ id: 'ts_gmail', title: 'Shared Gmail', value: 'mock-not-a-real-password', notes: 'User name: team@example.test\nRecovery codes: mock', created_by: 'mkarp', updated_by: 'mkarp', updated_at: iso(3 * DAY), value_updated_at: iso(3 * DAY) }],
      agent: [{ id: 'as_stripe', sandbox: 'sb_studio', scope: 'sandbox', name: 'STRIPE_KEY', description: 'Stripe test-mode key for the checkout', hosts: ['api.stripe.com'], injection: 'bearer', header_name: null, username: null, value: 'mock-agent-value-1', created_by: 'mkarp', updated_at: iso(DAY), value_updated_at: iso(DAY), last_used_at: iso(2 * HOUR), requested_hosts: [], requested_by: null, env_files: 'asked', env_requested_by: '#111' },
        // SPEC-121: added with a name, a value and a description; an agent asked for its host.
        { id: 'as_vidoc', sandbox: 'sb_studio', scope: 'sandbox', name: 'VIDOC_API_KEY', description: 'API key for Vidoc', hosts: [], injection: 'none', header_name: null, username: null, value: 'mock-agent-value-2', created_by: 'mkarp', updated_at: iso(HOUR), value_updated_at: iso(HOUR), last_used_at: null, requested_hosts: ['api.vidoc.test'], requested_by: '#107', env_files: 'no', env_requested_by: null },
        // SPEC-204: a production secret (SPEC-134) an agent asked to send to a host and copy into
        // .env before it became one; for every sandbox, so a member sees it without managing it.
        { id: 'as_prodtoken', sandbox: null, scope: 'instance', name: 'PROD_API_TOKEN', description: 'Token production deploys use', hosts: [], injection: 'none', header_name: null, username: null, value: 'mock-agent-value-4', created_by: 'mkarp', updated_at: iso(DAY), value_updated_at: iso(DAY), last_used_at: null, requested_hosts: ['api.prod.test'], requested_by: '#112', env_files: 'asked', env_requested_by: '#112', cd_prod: true, on: ['sb_studio'] },
        // SPEC-245: a global secret no project has switched on yet.
        { id: 'as_argo', sandbox: null, scope: 'instance', name: 'ARGO_TOKEN', description: 'Pulls private packages from Argo', hosts: ['pkg.argo.test'], injection: 'bearer', header_name: null, username: null, value: 'mock-agent-value-5', created_by: 'mkarp', updated_at: iso(DAY), value_updated_at: iso(DAY), last_used_at: null, requested_hosts: [], requested_by: null, env_files: 'no', env_requested_by: null, on: [] },
        // SPEC-245 MAN-003: another person's personal secret, which nobody else ever sees.
        { id: 'as_annas', sandbox: null, scope: 'personal', owner: 'anna', name: 'ANNAS_TOKEN', description: 'Anna’s own token', hosts: ['api.anna.test'], injection: 'bearer', header_name: null, username: null, value: 'mock-agent-value-6', created_by: 'anna', updated_at: iso(DAY), value_updated_at: iso(DAY), last_used_at: null, requested_hosts: [], requested_by: null, env_files: 'no', env_requested_by: null, on: ['sb_studio'] },
        // SPEC-193 MLK-003: a key pasted before #591 was fixed, its line breaks turned into spaces.
        { id: 'as_olddeploy', sandbox: 'sb_studio', scope: 'sandbox', name: 'OLD_DEPLOY_KEY', description: 'Deploy key for the staging server', hosts: [], injection: 'none', header_name: null, username: null, value: '-----BEGIN MOCK OPENSSH PRIVATE KEY----- bW9jay1mbGF0LTAx bW9jay1mbGF0LTAy -----END MOCK OPENSSH PRIVATE KEY-----', created_by: 'mkarp', updated_at: iso(2 * DAY), value_updated_at: iso(2 * DAY), last_used_at: null, requested_hosts: [], requested_by: null, env_files: 'no', env_requested_by: null }],
      activity: [{ at: iso(HOUR), actor: 'mkarp', action: 'vault.team.reveal', secret_id: 'ts_gmail', detail: 'Shared Gmail (value)' }],
    };
    // SPEC-704: the product project's Asari AI key, bound to Asari's host, so Asari's models run
    // there (`asari=0` leaves it out: no sandbox offers them).
    if (db.asariKey) db.vault.agent.push({ id: 'as_asari', sandbox: 'sb_product', scope: 'sandbox', name: 'ASARI_API_KEY', description: 'Asari AI API key', hosts: ['api.asari.ai'], injection: 'none', header_name: null, username: null, value: 'mock-agent-value-asari', created_by: 'mkarp', updated_at: iso(DAY), value_updated_at: iso(DAY), last_used_at: null, requested_hosts: [], requested_by: null, env_files: 'no', env_requested_by: null });
  }
  return db.vault;
}

// The server's refusal of an agents' use of a production secret (vault/mod.rs, SPEC-134).
const PRODUCTION_SECRET = 'this is a production secret: production deploys get it and agents never do. Add a separate secret for agents (an agent asks a person for one with secret_request_copy)';
const INJECTION_TEXT = { bearer: 'Authorization: Bearer <value>', basic: 'Authorization: Basic <username:value>', none: 'no header (agents send the placeholder)' };

function teamView(s) {
  return { id: s.id, title: s.title, scope: s.sandbox ? 'sandbox' : 'instance', has_value: Boolean(s.value), has_notes: Boolean(s.notes), created_by: s.created_by, updated_by: s.updated_by, updated_at: s.updated_at, value_updated_at: s.value_updated_at, rotate_due: false };
}

/** Whether `s` is shown to the caller at all: another person's personal secret never is (SPEC-245). */
function agentVisible(db, s) {
  return s.scope !== 'personal' || s.owner === db.me.user.login;
}

/** The agent secret `id`, as the caller may see it (another person's answers 404). */
function agentSecret(db, id) {
  const secret = vaultOf(db).agent.find((s) => s.id === id && agentVisible(db, s));
  return secret || fail(404, 'not_found', 'not found');
}

/** Whether `s` reaches `sandbox`'s runs: its own, or switched on there. */
function agentOn(s, sandbox) {
  return s.scope === 'sandbox' ? s.sandbox === sandbox.id : (s.on || []).includes(sandbox.id);
}

/** The scope of the secret of `s`'s name that wins in `sandbox` for the caller, when not `s` (project > personal > global). */
function agentShadow(db, s, sandbox) {
  if (!agentOn(s, sandbox)) return null;
  const rank = { sandbox: 0, personal: 1, instance: 2 };
  const winner = vaultOf(db).agent
    .filter((o) => o.name === s.name && agentVisible(db, o) && agentOn(o, sandbox))
    .sort((a, b) => rank[a.scope] - rank[b.scope])[0];
  return winner && winner !== s ? winner.scope : null;
}

function agentView(db, s, sandbox) {
  const admin = Boolean(db.me.user.is_instance_admin || db.me.user.is_superadmin);
  const manage = s.scope === 'instance' ? admin : s.scope === 'personal' ? s.owner === db.me.user.login : RANK[sandbox.access] >= RANK.write;
  return { id: s.id, name: s.name, description: s.description, scope: s.scope, enabled: agentOn(s, sandbox), shadowed_by: agentShadow(db, s, sandbox), hosts: s.hosts, requested_hosts: s.requested_hosts, rules: s.rules || [], requested_by: s.requested_by, env_files: s.env_files || 'no', env_requested_by: s.env_requested_by || null, cd_prod: Boolean(s.cd_prod), auto_allow: Boolean(s.auto_allow), injection: s.injection, header_name: s.header_name, injection_text: s.injection === 'header' ? `${s.header_name}: <value>` : INJECTION_TEXT[s.injection], placeholder: `yulius-secret-${s.name}`, has_username: Boolean(s.username), has_totp: false, created_by: s.created_by, updated_at: s.updated_at, value_updated_at: s.value_updated_at, last_used_at: s.last_used_at, rotate_due: false, flattened: manage && flattenedKey(s.value), interpreter_name: manage && INTERPRETER_SETTINGS.has(s.name), can_manage: manage, ...copyRequestOf(s, sandbox, manage) };
}

/** The copy of a production secret an agent of `sandbox` asked for (SPEC-440), as the list shows it. */
function copyRequestOf(s, sandbox, manage) {
  const req = s.copy_requests && s.copy_requests[sandbox.id];
  return req ? { copy_request: { ...req, can_answer: manage && RANK[sandbox.access] >= RANK.write } } : {};
}

function reauthStatus(db) {
  const vault = vaultOf(db);
  const fresh = Date.now() - vault.unlockAt < REAUTH_MS;
  const methods = [];
  if (db.me.user.is_superadmin) methods.push('password');
  if (db.me.user.github_linked) methods.push('github');
  return { fresh, fresh_until: fresh ? new Date(vault.unlockAt + REAUTH_MS).toISOString() : null, two_factor: vault.twoFactor, identity_fresh: Date.now() - vault.reauthAt < REAUTH_MS, methods };
}

/**
 * As `fresh_to_widen` (ADR-0317): the value of a secret allowed use by use goes somewhere new
 * (a host, `.env` files, production deploys, agents binding it) only after the two-factor code.
 */
function needFreshToWiden(db, secret) {
  return secret.auto_allow ? null : needFresh(db);
}

function needFresh(db) {
  const status = reauthStatus(db);
  if (status.fresh) return null;
  return json(403, { error: { code: 'reauth_required', message: 'Enter your two-factor code to unlock the secrets for 10 minutes.' }, reauth: status });
}

/** The fields asked of a reveal (`value`, `notes`) that are stored. */
function revealed(body, value, notes) {
  const fields = body.fields || ['value', 'notes'];
  return { value: fields.includes('value') ? value || null : null, notes: fields.includes('notes') ? notes || null : null };
}

/**
 * The key file an agent secret stands for when it is a key block stored with literal `\n`, as the
 * server reveals it (`dotenv::key_block`, ADR-0275): armour on the first and last lines, a body
 * between, no other `\`, `'`, CR or `${`, one final line break. Any other value as stored.
 */
function keyFileOf(value) {
  if (!value) return value;
  const text = (value.endsWith('\\n') ? value.slice(0, -2) : value).split('\\n').join('\n');
  const lines = text.split('\n');
  const armour = (line, edge) => new RegExp(`^-----${edge} [^-]+-----$`).test(line);
  const block = lines.length >= 3 && armour(lines[0], 'BEGIN') && armour(lines[lines.length - 1], 'END')
    && !/[\\'\r]/.test(text) && !text.includes('${');
  return block ? `${text}\n` : value;
}

function audit(db, action, id, detail) {
  vaultOf(db).activity.unshift({ at: new Date().toISOString(), actor: db.me.user.login, action, secret_id: id, detail });
}

/** A team secret the person may see: a sandbox's one only through that sandbox (SPEC-216). */
function teamSecret(db, id, change = false) {
  const secret = vaultOf(db).team.find((s) => s.id === id) || fail(404, 'not_found', 'not found');
  if (secret.sandbox) {
    const sandbox = sandboxOf(db, secret.sandbox);
    need(sandbox, change ? 'write' : 'read');
  }
  return secret;
}

function createTeam(db, body, sandbox) {
  if (!String(body.title || '').trim()) fail(422, 'invalid', 'a title is required');
  for (const key of Object.keys(body)) if (!['title', 'value', 'notes', 'scope'].includes(key)) fail(422, 'invalid', `unknown field ${key}`);
  const scope = body.scope || (sandbox ? 'sandbox' : 'instance');
  if (!['sandbox', 'instance'].includes(scope) || (scope === 'sandbox' && !sandbox)) fail(422, 'invalid', 'scope must be sandbox or instance');
  if (scope === 'sandbox') need(sandbox, 'write');
  const secret = { id: `ts_${db.nextId++}`, sandbox: scope === 'sandbox' ? sandbox.id : null, title: body.title.trim(), value: body.value || null, notes: body.notes || null, created_by: db.me.user.login, updated_by: db.me.user.login, updated_at: new Date().toISOString(), value_updated_at: new Date().toISOString() };
  vaultOf(db).team.push(secret);
  audit(db, 'vault.team.create', secret.id, `${secret.title} (${secret.sandbox ? 'this sandbox' : 'team-wide'})`);
  return json(201, teamView(secret));
}

const AGENT_NAME_RE = /^[A-Z][A-Z0-9_]{0,63}$/;
/** A key whose line breaks were lost: `dotenv::flattened_key` (SPEC-193 MLK-002). */
function flattenedKey(value) {
  const match = /^-----BEGIN ([^-]+)-----(.*)-----END ([^-]+)-----$/s.exec(String(value || '').trim());
  return Boolean(match) && !value.includes('\\n') && match[2].trim() !== '';
}

const INTERPRETER_SETTINGS = new Set(['PYTHONPATH', 'PERL5LIB', 'RUBYOPT', 'JAVA_TOOL_OPTIONS', 'JDK_JAVA_OPTIONS']);

function checkAgentAssignment(name) {
  if (INTERPRETER_SETTINGS.has(name) || reservedVariable(name)) {
    const alternative = `APP_${name}`;
    const example = AGENT_NAME_RE.test(alternative) ? `, such as ${alternative}` : '';
    fail(422, 'invalid', `${name} is reserved. Choose another name${example}`);
  }
}

function validateAgent(body, creating, currentName) {
  if (body.name !== undefined && !AGENT_NAME_RE.test(body.name)) fail(422, 'invalid', `invalid name "${body.name}"`);
  if (body.name !== undefined && body.name !== currentName) checkAgentAssignment(body.name);
  if (body.hosts !== undefined && (!Array.isArray(body.hosts) || body.hosts.length > 16)) fail(422, 'invalid', 'at most 16 hosts');
  if ((creating || body.value !== undefined) && [...(body.value || '')].length < 8) fail(422, 'invalid', 'an agent secret needs at least 8 characters');
  if (body.value !== undefined && flattenedKey(body.value)) fail(422, 'invalid', "this key's line breaks were lost (a one-line field turns them into spaces): paste it into the Secrets page's Value field, which keeps them as \\n, or write each line break as \\n");
}

export { agentSecret, agentView, agentVisible, audit, checkAgentAssignment, createTeam, keyFileOf, MOCK_SUPERADMIN_PASSWORD, MOCK_TWO_FACTOR_CODE, MOCK_TWO_FACTOR_SEED, needFresh, needFreshToWiden, PRODUCTION_SECRET, reauthStatus, revealed, teamSecret, teamView, validateAgent, vaultOf };
