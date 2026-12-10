// Brokered command, project variable and personal server routes.

import { DAY, fail, HOUR, ID, iso, json, route } from '../base.js';
import { emit, need, RANK, sandboxOf } from '../helpers.js';
import { agentSecret, agentView, agentVisible, audit, checkAgentAssignment, createTeam, keyFileOf, MOCK_SUPERADMIN_PASSWORD, MOCK_TWO_FACTOR_CODE, MOCK_TWO_FACTOR_SEED, needFresh, needFreshToWiden, PRODUCTION_SECRET, reauthStatus, revealed, teamSecret, teamView, validateAgent, vaultOf } from './secrets.js';

// ---- Brokered commands (SPEC-626): a project's commands and their runs, as the server answers.
function commandsOf(db) {
  if (!db.commands) {
    db.commands = [{
      id: 'cmd_deploy', sandbox: 'sb_studio', name: 'deploy', description: 'Deploys the studio with its service account', binary: '/usr/local/bin/deploy', secret: 'STRIPE_KEY',
      tasks: [], approve: 'send', send_flags: ['--send'], approval_minutes: 10, timeout_seconds: 600, fixed: ['--key-file', '{keyfile}'], subcommands: ['status', 'push'],
      refuse: ['--key-file', '-k'], slashes: false, env: {}, created_by: 'mkarp', created_at: iso(DAY), updated_by: 'mkarp', updated_at: iso(DAY), version: 1,
    }];
    db.commandRuns = [
      { id: 'run_waiting', sandbox: 'sb_studio', command: 'deploy', task_number: 111, line: '/usr/local/bin/deploy --key-file {keyfile} push --send', changes: false, state: 'waiting', reason: null, deadline: new Date(Date.now() + 9 * 60 * 1000).toISOString(), answered_by: null, exit_code: null, created_at: iso(60 * 1000), ended_at: null },
      { id: 'run_done', sandbox: 'sb_studio', command: 'deploy', task_number: 107, line: '/usr/local/bin/deploy --key-file {keyfile} status', changes: false, state: 'done', reason: null, deadline: null, answered_by: null, exit_code: 0, created_at: iso(HOUR), ended_at: iso(HOUR) },
    ];
  }
  return db.commands;
}

const COMMAND_FIELDS = ['name', 'description', 'binary', 'secret', 'tasks', 'approve', 'send_flags', 'approval_minutes', 'timeout_seconds', 'fixed', 'subcommands', 'refuse', 'slashes', 'env'];

function commandView(db, command, sandbox) {
  const secret = vaultOf(db).agent.find((s) => s.name === command.secret && (s.sandbox === sandbox.id || (s.scope === 'instance' && (s.on || []).includes(sandbox.id))) && !s.cd_prod);
  const out = { id: command.id, secret_ready: Boolean(secret), can_edit: sandbox.access === 'admin' };
  for (const key of COMMAND_FIELDS) out[key] = command[key];
  return { ...out, created_by: command.created_by, created_at: command.created_at, updated_by: command.updated_by, updated_at: command.updated_at, version: command.version };
}

