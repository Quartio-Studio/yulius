// Shared pieces of the mock: time units, errors, JSON answers and the route table.


const MIN = 60e3;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;
const ORIGIN = window.location.origin;
// Where the mock's sandboxes live, and its composer attachments as an upload reports them
// (SPEC-043).
const MOCK_SANDBOXES = '/srv/yulius/sandboxes';
// Where the mock's own upload routes put files (as the server reports them).
const MOCK_UPLOADS = '/var/lib/yulius/sandboxes';
const MOCK_ATTACHMENTS = `${MOCK_SANDBOXES}/sb_studio/attachments/drafts/usr_mkarp`;
// A file gone since (drafts are removed after a week).
const MOCK_GONE = new Set([`${MOCK_ATTACHMENTS}/old-mockup.png`]);
// A 1×1 PNG served for every attached image.
const MOCK_PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==';

const enc = new TextEncoder();
const iso = (msAgo) => new Date(Date.now() - msAgo).toISOString();
const isoIn = (msAhead) => new Date(Date.now() + msAhead).toISOString();
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const LIVE = new Set(['queued', 'starting', 'running', 'switching', 'waiting_capacity', 'stopping']);

class MockError extends Error {
  constructor(status, code, message) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

const fail = (status, code, message) => { throw new MockError(status, code, message); };
const clone = (value) => JSON.parse(JSON.stringify(value));

// Named delivery presets, as `GET /api/delivery/presets` returns them (yulius-domain).
const PRESETS = {
  standard: { preset: 'standard', integration_branch: 'dev', production_branch: 'main', merge: 'squash', promote: 'merge_commit', auto_promote: false, require_checks: true, environments: [{ name: 'dev', after: 'integration', command: null, verify: 'manual' }] },
  product: { preset: 'product', integration_branch: 'quartio', production_branch: 'main', merge: 'merge', promote: 'fast_forward', auto_promote: false, require_checks: true, environments: [{ name: 'dev-vm', after: 'integration', command: null, verify: 'manual' }, { name: 'rollout', after: 'production', command: null, verify: 'manual' }] },
  studio: { preset: 'studio', integration_branch: 'quartio', production_branch: 'main', merge: 'merge', promote: 'fast_forward', auto_promote: true, require_checks: false, environments: [] },
};

/** Server-side relabeling: a named preset stays only while every setting equals its defaults. */
function relabel(profile) {
  const named = PRESETS[profile.preset];
  const p = { ...profile, require_checks: profile.require_checks ?? (profile.preset === 'studio' ? false : true) };
  if (!named) return { ...p, preset: 'custom' };
  const same = JSON.stringify({ ...p, preset: '' }) === JSON.stringify({ ...named, preset: '' });
  return same ? p : { ...p, preset: 'custom' };
}

const ENV_NAME_RE = /^[a-z0-9][a-z0-9_-]{0,63}$/;
const BRANCH_RE = /^[A-Za-z0-9._/-]{1,200}$/;

/** PATCH /api/sandboxes/{sid} profile validation (subset of the server's rules). */
function validateProfile(profile) {
  if (!profile || typeof profile !== 'object') fail(422, 'invalid', 'profile is required');
  for (const key of ['integration_branch', 'production_branch']) if (!BRANCH_RE.test(profile[key] || '')) fail(422, 'invalid', `invalid branch name: ${profile[key] || ''}`);
  if (profile.integration_branch === profile.production_branch) fail(422, 'invalid', 'integration and production branches must differ');
  if (!['squash', 'merge', 'rebase'].includes(profile.merge)) fail(422, 'invalid', 'merge must be squash, merge or rebase');
  if (!['merge_commit', 'fast_forward'].includes(profile.promote)) fail(422, 'invalid', 'promote must be merge_commit or fast_forward');
  const envs = Array.isArray(profile.environments) ? profile.environments : [];
  if (envs.length > 8) fail(422, 'invalid', 'at most 8 environments');
  const seen = new Set();
  for (const env of envs) {
    if (!ENV_NAME_RE.test(env.name || '')) fail(422, 'invalid', `invalid environment name: ${env.name || ''}`);
    if (seen.has(env.name)) fail(422, 'invalid', `duplicate environment: ${env.name}`);
    seen.add(env.name);
    if (env.command !== null && env.command !== undefined && (!String(env.command).trim() || /[\r\n]/.test(env.command) || env.command.length > 2000)) fail(422, 'invalid', `invalid command for ${env.name}`);
    if (env.verify === 'command' && !env.command) fail(422, 'invalid', `${env.name}: verify "command" needs a command`);
  }
}

function json(status, body) {
  if (status === 204) return new Response(null, { status });
  return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
}

// ------------------------------------------------------------------ HTTP routes

const R = [];
const route = (method, pattern, handler) => R.push([method, new RegExp(`^${pattern}$`), handler]);
const ID = '([^/]+)';

export { clone, DAY, delay, enc, fail, HOUR, ID, iso, isoIn, json, LIVE, MIN, MOCK_ATTACHMENTS, MOCK_GONE, MOCK_PNG, MOCK_SANDBOXES, MOCK_UPLOADS, MockError, ORIGIN, PRESETS, R, relabel, route, validateProfile };