function validateCommand(body) {
  for (const key of Object.keys(body)) if (!COMMAND_FIELDS.includes(key)) fail(422, 'invalid', `unknown field \`${key}\``);
  if (!/^[a-z0-9][a-z0-9-]{0,39}$/.test(body.name || '')) fail(422, 'invalid', "a command's name is 1 to 40 lowercase letters, digits and dashes, not starting with a dash");
  if (!/^\/[\x21-\x7e]+$/.test(body.binary || '') || /(^|\/)\.\.?(\/|$)/.test(body.binary)) fail(422, 'invalid', 'the binary is an absolute path, like /usr/local/bin/deploy');
  if (/^\/(tmp|home|root|proc|sys|dev|run)\//.test(body.binary)) fail(422, 'invalid', "the binary is the host's own program");
  if (!['always', 'send', 'never'].includes(body.approve || 'always')) fail(422, 'invalid', 'approve is always, send or never');
  if ((body.approve === 'send') && !(body.send_flags || []).length) fail(422, 'invalid', 'approve send needs the flags that make the command change something (send_flags)');
}

function saveCommand(db, sandbox, body, existing) {
  validateCommand(body);
  const command = existing || { id: `cmd_${Math.random().toString(16).slice(2, 8)}`, sandbox: sandbox.id, created_by: 'mkarp', created_at: new Date().toISOString(), version: 0 };
  const defaults = { description: '', tasks: [], approve: 'always', send_flags: [], approval_minutes: 10, timeout_seconds: 600, fixed: [], subcommands: [], refuse: [], slashes: false, env: {} };
  for (const key of COMMAND_FIELDS) command[key] = body[key] ?? defaults[key];
  command.updated_by = 'mkarp';
  command.updated_at = new Date().toISOString();
  command.version += 1;
  if (!existing) commandsOf(db).push(command);
  audit(db, existing ? 'command.update' : 'command.define', command.id, command.name);
  emit(db, { type: 'commands.updated', sandbox_id: sandbox.id });
  return commandView(db, command, sandbox);
}

function commandOf(db, sandbox, id) {
  const command = commandsOf(db).find((c) => c.id === id && c.sandbox === sandbox.id);
  if (!command) fail(404, 'not_found', 'not found');
  return command;
}

function requireAdmin(sandbox) {
  if (sandbox.access !== 'admin') fail(403, 'forbidden', 'this action needs admin access on GitHub');
}

route('GET', `/api/sandboxes/${ID}/commands`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  return { items: commandsOf(db).filter((c) => c.sandbox === sandbox.id).sort((a, b) => a.name.localeCompare(b.name)).map((c) => commandView(db, c, sandbox)), can_edit: sandbox.access === 'admin' };
});
route('POST', `/api/sandboxes/${ID}/commands`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  requireAdmin(sandbox);
  if (commandsOf(db).some((c) => c.sandbox === sandbox.id && c.name === body.name)) fail(409, 'conflict', 'this project already has a command of that name');
  return saveCommand(db, sandbox, body, null);
});
route('PUT', `/api/sandboxes/${ID}/commands/${ID}`, ({ db, p, body, query }) => {
  const sandbox = sandboxOf(db, p[0]);
  requireAdmin(sandbox);
  const command = commandOf(db, sandbox, p[1]);
  const version = query && query.get ? query.get('version') : null;
  if (version && Number(version) !== command.version) fail(409, 'conflict', 'the command changed since you opened it: reload and edit again');
  return saveCommand(db, sandbox, body, command);
});
route('DELETE', `/api/sandboxes/${ID}/commands/${ID}`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  requireAdmin(sandbox);
  const command = commandOf(db, sandbox, p[1]);
  db.commands = commandsOf(db).filter((c) => c !== command);
  audit(db, 'command.remove', command.id, command.name);
  emit(db, { type: 'commands.updated', sandbox_id: sandbox.id });
  return null;
});
route('GET', `/api/sandboxes/${ID}/command-runs`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  commandsOf(db);
  const answers = sandbox.access === 'admin' || sandbox.access === 'write';
  return { items: db.commandRuns.filter((r) => r.sandbox === sandbox.id).map((r) => ({ ...r, can_answer: answers && r.state === 'waiting' })) };
});
route('POST', `/api/sandboxes/${ID}/command-runs/${ID}`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  commandsOf(db);
  const run = db.commandRuns.find((r) => r.id === p[1] && r.sandbox === sandbox.id);
  if (!run) fail(404, 'not_found', 'not found');
  if (run.state !== 'waiting') fail(409, 'conflict', `this run is ${run.state} already`);
  run.state = body.approve ? 'running' : 'rejected';
  run.answered_by = 'mkarp';
  if (!body.approve) run.ended_at = new Date().toISOString();
  audit(db, body.approve ? 'command.approve' : 'command.reject', run.id, run.line);
  emit(db, { type: 'commands.updated', sandbox_id: sandbox.id });
  return { ...run, can_answer: false };
});

route('GET', '/api/team-secrets', ({ db }) => vaultOf(db).team.filter((s) => !s.sandbox).map(teamView));
route('POST', '/api/team-secrets', ({ db, body }) => createTeam(db, body, null));
route('GET', `/api/sandboxes/${ID}/team-secrets`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  return vaultOf(db).team.filter((s) => !s.sandbox || s.sandbox === sandbox.id).map(teamView);
});
route('POST', `/api/sandboxes/${ID}/team-secrets`, ({ db, p, body }) => createTeam(db, body, sandboxOf(db, p[0])));
route('PATCH', `/api/team-secrets/${ID}`, ({ db, p, body }) => {
  const secret = teamSecret(db, p[0], true);
  for (const key of ['title', 'value', 'notes']) if (body[key] !== undefined) secret[key] = body[key] || (key === 'title' ? secret.title : null);
  secret.updated_at = new Date().toISOString();
  audit(db, 'vault.team.update', secret.id, secret.title);
  return teamView(secret);
});
route('DELETE', `/api/team-secrets/${ID}`, ({ db, p }) => {
  const secret = teamSecret(db, p[0], true);
  vaultOf(db).team = vaultOf(db).team.filter((s) => s !== secret);
  audit(db, 'vault.team.delete', secret.id, secret.title);
  return json(204);
});
route('POST', `/api/team-secrets/${ID}/reveal`, ({ db, p, body }) => {
  const secret = teamSecret(db, p[0]);
  const refused = needFresh(db);
  if (refused) return refused;
  audit(db, body.purpose === 'copy' ? 'vault.team.copy' : 'vault.team.reveal', secret.id, secret.title);
  return revealed(body, secret.value, secret.notes);
});
route('GET', '/api/auth/reauth', ({ db }) => reauthStatus(db));
route('POST', '/api/auth/reauth', ({ db, body }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'this account has no password: sign in with GitHub again to confirm');
  if (body.password !== MOCK_SUPERADMIN_PASSWORD) { audit(db, 'vault.reauth.failed', null, 'password'); fail(403, 'forbidden', `wrong password (mock: ${MOCK_SUPERADMIN_PASSWORD})`); }
  vaultOf(db).reauthAt = Date.now();
  audit(db, 'vault.reauth', null, 'password');
  return reauthStatus(db);
});
route('POST', '/api/auth/two-factor', ({ db }) => {
  const vault = vaultOf(db);
  if (vault.twoFactor === 'on') fail(409, 'conflict', 'two-factor is already set up');
  const status = reauthStatus(db);
  if (!status.identity_fresh) return json(403, { error: { code: 'reauth_required', message: 'Confirm it is you (password or GitHub sign-in) to set up two-factor.' }, reauth: status });
  vault.twoFactor = 'pending';
  audit(db, 'vault.2fa.setup', null, 'authenticator');
  return json(201, { secret: MOCK_TWO_FACTOR_SEED, uri: `otpauth://totp/Yulius:${encodeURIComponent(db.me.user.login)}?secret=${MOCK_TWO_FACTOR_SEED}&issuer=Yulius&algorithm=SHA1&digits=6&period=30` });
});
route('POST', '/api/auth/unlock', ({ db, body }) => {
  const vault = vaultOf(db);
  if (vault.twoFactor === 'missing') fail(422, 'invalid', 'set up two-factor first');
  if (body.code !== MOCK_TWO_FACTOR_CODE) { audit(db, 'vault.unlock.failed', null, 'two-factor code'); fail(403, 'forbidden', `wrong code (mock: ${MOCK_TWO_FACTOR_CODE})`); }
  audit(db, vault.twoFactor === 'pending' ? 'vault.2fa.confirm' : 'vault.unlock', null, 'two-factor code');
  vault.twoFactor = 'on';
  vault.unlockAt = Date.now();
  return reauthStatus(db);
});
route('GET', '/api/secrets/activity', ({ db }) => vaultOf(db).activity.slice(0, 100));
route('GET', `/api/sandboxes/${ID}/agent-secrets`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  return vaultOf(db).agent.filter((s) => (s.scope === 'sandbox' ? s.sandbox === sandbox.id : agentVisible(db, s))).map((s) => agentView(db, s, sandbox));
});
route('PUT', `/api/sandboxes/${ID}/agent-secrets/${ID}/enabled`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  const secret = agentSecret(db, p[1]);
  if (secret.scope === 'sandbox') fail(422, 'invalid', 'a project secret always applies to its project; only global and personal secrets are switched on or off');
  if (secret.scope === 'instance' && !(db.me.user.is_instance_admin || db.me.user.is_superadmin)) fail(403, 'forbidden', 'global secrets are managed by instance administrators');
  if (secret.scope === 'personal') need(sandbox, 'write');
  const on = new Set(secret.on || []);
  if (body.enabled !== on.has(sandbox.id)) {
    if (body.enabled) on.add(sandbox.id);
    else on.delete(sandbox.id);
    secret.on = [...on];
    audit(db, body.enabled ? 'vault.agent.enable' : 'vault.agent.disable', secret.id, `${secret.name} → ${sandbox.slug}`);
    db.announceSecrets(secret.sandbox);
  }
  return agentView(db, secret, sandbox);
});
route('POST', `/api/sandboxes/${ID}/agent-secrets`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  const scope = body.scope || 'sandbox';
  if (!['sandbox', 'instance', 'personal'].includes(scope)) fail(422, 'invalid', 'scope must be sandbox, instance or personal');
  if (scope === 'instance' && !(db.me.user.is_instance_admin || db.me.user.is_superadmin)) fail(403, 'forbidden', 'global secrets are managed by instance administrators');
  if (scope !== 'instance') need(sandbox, 'write');
  validateAgent(body, true);
  const me = db.me.user.login;
  const sameScope = (s) => s.scope === scope && (scope === 'sandbox' ? s.sandbox === sandbox.id : scope === 'personal' ? s.owner === me : true);
  if (vaultOf(db).agent.some((s) => s.name === body.name && sameScope(s))) fail(409, 'conflict', `an agent secret named ${body.name} already exists in this scope`);
  const secret = { id: `as_${db.nextId++}`, sandbox: scope === 'sandbox' ? sandbox.id : null, scope, owner: scope === 'personal' ? me : undefined, on: scope === 'sandbox' ? undefined : [sandbox.id], name: body.name, description: body.description || '', hosts: body.hosts || [], rules: body.rules || [], injection: body.injection || 'none', header_name: body.header_name || null, username: body.username || null, value: body.value, created_by: db.me.user.login, updated_at: new Date().toISOString(), value_updated_at: new Date().toISOString(), last_used_at: null, requested_hosts: [], requested_by: null, auto_allow: body.auto_allow !== false };
  vaultOf(db).agent.push(secret);
  audit(db, 'vault.agent.create', secret.id, `${secret.name} → ${secret.hosts.join(', ') || 'no hosts yet'}`);
  // Announced like the server: open pages read their lists and the sandboxes again (SPEC-704).
  db.announceSecrets(secret.sandbox);
  return json(201, agentView(db, secret, sandbox));
});
route('PATCH', `/api/agent-secrets/${ID}`, ({ db, p, body }) => {
  const secret = agentSecret(db, p[0]);
  const sandbox = secret.sandbox ? sandboxOf(db, secret.sandbox) : db.sandboxes[0];
  if (secret.scope === 'sandbox') need(sandbox, 'write');
  validateAgent(body, false, secret.name);
  if (body.username && (body.injection || secret.injection) !== 'basic') fail(422, 'invalid', 'a user name is only for Basic credentials: put a login\'s user name in the notes');
  // A production secret is never set up by agents (SPEC-216 SSA-004).
  if (body.auto_allow === true && secret.cd_prod) fail(409, 'conflict', PRODUCTION_SECRET);
  // Nor sent to a host (update_agent_secret, SPEC-308; no production secret has one, ADR-0324).
  if (body.hosts && body.hosts.length && secret.cd_prod) fail(409, 'conflict', PRODUCTION_SECRET);
  const sameHosts = (a, b) => a.length === b.length && a.every((x) => b.includes(String(x).toLowerCase()));
  if (body.expect_hosts && !sameHosts(body.expect_hosts, secret.hosts)) fail(409, 'conflict', `its hosts changed since you opened it (now ${secret.hosts.join(', ') || 'none'}): reload and edit again`);
  delete body.expect_hosts;
  // Hosts as the server reads them (`HostPattern`): no scheme, path or default port, any case.
  const hostOf = (host) => String(host).trim().toLowerCase().replace(/^https?:\/\//, '').replace(/\/.*$/, '').replace(/:443$/, '');
  const bound = secret.hosts.map(hostOf);
  const widens = (body.auto_allow === true && !secret.auto_allow) || (body.hosts || []).some((host) => !bound.includes(hostOf(host)));
  const refused = widens && needFreshToWiden(db, secret);
  if (refused) return refused;
  for (const key of ['name', 'description', 'hosts', 'rules', 'injection', 'header_name', 'username', 'value', 'auto_allow']) if (body[key] !== undefined) secret[key] = body[key];
  secret.updated_at = new Date().toISOString();
  audit(db, 'vault.agent.update', secret.id, secret.name);
  db.announceSecrets(secret.sandbox);
  return agentView(db, secret, sandbox);
});
route('POST', `/api/agent-secrets/${ID}/reveal`, ({ db, p, body }) => {
  const secret = agentSecret(db, p[0]);
  const sandbox = secret.sandbox ? sandboxOf(db, secret.sandbox) : db.sandboxes[0];
  if (!agentView(db, secret, sandbox).can_manage) fail(403, 'forbidden', 'only people who manage this secret read it');
  const refused = needFresh(db);
  if (refused) return refused;
  audit(db, body.purpose === 'copy' ? 'vault.agent.copy' : 'vault.agent.reveal', secret.id, secret.name);
  return revealed(body, keyFileOf(secret.value), [secret.username && `User name: ${secret.username}`, secret.description].filter(Boolean).join('\n\n'));
});
route('POST', `/api/agent-secrets/${ID}/request`, ({ db, p, body }) => {
  const secret = agentSecret(db, p[0]);
  const sandbox = secret.sandbox ? sandboxOf(db, secret.sandbox) : db.sandboxes[0];
  if (!agentView(db, secret, sandbox).can_manage) fail(403, 'forbidden', 'only people who manage this secret answer its requests');
  if (!secret.requested_hosts.length) fail(409, 'conflict', 'no hosts wait to be allowed for this secret');
  const asked = secret.requested_hosts;
  const seen = (body.hosts || []).map((h) => String(h).toLowerCase());
  if (seen.length !== asked.length || !asked.every((h) => seen.includes(h))) fail(409, 'conflict', `an agent changed the request meanwhile: reload to see the hosts that wait (${asked.join(', ')})`);
  // In the server's order (requests.rs, env_files.rs): a production secret right after the conflict.
  if (body.allow && secret.cd_prod) fail(409, 'conflict', PRODUCTION_SECRET);
  const refused = body.allow && needFreshToWiden(db, secret);
  if (refused) return refused;
  const hosts = [...new Set([...secret.hosts, ...asked])];
  if (body.allow && hosts.length > 16) fail(422, 'invalid', 'at most 16 hosts');
  if (body.allow) secret.hosts = hosts;
  secret.requested_hosts = [];
  secret.requested_by = null;
  audit(db, body.allow ? 'vault.agent.allow' : 'vault.agent.dismiss', secret.id, `${secret.name} → ${asked.join(', ')}`);
  return agentView(db, secret, sandbox);
});
// SPEC-440: a person allows (after the two-factor code) or dismisses the copy an agent asked for.
route('POST', `/api/sandboxes/${ID}/agent-secrets/${ID}/copy`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  const secret = agentSecret(db, p[1]);
  const view = agentView(db, secret, sandbox);
  if (!view.can_manage) fail(403, 'forbidden', 'only people who manage this secret answer its requests');
  const req = view.copy_request;
  if (!req) fail(409, 'conflict', 'no copy of this secret waits for this project');
  const seen = (body.hosts || []).map((h) => String(h).toLowerCase());
  if (body.name !== req.name || seen.length !== req.hosts.length || !req.hosts.every((h) => seen.includes(h))) fail(409, 'conflict', `an agent changed the request meanwhile: reload to see the copy that waits (${req.name} on ${req.hosts.join(', ')})`);
  const detail = `${secret.name} → ${req.name} on ${req.hosts.join(', ')} (asked by ${req.requested_by})`;
  need(sandbox, 'write');
  if (body.allow) {
    if (!secret.cd_prod) fail(409, 'conflict', `${secret.name} is no longer a production secret: dismiss the request; agents ask for its hosts instead`);
    const refused = needFresh(db);
    if (refused) return refused;
    if (vaultOf(db).agent.some((s) => s.name === req.name && s.scope === 'sandbox' && s.sandbox === sandbox.id)) fail(409, 'conflict', `an agent secret named ${req.name} already exists in this project`);
    const now = new Date().toISOString();
    checkAgentAssignment(req.name);
    const copy = { id: `as_${db.nextId++}`, sandbox: sandbox.id, scope: 'sandbox', name: req.name, description: `Copy of ${secret.name} for agents (asked by ${req.requested_by}${req.reason ? `: ${req.reason}` : ''})`, hosts: [...req.hosts], injection: secret.injection, header_name: secret.header_name, username: secret.username, value: secret.value, created_by: db.me.user.login, updated_at: now, value_updated_at: now, last_used_at: null, requested_hosts: [], requested_by: null, env_files: 'no', env_requested_by: null, auto_allow: false };
    vaultOf(db).agent.push(copy);
    audit(db, 'vault.agent.create', copy.id, `${copy.name} → ${copy.hosts.join(', ')}, copy of ${secret.name}`);
  }
  delete secret.copy_requests[sandbox.id];
  audit(db, body.allow ? 'vault.agent.copy_allow' : 'vault.agent.copy_dismiss', secret.id, detail);
  return agentView(db, secret, sandbox);
});
route('POST', `/api/agent-secrets/${ID}/env`, ({ db, p, body }) => {
  const secret = agentSecret(db, p[0]);
  const sandbox = secret.sandbox ? sandboxOf(db, secret.sandbox) : db.sandboxes[0];
  if (!agentView(db, secret, sandbox).can_manage) fail(403, 'forbidden', 'only people who manage this secret answer its requests');
  const state = secret.env_files || 'no';
  if (body.env_files !== state || (body.env_requested_by || null) !== (secret.env_requested_by || null)) fail(409, 'conflict', 'the secret changed since you looked: reload and answer again');
  if (body.allow && secret.cd_prod) fail(409, 'conflict', PRODUCTION_SECRET);
  if (state === 'no') fail(409, 'conflict', 'no agent asks to copy this secret into .env files');
  if (state === 'allowed' && body.allow) return agentView(db, secret, sandbox);
  const refused = body.allow && needFreshToWiden(db, secret);
  if (refused) return refused;
  audit(db, body.allow ? 'vault.agent.env_allow' : state === 'asked' ? 'vault.agent.env_dismiss' : 'vault.agent.env_revoke', secret.id, `${secret.name} → .env files`);
  secret.env_files = body.allow ? 'allowed' : 'no';
  secret.env_requested_by = null;
  return agentView(db, secret, sandbox);
});
route('POST', `/api/agent-secrets/${ID}/cd-prod`, ({ db, p, body }) => {
  const secret = agentSecret(db, p[0]);
  const sandbox = secret.sandbox ? sandboxOf(db, secret.sandbox) : db.sandboxes[0];
  if (!agentView(db, secret, sandbox).can_manage) fail(403, 'forbidden', 'only people who manage this secret allow it for production deploys');
  if (body.allow && secret.auto_allow) fail(409, 'conflict', 'agents set this secret up, so production deploys already get it: turn that off in Edit first to keep it for production deploys only');
  // A production secret is exclusive (ADR-0109): not while agents can use it.
  if (body.allow && ((secret.env_files || 'no') === 'allowed' || secret.hosts.length)) fail(409, 'conflict', 'agents can use this secret (copies into .env files or hosts the proxy sends it to): revoke those, or add a separate secret for production deploys');
  if (Boolean(secret.cd_prod) !== Boolean(body.allow)) {
    const refused = body.allow && needFreshToWiden(db, secret);
    if (refused) return refused;
    audit(db, body.allow ? 'vault.agent.cd_prod_allow' : 'vault.agent.cd_prod_revoke', secret.id, `${secret.name} → production CD runs`);
    secret.cd_prod = Boolean(body.allow);
  }
  return agentView(db, secret, sandbox);
});
route('DELETE', `/api/agent-secrets/${ID}`, ({ db, p }) => {
  const secret = agentSecret(db, p[0]);
  if (secret.scope === 'sandbox') need(sandboxOf(db, secret.sandbox), 'write');
  vaultOf(db).agent = vaultOf(db).agent.filter((s) => s !== secret);
  audit(db, 'vault.agent.delete', secret.id, secret.name);
  db.announceSecrets(secret.sandbox);
  return json(204);
});

// Project variables (SPEC-275): non-secret values in plain.
const RESERVED_VARIABLE = /^(PATH|HOME|USER|LOGNAME|SHELL|TERM|COLORTERM|LANG|LANGUAGE|PWD|OLDPWD|TMPDIR|TMP|TEMP|PORT|HOSTNAME|EDITOR|VISUAL|PAGER|IFS|PS1|PS2|PROMPT_COMMAND|ENV|BASH_ENV|CDPATH|HTTP_PROXY|HTTPS_PROXY|ALL_PROXY|NO_PROXY|FTP_PROXY|REQUESTS_CA_BUNDLE|CURL_CA_BUNDLE|DISABLE_AUTOUPDATER)$|^(YULIUS_|CLAUDE_|ANTHROPIC_|GIT_|SSL_|NODE_|NPM_CONFIG_|LD_|DYLD_|XDG_|LC_|BASH_|ZSH_)/;
// A person's own Anthropic keys stay allowed under the reserved ANTHROPIC_ (ADR-0292).
const reservedVariable = (name) => RESERVED_VARIABLE.test(name) && !(/^ANTHROPIC_(API_KEY|AUTH_TOKEN)_[A-Z0-9_]+$/.test(name) && !name.endsWith('_FILE'));
const variablesOf = (db, sandbox) => {
  // sandbox-3 (read access) starts with one, for the reader's view.
  db.variables = db.variables || { sb_three: [{ name: 'APP_REGION', value: 'eu-west-1', description: 'Where the app runs', updated_by: 'anna-q', updated_at: new Date().toISOString() }] };
  db.variables[sandbox.id] = db.variables[sandbox.id] || [];
  return db.variables[sandbox.id];
};
route('GET', `/api/sandboxes/${ID}/variables`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  const variables = [...variablesOf(db, sandbox)].sort((a, b) => a.name.localeCompare(b.name));
  return { variables, can_manage: (RANK[sandbox.access] || 0) >= RANK.write };
});
route('PUT', `/api/sandboxes/${ID}/variables`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  const held = variablesOf(db, sandbox);
  const out = { created: [], changed: [], unchanged: [], existing: [] };
  const inputs = body.variables || [];
  // The server's checks (crates/yulius-app/src/variables.rs), all before anything is written.
  if (inputs.length > 200) fail(422, 'invalid', 'at most 200 variables at once');
  const seen = new Set();
  for (const input of inputs) {
    if (!/^[A-Z][A-Z0-9_]{0,63}$/.test(input.name || '') || reservedVariable(input.name)) fail(422, 'invalid', `invalid name ${JSON.stringify(input.name)}: capital letters, digits and _, starting with a letter, not a reserved name`);
    if (seen.has(input.name)) fail(422, 'invalid', `${input.name} is given twice`);
    seen.add(input.name);
    if (new TextEncoder().encode(input.value || '').length > 4096) fail(422, 'invalid', `${input.name}: the value is longer than 4096 bytes`);
    if (/[\u0000-\u001f\u007f]/.test(input.value || '')) fail(422, 'invalid', `${input.name}: a variable is one line, without control characters`);
    if ([...(input.description || '').trim()].length > 1000) fail(422, 'invalid', `${input.name}: the description is longer than 1000 characters`);
    if (vaultOf(db).agent.some((s) => s.name === input.name && (s.scope === 'sandbox' ? s.sandbox === sandbox.id : s.scope === 'instance' && (s.on || []).includes(sandbox.id)))) fail(409, 'conflict', `${input.name} is an agent secret of this project: a name is either a secret or a variable; nothing was set`);
  }
  if (held.length + inputs.filter((i) => !held.some((v) => v.name === i.name)).length > 200) fail(422, 'invalid', 'a project holds at most 200 variables; nothing was set');
  for (const input of inputs) {
    const now = new Date().toISOString();
    const before = held.find((v) => v.name === input.name);
    if (before && body.only_new) { out.existing.push(input.name); continue; }
    const description = input.description != null ? input.description.trim() : (before ? before.description : '');
    if (!before) {
      held.push({ name: input.name, value: input.value, description, updated_by: db.me.user.login, updated_at: now });
      out.created.push(input.name);
      audit(db, 'variable.create', sandbox.id, input.name);
    } else if (before.value !== input.value || before.description !== description) {
      const fields = [before.value !== input.value && 'value', before.description !== description && 'description'].filter(Boolean);
      Object.assign(before, { value: input.value, description, updated_by: db.me.user.login, updated_at: now });
      out.changed.push(input.name);
      audit(db, 'variable.update', sandbox.id, `${input.name} (${fields.join(', ')})`);
    } else out.unchanged.push(input.name);
  }
  return out;
});
route('DELETE', `/api/sandboxes/${ID}/variables/${ID}`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  const held = variablesOf(db, sandbox);
  const at = held.findIndex((v) => v.name === p[1]);
  if (at < 0) fail(404, 'not_found', 'not found');
  held.splice(at, 1);
  audit(db, 'variable.delete', sandbox.id, p[1]);
  return json(204);
});

// A personal server exists only for its owner (SPEC-332); every sandbox for the team is an
// administrator's, the rest anyone's who may write here.
const mcpOut = ({ sandbox: _s, owner: _o, ...m }) => ({ audience: 'team', ...m });
const mcpMine = (db, m) => !m.owner || m.owner === db.me.user.id;
const mcpPlace = (db, scope, audience) => { if (scope === 'instance' && audience !== 'personal' && !db.me.user.is_instance_admin) fail(403, 'forbidden', 'instance servers need an instance administrator'); };
route('GET', `/api/sandboxes/${ID}/mcp`, ({ db, p }) => db.mcp.filter((m) => (m.scope === 'instance' || m.sandbox === p[0]) && mcpMine(db, m)).map(mcpOut));
route('POST', `/api/sandboxes/${ID}/mcp`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(body.name || '') || body.name.toLowerCase() === 'yulius') fail(422, 'invalid', 'invalid or reserved server name');
  mcpPlace(db, body.scope, body.audience);
  db.nextId += 1;
  const personal = body.audience === 'personal';
  const m = { id: `mcp_${db.nextId}`, sandbox: p[0], scope: body.scope === 'instance' ? 'instance' : 'sandbox', audience: personal ? 'personal' : 'team', owner: personal ? db.me.user.id : null, name: body.name, transport: body.transport, command: body.command || null, args: body.args || [], url: body.url || null, env_keys: Object.keys(body.env || {}), header_keys: Object.keys(body.headers || {}), enabled: body.enabled !== false, origin: 'person' };
  db.mcp.push(m);
  return json(201, mcpOut(m));
});
route('PUT', `/api/mcp/${ID}`, ({ db, p, body }) => {
  const m = db.mcp.find((x) => x.id === p[0]);
  if (!m || !mcpMine(db, m)) fail(404, 'not_found', 'not found');
  mcpPlace(db, m.scope, m.audience);
  // Scope and audience move the server (MSC-006); making it personal makes the caller its owner.
  if (body.scope || body.audience) {
    const scope = body.scope || m.scope;
    const audience = body.audience || m.audience || 'team';
    mcpPlace(db, scope, audience);
    if (scope === 'sandbox' && m.scope === 'instance') m.sandbox = body.sandbox || fail(422, 'invalid', 'name the sandbox');
    Object.assign(m, { scope, audience, owner: audience === 'personal' ? m.owner || db.me.user.id : null });
  }
  // A .mcp.json server becomes a person's when what it runs changes (SPEC-218 MOR-003): a stdio
  // command or arguments with its environment replaced, or an HTTP URL.
  if (m.origin === 'mcp_json') {
    const stdio = body.transport === 'stdio';
    const changed = body.transport !== m.transport || (stdio
      ? (body.command ?? '').trim() !== (m.command ?? '') || JSON.stringify(body.args || []) !== JSON.stringify(m.args)
      : (body.url ?? null) !== m.url);
    if (changed && (!stdio || body.env || !m.env_keys.length)) {
      m.origin = 'person';
      if (!body.env) m.env_keys = []; // the file's environment does not outlive the take-over
    }
  }
  Object.assign(m, { name: body.name, transport: body.transport, command: body.command ?? null, args: body.args || [], url: body.url ?? null });
  if (body.enabled !== undefined) m.enabled = Boolean(body.enabled);
  // Secrets are write-only: an omitted map keeps the stored values, a given map replaces them.
  if (body.env) m.env_keys = Object.keys(body.env);
  if (body.headers) m.header_keys = Object.keys(body.headers);
  return mcpOut(m);
});
route('DELETE', `/api/mcp/${ID}`, ({ db, p }) => {
  if (!db.mcp.some((m) => m.id === p[0] && mcpMine(db, m))) fail(404, 'not_found', 'not found');
  db.mcp = db.mcp.filter((m) => m.id !== p[0]);
  return json(204);
});
route('POST', `/api/mcp/${ID}/test`, ({ db, p }) => {
  const m = db.mcp.find((x) => x.id === p[0]);
  if (!m || !mcpMine(db, m)) fail(404, 'not_found', 'not found');
  mcpPlace(db, m.scope, m.audience);
  // Tests see which servers were tested (`__yuliusMock.mcpTests`).
  (db.mcpTests ||= []).push(m.id);
  if (m.origin === 'mcp_json' && m.transport === 'stdio') return { ok: false, tools: [], error: 'this server came from the repository’s .mcp.json, which agents can write, so the Test does not run its command on the Yulius host; check the whole command line, change it and enter its environment again to test it' };
  return m.name === 'apify' ? { ok: false, tools: [], error: 'APIFY_TOKEN rejected (401)' } : { ok: true, tools: ['search_knowledge', 'get_customer', 'list_feedback', 'get_product_doc'], error: null };
});

export { commandsOf, reservedVariable };
