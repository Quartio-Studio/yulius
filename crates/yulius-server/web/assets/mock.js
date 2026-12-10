// Mock backend for ?mock=1: an in-memory implementation of docs/api.md with fake
// WebSockets (events, task/shell/login terminals, sandbox browser). It lets the UI be
// exercised without `yulius serve` and documents the real response shapes (the routes
// here are checked against the server router by crates/yulius/tests/ui_contract.rs).
// Everything here is synthetic data.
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

import { counter, taskInfo } from './status.js';
import { DEFAULT_EFFORT } from './models.js';
import { plausibleEmail } from './format.js';
import { agentOfHarness, agentOfProvider, aName } from './agents.js';
import { parsePrompt } from './promptparts.js';
import { apply as applyOp, transform as transformOp, isNoop as noopOp, replacement } from './livetext.js';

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

// ------------------------------------------------------------------ seed data

const PLAN = ['Write task spec', 'Design the API', 'Implement checkout API', 'Write tests', 'Wire the UI', 'QA in the browser', 'Open PR'];

function makeSteps(taskId, done, current, total = PLAN.length) {
  const steps = [];
  for (let i = 0; i < total; i += 1) {
    let status = 'pending';
    if (i < done) status = 'done';
    else if (i === done && current) status = 'in_progress';
    steps.push({
      id: `${taskId}-s${i + 1}`,
      ordinal: i + 1,
      title: PLAN[i] || `Step ${i + 1}`,
      status,
      note: status === 'in_progress' ? 'Handlers for /cart and /checkout; Stripe test keys only.' : status === 'done' && i === 0 ? 'Spec at docs/specs/2026-10-07-checkout-api.md' : '',
      updated_by: i < done ? (i % 2 ? 'task #12 (claude)' : 'mkarp') : status === 'in_progress' ? 'task #12 (claude)' : '',
      updated_at: status === 'pending' ? null : iso((total - i) * 11 * MIN),
      // The one step that cannot be split declares a larger effort (STP-006).
      effort: PLAN[i] === 'Implement checkout API' ? 3 : 1,
    });
  }
  return steps;
}

function seed(params) {
  const role = params.get('role') || 'superadmin';
  // `github_linked=0`: the signed-in account has no GitHub link. Like the server, only the
  // superadmin still sees every sandbox (ACC-012); anyone else sees none.
  const linked = params.get('github_linked') !== '0';
  const db = {
    setupRequired: params.get('setup') === '1',
    // `recovery=1`: setup issues a recovery code, as the server does (SPEC-283).
    setupRecoveryCode: params.get('recovery') === '1' ? '246810' : null,
    signedIn: params.get('signedout') !== '1',
    me: {
      user: {
        id: 'usr_1', login: 'mkarp', display_name: 'Michal Karp', avatar_url: null,
        is_superadmin: role === 'superadmin', is_instance_admin: role !== 'member', github_linked: linked,
        // Whether teammates ask before taking control of mkarp's tasks (SPEC-510 TKC-003).
        control_ask_first: false,
      },
      csrf_token: 'mock-csrf-token',
      instance: { owner_login: 'Quartio-Studio', owner_kind: 'org', public_url: ORIGIN, github_configured: params.get('github') !== '0', contained: params.get('contained') !== '0', upload_max_bytes: 1024 * 1024 * 1024 },
    },
    sandboxes: [],
    tasks: [],
    recovery: { available: true, locked: false, attempts_left: 3 },
    eventSockets: new Set(),
    sessions: new Map(),
    browsers: new Map(),
    shells: new Map(), // id → {id, sandbox_id, name, task_id, created_at, session}
    // Instance updates and the Jev key (SPEC-002 ADR-18): `update=1` (main moved on), `update=fail`
    // (main moved on and its install is rolled back), `helper=0` (no update helper), `jev=config`,
    // `deploying=1` (a CD run of studio's dev and an environment run of its dev-vm run when the build
    // is done: the update waits for them one step before it pauses tasks, SPEC-342), `deploying=drain`
    // (a deploy still runs while tasks pause: the install waits for it, no Continue without waiting),
    // `build=hold` (the build stays compiling until it is cancelled, SPEC-439).
    update: {
      current: '68b4f5f2c1d0e9a8b7c6d5e4f3a2b1c0d9e8f7a6',
      offer: ['1', 'fail'].includes(params.get('update')) ? '9c1e7d3b5a2f4e6d8c0b1a3f5e7d9c2b4a6f8e0d' : null,
      fail: params.get('update') === 'fail',
      helper: params.get('helper') !== '0',
      deploying: params.get('deploying'),
      build: params.get('build'),
      // The helper's check of the release signature (SPEC-700):
      // `signature=verified|unsigned|refused` (refused: invalid with the switch on, the build fails);
      // none by default, like a helper from before the check.
      signature: params.get('signature'),
      checkedAt: ['1', 'fail'].includes(params.get('update')) ? iso(10 * MIN) : null,
      run: null,
    },
    // Whether sandboxes get Docker (SPEC-203): `docker=rebuild` (the base lacks the host's
    // dockerd and is being rebuilt; a sandbox on its own docker.io; the update's re-check found a
    // problem), `docker=kept` (the last host check failed items but kept Docker, #674; with
    // `update=1` there is none until the update's), `docker=legacy` (sandboxes not isolated);
    // `smoke=fail` (the smoke's pull fails).
    docker: { mode: params.get('docker') || 'ok', smokeFails: params.get('smoke') === 'fail', clock: params.get('smokeclock') === 'manual' ? manualClock(Date.now()) : null, smoke: null, hostCheck: undefined },
    // The Claude Code sandboxes run (SPEC-461): `claude=incident` (runs get the host's 2.1.311,
    // which does not know the default model; a check installs 2.1.322), `claude=ahead` (the
    // newest release was refused for it too), `claude=gap` (2.1.400 lacks another offered
    // model, and running tasks are no longer moved to it), `claude=failed` (the last check
    // failed), `claude=unread` (the binary could not be read for its models), `claude=unmanaged`
    // (sandboxes are not isolated). `version` is what new runs get, `previous` what studio's #12
    // and #10 still run.
    claude: { ...claudeState(params.get('claude') || 'ok'), channelFails: params.get('claude_channel_fail') === '1' },
    // Leftovers on the disk (SPEC-215): `leftovers=none` scans to an empty list.
    leftovers: { none: params.get('leftovers') === 'none', items: null, scannedAt: null, job: null },
    githubReset: Number(params.get('github_reset')) || null,
    // `disk=low|critical` (SPEC-276 RDA-007): the server's data disk, 386 GiB, as the warning pill reads it.
    disk: params.get('disk') === 'critical'
      ? { level: 'critical', used: 370 * 1024 ** 3, total: 386 * 1024 ** 3 }
      : params.get('disk') === 'low'
        ? { level: 'low', used: 340 * 1024 ** 3, total: 386 * 1024 ** 3 }
        : { level: 'ok', used: 141 * 1024 ** 3, total: 386 * 1024 ** 3 },
    // Connection troubles (SPEC-361): none until a test calls `setConnections`; kept in
    // sessionStorage, so a reload's first read lists them as the server still would.
    connections: savedConnections(),
    jev: { key: null, setAt: null, setBy: null, config: params.get('jev') === 'config' },
    // Resource limits (SPEC-459): `limits=moved` is a 64-CPU host whose unit still pins two
    // numbers sized for the 12-CPU one it came from. A test sets `failAfterSave` for a save
    // that is applied and answers 500 (its audit entry failed).
    // The instance's address (SPEC-466): `callback=missing|unknown` is GitHub's answer about the
    // sign-in callback (a test changes `address.state`), `callback=fixed` a callback added on
    // GitHub meanwhile (missing in the first setup status, whose read makes the server ask again:
    // registered from then on), `moved=1` a move's report; `answered` counts the answers given,
    // past a hold.
    address: { state: params.get('callback') === 'fixed' ? 'missing' : params.get('callback') || 'registered', fixedOnRead: params.get('callback') === 'fixed', moved: params.get('moved') === '1', answered: 0 },
    limits: { unit: params.get('limits') === 'moved' ? { max_sessions: 8, sandbox_disk_gb: 300 } : {}, kept: false, settings: {}, runningMemory: 660, failAfterSave: false },
    // The move to another host (SPEC-470): `move=…` (see the header). A test changes `stepMs` (the
    // pace of the helper and the command) and `ackMs` (when an untaken request is "unanswered").
    migration: migrationState(params.get('move') || ''),
    // The instance Vidoc key (SPEC-195): `vidoc=config` (YULIUS_VIDOC_API_KEY_FILE is set).
    protectPatchFail: params.get('protect_patch_fail') === '1',
    // The personal Telegram channel (SPEC-498): `telegram=1` (a bot is set), `telegram=linked`
    // (and the signed-in person's chat is linked). `__yuliusMock.telegramStart(text)` is a message
    // the bot receives, as `/start <code>` from the person's chat.
    telegram: {
      bot: params.get('telegram') ? 'yulius_mock_bot' : null, setAt: params.get('telegram') ? '2026-11-07T08:00:00Z' : null, setBy: params.get('telegram') ? 'mkarp' : null,
      linkedAt: params.get('telegram') === 'linked' ? '2026-11-07T09:00:00Z' : null, code: null,
      choices: { needs_you: true, done: false, failed: false, account: false, digest: true },
    },
    // The end-of-day digest (SPEC-512 part 3): the instance's setting and the person's latest
    // digest (`digest=1` starts with one). `__yuliusMock.sendDigest()` makes a new one and sends
    // `digest.ready`, as the server's daily run does.
    digest: { setting: { enabled: false, at: '18:00', park_idle_hours: null }, latest: params.get('digest') ? mockDigest('dg_mock_1') : null },
    notices: { list: [], reads: 0, dismissed: [] },
    // Handoffs between sandboxes (SPEC-512 part 5): `handoff=1` seeds a request on #12 and a
    // provenance on #11.
    handoffs: mockHandoffs(params.get('handoff'), params.get('handoff') === 'long'),
    vidoc: { key: null, setAt: null, setBy: null, config: params.get('vidoc') === 'config', offAt: params.get('vidoc_off') ? '2026-10-30T09:00:00Z' : null, offBy: params.get('vidoc_off') ? 'superadmin' : null, fail: params.get('vidoc_fail') === '1', repo: params.get('vidoc_repo'), patchFail: params.get('vidoc_patch_fail') === '1' },
    // fail=<path> answers 500 to GET requests of that exact path, to show how a view says a load
    // failed (in place, naming what failed, with Try again; #147). A test may set `failPath` later;
    // `failedReads` counts the GET requests failed on purpose.
    failPath: params.get('fail') || null,
    failedReads: 0,
    // failpost=<path> answers 500 to POST requests of that path, to show how an action says it
    // failed; `failedPosts` counts them.
    failPostPath: params.get('failpost') || null,
    failedPosts: 0,
    // hold=<path> keeps GET requests of that path waiting until `release()`, and holdpost=<path>
    // its POST, PATCH and PUT requests.
    holdPath: params.get('hold') || null,
    holdPostPath: params.get('holdpost') || null,
    vaultUnlocked: params.get('vault') === 'unlocked',

    nextId: 100,
    // Account sign-ins by login id, and the ids a person cancelled (SPEC-243).
    logins: new Map(),
    loginCancels: [],
    // Accounts added here that never signed in: they hold no credential.
    unsignedAccounts: new Set(),
    // Codex subscriptions made with an OpenAI API key: no usage windows (SPEC-503 CDX-008).
    codexKeyAccounts: new Set(),
    // Rolls of the next harness draws, in order (tests; SPEC-520 RHM-001).
    harnessRolls: [],
  };
  // Product: the product preset with a dev-vm deploy command (so it is "custom"): exercises
  // command runs plus manual confirmation. Studio: continuous, no environments.
  const productProfile = relabel({ ...clone(PRESETS.product), environments: [{ name: 'dev-vm', after: 'integration', command: 'node scripts/deployer.mjs --target dev-vm', verify: 'manual' }, { name: 'rollout', after: 'production', command: null, verify: 'manual' }] });
  db.sandboxes = [
    { id: 'sb_studio', slug: 'studio', name: 'studio', repo: { owner: 'Quartio-Studio', name: 'studio', url: 'https://github.com/Quartio-Studio/studio' }, access: role === 'member' ? 'write' : 'admin', default_branch: 'main', profile: clone(PRESETS.studio), onboarding: 'ready', port_base: 20000, port_count: 20, counts: { running: 0, needs_attention: 0, queued: 0 } },
    { id: 'sb_product', slug: 'product', name: 'product', repo: { owner: 'Quartio-Studio', name: 'product', url: 'https://github.com/Quartio-Studio/product' }, access: role === 'member' ? 'write' : 'admin', default_branch: 'main', profile: productProfile, onboarding: 'ready', port_base: 20020, port_count: 20, counts: { running: 0, needs_attention: 0, queued: 0 } },
    { id: 'sb_three', slug: 'sandbox-3', name: 'sandbox-3', repo: { owner: 'Quartio-Studio', name: 'sandbox-3', url: 'https://github.com/Quartio-Studio/sandbox-3' }, access: 'read', default_branch: 'main', profile: clone(PRESETS.standard), onboarding: 'not_needed', port_base: 20040, port_count: 20, counts: { running: 0, needs_attention: 0, queued: 0 } },
  ];
  const t = (sandbox, number, title, harness, status, activity, extra = {}) => {
    const id = `tsk_${sandbox.slice(3)}_${number}`;
    const done = extra.done ?? Math.min(PLAN.length, number % 5);
    const current = extra.current ?? (LIVE.has(status) && status !== 'queued');
    return {
      id, sandbox_id: sandbox, number, title, harness, status, activity,
      branch: extra.branch === null ? null : `feat/${title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '')}`,
      origin: extra.origin || 'ui', created_by: { login: extra.author || 'mkarp' },
      // A task someone handed over has an owner other than its author (SPEC-070).
      ...(extra.owner ? { owner: { login: extra.owner } } : {}),
      // Created before its last change (an old task's sessions never last a negative time).
      created_at: iso(Math.max(extra.age || number * 3 * HOUR, (extra.updated ?? number * 7 * MIN) + HOUR)), updated_at: iso(extra.updated ?? number * 7 * MIN),
      archived: Boolean(extra.archived),
      account_label: LIVE.has(status) ? 'Claude #2' : null,
      stepsList: extra.noSteps ? [] : makeSteps(id, done, current),
      model: 'claude-opus-4',
      effort: 'high',
      // The prompt it started with: the text, then an `@path` line per attached file (SPEC-043).
      prompt: extra.prompt ?? title,
      delivery: extra.delivery || null, // {stage, environment, pr} once delivery started
      // Paused for subscription capacity: when the earliest window resets (ROT-010).
      resumes_at: status === 'waiting_capacity' ? new Date(Date.now() + 38 * MIN).toISOString() : null,
      ...(extra.mode ? { mode: extra.mode } : {}),
      ...(extra.attention ? { attention: extra.attention } : {}),
      // Background shells the idle agent left running (TSK-014).
      background_shells: extra.shells ?? null,
      background_shells_since: extra.shells ? new Date(Date.now() - 12 * MIN).toISOString() : null,
      // Since when it is in its state, and the start of its working stretch, which goes on through
      // the turns its background work wakes (SPEC-087): a task's last change is often newer.
      state_since: iso(extra.state ?? extra.updated ?? number * 7 * MIN),
      working_since: extra.working === undefined ? null : iso(extra.working),
    };
  };
  const pr = (number, title, state, base, checks) => ({ number, url: `https://github.com/Quartio-Studio/${number > 400 ? 'product' : 'studio'}/pull/${number}`, title, state, base, head: `feat/${title.toLowerCase().replace(/[^a-z0-9]+/g, '-')}`, checks });
  db.tasks = [
    // Goal achieved after a clean turn, no shell left: Done with a green check although its pull
    // request's checks still run (TSK-014, F 2026-10-10).
    t('sb_studio', 13, 'Improve the code', 'claude', 'running', 'done', { mode: 'goal', done: 7, current: false, updated: 6 * MIN, shells: 0, delivery: { stage: 'pr_open', environment: null, pr: pr(520, 'Improve the code', 'open', 'dev', 'pending') } }),
    // Goal achieved, but a background shell (a dev server) still runs: Working, with the shell said.
    t('sb_studio', 14, 'Start the preview server', 'claude', 'running', 'done', { mode: 'goal', done: 7, current: false, updated: 2 * MIN, shells: 1, working: 95 * MIN }),
    // Working for two hours: its last turn began a moment ago, woken by its own background work.
    t('sb_studio', 12, 'Checkout API', 'claude', 'running', 'working', { done: 2, updated: 20e3, working: 2 * HOUR + 14 * MIN, prompt: `# Checkout API\n\nBuild the checkout endpoint:\n\n- Stripe payment intents\n- an idempotency key per order\n\n@${MOCK_ATTACHMENTS}/checkout-error.png\n@${MOCK_ATTACHMENTS}/notes.txt\n@${MOCK_ATTACHMENTS}/old-mockup.png` }),
    // Finished its turn with a tested pull request (checks green) and a complete plan: "Done" (#35, #139).
    t('sb_studio', 11, '3D model viewer', 'claude', 'running', 'waiting', { done: 7, current: false, author: 'anna-q', owner: 'mkarp', delivery: { stage: 'pr_open', environment: null, pr: pr(221, '3D model viewer', 'open', 'dev', 'success') } }),
    // Its agent asked for a sign-in in the sandbox browser (the request `askBrowserSignIn` sends):
    // the flag says so itself, with the tab, for a page that never hears the request (SPEC-472).
    t('sb_studio', 10, 'AWS login for deploy', 'claude', 'running', 'needs_attention', { done: 4, attention: { kind: 'yulius', problem: 'The agent asks you to act in the sandbox\'s browser: Sign in to AWS so task #10 can deploy', action: 'Open the browser tab and do what it asks.', link: `${ORIGIN}/s/studio/browser?tab=tab-aws` } }),
    t('sb_studio', 9, 'Move to the next account', 'claude', 'switching', null, { done: 3, working: 3 * HOUR }),
    t('sb_studio', 8, 'Nightly feedback digest', 'claude', 'queued', null, { origin: 'automation', noSteps: true }),
    t('sb_studio', 7, 'Search indexing', 'claude', 'waiting_capacity', null, { done: 1 }),
    t('sb_studio', 6, 'Fix flaky checkout test', 'claude', 'starting', null, { noSteps: true, working: MIN }),
    t('sb_studio', 5, 'Docs restructure', 'claude', 'closed', null, { done: 7, current: false, updated: 5 * HOUR, delivery: { stage: 'pr_open', environment: null, pr: pr(214, 'Docs restructure', 'open', 'quartio', 'success') } }),
    t('sb_studio', 4, 'Payment webhook', 'claude', 'stopped_cancelled', null, { done: 3, current: false, updated: 9 * HOUR, delivery: { stage: 'pr_open', environment: null, pr: pr(209, 'Payment webhook', 'open', 'quartio', 'failure') } }),
    t('sb_studio', 3, 'Image pipeline', 'claude', 'stopped_crashed', null, { done: 2, current: false, updated: DAY }),
    t('sb_studio', 2, 'Legacy import', 'claude', 'failed_spawn_error', null, { noSteps: true, updated: 2 * DAY, origin: 'import' }),
    t('sb_studio', 1, 'Old landing page', 'claude', 'closed', null, { done: 7, current: false, archived: true, updated: 6 * DAY, delivery: { stage: 'production_done', environment: null, pr: pr(180, 'Old landing page', 'merged', 'quartio', 'success') } }),
    t('sb_product', 1, 'Prepare repository for Yulius', 'claude', 'closed', null, { origin: 'onboarding', done: 7, current: false, updated: 2 * DAY }),
    t('sb_product', 2, 'Pricing page', 'claude', 'closed', null, { done: 7, current: false, updated: 3 * HOUR, delivery: { stage: 'merged_integration', environment: null, pr: pr(512, 'Pricing page', 'merged', 'quartio', 'none') } }),
    t('sb_product', 3, 'Search filters', 'claude', 'closed', null, { done: 7, current: false, updated: 70 * MIN, author: 'anna-q', delivery: { stage: 'pr_open', environment: null, pr: pr(515, 'Search filters', 'open', 'quartio', 'success') } }),
    t('sb_product', 4, 'Invoice PDF export', 'claude', 'running', 'working', { done: 3, updated: 4 * MIN, working: 50 * MIN }),
    t('sb_product', 5, 'Onboarding emails', 'claude', 'closed', null, { done: 7, current: false, updated: 2 * DAY, delivery: { stage: 'production_done', environment: null, pr: pr(498, 'Onboarding emails', 'merged', 'quartio', 'none') } }),
    t('sb_product', 6, 'Team invites', 'claude', 'closed', null, { done: 7, current: false, updated: 26 * HOUR, author: 'anna-q', delivery: { stage: 'merged_integration', environment: null, pr: pr(505, 'Team invites', 'merged', 'quartio', 'none') } }),
    // Waits for #4 to be Done (TSK-012).
    t('sb_product', 7, 'Invoice emails', 'claude', 'chained', null, { noSteps: true, updated: 3 * MIN }),
    t('sb_three', 2, 'Write README', 'claude', 'closed', null, { done: 7, current: false }),
    // anna-q's request, owned by mkarp, who can only read the project now: their own task's terminal
    // stays read-only for want of write access (someone else's is watched as its transcript, SPEC-179).
    t('sb_three', 1, 'Explore data model', 'claude', 'running', 'working', { done: 1, author: 'anna-q', owner: 'mkarp', working: 7 * MIN }),
  ];
  {
    const invoices = db.tasks.find((x) => x.id === 'tsk_product_4');
    const emails = db.tasks.find((x) => x.id === 'tsk_product_7');
    if (invoices && emails) {
      chainAfter(emails, invoices);
      // A prompt typed into #4 that the scope check held (TSK-013).
      invoices.heldPrompt = { id: 'hold_1', class: 'new_scope', excerpt: 'Also add a dark mode to the invoice settings page.', percent: 92, typed_by: 'mkarp', created_at: iso(2 * MIN) };
    }
  }
  db.accounts = [
    { id: 'acc_c1', provider: 'anthropic', email: 'mkarp@example.com', label: 'Claude #1', status: 'ok', usage: { primary: { used_percent: 42.0, resets_at: isoIn(2.2 * HOUR), window_minutes: 300 }, secondary: { used_percent: 18.5, resets_at: isoIn(4 * DAY), window_minutes: 10080 }, observed_at: iso(2 * MIN) }, last_error: null, in_use_by: 1 },
    { id: 'acc_c2', provider: 'anthropic', email: 'team@example.com', label: 'Claude #2', status: 'ok', usage: { primary: { used_percent: 87.3, resets_at: isoIn(1.1 * HOUR), window_minutes: 300 }, secondary: { used_percent: 61.0, resets_at: isoIn(2 * DAY), window_minutes: 10080 }, observed_at: iso(1 * MIN) }, last_error: 'usage: Usage updates again in about 12 min.', in_use_by: 3 },
    { id: 'acc_c3', provider: 'anthropic', email: 'ops@example.com', label: 'Claude #3', status: 'relogin', usage: { primary: null, secondary: null, observed_at: null }, last_error: 'Your organization has disabled Claude subscription access for Claude Code', in_use_by: 0 },
    { id: 'acc_x1', provider: 'anthropic', email: 'pawel@example.com', label: 'Claude #4', status: 'ok', usage: { primary: { used_percent: 12.0, resets_at: isoIn(3.5 * HOUR), window_minutes: 300 }, secondary: { used_percent: 33.0, resets_at: isoIn(5 * DAY), window_minutes: 10080 }, observed_at: iso(4 * MIN) }, last_error: null, in_use_by: 2 },
    { id: 'acc_x2', provider: 'anthropic', email: 'studio@example.com', label: 'Claude #5', status: 'limited', usage: { primary: { used_percent: 99.6, resets_at: isoIn(1.9 * HOUR), window_minutes: 300 }, secondary: { used_percent: 71.0, resets_at: isoIn(3 * DAY), window_minutes: 10080 }, weekly_opus: { used_percent: 100.0, resets_at: isoIn(2 * DAY), window_minutes: 10080 }, weekly_fable: { used_percent: 100.0, resets_at: isoIn(2 * DAY), window_minutes: 10080 }, observed_at: iso(30e3) }, last_error: null, in_use_by: 0 },
    { id: 'acc_x3', provider: 'anthropic', email: null, label: 'Claude spare', status: 'ok', usage: { primary: { used_percent: 0.5, resets_at: null, window_minutes: 300 }, secondary: null, observed_at: iso(3 * DAY) }, last_error: null, in_use_by: 0 },
  ];
  seededDb = db;
  // The default workflows ship with the server (catalog/workflows/*.md, AUT-006): read-only, first.
  db.workflows = [
    { id: 'wf-feature', sandbox: null, name: 'Feature', description: 'New or changed behaviour, from a spec through review and tests to production.', when_to_use: 'The task adds or changes behaviour that users or other code rely on.', steps: ['Write the spec', 'Implement', 'Review the change', 'Test', 'Deliver to the integration branch', 'Release to production'], instructions: 'Start with the task spec. Implement only what it describes, prove it with tests, review your own diff, then deliver through the delivery profile.', gates: { require_spec: true, require_tests: true }, scope: 'instance', builtin: true },
    { id: 'wf-fix', sandbox: null, name: 'Fix', description: 'A bug fixed from a reproduction, with a regression test.', when_to_use: 'Something that used to work, or should work, behaves wrongly.', steps: ['Reproduce with a failing test', 'Fix the cause', 'Review the change', 'Deliver'], instructions: 'Reproduce the bug first, with a test that fails because of it.', gates: { require_spec: false, require_tests: true }, scope: 'instance', builtin: true },
    { id: 'wf-research', sandbox: null, name: 'Research', description: 'Investigate a question and report findings, without changing the product.', when_to_use: 'The task is a question about the product, the code or an option to choose.', steps: ['Investigate', 'Report the findings'], instructions: 'Answer with evidence. Do not change the product’s code.', gates: { require_spec: false, require_tests: false }, scope: 'instance', builtin: true },
    { id: 'wf_release', sandbox: 'sb_studio', name: 'Release notes', description: 'Collect what shipped and write the release notes.', when_to_use: '', steps: ['Collect merged pull requests', 'Write the notes'], instructions: '', gates: { require_spec: false, require_tests: false }, scope: 'sandbox', builtin: false },
  ];
  db.skills = [
    { name: 'yulius-rust-slice', description: 'Implement a vertical Rust slice with tests and docs.', source: 'repository', path: '.agents/skills/yulius-rust-slice/SKILL.md', enabled: true },
    { name: 'design', description: 'Make UI designs consistent with the Quartio design system.', source: 'repository', path: '.claude/skills/design/SKILL.md', enabled: true },
    { name: 'quartio-brand', description: 'Brand voice and visual identity for customer-facing copy.', source: 'instance', path: 'instance/skills/quartio-brand/SKILL.md', enabled: true },
    { name: 'delivery-pipeline', description: 'The one autonomous path every feature and fix takes, from a ready issue to verified production.', source: 'yulius', path: 'skills/yulius/delivery-pipeline/SKILL.md', enabled: true },
    { name: 'om-code-review', description: 'Review a diff against correctness, security, contracts and tests with a mechanical verdict.', source: 'open-mercato', path: 'skills/open-mercato/om-code-review/SKILL.md', enabled: true },
    { name: 'test-driven-development', description: 'Write the test first, watch it fail for the right reason, then the minimal code.', source: 'superpowers', path: 'skills/superpowers/test-driven-development/SKILL.md', enabled: false },
  ];
  db.automations = [
    { id: 'aut_1', sandbox: 'sb_studio', owner_id: db.me.user.id, owner_login: db.me.user.login, name: 'Daily customer feedback', cron: '0 9 * * *', utc_offset_minutes: 120, prompt: 'Create a task implementing yesterday’s customer feedback from the Quartio MCP.', workflow_id: 'wf-feature', harness: 'claude', enabled: true, supertask: false, after_task_id: null, after_task_number: null, start_rule: null, created_via: 'agent', next_run_at: isoIn(14 * HOUR), last_run: { scheduled_for: iso(10 * HOUR), state: 'task_created', task_id: 'tsk_studio_8' } },
    { id: 'aut_2', sandbox: 'sb_studio', owner_id: db.me.user.id, owner_login: db.me.user.login, name: 'Weekly dependency audit', cron: '0 7 * * 1', utc_offset_minutes: 0, prompt: 'Audit dependencies for advisories and open a PR with safe upgrades.', workflow_id: null, harness: 'claude', enabled: false, supertask: false, after_task_id: null, after_task_number: null, start_rule: null, created_via: 'ui', next_run_at: null, last_run: null },
    // A shipped automation an agent created by name (SPEC-042 OPS-010): a default all the same (SPEC-197).
    { id: 'aut_3', sandbox: 'sb_studio', owner_id: db.me.user.id, owner_login: db.me.user.login, name: 'Work through open issues', cron: '0 3 * * *', utc_offset_minutes: 120, prompt: 'Work through this repository’s open GitHub issues written by the core team or their agents.', workflow_id: null, harness: 'claude', enabled: true, supertask: false, after_task_id: null, after_task_number: null, start_rule: null, created_via: 'agent', next_run_at: isoIn(14 * HOUR), last_run: null },
  ];
  // Script watches (SPEC-630): one active with output, one ended, one another person's that failed.
  db.watches = [
    { id: 'wt_1', sandbox_id: 'sb_studio', name: 'release-check', script: 'curl -fsS https://example.com/version\necho "v2.1 is out"', every: '1h', cron: null, utc_offset_minutes: 0, expiry: '1d', timeout_seconds: 300, secrets: [], owner_id: db.me.user.id, owner: db.me.user.login, created_via: 'agent', created_at: iso(3 * DAY), state: 'active', ended_reason: null, next_run_at: isoIn(40 * MIN), last_started_at: iso(20 * MIN), last_ended_at: iso(20 * MIN), last_exit: 0, last_failure: null, last_output: 'v2.1 is out', last_errors: null, failures: 0, runs: 71, posts: 2, pending_posts: 0, can_edit: true, can_remove: true },
    { id: 'wt_2', sandbox_id: 'sb_studio', name: 'merge-queue-targets', script: '[ "$(date -u +%F)" \\< 2026-11-24 ] && exit 0\necho "#479: merge-queue targets are due"; exit 3', every: '1d', cron: null, utc_offset_minutes: 0, expiry: 'never', timeout_seconds: 60, secrets: [], owner_id: db.me.user.id, owner: db.me.user.login, created_via: 'agent', created_at: iso(5 * DAY), state: 'ended', ended_reason: 'the script said it is done (exit 3)', next_run_at: null, last_started_at: iso(2 * HOUR), last_ended_at: iso(2 * HOUR), last_exit: 3, last_failure: null, last_output: '#479: merge-queue targets are due', last_errors: null, failures: 0, runs: 5, posts: 1, pending_posts: 0, can_edit: true, can_remove: true },
    { id: 'wt_3', sandbox_id: 'sb_studio', name: 'staging-health', script: 'curl -fsS https://staging.example.com/health', every: null, cron: '*/30 * * * *', utc_offset_minutes: 60, expiry: null, timeout_seconds: 30, secrets: ['STAGING_TOKEN'], owner_id: 'u_other', owner: 'kamil', created_via: 'ui', created_at: iso(DAY), state: 'active', ended_reason: null, next_run_at: isoIn(10 * MIN), last_started_at: iso(20 * MIN), last_ended_at: iso(20 * MIN), last_exit: 7, last_failure: 'exit 7', last_output: null, last_errors: 'curl: (7) Failed to connect to staging.example.com', failures: 3, runs: 40, posts: 0, pending_posts: 0, can_edit: false, can_remove: true },
  ];
  db.mcp = [
    { id: 'mcp_quartio', sandbox: null, scope: 'instance', audience: 'team', name: 'quartio', transport: 'http', command: null, args: [], url: 'https://mcp.quartio.ai/mcp', env_keys: [], header_keys: ['Authorization'], enabled: true, origin: 'person' },
    { id: 'mcp_apify', sandbox: 'sb_studio', scope: 'sandbox', audience: 'team', name: 'apify', transport: 'stdio', command: 'npx', args: ['-y', '@apify/actors-mcp-server'], url: null, env_keys: ['APIFY_TOKEN'], header_keys: [], enabled: true, origin: 'person' },
  ];
  // AdminUser (the superadmin is not listed).
  db.users = [
    { id: 'usr_1', github_login: 'mkarp', display_name: 'Michal Karp', is_instance_admin: true, disabled: false, github_linked: true, two_factor: 'on' },
    { id: 'usr_2', github_login: 'anna-q', display_name: 'Anna', is_instance_admin: false, disabled: false, github_linked: true, two_factor: 'on' },
    { id: 'usr_3', github_login: 'new-hire', display_name: 'new-hire', is_instance_admin: false, disabled: false, github_linked: false, two_factor: 'missing' },
    { id: 'usr_4', github_login: 'old-contractor', display_name: 'old-contractor', is_instance_admin: false, disabled: true, github_linked: true, two_factor: 'pending' },
  ];
  db.runs = []; // EnvironmentRun records, newest last
  db.ci = seedCi(params);
  db.cd = seedCd();
  const pastRun = (n, env, kind, by, ago) => ({ run_id: `run_seed_${n}`, sandbox_id: 'sb_product', environment: env, kind, state: 'succeeded', command: kind === 'manual' ? null : 'node scripts/deployer.mjs --target dev-vm', commit: 'b7e9f01c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a', requested_by: by, output: kind === 'manual' ? `${by} confirmed ${env}.` : 'deploying… done in 2m 14s', exit_code: kind === 'manual' ? null : 0, started_at: iso(ago), ended_at: iso(ago - 2 * MIN), startedMs: Date.now() - ago - 1e9 });
  db.runs.push(pastRun(1, 'dev-vm', 'command', 'mkarp', 2 * DAY + HOUR), pastRun(2, 'dev-vm', 'manual', 'mkarp', 2 * DAY + 30 * MIN), pastRun(3, 'rollout', 'manual', 'anna-q', 2 * DAY - HOUR), pastRun(4, 'dev-vm', 'command', 'mkarp', 3 * HOUR));
  db.promotionPr = new Map(); // sandbox id → open promotion PR URL (merge_commit promotion)
  // `sandboxes=0`: a fresh instance with no sandbox yet; the home screen shows its first steps
  // (import a repository, create one from a template).
  // `as=<login>`: a teammate with write access, for a second window (SPEC-127).
  if (params.get('as')) {
    const login = params.get('as').replace(/[^A-Za-z0-9-]/g, '');
    Object.assign(db.me.user, { id: `usr_${login}`, login, display_name: login, is_superadmin: false, is_instance_admin: false });
  }
  if ((!linked && role !== 'superadmin') || params.get('sandboxes') === '0') {
    db.sandboxes = [];
    db.tasks = [];
  }
  // `onboarding=preparing`: `product` is being onboarded (SPEC-096); its onboarding task is #1.
  if (params.get('onboarding') === 'preparing') db.sandboxes.find((s) => s.id === 'sb_product').onboarding = 'preparing';
  // `claude=0`: no Claude account is connected (SPEC-246): nothing that runs an agent starts.
  // `onboarding=failed`: `product` waits for onboarding, whose start failed for want of one.
  if (params.get('claude') === '0') db.accounts = [];
  // `ciconfig=fallback` (SPEC-504 CFG-003, CFG-006): studio's dev has an invalid yulius.toml, so
  // its last valid one's gate runs, and its newest run says so.
  if (params.get('ciconfig') === 'fallback') {
    const studio = db.ci.sb_studio;
    studio.gate_problem = "yulius.toml line 117: [commands] gate and [[ci.jobs]] cannot both be set";
    studio.gate_fallback = '5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b';
    studio.gate.source = 'last_valid_yulius_toml';
    studio.runs[1].source = 'last_valid_yulius_toml';
    studio.runs[1].reason = "judged by the integration branch's last valid yulius.toml: its own is invalid, and that gate runs until a fix merges";
  }
  if (params.get('onboarding') === 'failed') {
    const product = db.sandboxes.find((s) => s.id === 'sb_product');
    product.onboarding = 'pending';
    Object.assign(preparationTask(db, product), { status: 'failed_no_account', neverRan: false, awaitsStart: false });
  }
  // `tasks=0`: sandboxes without any task yet (the composer then offers no start rule, SPEC-022).
  if (params.get('tasks') === '0') db.tasks = [];
  // `hold=<path>`: its GET requests wait until `__yuliusMock.release()`, which may come first;
  // `hold=frames` keeps the sandbox Chrome's picture back instead.
  if (db.holdPath || db.holdPostPath) db.held = new Promise((resolve) => { db.release = () => { db.released = true; resolve(); }; });
  // `claude_hold_read=1`: the Claude Code card's reads are answered late, the page's first included
  // (see the route).
  if (params.get('claude_hold_read') === '1') db.claude.holdRead = new Promise((resolve) => { db.claude.releaseRead = resolve; });
  // `tasks=many`: 30 more queued tasks in studio, a long "Run after" menu (SPEC-038).
  if (params.get('tasks') === 'many') {
    for (let number = 15; number < 45; number += 1) db.tasks.push(t('sb_studio', number, `Queued idea ${number}`, 'claude', 'queued', null, { noSteps: true }));
  }
  // `tasks=graph`: studio's tasks form a structure (SPEC-164): a chain #12 → #15 → #16, a rule
  // #17 over #12 and #16, a supertask #20 holding #8 and #21 in the queue, prepared #18 and #19,
  // and a rule #22 naming the archived #1. `graph=cycle` adds two tasks waiting for each other.
  if (params.get('tasks') === 'graph') {
    const find = (number) => db.tasks.find((x) => x.sandbox_id === 'sb_studio' && x.number === number);
    const add = (...args) => { const task = t('sb_studio', ...args); db.tasks.push(task); return task; };
    const cart = add(15, 'Cart totals', 'claude', 'chained', null, { noSteps: true, updated: 40 * MIN });
    const receipts = add(16, 'Receipt emails', 'claude', 'chained', null, { noSteps: true, updated: 35 * MIN });
    const release = add(17, 'Release checklist', 'claude', 'chained', null, { noSteps: true, updated: 30 * MIN });
    chainAfter(cart, find(12));
    chainAfter(receipts, cart);
    chainAfter(release, find(12), '#12 done and #16 done');
    // #14 ran after #13 and has started: its link is history, not a wait.
    chainAfter(find(14), find(13));
    add(18, 'Weekly cleanup', 'claude', 'prepared', null, { noSteps: true, updated: 25 * MIN }).start_at = isoIn(2 * DAY);
    add(19, 'Pricing experiment', 'claude', 'prepared', null, { noSteps: true, updated: 20 * MIN });
    const hardening = add(20, 'Security hardening', 'claude', 'queued', null, { noSteps: true, updated: 15 * MIN });
    hardening.supertask = true;
    hardening.heldBy = mockHeldBy(db, hardening);
    find(8).heldBy = [20];
    add(21, 'Translate the docs', 'claude', 'queued', null, { noSteps: true, updated: 10 * MIN }).heldBy = [20];
    chainAfter(add(22, 'Restore the old landing', 'claude', 'chained', null, { noSteps: true, updated: 5 * MIN }), find(15), '#1 done or #15 ended');
    if (params.get('graph') === 'cycle') {
      const a = add(23, 'Loop A', 'claude', 'chained', null, { noSteps: true, updated: 4 * MIN });
      const b = add(24, 'Loop B', 'claude', 'chained', null, { noSteps: true, updated: 3 * MIN });
      chainAfter(a, b);
      chainAfter(b, a);
    }
  }
  // `planfirst=N`: studio's #12 had N steps when its first step was finished (SPEC-484).
  const planFirst = Number(params.get('planfirst'));
  const grown = planFirst ? db.tasks.find((x) => x.id === 'tsk_studio_12') : null;
  if (grown) grown.stepsFirst = planFirst;
  recount(db);
  // A playground's guests (SPEC-410). `guestlink=1|dead`: signed out, holding a link to `lab`;
  // `guest=1`: signed in as a guest of `lab`, who sees nothing else.
  db.guestInvites = [];
  // `controlask=1`: anna-q asked for control of studio #12 before the page loaded (SPEC-490 OWN-008).
  if (params.get('controlask') === '1') {
    const asked = db.tasks.find((t) => t.sandbox_id === 'sb_studio' && t.number === 12);
    if (asked) asked.controlRequest = { by: { login: 'anna-q' }, at: '2026-11-14T10:00:00Z' };
  }
  if (params.get('guestlink') || params.get('guest') === '1') {
    const lab = guestPlayground(db);
    if (params.get('guestlink') !== 'dead') {
      db.guestInvites.push({ id: 'inv_seed', sandbox_id: lab.id, code: MOCK_GUEST_CODE, created_by: 'mkarp', created_at: iso(HOUR), expires_at: isoIn(7 * DAY), guests: [] });
    }
    if (['1', 'dead'].includes(params.get('guestlink'))) db.signedIn = false;
    // `labtask=1`: the maker's stopped task in the playground, which a guest may not put away (SPEC-490).
    if (params.get('labtask') === '1') db.tasks.push(t(guestPlayground(db).id, 1, 'Sketch the landing page', 'claude', 'stopped_cancelled', null, { author: 'mkarp', noSteps: true }));
    if (params.get('guest') === '1') becomeGuest(db, db.guestInvites[0], 'Carol');
  }
  return db;
}

// ------------------------------------------------------------------ helpers

function stepsSummary(task) {
  const list = task.stepsList;
  const current = list.find((s) => s.status === 'in_progress');
  // Skipped steps count as finished (STP-005); progress is weighted by declared effort (STP-006).
  const finished = list.filter((s) => s.status === 'done' || s.status === 'skipped');
  const effort = (s) => Math.min(3, Math.max(1, s.effort || 1));
  const total = list.reduce((sum, s) => sum + effort(s), 0);
  const finishedEffort = finished.reduce((sum, s) => sum + effort(s), 0);
  const percent = total ? Math.floor((finishedEffort * 100) / total) : 0;
  // The share in progress ends at the cumulative floor, as the server computes it (SPEC-159).
  const activeEffort = list.filter((s) => s.status === 'in_progress').reduce((sum, s) => sum + effort(s), 0);
  const active_percent = total ? Math.min(100, Math.floor(((finishedEffort + activeEffort) * 100) / total)) - percent : 0;
  // The plan's size when its first step was finished, sent where the plan has more steps now.
  const first = Number.isInteger(task.stepsFirst) && task.stepsFirst > 0 && task.stepsFirst < list.length ? { first_total: task.stepsFirst } : {};
  return { done: finished.length, total: list.length, current: current ? current.title : null, percent, active_percent, ...first };
}

/** The mock's database, for views built without it (a subscription's email by its label). */
let seededDb = null;

/** The email of the subscription named `label` (SPEC-244), `null` while unknown. */
function accountEmailOf(label) {
  const account = label && seededDb ? seededDb.accounts.find((a) => a.label === label) : null;
  return account ? account.email ?? null : null;
}

function summary(task) {
  const idleRun = ['running', 'parked'].includes(task.status) && ['waiting', 'done'].includes(task.activity);
  return {
    id: task.id, sandbox_id: task.sandbox_id, number: task.number, title: task.title, harness: task.harness,
    harness_choice: task.harness_choice || 'chosen',
    status: task.status, activity: ['running', 'waiting_capacity', 'parked'].includes(task.status) ? task.activity : null,
    branch: task.branch, origin: task.origin, created_by: task.created_by, created_at: task.created_at, updated_at: task.updated_at,
    // Since when it is in its state and working (SPEC-087).
    state_since: task.state_since || task.updated_at, working_since: task.working_since ?? null,
    // The owner, whose GitHub token the task uses, and a waiting request for control (SPEC-070).
    owner: { ...ownerOf(task) }, control_request: task.controlRequest ? { by: { ...task.controlRequest.by }, at: task.controlRequest.at } : null,
    // Who handed it over on request and may take it back (SPEC-490 OWN-009).
    control_from: task.controlFrom ? { ...task.controlFrom } : null,
    // Whether its owner wants to be asked before anyone takes control (SPEC-510 TKC-005).
    owner_asks_first: Boolean(task.ownerAsksFirst),
    // What the agent asked a person to do (`needs_you`, SPEC-134).
    needs_you: task.needs_you ? { ...task.needs_you } : null,
    ...(task.status === 'parked' && typeof task.parked_needs_you === 'boolean' ? { parked_needs_you: task.parked_needs_you, parked_pr: task.parked_pr } : {}),
    ...(task.staging_outcome ? { staging_outcome: task.staging_outcome } : {}),
    ...(task.staging_wait ? { staging_wait: task.staging_wait } : {}),
    ...(task.needs_you_notice ? { needs_you_notice: { ...task.needs_you_notice } } : {}),
    // Why it reads needs_attention (SPEC-472): the flag's reason, only while it reads that flag.
    attention: task.status === 'running' && task.activity === 'needs_attention' && task.attention ? { ...task.attention } : null,
    steps: stepsSummary(task), archived: task.archived, account_label: task.account_label,
    ...(task.account_id ? { account_id: task.account_id } : {}),
    resumes_at: task.status === 'waiting_capacity' ? task.resumes_at || null : null,
    // No account of its provider usable (SPEC-246, SPEC-503): it waits for one, not for capacity.
    waits_for_account: task.status === 'waiting_capacity' && Boolean(seededDb) && !usableOf(seededDb, providerOfTask(task)),
    // Chained tasks (TSK-012) and a held prompt (TSK-013).
    after: task.afterLink ? { ...task.afterLink } : null,
    next: (task.nextLinks || []).map((link) => ({ ...link })),
    // Forks (SPEC-628 FRK-008): where this one came from, and its forks.
    ...(task.forkedFrom ? { forked_from: { ...task.forkedFrom } } : {}),
    ...(task.forkLinks && task.forkLinks.length ? { forks: task.forkLinks.map((link) => ({ ...link })) } : {}),
    held_prompt: task.heldPrompt ? { ...task.heldPrompt } : null,
    ...(task.mode ? { mode: task.mode } : {}),
    // How Auto chose the mode and workflow (TSK-015).
    auto: task.auto ? { ...task.auto } : null,
    // A supertask, and what a queued task waits for because of one (SPEC-071).
    supertask: Boolean(task.supertask),
    held_by: task.status === 'queued' ? [...(task.heldBy || [])] : [],
    // What a queued task waits for (SPEC-512 PRK-007): a test sets it with `touchTask`; a
    // supertask's hold says what each holder is doing and what clears it (SPEC-689 QWT-002).
    // Never empty for a queued task, as on the server: one nothing holds starts at the queue's
    // next pass.
    queue_reason: task.status !== 'queued' ? null : task.queue_reason || ((task.heldBy || []).length ? mockHoldReason(seededDb, task) : 'Starting: a session is free'),
    // A prepared task's time (SPEC-105).
    start_at: task.status === 'prepared' ? task.start_at || null : null,
    // Background shells an idle agent left running (TSK-014).
    background_shells: task.status === 'running' ? task.background_shells ?? null : null,
    background_shells_since: task.status === 'running' && task.background_shells ? task.background_shells_since ?? null : null,
    // The idle agent waits in `yulius wait` (SPEC-085 STT-002).
    yulius_wait: task.status === 'running' && (task.activity === 'waiting' || task.activity === 'done') && task.yulius_wait === true,
    merge_armed: task.status === 'running' && (task.activity === 'waiting' || task.activity === 'done') && task.merge_armed === true,
    // An achieved goal's integration failure not cleared yet (SPEC-621 FIN-004): absent when false, as the server sends it.
    ...(task.status === 'running' && task.activity === 'done' && task.candidate_pending === true ? { candidate_pending: true } : {}),
    // Claude Code last recorded the goal as set, not met or failed (SPEC-429).
    goal_unfinished: idleRun && task.goal_unfinished === true,
    // Its spec says its work is not finished (SPEC-491 DON-004).
    spec_unfinished: idleRun && task.spec_unfinished === true,
    // A resting task that never ran, and the onboarding task a `pending` sandbox waits for (SPEC-153).
    not_started: task.status === 'closed' && task.neverRan === true,
    awaits_start_onboarding: task.status === 'closed' && task.neverRan === true && task.awaitsStart === true,
    // Why its live run is paused (SPEC-191 PAU-001): an update holds it, or a person paused it.
    pause: (task.status === 'running' || task.status === 'switching') && task.pause ? { ...task.pause } : null,
    // Its open pull request made no progress for an hour (SPEC-444 PRN-009).
    pr_stalled: task.status === 'running' ? task.pr_stalled ?? null : null,
    // Other live tasks whose scope claims overlap this one's (SPEC-493 SCO-002).
    overlaps: task.status === 'running' ? (task.overlaps ?? []).map((o) => ({ ...o })) : [],
    // Its armed merge waits for the repair of the integration branch's red gate (SPEC-688 GHW-004).
    gate_wait: task.status === 'running' && task.gate_wait ? { ...task.gate_wait } : null,
  };
}

/**
 * What a new queued task waits for because of a supertask (SPEC-071), by the server's rule: any
 * task waits for the project's pending supertasks (a supertask only for earlier ones), and a
 * supertask also for the project's working tasks. Done tasks hold nothing.
 */
function mockHeldBy(db, task) {
  const done = (t) => t.status === 'running' && t.activity === 'done';
  const pending = (t) => t.supertask && ['queued', 'starting', 'running', 'switching', 'waiting_capacity'].includes(t.status) && !done(t);
  const working = (t) => ['starting', 'running', 'switching', 'stopping'].includes(t.status) && !done(t);
  return db.tasks
    .filter((t) => t.sandbox_id === task.sandbox_id && t.id !== task.id && !t.archived)
    .filter((t) => (pending(t) && (!task.supertask || t.number < task.number)) || (task.supertask && working(t)))
    .map((t) => t.number)
    .sort((a, b) => a - b);
}

/** Whether a running task's turn ended with nothing left going on by itself (the server's `goes_on`): no background shell, no `yulius wait`, no armed merge. It holds as before; only its words differ. */
function mockTurnEnded(t) {
  return t.status === 'running' && (t.activity === 'waiting' || t.activity === 'done') && !t.background_shells && !t.yulius_wait && !t.merge_armed;
}

/** "#3", "#3 and #5", "#3, #5 and #8"; past four, "#3, #5, #8 and 2 more" (the server's `numbers_text`). */
function mockNumbers(list) {
  const named = list.slice(0, list.length > 4 ? 3 : 4).map((n) => `#${n}`);
  const rest = list.length - named.length;
  if (rest) return `${named.join(', ')} and ${rest} more`;
  return named.length > 1 ? `${named.slice(0, -1).join(', ')} and ${named[named.length - 1]}` : named.join('');
}

/** The server's sentence for a supertask's hold (SPEC-689 QWT-002, `hold_reason` in `supertask.rs`). */
function mockHoldReason(db, task) {
  const held = task.heldBy || [];
  if (!held.length) return null;
  // What each holder is doing.
  const says = (n) => {
    const t = db && db.tasks.find((x) => x.sandbox_id === task.sandbox_id && x.number === n);
    if (!t) return `#${n} is working`;
    if (t.status === 'starting') return `#${n} is starting`;
    if (t.status === 'stopping') return `#${n} is being stopped`;
    if (t.status === 'switching') return `#${n} is moving to another subscription`;
    if (t.status === 'waiting_capacity') return `#${n} waits for a subscription with capacity`;
    if (t.status === 'queued' && (t.heldBy || []).length) return `#${n} itself waits for ${mockNumbers(t.heldBy)}`;
    // A queued supertask that nothing holds: what its own reason says (the server's `Unheld`).
    if (t.status === 'queued') {
      const own = t.queue_reason || '';
      if (own.startsWith('Waiting for the Yulius update')) return `#${n} waits for the Yulius update to finish`;
      if (own.startsWith('Waiting for a free session')) return `#${n} waits for a free session`;
      if (own.startsWith('A session is free, but')) return `#${n} waits for a start of the queue that has not returned for over 5 min`;
      return `#${n} is next to start`;
    }
    const who = (t.owner || t.created_by).login;
    if (mockTurnEnded(t)) return `#${n} waits for its person, @${who}`;
    if (t.pause && t.pause.by === 'person') return `#${n} is paused by a person`;
    return t.activity === 'needs_attention' ? `#${n} needs its person, @${who}` : `#${n} is working`;
  };
  const said = held.slice(0, held.length > 4 ? 3 : 4).map(says);
  if (held.length > said.length) said.push(`${held.length - said.length} more hold it too`);
  const named = mockNumbers(held);
  const ends = 'done, parked, stopped or closed';
  if (task.supertask) return `Supertask: it starts once ${named} ${held.length === 1 ? 'is' : 'are'} ${ends}, then runs alone. ${said.join('; ')}.`;
  return held.length === 1
    ? `Queued after supertask ${named}, which runs alone in this project. ${said.join('; ')}. It starts when ${named} is ${ends}.`
    : `Queued after supertasks ${named}, which run alone in this project, one after the other. ${said.join('; ')}. It starts when they are ${ends}.`;
}

/** Links `task` to run after `before` (TSK-012); both summaries show the chain. */
function chainAfter(task, before, rule = null) {
  task.afterLink = { task_id: before.id, number: before.number, title: before.title, status: before.status, blocked: null, rule };
  before.nextLinks = [...(before.nextLinks || []), { task_id: task.id, number: task.number, title: task.title, status: task.status, blocked: null }];
}

/** Where a stage sits in the profile: the next environment, promotion, or nothing (domain `position`). */
function position(profile, stage, environment) {
  const envs = Array.isArray(profile.environments) ? profile.environments : [];
  const integration = envs.filter((e) => e.after === 'integration');
  const production = envs.filter((e) => e.after === 'production');
  if (stage === 'none') return { kind: 'no_pr' };
  if (stage === 'pr_open') return { kind: 'pr_open' };
  if (stage === 'merged_integration') return integration[0] ? { kind: 'env', env: integration[0] } : { kind: 'promote' };
  if (stage === 'env_done') {
    const i = integration.findIndex((e) => e.name === environment);
    if (i >= 0) return integration[i + 1] ? { kind: 'env', env: integration[i + 1] } : { kind: 'promote' };
    const j = production.findIndex((e) => e.name === environment);
    if (j >= 0 && production[j + 1]) return { kind: 'env', env: production[j + 1] };
    return { kind: 'done' };
  }
  if (stage === 'promoted') return production[0] ? { kind: 'env', env: production[0] } : { kind: 'done' };
  return { kind: 'done' };
}

function specProblems(task) {
  return task.number === 12 && task.sandbox_id === 'sb_studio' ? ['Plan: 3 unchecked items without notes', 'Missing section: Verification'] : [];
}

/** `Delivery` of a task: next actions the domain accepts now, blocked ones with the reason. */
/**
 * Check results the GitHub App may not read (#111), as the server reports them: the studio
 * sandbox's App lacks "Commit statuses", so its results come from check runs alone. The link to
 * the App's permissions is for instance administrators only.
 */
function checksAccess(db, sandbox) {
  if (sandbox.id !== 'sb_studio') return null;
  const repo = `${sandbox.repo.owner}/${sandbox.repo.name}`;
  return {
    repo,
    missing: ['Commit statuses'],
    read_from: ['check runs'],
    message: `Yulius can't read commit statuses for ${repo}: the GitHub App needs the 'Commit statuses: read' permission. Results come from check runs only.`,
    settings_url: db.me.user.is_superadmin || db.me.user.is_instance_admin ? `https://github.com/organizations/${sandbox.repo.owner}/settings/apps/yulius-quartio-studio/permissions` : null,
  };
}

function delivery(db, task) {
  const sandbox = sandboxOf(db, task.sandbox_id);
  const profile = sandbox.profile;
  const state = task.delivery || { stage: 'none', environment: null, pr: null };
  const problems = specProblems(task);
  const stepsOpen = task.stepsList.filter((s) => s.status !== 'done' && s.status !== 'skipped').length;
  const next = [];
  const blocked = [];
  const pos = position(profile, state.stage, state.environment);
  if (sandbox.playground) {
    if (state.stage === 'none') {
      const reason = !task.branch ? 'the task has no branch yet' : problems.length ? problems[0] : stepsOpen ? `${stepsOpen} plan steps are still open` : null;
      if (reason) blocked.push({ action: 'merge', reason });
      else next.push('merge');
    }
  } else if (pos.kind === 'no_pr') {
    if (task.branch === null) blocked.push({ action: 'open_pr', reason: 'the task has no branch yet' });
    else if (problems.length) blocked.push({ action: 'open_pr', reason: `the task spec is not valid: ${problems[0]}` });
    else next.push('open_pr');
  } else if (pos.kind === 'pr_open') {
    const checks = state.pr ? state.pr.checks : 'none';
    // As the server: checks that can't be read never count as passed (#111).
    if (profile.require_checks !== false && checks === 'unknown') blocked.push({ action: 'merge', reason: 'the pull request\u2019s checks can\u2019t be read, so they don\u2019t count as passed' });
    else if (profile.require_checks !== false && checks !== 'success') blocked.push({ action: 'merge', reason: `checks are ${checks}; the profile requires green checks` });
    else if (stepsOpen) blocked.push({ action: 'merge', reason: `${stepsOpen} plan steps are still open` });
    else next.push('merge');
  } else if (pos.kind === 'env') {
    if (pos.env.command) next.push(`run_env:${pos.env.name}`);
    if (pos.env.verify === 'manual') next.push(`confirm_env:${pos.env.name}`);
  } else if (pos.kind === 'promote') {
    next.push('promote');
  }
  const pull = state.pr ? { ...state.pr, checks: state.pr.state === 'open' ? state.pr.checks : 'none' } : null;
  return {
    stage: state.stage,
    evidence: state.evidence,
    environment: state.stage === 'env_done' ? state.environment : null,
    pr: pull,
    spec_path: task.stepsList.length && task.branch ? `docs/specs/2026-10-07-${task.branch.replace('feat/', '')}.md` : null,
    spec_valid: problems.length === 0 && task.stepsList.length > 0,
    spec_problems: task.stepsList.length ? problems : ['No spec is registered and none under docs/specs names this task.'],
    steps_open: stepsOpen,
    next_actions: next,
    blocked,
    notes: [],
    checks_access: pull && pull.state === 'open' ? checksAccess(db, sandbox) : null,
  };
}

/** Advance every task of the sandbox for which `envName` is due (after a run or confirmation). */
function advanceEnvironment(db, sandbox, envName) {
  const envs = sandbox.profile.environments || [];
  const production = envs.filter((e) => e.after === 'production');
  for (const task of db.tasks.filter((t) => t.sandbox_id === sandbox.id && t.delivery)) {
    const pos = position(sandbox.profile, task.delivery.stage, task.delivery.environment);
    if (pos.kind !== 'env' || pos.env.name !== envName) continue;
    const last = production.length && production[production.length - 1].name === envName;
    task.delivery = { ...task.delivery, stage: last ? 'production_done' : 'env_done', environment: last ? null : envName };
    touch(db, task);
  }
}

/** Waiting states in which a task that never started takes queued messages (SPEC-052). */
const WAITING = new Set(['queued', 'chained', 'prepared', 'waiting_capacity']);

/** Whether a task ever had a run: in the mock, every task past waiting in a queue or a chain. */
const hasStarted = (task) => task.started ?? !['queued', 'chained', 'prepared'].includes(task.status);

/** Whether the mock's person administers the instance: subscription emails are theirs (UI-022). */
const isAdmin = (db) => Boolean(db.me.user.is_instance_admin || db.me.user.is_superadmin);

/** The Claude Code a mock task's session runs: studio's #12 and #10 started before the last
 * release (SPEC-461 CCM-013), every other on the version new runs get. */
const taskCli = (db, task) => (CLI_BEHIND.has(task.id) ? db.claude.previous : db.claude.version);
const CLI_BEHIND = new Set(['tsk_studio_12', 'tsk_studio_10']);

function detail(db, task) {
  const live = LIVE.has(task.status);
  const ran = hasStarted(task) && (task.origin !== 'onboarding' || task.stepsList.some((s) => s.status === 'done'));
  const cli = ran ? taskCli(db, task) : null;
  const answered = task.number === 6 ? null : task.model;
  return {
    ...summary(task),
    ...(isAdmin(db) && task.account_label && accountEmailOf(task.account_label) ? { account_email: accountEmailOf(task.account_label) } : {}),
    spec_path: task.stepsList.length && task.branch ? `docs/specs/2026-10-07-${task.branch.replace('feat/', '')}.md` : null,
    worktree: task.branch ? `/srv/yulius/sandboxes/${task.sandbox_id.slice(3)}/worktrees/${task.number}` : null,
    attempts: ran ? [{ seq: 1, harness: task.harness, account_label: task.account_label || 'Claude #1', ...(isAdmin(db) && accountEmailOf(task.account_label || 'Claude #1') ? { account_email: accountEmailOf(task.account_label || 'Claude #1') } : {}), launch_kind: 'new', state: live ? 'live' : 'exited', started_at: task.created_at, ended_at: live ? null : task.updated_at, exit_code: live || task.status === 'stopped_crashed' ? null : 0, exit_reason: live ? null : task.status === 'stopped_crashed' ? 'exited code=None signal=Some(6) limit=pids' : 'normal', ...(answered ? { model: answered } : {}), ...(cli ? { cli_version: cli } : {}) }] : [],
    steps_list: task.stepsList,
    // Unknown usage stays null (task #6 never reported tokens).
    metrics: task.number === 6
      ? { wall_ms: Date.now() - Date.parse(task.created_at), active_ms: null, input_tokens: null, output_tokens: null, cache_read_tokens: null, cache_write_tokens: null, models: [], switches: 0, turns: null }
      : { wall_ms: Date.now() - Date.parse(task.created_at), active_ms: 41 * MIN, input_tokens: 182340, output_tokens: 23410, cache_read_tokens: 1204000, cache_write_tokens: 90210, models: [task.model], switches: task.number === 9 ? 1 : 0, turns: 17 },
    feedback: [],
    delivery: delivery(db, task),
    switches: task.number === 9 ? [{ at: iso(2 * MIN), reason: 'account exhausted', from: 'Claude Code (Claude #2)', to: 'Claude Code (Claude #4)' }] : [],
    request: task.prompt ?? task.title,
    // The task namer's English brief (SPEC-709).
    ...(task.brief ? { brief: task.brief } : {}),
    started: hasStarted(task),
    // What the task asks for, and the Claude Code its latest session runs (SPEC-461 CCM-012).
    model: task.model || 'claude-opus-5-5',
    model_default: task.model_default ?? (!task.model || task.effort === 'default'),
    effort_default: task.effort_default ?? (!task.effort || task.effort === 'default'),
    // The model its run was launched with while no subscription could run its own (SPEC-482).
    ...(task.fallback_model ? { fallback_model: task.fallback_model } : {}),
    ...(task.effort && task.effort !== 'default' ? { effort: task.effort } : { effort: 'high' }),
    ...(cli ? { cli_version: cli } : {}),
    ...(cli && live && cli !== db.claude.version ? { cli_moves_to: db.claude.version } : {}),
    cli_moves_stopped: Boolean(cli && live && cli !== db.claude.version && db.claude.movesStopped),
    ...(Array.isArray(task.wait_history) && task.wait_history.length ? { wait_history: task.wait_history.map((e) => ({ ...e })) } : {}),
  };
}

/** A task's pull request as the Git overview shows it (`TaskBranch.pr`), or null. */
function pullOf(task) {
  const pr = task.branch && task.delivery && task.delivery.pr;
  return pr ? { ...pr, checks: pr.state === 'open' ? pr.checks : 'none' } : null;
}

/**
 * The sandbox counters: the sidebar's groups by its rule (status.js taskInfo and counter, the
 * server's `AttentionFacts::group`), so a card, a tab and the sidebar never disagree (#147, #170).
 */
function recount(db) {
  for (const sandbox of db.sandboxes) {
    const counts = { running: 0, needs_attention: 0, queued: 0 };
    for (const t of db.tasks.filter((task) => task.sandbox_id === sandbox.id && !task.archived)) {
      const task = summary(t);
      const kind = counter(task, taskInfo(task, null, pullOf(t)));
      if (kind === 'needs') counts.needs_attention += 1;
      else if (kind === 'working') counts.running += 1;
      else if (kind === 'queued') counts.queued += 1;
    }
    sandbox.counts = counts;
  }
}

function emit(db, event) {
  const data = JSON.stringify(event);
  for (const socket of db.eventSockets) socket.push(data);
}

/**
 * A sandbox's pull requests may have changed (a delivery stage moved, a CI run was queued or
 * ended): the server says so and watching browsers read the Git overview again (SPEC-108).
 */
function announcePulls(db, sandboxId) {
  emit(db, { type: 'pulls.updated', sandbox_id: sandboxId });
}

/**
 * A clock that moves only when a test says (`pullclock=manual`, SPEC-144): the store plans its pull
 * request reads on it, and `advanceClock(ms)` runs the timers that come due on the way, in order.
 */
function manualClock(start) {
  let now = start;
  let nextId = 1;
  const timers = new Map(); // id → { at, fn, every }
  const add = (fn, ms, every) => {
    const id = nextId;
    nextId += 1;
    timers.set(id, { at: now + (Number(ms) > 0 ? Number(ms) : 0), fn, every }); // like setTimeout: NaN or less is 0
    return id;
  };
  return {
    now: () => now,
    setTimeout: (fn, ms) => add(fn, ms, 0),
    clearTimeout: (id) => { timers.delete(id); },
    setInterval: (fn, ms) => add(fn, ms, Number(ms) > 1 ? Number(ms) : 1),
    clearInterval: (id) => { timers.delete(id); },
    advance(ms) {
      if (!(ms >= 0)) throw new Error(`advanceClock takes a time to move forward, not ${ms}`);
      const end = now + ms;
      for (;;) {
        let next = null;
        for (const [id, timer] of timers) if (timer.at <= end && (!next || timer.at < next[1].at)) next = [id, timer];
        if (!next) break;
        const [id, timer] = next;
        now = timer.at;
        if (timer.every) timer.at += timer.every;
        else timers.delete(id);
        try { timer.fn(); } catch (error) { now = end; throw error; }
      }
      now = end;
    },
  };
}

const CONNECTIONS_KEY = 'yulius.mock.connections';

/** The connection troubles a test set before a reload (SPEC-361). */
function savedConnections() {
  try {
    const saved = JSON.parse(sessionStorage.getItem(CONNECTIONS_KEY) || 'null');
    if (saved && Array.isArray(saved.troubles)) return saved;
  } catch { /* none */ }
  return { troubles: [] };
}

/** Sandbox changes: the server publishes `resync` (sandbox views differ per user). */
function resync(db) {
  emit(db, { type: 'resync' });
}

/**
 * The start of a task's working stretch after a change, as the server keeps it (SPEC-087 TIM-002):
 * it goes on while the task works, is on its way or is idle with background work that wakes it,
 * and ends when it waits for a person, is queued or has ended.
 */
function workingSince(task) {
  const idle = task.status === 'running' && (task.activity === 'waiting' || task.activity === 'done');
  const working = ['starting', 'switching', 'waiting_capacity'].includes(task.status)
    || (task.status === 'running' && (task.activity === 'working' || !task.activity))
    || (idle && task.background_shells > 0);
  if (working) return task.working_since || task.updated_at;
  return idle && task.background_shells == null ? task.working_since ?? null : null;
}

/**
 * Task change: `task.updated` only; sandbox counters are not pushed (clients refetch). It is dated
 * now, or `changes.updated_at`: the server dates to the second, so a change and a read answered
 * just before it may carry the same time (#506).
 */
function touch(db, task, changes = {}) {
  const [status, activity] = [task.status, task.activity];
  Object.assign(task, changes, { updated_at: changes.updated_at || new Date().toISOString() });
  // Out of `closed` it starts: it has had a run from then on, as on the server (SPEC-153).
  if (task.status !== 'closed') Object.assign(task, { neverRan: false, awaitsStart: false });
  if (task.status !== status || task.activity !== activity) {
    task.state_since = task.updated_at;
    // A flag's reason goes with its flag, as on the server (SPEC-472): a change of state that
    // brings no reason leaves none.
    if (!('attention' in changes)) delete task.attention;
  }
  task.working_since = workingSince(task);
  recount(db);
  emit(db, { type: 'task.updated', task: summary(task) });
  const session = db.sessions.get(task.id);
  if (session) session.taskChanged();
}

function sandboxOf(db, sid) {
  const sandbox = db.sandboxes.find((s) => s.id === sid);
  if (!sandbox) fail(404, 'not_found', 'No such sandbox');
  return sandbox;
}

function taskOf(db, tid) {
  const task = db.tasks.find((t) => t.id === tid);
  if (!task || !db.sandboxes.some((s) => s.id === task.sandbox_id)) fail(404, 'not_found', 'No such task');
  return task;
}

const RANK = { read: 1, write: 2, admin: 3 };
function need(sandbox, level) {
  if ((RANK[sandbox.access] || 0) < RANK[level]) fail(403, 'forbidden', `Requires ${level} permission on ${sandbox.repo.owner}/${sandbox.repo.name} (you have ${sandbox.access}).`);
}

/** Who owns `task` (SPEC-070): its creator until a hand-over. */
function ownerOf(task) {
  return task.owner || task.created_by;
}

/** Steering a task needs write access and its ownership, like the server's `load_task` (SPEC-490). */
function needTaskWrite(db, task) {
  need(sandboxOf(db, task.sandbox_id), 'write');
  const owner = ownerOf(task).login;
  if (owner !== db.me.user.login) fail(403, 'forbidden', `Task #${task.number} is @${owner}'s and only they steer it: it acts on GitHub as them. Ask them for control on the task's page. You can still stop, archive or delete it.`);
}

/** Stop, archive, restore and delete need write access alone (SPEC-490 OWN-002). */
function needTaskTidy(db, task) {
  need(sandboxOf(db, task.sandbox_id), 'write');
  const owner = ownerOf(task).login;
  if (db.me.user.guest && owner !== db.me.user.login) fail(403, 'forbidden', `Task #${task.number} is @${owner}'s: a guest stops, archives and deletes only their own tasks on this playground.`);
}

function hashString(s) {
  let h = 2166136261;
  for (let i = 0; i < s.length; i += 1) { h ^= s.charCodeAt(i); h = Math.imul(h, 16777619); }
  return h >>> 0;
}

function later(fn, ms) {
  setTimeout(fn, ms);
}

// ------------------------------------------------------------------ HTTP routes

const R = [];
const route = (method, pattern, handler) => R.push([method, new RegExp(`^${pattern}$`), handler]);
const ID = '([^/]+)';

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
route('GET', '/api/sandboxes', ({ db }) => db.sandboxes.map(shown));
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
const GUEST_PAGES = ['attachments', 'browser', 'ci', 'files', 'git', 'intake', 'notes', 'previews', 'sessions', 'shells', 'stages', 'tasks', 'workflows'];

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
/**
 * The effective model and effort, retaining each omitted task setting (SPEC-561): each agent's
 * default, Opus 5.5 at high for Claude Code (SPEC-493, SPEC-462).
 */
function taskModelSettings(harness, options = {}) {
  const model = options.model || (harness === 'codex' ? 'gpt-6.2-astra' : harness === 'antigravity' ? 'gemini-4-neon' : 'claude-opus-5-5');
  const effort = options.effort || DEFAULT_EFFORT;
  return { model, model_default: !options.model, effort, effort_default: !options.effort };
}
route('POST', `/api/sandboxes/${ID}/tasks`, async ({ db, p, body }) => {
  db.lastTaskCreate = body; // Request received before the mock resolves model and effort defaults.
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (!body.prompt || !body.prompt.trim()) fail(422, 'invalid', 'The prompt is empty.');
  if (body.harness && !['auto', 'claude', 'codex', 'antigravity'].includes(body.harness)) fail(422, 'invalid', 'harness must be claude, codex or antigravity');
  // No agent (or `auto`): the one the model implies, else drawn uniformly across harnesses with
  // non-exhausted subscriptions (SPEC-520 RHM-001..003).
  const model = body.model?.trim();
  const drawn = (!body.harness || body.harness === 'auto') && !model;
  const harness = drawn ? drawHarness(db) : chosenHarness(body.harness, model);
  if (body.mode && !['goal', 'prompt', 'auto'].includes(body.mode)) fail(422, 'invalid', 'mode must be goal, prompt or auto');
  const visible = db.workflows.filter((w) => w.scope === 'instance' || w.sandbox === sandbox.id);
  if (body.workflow_id && body.workflow_id !== 'auto' && !visible.some((w) => w.id === body.workflow_id)) fail(422, 'invalid', `unknown workflow \`${body.workflow_id}\``);
  // A test can hold the creation (`__yuliusMock.holdCreate = promise`) to look at a starting task.
  if (db.holdCreate) await db.holdCreate;
  // Auto (TSK-015): the mock's stand-in for Jev answers after a moment, like the server.
  const choice = body.mode === 'auto' || body.workflow_id === 'auto' ? await mockAutoChoice(body, visible) : null;
  // A start rule (SPEC-017): the mock checks the shape the server checks, and anchors the chain
  // on the first task the rule names.
  if (body.supertask && (body.after_task_id || (body.start_rule && body.start_rule.trim()))) fail(422, 'invalid', 'a supertask starts after the running tasks: it cannot also run after a task or a rule');
  // A prepared task (SPEC-105) waits for Start now or its time, with the server's window.
  const prepared = body.prepared === true || Boolean(body.start_at);
  if (prepared && (body.after_task_id || body.supertask || (body.start_rule && body.start_rule.trim()))) fail(422, 'invalid', 'a prepared task starts when you decide or at its time: it cannot also run after a task, by a rule or as a supertask');
  const startAt = body.start_at ? mockStartAt(body.start_at) : null;
  if (!prepared) needClaude(db, agentOfHarness(harness).provider);
  let rule = null;
  if (body.start_rule && body.start_rule.trim()) {
    if (body.after_task_id) fail(422, 'invalid', 'give a task to run after or a start rule, not both');
    rule = body.start_rule.trim().replace(/\s+/g, ' ');
    if (!/^[#\w\s()!&|]+$/.test(rule) || !/#\d/.test(rule)) fail(422, 'invalid', 'the rule must name tasks like #12');
    const named = [...rule.matchAll(/#(\d+)/g)].map((m) => Number(m[1]));
    const missing = named.find((n) => !db.tasks.some((x) => x.sandbox_id === sandbox.id && x.number === n));
    if (missing) fail(422, 'invalid', `the rule names #${missing}, which does not exist in this sandbox`);
  }
  // While the sandbox is being prepared a new task waits after the preparation task (U-08),
  // created then, once the request is valid, when nobody has started onboarding yet (SPEC-097).
  const preparation = () => (sandbox.onboarding === 'pending' ? preparationTask(db, sandbox)
    : sandbox.onboarding === 'preparing' ? db.tasks.find((t) => t.sandbox_id === sandbox.id && t.origin === 'onboarding') : null);
  const before = rule ? db.tasks.find((x) => x.sandbox_id === sandbox.id && x.number === Number(rule.match(/#(\d+)/)[1])) : body.after_task_id ? db.tasks.find((x) => x.id === body.after_task_id && x.sandbox_id === sandbox.id) : null;
  // A waiting task may be run after, prepared ones too (SPEC-105 PRP-005).
  if (body.after_task_id && (!before || !(LIVE.has(before.status) || before.status === 'chained' || before.status === 'prepared'))) fail(422, 'invalid', 'the task to run after does not exist or has ended');
  // A prepared task waits for onboarding when it is started instead (SPEC-105): it creates no
  // preparation task, as on the server.
  const waitsFor = prepared ? null : before || preparation();
  const number = Math.max(0, ...db.tasks.filter((t) => t.sandbox_id === sandbox.id).map((t) => t.number)) + 1;
  const title = body.title || (parsePrompt(body.prompt).text.split('\n')[0] || 'Untitled task').trim().slice(0, 60);
  const wf = choice ? choice.workflow : db.workflows.find((w) => w.id === body.workflow_id);
  const id = `tsk_${sandbox.id.slice(3)}_${number}`;
  const task = {
    id, sandbox_id: sandbox.id, number, title, harness, harness_choice: drawn ? 'random' : 'chosen', status: waitsFor ? 'chained' : 'queued', activity: null,
    branch: `feat/${title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 40) || `task-${number}`}`,
    origin: 'ui', created_by: { login: db.me.user.login, id: db.me.user.id }, created_at: new Date().toISOString(), updated_at: new Date().toISOString(),
    archived: false, account_label: null,
    stepsList: wf ? wf.steps.map((title2, i) => ({ id: `${id}-s${i + 1}`, ordinal: i + 1, title: title2, status: 'pending', note: '', updated_by: 'workflow', updated_at: new Date().toISOString() })) : [],
    ...taskModelSettings(harness, { model, effort: body.effort }), prompt: body.prompt,
    delivery: null, mode: choice ? choice.mode : body.mode || 'goal', auto: choice ? choice.auto : null,
    supertask: body.supertask === true,
  };
  if (prepared) Object.assign(task, { status: 'prepared', start_at: startAt });
  db.tasks.push(task);
  recount(db);
  if (prepared) return json(201, summary(task));
  if (waitsFor) {
    chainAfter(task, waitsFor, rule);
    emit(db, { type: 'task.updated', task: summary(waitsFor) });
    return json(201, summary(task));
  }
  // A supertask holds the project's starts, and waits for its working tasks (SPEC-071).
  task.heldBy = mockHeldBy(db, task);
  if (task.heldBy.length) return json(201, summary(task));
  later(() => touch(db, task, { status: 'starting' }), 700);
  later(() => touch(db, task, { status: 'running', activity: 'working', account_label: 'Claude #1' }), 1800);
  return json(201, summary(task));
});
/**
 * The mock's Auto choice (TSK-015): a question ("?", or starting with how/why/what…) is a prompt
 * with the Research workflow (never a spec-first one); "fix", "bug" or "crash" gets Fix; anything
 * else is a goal with Feature. "maybe" makes the stand-in unsure, so the defaults apply (Goal and
 * Feature; no workflow for a prompt).
 */
async function mockAutoChoice(body, workflows) {
  await delay(700);
  const text = String(body.prompt || '').trim();
  const unsure = /\bmaybe\b/i.test(text);
  const question = /\?|^(how|why|what|where|when|which|who|is|are|does|do|can|could|should)\b/i.test(text);
  const named = (name) => workflows.find((w) => w.name.toLowerCase() === name) || null;
  const autoMode = body.mode === 'auto';
  const mode = autoMode ? (!unsure && question ? 'prompt' : 'goal') : body.mode || 'goal';
  let workflow = body.workflow_id && body.workflow_id !== 'auto' ? workflows.find((w) => w.id === body.workflow_id) : null;
  if (body.workflow_id === 'auto') {
    const noSpec = (w) => (w && !(w.gates && w.gates.require_spec) ? w : null);
    if (unsure) workflow = mode === 'prompt' ? null : named('feature');
    else if (mode === 'prompt') workflow = noSpec(named('research'));
    else workflow = /\b(fix|bug|crash)/i.test(text) ? named('fix') || named('feature') : named('feature');
  }
  return {
    mode,
    workflow,
    auto: {
      mode: autoMode ? (unsure ? 'default' : 'jev') : null,
      workflow: body.workflow_id === 'auto' ? (unsure ? 'default' : 'jev') : null,
      workflow_name: workflow ? workflow.name : null,
    },
  };
}

// Task intake (TSK-011): requests of 40+ words mixing UI and backend work look like several
// tasks; the proposal groups lines by area (UX first, backend second), after a moment (Claude).
// Work on "the whole product" is broad: a supertask is proposed unless it splits (SPEC-188).
const MOCK_BACKEND = /backend|api|server|database|pool|queue/i;
const MOCK_BROAD = /whole product/i;
route('POST', `/api/sandboxes/${ID}/intake/check`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  const text = String(body.prompt || '');
  const words = text.split(/\s+/).filter(Boolean).length;
  if (words < 3) return { verdict: 'one', checked: false, supertask: false };
  const lines = text.split('\n').filter((l) => /^\s*(\d+[.)]|[-*•])\s/.test(l));
  const several = words >= 40 && lines.some((l) => MOCK_BACKEND.test(l)) && lines.some((l) => !MOCK_BACKEND.test(l));
  return { verdict: several ? 'several' : 'one', checked: true, supertask: !several && MOCK_BROAD.test(text) };
});
route('POST', `/api/sandboxes/${ID}/intake/proposal`, async ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  // A test can hold the answer (`__yuliusMock.holdProposal = promise`) to look at the waiting card.
  await (db.holdProposal || delay(900));
  // Then refused, as the server refuses the proposal's Claude call without an account (SPEC-246).
  needClaude(db);
  const lines = String(body.prompt || '').split('\n').filter((l) => /^\s*(\d+[.)]|[-*•])\s/.test(l)).map((l) => l.trim());
  const backend = lines.filter((l) => MOCK_BACKEND.test(l));
  const ux = lines.filter((l) => !MOCK_BACKEND.test(l));
  if (!backend.length || !ux.length) return { tasks: [] };
  return { tasks: [
    { title: 'UX: interface fixes', prompt: ux.join('\n'), after_previous: false },
    { title: 'Backend: server work', prompt: backend.join('\n'), after_previous: false },
  ] };
});
route('POST', `/api/tasks/${ID}/start-now`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  if (task.status !== 'chained' && task.status !== 'prepared') fail(409, 'conflict', `the task is ${task.status}, not waiting in a chain or prepared`);
  needClaude(db);
  touch(db, task, { status: 'queued' });
  later(() => touch(db, task, { status: 'starting' }), 700);
  later(() => touch(db, task, { status: 'running', activity: 'working', account_label: 'Claude #1' }), 1800);
  return summary(task);
});
// A person pauses a running task and resumes it (SPEC-191 PER-001/002): its run is frozen.
route('POST', `/api/tasks/${ID}/pause`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  if (task.status !== 'running') fail(409, 'conflict', 'Only a running task can be paused.');
  if (!task.pause || task.pause.by !== 'person') {
    touch(db, task, { pause: { by: 'person', user: { login: db.me.user.login }, since: new Date().toISOString(), pending: false } });
  }
  return summary(task);
});
route('POST', `/api/tasks/${ID}/resume`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  if (task.pause && task.pause.by === 'person') touch(db, task, { pause: null });
  return summary(task);
});
route('PUT', `/api/tasks/${ID}/schedule`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  if (task.status !== 'prepared') fail(409, 'conflict', `the task is ${task.status}, not prepared`);
  touch(db, task, { start_at: body.start_at ? mockStartAt(body.start_at) : null });
  return summary(task);
});
// How a task that waits to start starts instead (SPEC-126): New task's choices and checks, a wait
// on itself refused; a started task keeps its start.
route('PUT', `/api/tasks/${ID}/start`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  if (task.status !== 'chained' && task.status !== 'prepared') fail(409, 'conflict', `the task has started (it is ${task.status}): only a task waiting to start changes how it starts`);
  const rule = body.start_rule && body.start_rule.trim() ? body.start_rule.trim().replace(/\s+/g, ' ') : null;
  if (body.after_task_id && rule) fail(422, 'invalid', 'give a task to run after or a start rule, not both');
  if (body.supertask && (body.after_task_id || rule)) fail(422, 'invalid', 'a supertask starts after the running tasks: it cannot also run after a task or a rule');
  const prepared = body.prepared === true || Boolean(body.start_at);
  if (prepared && (body.after_task_id || body.supertask || rule)) fail(422, 'invalid', 'a prepared task starts when you decide or at its time: it cannot also run after a task, by a rule or as a supertask');
  const startAt = body.start_at ? mockStartAt(body.start_at) : null;
  if (!prepared) needClaude(db);
  const tasks = db.tasks.filter((x) => x.sandbox_id === task.sandbox_id);
  const numbersOf = (text) => [...text.matchAll(/#(\d+)/g)].map((m) => Number(m[1]));
  let before = null;
  if (rule) {
    if (!/^[#\w\s()!&|]+$/.test(rule) || !/#\d/.test(rule)) fail(422, 'invalid', 'the rule must name tasks like #12');
    const missing = numbersOf(rule).find((n) => !tasks.some((x) => x.number === n));
    if (missing) fail(422, 'invalid', `the rule names #${missing}, which does not exist in this sandbox`);
    before = tasks.find((x) => x.number === numbersOf(rule)[0]);
  } else if (body.after_task_id) {
    before = tasks.find((x) => x.id === body.after_task_id);
    if (!before || !(LIVE.has(before.status) || before.status === 'chained' || before.status === 'prepared')) fail(422, 'invalid', 'the task to run after does not exist or has ended');
  }
  if (before) {
    // Through the predecessors and rules of the chained tasks it would wait for.
    const pending = rule ? numbersOf(rule).map((n) => tasks.find((x) => x.number === n)) : [before];
    const seen = new Set();
    while (pending.length) {
      const next = pending.pop();
      if (!next || seen.has(next.id)) continue;
      if (next.id === task.id) fail(422, 'invalid', `#${task.number} cannot wait for itself: what it would wait for already waits for it`);
      seen.add(next.id);
      const link = next.status === 'chained' && next.afterLink;
      if (link) pending.push(...(link.rule ? numbersOf(link.rule).map((n) => tasks.find((x) => x.number === n)) : [tasks.find((x) => x.id === link.task_id)]));
    }
  }
  // A chained task started now keeps its chain, as Start now does; otherwise the old
  // predecessor no longer lists it.
  const keeps = !before && !prepared && task.status === 'chained';
  const old = !keeps && task.afterLink && db.tasks.find((x) => x.id === task.afterLink.task_id);
  if (old) {
    old.nextLinks = (old.nextLinks || []).filter((l) => l.task_id !== task.id);
    emit(db, { type: 'task.updated', task: summary(old) });
  }
  if (!keeps) task.afterLink = null;
  if (before) {
    chainAfter(task, before, rule);
    touch(db, task, { status: 'chained', start_at: null, supertask: false });
    emit(db, { type: 'task.updated', task: summary(before) });
  } else if (prepared) {
    touch(db, task, { status: 'prepared', start_at: startAt, supertask: false });
  } else {
    touch(db, task, { status: 'queued', start_at: null, supertask: body.supertask === true });
    later(() => touch(db, task, { status: 'starting' }), 700);
    later(() => touch(db, task, { status: 'running', activity: 'working', account_label: 'Claude #1' }), 1800);
  }
  return summary(task);
});
/** A prepared task's start time (SPEC-105) checked like the server: at most a minute past, 366 days ahead. */
function mockStartAt(text) {
  const at = Date.parse(text);
  if (!Number.isFinite(at)) fail(422, 'invalid', '`start_at` must be an RFC 3339 time, e.g. 2026-10-15T09:00:00Z');
  if (at - Date.now() < -60e3) fail(422, 'invalid', 'that start time has passed: pick a later one, or start the task now');
  if (at - Date.now() > 366 * 86400e3) fail(422, 'invalid', 'a task can be scheduled at most 366 days ahead');
  return new Date(at).toISOString().replace(/\.\d{3}Z$/, 'Z');
}
route('POST', `/api/tasks/${ID}/queued-messages`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  const text = String(body.text || '').trim();
  if (!text) fail(422, 'invalid', 'the message is empty');
  if (hasStarted(task) || !WAITING.has(task.status)) fail(409, 'conflict', 'The task has started: type into its session instead');
  const at = `${new Date().toISOString().slice(0, 16).replace('T', ' ')} UTC`;
  touch(db, task, { prompt: `${task.prompt ?? task.title}\n\n**Added by ${db.me.user.login} before the task started (${at}):**\n\n${text}` });
  return { request: task.prompt };
});
route('POST', `/api/tasks/${ID}/held-prompts/${ID}`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  const hold = task.heldPrompt;
  if (!hold || hold.id !== p[1]) fail(404, 'not_found', 'not found');
  const action = body.action;
  if (action === 'revert' && !body.confirm) fail(422, 'invalid', 'reverting cancels this task and resets its branch; confirm it explicitly');
  if (!['parallel', 'after', 'send', 'skip_after', 'revert', 'dismiss'].includes(action)) fail(422, 'invalid', 'unknown action');
  task.heldPrompt = null;
  let created = null;
  if (['parallel', 'after', 'skip_after', 'revert'].includes(action)) {
    const number = Math.max(0, ...db.tasks.filter((x) => x.sandbox_id === task.sandbox_id).map((x) => x.number)) + 1;
    const id = `tsk_${task.sandbox_id.slice(3)}_${number}`;
    const chained = action === 'after' || action === 'skip_after';
    created = { ...clone(task), id, number, title: hold.excerpt.slice(0, 60), status: chained ? 'chained' : 'queued', activity: null, stepsList: [], heldPrompt: null, afterLink: null, nextLinks: [], delivery: null, created_at: new Date().toISOString() };
    db.tasks.push(created);
    if (chained) chainAfter(created, task);
  }
  if (action === 'revert') touch(db, task, { status: 'stopped_cancelled', archived: true, activity: null });
  else touch(db, task, {});
  const notes = { dismiss: 'Dismissed. The prompt is still in Claude Code’s input box.', send: 'Sent to the agent unchanged.', parallel: `Started #${created && created.number} in parallel.`, after: `#${created && created.number} runs after this task.`, skip_after: `Steps skipped; #${created && created.number} runs after this task.`, revert: `#${task.number} was cancelled and its changes reverted. Its work is kept on branch yulius/reverted/${task.number}-1; nothing was deleted.` };
  recount(db);
  return { task: summary(task), created: created ? summary(created) : null, note: notes[action] };
});
// Reads of a task's detail, per task, so a test can wait for a view's read to land. A test can
// hold the next read (`__yuliusMock.holdDetail = promise`): it answers what the task was when
// asked, once released (`heldDetailAnswered`); `failNextDetail` fails the next one.
route('GET', `/api/tasks/${ID}`, async ({ db, p }) => {
  db.detailReads = db.detailReads || {};
  db.detailReads[p[0]] = (db.detailReads[p[0]] || 0) + 1;
  if (db.failNextDetail) { db.failNextDetail = false; fail(500, 'internal', 'the mock failed this read'); }
  const hold = db.holdDetail;
  if (!hold) return detail(db, taskOf(db, p[0]));
  db.holdDetail = null;
  const answer = clone(detail(db, taskOf(db, p[0])));
  await hold;
  db.heldDetailAnswered = true;
  return answer;
});
// The prompt a task started with (SPEC-043): its `@'path'` mentions and `@path` lines are its
// attached files, in order (SPEC-124), served only from the task's own attachment folders, named
// directly (SPEC-080).
const promptParts = (task) => parsePrompt(task.prompt ?? task.title);
function promptFileServed(task, path) {
  const base = `${MOCK_SANDBOXES}/${task.sandbox_id}/attachments`;
  const uploads = `${MOCK_UPLOADS}/${task.sandbox_id}/attachments`;
  const owned = [`${base}/drafts/usr_${task.created_by.login}`, `${base}/tasks/${task.id}`];
  // The task's own folder, where the upload route puts a file dropped on its terminal or queued
  // with a message (SPEC-168), and for a task created in this page its creator's composer uploads.
  owned.push(`${uploads}/tasks/${task.id}`);
  if (task.created_by.id) owned.push(`${uploads}/drafts/${task.created_by.id}`);
  const slash = path.lastIndexOf('/');
  const plain = path.split('/').slice(1).every((part) => part && part !== '.' && part !== '..');
  return plain && owned.includes(path.slice(0, slash)) && !MOCK_GONE.has(path);
}
route('GET', `/api/tasks/${ID}/prompt`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  const { text, paths, parts } = promptParts(task);
  return {
    text,
    attachments: paths.map((path) => ({ name: path.split('/').pop(), image: /\.(png|jpe?g|gif|webp)$/i.test(path), available: promptFileServed(task, path) })),
    parts: parts.map((part) => ('file' in part ? { attachment: part.file } : { text: part.text })),
  };
});
route('GET', `/api/tasks/${ID}/prompt/attachments/${ID}`, ({ db, p }) => {
  // Reads per `task/index`, so a test can tell a file was read once.
  db.promptFileReads = db.promptFileReads || {};
  db.promptFileReads[`${p[0]}/${p[1]}`] = (db.promptFileReads[`${p[0]}/${p[1]}`] || 0) + 1;
  const task = taskOf(db, p[0]);
  const path = promptParts(task).paths[Number(p[1])];
  if (!path || !promptFileServed(task, path)) fail(404, 'not_found', 'not found');
  if (/\.png$/i.test(path)) return new Response(Uint8Array.from(atob(MOCK_PNG), (c) => c.charCodeAt(0)), { status: 200, headers: { 'Content-Type': 'image/png' } });
  return new Response('Mock notes attached to the prompt.\n', { status: 200, headers: { 'Content-Type': 'application/octet-stream' } });
});
// Whether the file is there before the browser downloads it (SPEC-325); not counted as a read.
route('HEAD', `/api/tasks/${ID}/prompt/attachments/${ID}`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  const path = promptParts(task).paths[Number(p[1])];
  // A HEAD answer has no body, as the server's (axum drops it).
  return new Response(null, { status: path && promptFileServed(task, path) ? 200 : 404 });
});
route('POST', `/api/tasks/${ID}/stop`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  needTaskTidy(db, task);
  if (task.status === 'chained' || task.status === 'prepared') { touch(db, task, { status: 'stopped_cancelled' }); return summary(task); }
  if (!LIVE.has(task.status)) fail(409, 'conflict', 'The task is not running.');
  touch(db, task, { status: 'stopping', activity: null });
  later(() => touch(db, task, { status: 'stopped_cancelled', account_label: null }), 1400);
  return summary(task);
});
// Whether `provider` has at least one healthy signed-in subscription that is not finished (not
// bare-limited and below the 98 % threshold in every window binding its default model; SPEC-520).
function availableForProvider(db, provider) {
  const now = Date.now();
  const keys = provider === 'anthropic' ? ['primary', 'secondary', 'weekly_opus'] : ['primary', 'secondary'];
  return db.accounts.some((a) => {
    if ((a.provider || 'anthropic') !== provider) return false;
    if (db.unsignedAccounts && db.unsignedAccounts.has(a.id)) return false;
    if (a.status !== 'ok' && !(a.status === 'limited' && a.usage)) return false;
    if (a.usage && a.usage.limit_reached && (!a.usage.limit_resets_at || Date.parse(a.usage.limit_resets_at) > now)) return false;
    return keys.every((k) => {
      const w = a.usage && a.usage[k];
      return !(w && Number.isFinite(w.used_percent) && w.used_percent >= 98 && (!w.resets_at || Date.parse(w.resets_at) > now));
    });
  });
}
function drawHarness(db) {
  const all = ['claude', 'codex', 'antigravity'];
  const available = all.filter((h) => availableForProvider(db, agentOfHarness(h).provider));
  const candidates = available.length ? available : all.filter((h) => usableOf(db, agentOfHarness(h).provider));
  if (candidates.length === 0) return 'claude';
  const roll = db.harnessRolls && db.harnessRolls.length ? db.harnessRolls.shift() : Math.floor(Math.random() * candidates.length);
  return candidates[roll % candidates.length];
}
function harnessForModelPrefix(model) {
  const id = String(model || '').trim().toLowerCase();
  if (id.startsWith('gpt-')) return 'codex';
  if (id.startsWith('gemini-')) return 'antigravity';
  if (id.startsWith('claude')) return 'claude';
  return null;
}
function chosenHarness(named, model) {
  const owner = harnessForModelPrefix(model);
  const harness = named && named !== 'auto' ? named : owner || 'claude';
  if (harness === 'antigravity' && model && owner !== harness) fail(422, 'invalid', 'an Antigravity task takes a Gemini model (such as gemini-4-neon)');
  if (owner && owner !== harness) fail(422, 'invalid', `Choose ${agentOfHarness(owner).cli} for this model. This task uses ${agentOfHarness(harness).cli}.`);
  return harness;
}
// An automation without a named agent (`auto`) draws one for each run (SPEC-520 RHM-005).
const automationHarness = (db, a) => (!a.harness || a.harness === 'auto' ? { harness: drawHarness(db), harness_choice: 'random' } : { harness: a.harness, harness_choice: 'chosen' });
// A task runs on subscriptions of its harness's provider only (SPEC-503 CDX-013, SPEC-505).
const providerOfTask = (task) => agentOfHarness(task.harness).provider;
const kindOf = (provider) => agentOfProvider(provider).name;
const refuseOtherProvider = (task, account) => {
  if (account && (account.provider || 'anthropic') !== providerOfTask(task)) fail(429, 'capacity', `${account.label} is not ${aName(agentOfProvider(providerOfTask(task)))} subscription, so it cannot take the task.`);
};
const continueHandler = ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  if (LIVE.has(task.status)) fail(409, 'conflict', 'The task is already running.');
  needClaude(db, providerOfTask(task));
  const account = db.accounts.find((a) => body && a.id === body.account_id);
  refuseOtherProvider(task, account);
  const prompt = body && typeof body.prompt === 'string' ? body.prompt.trim() : '';
  touch(db, task, { status: 'starting', activity: null });
  later(() => {
    touch(db, task, { status: 'running', activity: prompt ? 'working' : 'waiting', account_label: account ? account.label : `${kindOf(providerOfTask(task))} #1` });
    if (prompt) {
      const session = db.sessions.get(task.id);
      if (session) session.appendLine(`${c(245, '>')} ${prompt}`);
    }
  }, 1300);
  return summary(task);
};
route('POST', `/api/tasks/${ID}/continue`, continueHandler);
// Fork (SPEC-628 FRK-001): a new task of the same harness continues a copy of this one's
// conversation from its branch's head; refused as the server refuses.
route('POST', `/api/tasks/${ID}/fork`, ({ db, p, body }) => {
  const source = taskOf(db, p[0]);
  need(sandboxOf(db, source.sandbox_id), 'write');
  if (source.harness === 'antigravity') fail(422, 'invalid', 'Antigravity cannot fork a conversation at launch: its /fork works only inside a running session');
  if (['queued', 'chained', 'prepared'].includes(source.status) || (source.status === 'closed' && source.neverRan)) fail(422, 'invalid', `#${source.number} has no conversation to fork yet: start it first`);
  const message = body && typeof body.message === 'string' ? body.message.trim() : '';
  if (new TextEncoder().encode(message).length > 65536) fail(422, 'invalid', 'the message must be at most 64 KiB');
  if (body && body.model) {
    const owner = harnessForModelPrefix(body.model);
    if (owner && owner !== source.harness) fail(422, 'invalid', `Choose ${agentOfHarness(owner).cli} for this model. This task uses ${agentOfHarness(source.harness).cli}.`);
  }
  const account = db.accounts.find((a) => body && a.id === body.account_id);
  if (body && body.account_id && !account) fail(429, 'capacity', 'That subscription no longer exists.');
  if (account && (account.provider || 'anthropic') !== providerOfTask(source)) fail(429, 'capacity', `${account.label} is not ${aName(agentOfProvider(providerOfTask(source)))} subscription, so it cannot take the fork.`);
  // A test makes the server refuse for a reason the page cannot know (`refuseFork`).
  if (db.refuseFork) fail(422, 'invalid', db.refuseFork);
  db.lastFork = { task: source.id, ...body };
  const number = Math.max(0, ...db.tasks.filter((t) => t.sandbox_id === source.sandbox_id).map((t) => t.number)) + 1;
  const id = `tsk_${source.sandbox_id.slice(3)}_${number}`;
  const title = (body && body.title) || `Fork of #${source.number}: ${source.title}`.slice(0, 120);
  const commit = source.headSha || '9f3c2a1b7d4e5f60718293a4b5c6d7e8f9012345';
  const task = {
    id, sandbox_id: source.sandbox_id, number, title, harness: source.harness, harness_choice: 'chosen', status: 'queued', activity: null,
    branch: `feat/${number}-${title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 40)}`,
    origin: 'ui', created_by: { login: db.me.user.login, id: db.me.user.id }, created_at: new Date().toISOString(), updated_at: new Date().toISOString(),
    archived: false, account_label: null, prompt: source.prompt, mode: source.mode || 'goal', delivery: null,
    stepsList: (source.stepsList || []).map((step, i) => ({ ...step, id: `${id}-s${i + 1}` })),
    ...taskModelSettings(source.harness, { model: body && body.model, effort: body && body.effort }),
    forkedFrom: { task_id: source.id, number: source.number, title: source.title, branch: source.branch, commit, session_id: `${source.id}-session`, forked_at: new Date().toISOString() },
  };
  source.forkLinks = [...(source.forkLinks || []), { task_id: id, number, title, status: 'queued', commit }];
  db.tasks.push(task);
  recount(db);
  emit(db, { type: 'task.updated', task: summary(source) });
  later(() => touch(db, task, { status: 'starting' }), 700);
  later(() => touch(db, task, { status: 'running', activity: 'working', account_label: account ? account.label : `${kindOf(providerOfTask(task))} #1` }), 1800);
  return json(200, summary(task));
});
route('POST', `/api/tasks/${ID}/switch`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  if (!['running', 'waiting_capacity'].includes(task.status)) fail(409, 'conflict', 'Only running tasks can switch.');
  const from = task.account_label;
  const account = db.accounts.find((a) => a.id === body.account_id);
  refuseOtherProvider(task, account);
  // A person's choice: refused only when it cannot take the task (SPEC-447 MOV-002).
  if (account && !['ok', 'limited'].includes(account.status)) fail(429, 'capacity', `${account.label} needs a new sign-in, so it cannot take the task.`);
  touch(db, task, { status: 'switching' });
  later(() => {
    touch(db, task, { status: 'running', activity: 'waiting', account_label: account ? account.label : 'Claude #1' });
    const session = db.sessions.get(task.id);
    if (session) session.notice(`↻ switched from ${from} to ${task.account_label}`);
  }, 2500);
  return summary(task);
});
route('DELETE', `/api/tasks/${ID}`, async ({ db, p }) => {
  // Tests count the requests and can hold the answer (`__yuliusMock.holdDelete = promise`).
  db.deleteRequests = (db.deleteRequests || 0) + 1;
  if (db.holdDelete) await db.holdDelete;
  const task = taskOf(db, p[0]);
  needTaskTidy(db, task);
  // A finished task is closed as it is deleted (SPEC-039); any other live task is stopped first.
  const finished = task.status === 'running' && taskInfo(summary(task), null, pullOf(task)).group === 'done';
  if (['starting', 'running', 'switching', 'stopping'].includes(task.status) && !finished) fail(409, 'conflict', 'stop the task before deleting it');
  db.tasks = db.tasks.filter((t) => t.id !== task.id);
  recount(db);
  emit(db, { type: 'task.removed', task_id: task.id });
  // Its source and forks no longer link to it, as the server publishes them (SPEC-628 FRK-008).
  for (const other of db.tasks) {
    const forkedFrom = other.forkedFrom && other.forkedFrom.task_id === task.id;
    const forked = (other.forkLinks || []).some((link) => link.task_id === task.id);
    if (!forkedFrom && !forked) continue;
    if (forkedFrom) other.forkedFrom = { ...other.forkedFrom, task_id: null };
    if (forked) other.forkLinks = other.forkLinks.filter((link) => link.task_id !== task.id);
    emit(db, { type: 'task.updated', task: summary(other) });
  }
  return json(204);
});
route('POST', `/api/tasks/${ID}/archive`, async ({ db, p }) => {
  // Tests can hold the answers (`__yuliusMock.holdArchive = promise`).
  if (db.holdArchive) await db.holdArchive;
  const task = taskOf(db, p[0]);
  needTaskTidy(db, task);
  // A finished task (Done by the sidebar's rule, the server's task_is_done) is closed as it is
  // archived (TSK-014); any other live task has to be stopped first.
  const finished = task.status === 'running' && taskInfo(summary(task), null, pullOf(task)).group === 'done';
  if (LIVE.has(task.status) && !finished) fail(409, 'conflict', 'Stop the task before archiving it.');
  touch(db, task, finished ? { archived: true, status: 'closed', activity: null } : { archived: true });
  return summary(task);
});
// Control of a task (SPEC-070): ask its owner, withdraw or decline, hand over.
route('POST', `/api/tasks/${ID}/control-request`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  need(sandboxOf(db, task.sandbox_id), 'write');
  const me = db.me.user.login;
  if (ownerOf(task).login === me) fail(409, 'conflict', 'you already own this task');
  const asked = task.controlRequest && task.controlRequest.by.login;
  if (asked && asked !== me) fail(409, 'conflict', `@${asked} already asked for control of this task; ask again once @${ownerOf(task).login} has answered`);
  if (!asked) touch(db, task, { controlRequest: { by: { login: me }, at: new Date().toISOString() } });
  return summary(task);
});
route('DELETE', `/api/tasks/${ID}/control-request`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  if (!task.controlRequest) fail(409, 'conflict', 'nobody asks for control of this task');
  if (task.controlRequest.by.login !== db.me.user.login) needTaskWrite(db, task);
  touch(db, task, { controlRequest: null });
  return summary(task);
});
route('POST', `/api/tasks/${ID}/control-request/accept`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  if (!task.controlRequest) fail(409, 'conflict', 'nobody asks for control of this task');
  // The giver may take it back, unless it goes back to the one who gave it (SPEC-490 OWN-009).
  const to = task.controlRequest.by;
  const controlFrom = task.controlFrom && task.controlFrom.login === to.login ? null : { login: ownerOf(task).login };
  touch(db, task, { owner: { ...to }, controlRequest: null, controlFrom, ownerAsksFirst: false });
  return summary(task);
});
// Take control without asking (SPEC-510 TKC-001): the previous owner may take it back.
route('POST', `/api/tasks/${ID}/control/take`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  need(sandboxOf(db, task.sandbox_id), 'write');
  const me = db.me.user.login;
  const owner = ownerOf(task).login;
  if (owner === me) fail(409, 'conflict', 'you already own this task');
  if (db.me.user.guest) fail(403, 'forbidden', `Task #${task.number} is @${owner}'s: a guest takes control of no other person's task on this playground.`);
  if (task.ownerAsksFirst) fail(409, 'conflict', `@${owner} wants to be asked before anyone takes control of their tasks: request control of task #${task.number} instead`);
  const controlFrom = task.controlFrom && task.controlFrom.login === me ? null : { login: owner };
  touch(db, task, { owner: { login: me }, controlRequest: null, controlFrom, ownerAsksFirst: false });
  return summary(task);
});
// Answer a task's Needs you, owner or not, without taking control (SPEC-516). Tests read what
// was answered from `__yuliusMock.needsYouAnswers`; `holdsPersonal` on a task stands for its
// owner's personal secrets or MCP servers in reach.
route('POST', `/api/tasks/${ID}/needs-you/answer`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  need(sandboxOf(db, task.sandbox_id), 'write');
  const me = db.me.user.login;
  const owner = ownerOf(task).login;
  if (owner !== me && db.me.user.guest) fail(403, 'forbidden', `Task #${task.number} is @${owner}'s: a guest answers the requests of only their own tasks on this playground.`);
  const text = String(body.text || '').trim();
  if (!text) fail(422, 'invalid', 'the answer is empty');
  if (task.status !== 'running' && task.status !== 'parked') fail(409, 'conflict', `task #${task.number} is not running (${task.status}), so its agent reads no answer now`);
  if (!task.needs_you) fail(409, 'conflict', `task #${task.number} asks nobody anything now: there is nothing to answer`);
  // SPEC-512 ANS-002, ANS-004, in the server's order: a replaced request, and one naming others,
  // is not answered.
  if (Number.isFinite(body.asked_at_ms) && body.asked_at_ms !== task.needs_you.at_ms) fail(409, 'conflict', `the question you answered on task #${task.number} was replaced by a new one: read it and answer again`);
  const named = task.needs_you.named === true;
  const who = task.needs_you.who || [];
  if (owner !== me && named && (task.needs_you.withdrawn || []).includes(me)) fail(403, 'forbidden', `@${owner} withdrew you from task #${task.number}'s question`);
  if (owner !== me && named && !who.includes(me)) fail(403, 'forbidden', `task #${task.number} asks @${owner}${who.length ? ` and ${who.map((l) => `@${l}`).join(', ')}` : ''}, not you: its question is theirs to answer`);
  if (task.activity === 'needs_attention') fail(409, 'conflict', `task #${task.number}'s agent asks in its terminal now: @${owner} answers there, or take control of the task`);
  if (owner !== me && task.holdsPersonal) fail(409, 'conflict', `task #${task.number} holds @${owner}'s personal secrets or MCP servers, so only @${owner} answers it; or take control of the task`);
  (db.needsYouAnswers ||= []).push({ task: task.id, by: me, text, asked_at_ms: Number.isFinite(body.asked_at_ms) ? body.asked_at_ms : null });
  touch(db, task, { needs_you: null });
  return summary(task);
});
// The owner withdraws a person the request names (SPEC-512 ANS-005).
route('POST', `/api/tasks/${ID}/needs-you/withdraw`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  const owner = ownerOf(task).login;
  if (owner !== db.me.user.login) fail(403, 'forbidden', `Task #${task.number} is @${owner}'s and only they steer it`);
  const asked = task.needs_you;
  if (!asked) fail(409, 'conflict', `task #${task.number} asks nobody anything now: there is nobody to withdraw`);
  const login = String(body.login || '').replace(/^@/, '').toLowerCase();
  if (!(asked.who || []).includes(login)) fail(409, 'conflict', `task #${task.number}'s question does not name @${login}`);
  const changed = { ...asked, who: asked.who.filter((l) => l !== login), withdrawn: [...(asked.withdrawn || []), login], named: true };
  touch(db, task, { needs_you: changed });
  return changed;
});
route('PUT', '/api/me/control', ({ db, body }) => {
  db.me.user.control_ask_first = Boolean(body.ask_first);
  return { ask_first: db.me.user.control_ask_first };
});
route('POST', `/api/tasks/${ID}/control/take-back`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  if (!task.controlFrom) fail(409, 'conflict', 'nobody can take this task back: it was not handed over on request, or control moved since');
  const me = db.me.user.login;
  if (task.controlFrom.login !== me) fail(403, 'forbidden', `only @${task.controlFrom.login}, who handed task #${task.number} over, takes it back; ask @${ownerOf(task).login} for control`);
  need(sandboxOf(db, task.sandbox_id), 'write');
  touch(db, task, { owner: { login: me }, controlRequest: null, controlFrom: null });
  return summary(task);
});
route('POST', `/api/tasks/${ID}/restore`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  needTaskTidy(db, task);
  touch(db, task, { archived: false });
  return summary(task);
});
route('POST', `/api/tasks/${ID}/feedback`, ({ db, p, body }) => {
  taskOf(db, p[0]);
  if (!['correct', 'incorrect'].includes(body.verdict)) fail(422, 'invalid', 'verdict must be correct or incorrect');
  return json(204);
});
route('GET', '/api/archived-tasks', ({ db }) => db.tasks.filter((t) => t.archived && db.sandboxes.some((s) => s.id === t.sandbox_id)).map(summary));

// ---- Git and delivery

route('GET', '/api/delivery/presets', () => [clone(PRESETS.standard), clone(PRESETS.product), clone(PRESETS.studio)]);
route('GET', `/api/sandboxes/${ID}/git`, async ({ db, p }) => {
  // A test can hold these reads, the page's first included (`window.__yuliusHoldGit = promise`,
  // set by an init script), to show a view drawn before its pull requests are known.
  if (window.__yuliusHoldGit) await window.__yuliusHoldGit;
  const sandbox = sandboxOf(db, p[0]);
  const tasks = db.tasks.filter((t) => t.sandbox_id === sandbox.id && !t.archived && t.branch);
  const pull = pullOf;
  const overview = {
    integration_branch: sandbox.profile.integration_branch, production_branch: sandbox.profile.production_branch, default_branch: sandbox.default_branch,
    tasks: tasks.map((t) => ({ task_id: t.id, title: t.title, branch: t.branch, ahead: (t.number * 3) % 11 + 1, behind: t.number % 3, files_changed: (t.number * 7) % 23 + 1, insertions: (t.number * 131) % 900 + 12, deletions: (t.number * 37) % 200, pr: pull(t), worktree: worktreeOf(t) })),
    recent_commits: [
      { sha: '9f3c2a17b0e4d5c6a7b8c9d0e1f2a3b4c5d6e7f8', subject: 'feat(checkout): cart totals with tax rules', author: 'task #12 (claude)', at: iso(25 * MIN) },
      { sha: '4b1d9e0c7a6f5e4d3c2b1a0f9e8d7c6b5a4f3e2d', subject: 'docs: restructure architecture section', author: 'task #5 (claude)', at: iso(5 * HOUR) },
      { sha: 'c0ffee1234567890abcdef1234567890abcdef12', subject: 'fix(viewer): dispose WebGL context on unmount', author: 'task #11', at: iso(7 * HOUR) },
    ],
    // Open pull requests only.
    pulls: tasks.map(pull).filter((pr) => pr && pr.state === 'open'),
    // Reads degrade: a GitHub failure becomes a note instead of an error.
    notes: sandbox.id === 'sb_three' ? ['Pull requests can\u2019t be listed: GitHub rate limit exceeded; lists may be incomplete.'] : [],
    checks_access: checksAccess(db, sandbox),
  };
  // `__yuliusMock.holdGitReads = true`: each read waits on its own until `releaseGit()`, answering
  // what it saw when it started, as a server read that began before a change (SPEC-108).
  if (db.holdGitReads) await new Promise((resolve) => db.gitHolds.push(resolve));
  return overview;
});
route('GET', `/api/tasks/${ID}/delivery`, ({ db, p }) => delivery(db, taskOf(db, p[0])));
// The server has no task changes API yet (GET /api/tasks/{tid}/changes and /commits are proposed in
// docs/api.md): the mock answers 404 like it, so the Git review shows its Branch-only view here too.

route('POST', `/api/tasks/${ID}/delivery/pr`, ({ db, p, body }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  const d = delivery(db, task);
  const refusal = d.blocked.find((b) => b.action === 'open_pr');
  if (refusal) fail(409, 'conflict', refusal.reason);
  if (!d.next_actions.includes('open_pr')) fail(409, 'conflict', 'a pull request is already open');
  db.nextId += 1;
  const sandbox = sandboxOf(db, task.sandbox_id);
  const number = 300 + db.nextId;
  task.delivery = { stage: 'pr_open', environment: null, pr: { number, url: `${sandbox.repo.url}/pull/${number}`, title: body.title || task.title, state: 'open', base: sandbox.profile.integration_branch, head: task.branch, checks: 'pending' } };
  later(() => { if (task.delivery && task.delivery.pr) { task.delivery.pr.checks = 'success'; announcePulls(db, task.sandbox_id); } }, 4000);
  announcePulls(db, task.sandbox_id);
  return delivery(db, task);
});
route('POST', `/api/tasks/${ID}/delivery/merge`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  needTaskWrite(db, task);
  const d = delivery(db, task);
  const refusal = d.blocked.find((b) => b.action === 'merge');
  if (refusal) fail(409, 'conflict', refusal.reason);
  if (!d.next_actions.includes('merge')) fail(409, 'conflict', 'no open pull request to merge');
  const sandbox = sandboxOf(db, task.sandbox_id);
  task.delivery = { stage: 'merged_integration', environment: null, pr: { ...task.delivery.pr, state: 'merged' } };
  const notes = [];
  const pos = position(sandbox.profile, 'merged_integration', null);
  if (sandbox.profile.auto_promote && pos.kind === 'promote') {
    const production = (sandbox.profile.environments || []).filter((e) => e.after === 'production');
    task.delivery.stage = production.length ? 'promoted' : 'production_done';
  }
  touch(db, task);
  announcePulls(db, task.sandbox_id);
  return { ...delivery(db, task), notes };
});
route('POST', `/api/sandboxes/${ID}/delivery/promote`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  const waiting = db.tasks.filter((t) => t.sandbox_id === sandbox.id && t.delivery && position(sandbox.profile, t.delivery.stage, t.delivery.environment).kind === 'promote');
  const pendingEnv = db.tasks.some((t) => t.sandbox_id === sandbox.id && t.delivery && ['merged_integration', 'env_done'].includes(t.delivery.stage) && position(sandbox.profile, t.delivery.stage, t.delivery.environment).kind === 'env' && position(sandbox.profile, t.delivery.stage, t.delivery.environment).env.after === 'integration');
  if (pendingEnv) fail(409, 'conflict', 'a merged task still has an integration environment pending');
  if (waiting.length === 0) fail(409, 'conflict', `${sandbox.profile.production_branch} already equals ${sandbox.profile.integration_branch}`);
  if (sandbox.profile.promote === 'merge_commit' && !db.promotionPr.has(sandbox.id)) {
    db.nextId += 1;
    const url = `${sandbox.repo.url}/pull/${600 + db.nextId}`;
    db.promotionPr.set(sandbox.id, url);
    return { result: 'pr_opened', sha: url };
  }
  db.promotionPr.delete(sandbox.id);
  const production = (sandbox.profile.environments || []).filter((e) => e.after === 'production');
  for (const task of waiting) {
    task.delivery = { ...task.delivery, stage: production.length ? 'promoted' : 'production_done', environment: null };
    touch(db, task);
  }
  announcePulls(db, sandbox.id);
  return { result: 'promoted', sha: 'e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3' };
});

function newRun(db, sandbox, env, kind) {
  db.nextId += 1;
  const run = {
    run_id: `run_${db.nextId}`, sandbox_id: sandbox.id, environment: env.name, kind, state: kind === 'manual' ? 'succeeded' : 'running',
    command: kind === 'manual' ? null : env.command, commit: '9f3c2a17b0e4d5c6a7b8c9d0e1f2a3b4c5d6e7f8', requested_by: db.me.user.login,
    output: kind === 'manual' ? `${db.me.user.login} confirmed ${env.name}.` : '', exit_code: null,
    started_at: new Date().toISOString(), ended_at: kind === 'manual' ? new Date().toISOString() : null, startedMs: Date.now(),
  };
  db.runs.push(run);
  if (db.runs.length > 50) db.runs.shift();
  return run;
}

const RUN_LINES = ['Resolving target…', 'Uploading build artifact (12.4 MiB)…', 'Restarting service…', 'Health check: GET /healthz → 200', 'Smoke test: checkout flow ✓', 'Deploy finished.'];

/** Advance a command run with the clock (one line per second) and apply its outcome once. */
function progressRun(db, run) {
  if (run.state !== 'running') return run;
  const lines = [`$ ${run.command}`, ...RUN_LINES];
  const shown = Math.min(lines.length, Math.floor((Date.now() - run.startedMs) / 1000) + 1);
  run.output = lines.slice(0, shown).join('\n');
  if (shown >= lines.length) {
    Object.assign(run, { state: 'succeeded', exit_code: 0, ended_at: new Date().toISOString() });
    const sandbox = db.sandboxes.find((s) => s.id === run.sandbox_id);
    const env = sandbox && (sandbox.profile.environments || []).find((e) => e.name === run.environment);
    if (sandbox && env && env.verify === 'command') advanceEnvironment(db, sandbox, env.name);
  }
  return run;
}

const runView = (run) => {
  const { sandbox_id: _s, startedMs: _t, ...out } = run;
  return { ...out, output: out.output.slice(-2048) };
};

route('POST', `/api/sandboxes/${ID}/delivery/environments/${ID}/runs`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (body.confirm !== true) fail(422, 'invalid', 'environment runs need {"confirm": true}');
  const env = (sandbox.profile.environments || []).find((e) => e.name === p[1]);
  if (!env) fail(404, 'not_found', 'not found');
  if (!env.command) {
    const run = newRun(db, sandbox, env, 'manual');
    advanceEnvironment(db, sandbox, env.name);
    return runView(run);
  }
  if (db.runs.some((r) => r.sandbox_id === sandbox.id && progressRun(db, r).state === 'running')) fail(409, 'conflict', 'another environment run is in progress for this sandbox');
  return runView(newRun(db, sandbox, env, 'command'));
});
route('POST', `/api/sandboxes/${ID}/delivery/environments/${ID}/confirm`, ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (body.confirm !== true) fail(422, 'invalid', 'confirmation needs {"confirm": true}');
  const env = (sandbox.profile.environments || []).find((e) => e.name === p[1]);
  if (!env) fail(404, 'not_found', 'not found');
  if (env.command && env.verify !== 'manual') fail(409, 'conflict', `${env.name} is verified by its command`);
  const run = newRun(db, sandbox, env, 'manual');
  advanceEnvironment(db, sandbox, env.name);
  return runView(run);
});
route('GET', `/api/sandboxes/${ID}/delivery/runs`, ({ db, p }) => {
  sandboxOf(db, p[0]);
  return db.runs.filter((r) => r.sandbox_id === p[0]).map((r) => runView(progressRun(db, r))).reverse().slice(0, 20);
});
route('GET', `/api/sandboxes/${ID}/delivery/runs/${ID}`, ({ db, p }) => {
  const run = db.runs.find((r) => r.run_id === p[1] && r.sandbox_id === p[0]);
  if (!run) fail(404, 'not_found', 'not found');
  return runView(progressRun(db, run));
});

// ---- Yulius-run CI and repository hygiene (docs/api.md "CI")

const CI_JOBS = [
  { name: 'lint', command: 'cargo clippy --all-targets -- -D warnings', matrix: null },
  { name: 'test (1/2)', command: 'cargo nextest run --partition "count:$YULIUS_CI_MATRIX"', matrix: '1/2' },
  { name: 'test (2/2)', command: 'cargo nextest run --partition "count:$YULIUS_CI_MATRIX"', matrix: '2/2' },
];

function ciOutput(job, ok) {
  const lines = [`$ ${job.command}`, '   Compiling yulius-domain v0.1.0', '   Compiling yulius-app v0.1.0', '    Finished `test` profile in 41.2s'];
  if (job.name.startsWith('lint')) lines.push(ok ? 'lint: no warnings' : 'error: unused variable `x`');
  else lines.push(ok ? 'Summary: 214 tests run: 214 passed, 0 skipped' : 'test delivery::merge_waits_for_ci ... FAILED\nSummary: 213 tests run: 212 passed, 1 failed');
  return `${lines.join('\n')}\n`;
}

function ciRun(id, reference, sha, state, minutesAgo, { failJob = null, skipJob = null, reason = null, by = 'yulius' } = {}) {
  const queued = Date.now() - minutesAgo * 60000;
  const started = queued + 4000;
  const ended = state === 'running' || state === 'queued' ? null : started + 3 * 60000 + 12000;
  const jobs = CI_JOBS.map((job, i) => {
    const failed = failJob === job.name;
    const jobState = skipJob === job.name ? 'skipped' : state === 'passed' ? 'passed' : state === 'failed' ? (failed ? 'failed' : 'passed') : state === 'running' ? (i === 0 ? 'passed' : 'running') : state;
    return {
      id: `${id}_j${i}`, name: job.name, command: job.command, matrix: job.matrix, state: jobState, reason: null,
      exit_code: jobState === 'passed' ? 0 : jobState === 'failed' ? 101 : jobState === 'skipped' ? 78 : null,
      duration_ms: jobState === 'passed' || jobState === 'failed' ? 120000 + i * 30000 : jobState === 'skipped' ? 2000 : null,
      // SPEC-435: the second job waited for its turn behind another run of it; the others hardly.
      waited_ms: jobState === 'queued' ? null : i === 1 ? 6 * 60000 : 300,
      output: jobState === 'queued' ? '' : jobState === 'running' ? `$ ${job.command}\n   Compiling yulius-app v0.1.0\n`
        : jobState === 'skipped' ? `$ ${job.command}\nSecurity scan not run: No Vidoc API key.\n` : ciOutput(job, !failed),
    };
  });
  const pr = reference.startsWith('pr/') ? Number(reference.slice(3)) : null;
  return {
    id, reference, label: pr ? `PR #${pr}` : reference.slice(7), pr_number: pr, sha, state, source: 'yulius_toml', jobs, reason,
    queued_at: new Date(queued).toISOString(), started_at: state === 'queued' ? null : new Date(started).toISOString(),
    ended_at: ended ? new Date(ended).toISOString() : null, duration_ms: ended ? ended - started : null,
    requested_by: by, status: state === 'running' || state === 'queued' ? 'pending' : 'published', created: Date.now(),
  };
}

function seedCi(params) {
  const studioGate = { source: 'yulius_toml', jobs: CI_JOBS.map(({ name, command, matrix }) => ({ name, command, matrix })) };
  return {
    sb_studio: {
      gate: studioGate, gate_problem: null, status_access: null, actions_workflows: [],
      gate_notices: params.get('gate_notice') === '1' ? [
        { revision: '7713224a587f', run_id: 'ci_gate', merge_task: 12, test: 'delivery::gate' },
        { revision: 'ef02b192abba', run_id: 'ci_gate', merge_task: 15, test: 'queue::serve' },
      ] : [],
      // SPEC-676: a red after-merge gate stops the merge queue.
      // `merge_stop=1` holds two armed merges; `one`, while the failure is still narrowed, one
      // with no pull request; `none` nothing.
      merge_stop: { 1: {
        failures: [{ test: 'delivery::gate', revision: '7713224a587f', merge_task: 12 }, { test: 'queue::serve', revision: 'ef02b192abba', merge_task: 15 }],
        run_id: 'ci_gate',
        waiting: [{ task: 14, pull_request: 231 }, { task: 16, pull_request: 236 }],
      }, one: {
        failures: [{ test: 'tests (2/4)', revision: 'ef02b192abba', merge_task: null }],
        run_id: 'ci_gate',
        waiting: [{ task: 14, pull_request: null }],
      }, none: {
        failures: [{ test: 'delivery::gate', revision: '7713224a587f', merge_task: 12 }],
        run_id: 'ci_gate',
        waiting: [],
      } }[params.get('merge_stop')] || null,
      runs: [
        ...(params.get('gate_notice') === '1' || params.get('merge_stop') ? [ciRun('ci_gate', 'branch/quartio', 'ef02b192abba', 'failed', 3, { failJob: 'test (2/2)' })] : []),
        ciRun('ci_s4', 'branch/quartio', '9f3c2a1b7e4d', 'running', 1),
        // SPEC-162: a passed run whose "test (2/2)" exited with the skip code.
        ciRun('ci_s3', 'pr/221', '4be81c0d2a9f', 'passed', 22, { skipJob: 'test (2/2)' }),
        ciRun('ci_s2', 'pr/218', '0d7e5f3a1c2b', 'failed', 47, { failJob: 'test (2/2)' }),
        ciRun('ci_s1', 'pr/218', 'a1b2c3d4e5f6', 'cancelled', 63, { reason: 'superseded by 0d7e5f3' }),
      ],
      hygiene: {
        scanned_at: new Date(Date.now() - 2 * 3600000).toISOString(), notes: [],
        last_cleanup: null, next_cleanup_at: new Date(Date.now() + 4 * 3600000).toISOString(),
        items: [
          { kind: 'remote_branch', name: 'feat/12-old-landing', reason_code: 'pull_merged', reason: 'pull request #12 was merged', safe: true },
          { kind: 'local_branch', name: 'feat/12-old-landing', reason_code: 'local_copy', reason: 'no worktree uses it and its commits are on GitHub', safe: true },
          { kind: 'worktree', name: 'worktrees/tsk_studio_9', reason_code: 'task_archived', reason: 'task #9 is archived', safe: true },
          { kind: 'remote_branch', name: 'spike/websocket-pool', reason_code: 'idle', reason: 'no pull request and no commit for 21 days', safe: false },
        ],
      },
    },
    sb_product: {
      gate: null, gate_problem: null, status_access: null, actions_workflows: ['ci.yml', 'deploy.yml'], runs: [],
      hygiene: { scanned_at: new Date(Date.now() - 3600000).toISOString(), notes: [], items: [] },
    },
    sb_three: {
      gate: { source: 'profile', jobs: [{ name: 'gate', command: 'make ci', matrix: null }] }, gate_problem: null, status_access: null, actions_workflows: [],
      gate_notices: params.get('gate_notice') === 'reader' ? [{ key: 'gate:store::retry', revision: '77aa01bc3d4e', run_id: 'ci_t1', merge_task: null, test: 'store::retry' }] : [],
      merge_stop: params.get('merge_stop') === 'reader' ? { failures: [{ test: 'store::retry', revision: '77aa01bc3d4e', merge_task: null }], run_id: 'ci_t1', waiting: [] } : null,
      runs: [params.get('gate_notice') === 'reader' || params.get('merge_stop') === 'reader'
        ? ciRun('ci_t1', 'branch/dev', '77aa01bc3d4e', 'failed', 180, { failJob: 'test (1/2)' })
        : ciRun('ci_t1', 'branch/dev', '77aa01bc3d4e', 'passed', 180)],
      hygiene: { scanned_at: null, notes: [], items: [] },
    },
  };
}

function ciOf(db, sid) {
  sandboxOf(db, sid);
  if (!db.ci[sid]) db.ci[sid] = { gate: null, gate_problem: null, status_access: null, actions_workflows: [], runs: [], hygiene: { scanned_at: null, notes: [], items: [] } };
  return db.ci[sid];
}

/** A running mock run finishes about 20 s after it was created (`__yuliusMock.ciRunMs` changes it). */
function progressCi(run, ms = 20000) {
  if (run.state === 'running' && Date.now() - run.created > ms) {
    run.state = 'passed';
    run.status = 'published';
    run.ended_at = new Date().toISOString();
    run.duration_ms = Date.now() - Date.parse(run.started_at);
    for (const job of run.jobs) {
      job.state = 'passed';
      job.exit_code = 0;
      job.duration_ms = job.duration_ms || 90000;
      job.output = ciOutput(job, true);
    }
  }
  return run;
}

const ciSummary = (run) => ({ ...run, created: undefined, jobs: run.jobs.map((j) => ({ ...j, output: undefined })) });

function ciOverview(db, sid) {
  const sandbox = sandboxOf(db, sid);
  const ci = ciOf(db, sid);
  return {
    gate: clone(ci.gate), gate_problem: ci.gate_problem, gate_fallback: ci.gate_fallback || null, runs: ci.runs.map((r) => ciSummary(progressCi(r, db.ciRunMs))),
    gate_notices: ci.gate_notices || [], merge_stop: ci.merge_stop || null, can_run: (RANK[sandbox.access] || 0) >= RANK.write, status_access: ci.status_access, actions_workflows: ci.actions_workflows.slice(),
  };
}

route('GET', `/api/sandboxes/${ID}/ci`, ({ db, p }) => { db.ciReads = (db.ciReads || 0) + 1; return ciOverview(db, p[0]); });
route('POST', `/api/sandboxes/${ID}/ci/sync`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  return ciOverview(db, p[0]);
});
route('GET', `/api/sandboxes/${ID}/ci/runs/${ID}`, ({ db, p }) => {
  const run = ciOf(db, p[0]).runs.find((r) => r.id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  return { ...progressCi(run, db.ciRunMs), created: undefined };
});
route('POST', `/api/sandboxes/${ID}/ci/runs/${ID}/cancel`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const run = ciOf(db, p[0]).runs.find((r) => r.id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  if (run.state !== 'running' && run.state !== 'queued') fail(409, 'conflict', 'this run has already ended');
  run.state = 'cancelled';
  run.reason = `cancelled by ${db.me.user.login}`;
  run.ended_at = new Date().toISOString();
  for (const job of run.jobs) if (job.state === 'running' || job.state === 'queued') { job.state = 'cancelled'; job.reason = run.reason; }
  return ciSummary(run);
});
route('POST', `/api/sandboxes/${ID}/ci/runs/${ID}/rerun`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const ci = ciOf(db, p[0]);
  const run = ci.runs.find((r) => r.id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  if (ci.runs.some((r) => r.sha === run.sha && (r.state === 'running' || r.state === 'queued'))) fail(409, 'conflict', 'a run of this commit is already queued or running');
  db.nextId += 1;
  const fresh = ciRun(`ci_${db.nextId}`, run.reference, run.sha, 'running', 0, { by: db.me.user.login });
  ci.runs.unshift(fresh);
  return ciSummary(fresh);
});
// ---- CD (deployment), SPEC-134: studio defines dev (a script with a secret) and production
// (promotion, then a script); product has dev empty and production not defined yet.
function cdRun(id, environment, branch, sha, state, minutesAgo, by, extra = {}) {
  const started = Date.now() - minutesAgo * 60000;
  const ended = state === 'running' ? null : started + 95000;
  return {
    run_id: id, kind: extra.kind || 'deploy', steps: extra.steps || [], environment, stage: extra.stage || (environment === 'dev' ? 'dev' : 'prod'), state, branch, commit: sha, requested_by: by,
    deploy: `scripts/cd/deploy.sh ${environment}`,
    verify: `scripts/cd/verify.sh ${environment}`,
    note: extra.note || null, reason: extra.reason || null, exit_code: state === 'passed' ? 0 : (state === 'failed' ? 3 : null),
    started_at: new Date(started).toISOString(), ended_at: ended ? new Date(ended).toISOString() : null, created: Date.now(),
    output: extra.output || `[yulius] deploying ${branch} at ${sha} to ${environment === 'prod' ? 'production' : environment}\n[yulius] deploy: scripts/cd/deploy.sh ${environment}\nrsync to app-dev… done\n[yulius] verify: scripts/cd/verify.sh ${environment}\nGET /health 200\n[yulius] done\n`,
  };
}

/** A kept release of the mock (SPEC-415): `ago` minutes since its deploy. */
function cdRelease(release, commit, ago, by, extra = {}) {
  return { release, commit, deployed_at: new Date(Date.now() - ago * 60000).toISOString(), requested_by: by, current: false, blocked: null, barrier: null, ...extra };
}

/** An environment's rollback: one part whose releases are given newest first, the first deployed. */
function cdRollback(command, releases, extra = {}) {
  const list = releases.map((r, i) => ({ ...r, current: i === 0 }));
  return {
    command, migrations: 'expand and contract: the previous release reads the new schema; a destructive step prints a barrier',
    parts: [{ name: '', current: list.length ? list[0].release : null, previous: list.length > 1 ? list[1].release : null, releases: list }],
    drill_environment: 'dev', drill: null, blocked: null, ...extra,
  };
}

const NO_ROLLBACK = { command: null, migrations: null, parts: [], drill_environment: 'dev', drill: null, blocked: null, not_needed: null };

/**
 * Why each environment needs no rollback, as the server marks it (SPEC-418): no rollback and no deploy
 * command, a table that was read, and no deploying production drilling on it.
 */
function cdNotNeeded(envs) {
  const integration = (envs.find((e) => e.stage === 'dev') || {}).branch || 'dev';
  const drilled = envs.filter((e) => e.stage === 'prod' && (e.deploy || e.problem)).map((e) => (e.rollback || {}).drill_environment || 'dev');
  return envs.map((env) => {
    const rb = env.rollback || {};
    const needed = rb.command || env.deploy || env.problem || (env.stage === 'dev' && drilled.includes(env.name));
    const why = needed ? null : env.stage === 'prod' && env.promote
      ? `promoting is the release: nothing deployed here can be redeployed; undo a release by reverting it on ${integration} and promoting again`
      : 'it runs no deploy command; add rollback and migrations with one';
    return { ...env, rollback: { ...rb, not_needed: why } };
  });
}

function seedCd() {
  const drill = cdRun('cd_s3', 'dev', 'quartio', '3c5a7e9b1d2f4a6c', 'passed', 70, 'yulius', { kind: 'drill', steps: [{ part: '', release: 'v41' }, { part: '', release: 'v42' }], note: 'rollback drill after deploy cd_s0 by task #12', output: '[yulius] rollback: v41\nswitching to v41\n[yulius] verify: scripts/cd/verify.sh dev\nGET /health 200\n[yulius] rollback: v42\nswitching to v42\n[yulius] verify: scripts/cd/verify.sh dev\nGET /health 200\n[yulius] done\n' });
  return {
    sb_studio: {
      environments: [
        { name: 'dev', label: 'dev', stage: 'dev', state: 'ready', branch: 'quartio', head: '9f3c2a1b7e4d5f6a', problem: null, about: 'the team’s dev VM', deploy: 'scripts/cd/deploy.sh dev', verify: 'scripts/cd/verify.sh dev', promote: false, secrets: [{ name: 'DEV_SSH_KEY', state: 'ready' }, { name: 'DEV_HOST', state: 'not_allowed' }],
          rollback: cdRollback('scripts/cd/rollback.sh dev', [
            cdRelease('v42', '3c5a7e9b1d2f4a6c', 75, 'task #12'),
            cdRelease('v41', '8e2d4f6a1c3b5d7e', 3 * 60, 'mkarp', { barrier: 'orders.total split into two columns' }),
            cdRelease('v40', '1a2b3c4d5e6f7a8b', 26 * 60, 'mkarp', { blocked: 'rolling back past v41 is blocked: orders.total split into two columns' }),
          ], { drill: cdSummary(drill) }) },
        { name: 'prod', label: 'production', stage: 'prod', state: 'ready', branch: 'main', head: '4be81c0d2a9f1e2d', problem: null, about: 'customers', deploy: 'scripts/cd/deploy.sh prod', verify: 'scripts/cd/verify.sh prod', promote: true, promotes_from: '9f3c2a1b7e4d5f6a', secrets: [],
          rollback: cdRollback('scripts/cd/rollback.sh prod', [
            cdRelease('v41', '4be81c0d2a9f1e2d', 26 * 60, 'mkarp'),
            cdRelease('v39', '6f7e8d9c0b1a2f3e', 5 * 24 * 60, 'mkarp'),
          ], { drill: cdSummary(drill), blocked: 'rollback is not proven for this commit: the last rollback drill of dev ran at 3c5a7e9; get this commit deployed on dev first (Deploy dev on the CD page, or cd_deploy; a merge-first dev asks for the integration head): its rollback drill follows by itself' }) },
      ],
      runs: [
        drill,
        cdRun('cd_s2', 'dev', 'quartio', '7d1e0c9b8a7f6e5d', 'failed', 90, 'task #12', { reason: null, output: '[yulius] deploy: scripts/cd/deploy.sh dev\nssh: connect to host [secret:DEV_HOST] port 22: timed out\n[yulius] deploy failed with status 3; verify skipped\n' }),
        cdRun('cd_s1', 'prod', 'main', '4be81c0d2a9f1e2d', 'passed', 26 * 60, 'mkarp', { note: "promoted 'quartio' to 'main' at 4be81c0d2a9f1e2d" }),
      ],
    },
    sb_product: {
      environments: [
        { name: 'dev', label: 'dev', stage: 'dev', state: 'empty', branch: 'quartio', head: 'b7e9f01c2d3e4f5a', problem: null, about: 'no dev machine yet', deploy: null, verify: null, promote: false, secrets: [], rollback: { ...NO_ROLLBACK } },
        { name: 'prod', label: 'production', stage: 'prod', state: 'not_defined', branch: 'main', head: 'a0b1c2d3e4f5a6b7', problem: null, about: null, deploy: null, verify: null, promote: false, secrets: [], rollback: { ...NO_ROLLBACK } },
      ],
      runs: [],
    },
  };
}

function cdOf(db, sid) {
  sandboxOf(db, sid);
  if (!db.cd[sid]) {
    db.cd[sid] = { environments: ['dev', 'prod'].map((name) => ({ name, label: name === 'dev' ? 'dev' : 'production', stage: name, state: 'not_defined', branch: name === 'dev' ? 'dev' : 'main', head: null, problem: null, about: null, deploy: null, verify: null, promote: false, secrets: [], rollback: { ...NO_ROLLBACK } })), runs: [] };
  }
  return db.cd[sid];
}

/** A running mock deploy finishes about 15 s after it started (`__yuliusMock.cdRunMs` changes it). */
function progressCd(run, ms = 15000) {
  if (run.state === 'running' && Date.now() - run.created > ms) {
    run.state = 'passed';
    run.exit_code = 0;
    run.ended_at = new Date().toISOString();
  }
  return run;
}

const cdSummary = (run) => ({ ...run, created: undefined, output: undefined });

/** An environment's Deploy button for the caller, as the server decides it (SPEC-650 PST-007). */
function cdDeployAction(env, sandbox, runs) {
  const prod = env.stage ? env.stage === 'prod' : env.name === 'prod';
  const word = env.name === 'prod' ? 'production' : env.name;
  const rank = RANK[sandbox.access] || 0;
  const running = runs.some((r) => r.environment === env.name && r.state === 'running');
  const waiting = prod ? ((env.rollback || {}).waiting || null) : null;
  const [reason, why] = prod && rank < RANK.admin ? ['administrator', 'Only an administrator deploys production']
    : rank < RANK.write ? ['write', 'Requires write access']
      : env.state !== 'ready' ? ['nothing', 'Nothing to deploy yet']
        : running && !env.staging ? ['running', 'A deploy is running']
          : waiting ? ['waiting', waiting] : [null, null];
  return { label: prod ? `Deploy ${word}…` : `Deploy ${word}`, enabled: !why, ...(why ? { why, reason } : {}) };
}

function cdOverview(db, sid) {
  const sandbox = sandboxOf(db, sid);
  const cd = cdOf(db, sid);
  const runs = cd.runs.map((r) => progressCd(r, db.cdRunMs));
  return {
    slug: sandbox.slug,
    environments: cdNotNeeded(cd.environments).map((env) => {
      const mine = runs.filter((r) => r.environment === env.name);
      const deployed = mine.find((r) => r.state === 'passed');
      return { ...clone(env), deployed: deployed ? deployed.commit : null, last_run: mine.length ? cdSummary(mine[0]) : null, deploy_action: cdDeployAction(env, sandbox, runs) };
    }),
    runs: runs.map(cdSummary),
    can_deploy_dev: (RANK[sandbox.access] || 0) >= RANK.write,
    can_deploy_prod: (RANK[sandbox.access] || 0) >= RANK.admin,
  };
}

route('GET', `/api/sandboxes/${ID}/cd`, ({ db, p }) => cdOverview(db, p[0]));
// SPEC-650 PST-001: a person's request for the merge-first staging target, for its head; it waits
// for green tests (a test moves it on by editing the queue).
route('POST', `/api/sandboxes/${ID}/cd/${ID}/staging`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  const env = cdOf(db, p[0]).environments.find((e) => e.name === p[1]);
  if (!env || !env.staging) fail(409, 'conflict', `[cd.${p[1]}] is not the merge-first staging target: deploy it with its Deploy button or cd_deploy`);
  const existing = env.staging.requests.find((r) => r.revision === env.head && r.task_number == null && r.state !== 'superseded');
  if (existing) return existing;
  db.nextId += 1;
  const request = { id: `sr_${db.nextId}`, task_number: null, asked_by: db.me.user.login, revision: env.head, state: 'testing', ci_run_id: null, cd_run_id: null, note: null, waiting: `Waiting for green tests on ${String(env.head).slice(0, 7)}`, updated_at: new Date().toISOString() };
  env.staging.requests.unshift(request);
  env.staging.waiting = request.waiting;
  return request;
});
route('POST', `/api/sandboxes/${ID}/cd/${ID}/deploy`, async ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  const cd = cdOf(db, p[0]);
  const name = p[1] === 'production' ? 'prod' : p[1];
  const env = cd.environments.find((e) => e.name === name);
  if (!/^[a-z][a-z0-9-]{0,31}$/.test(name)) fail(422, 'invalid', "the environment is a [cd.<name>] of yulius.toml: dev, prod or another name of lowercase letters, digits and '-'");
  if (!env) fail(409, 'conflict', `CD ${name} is not defined: add [cd.${name}] to yulius.toml on the protected branch`);
  const prod = env.stage === 'prod';
  need(sandbox, prod ? 'admin' : 'write');
  db.lastCdDeploy = body || {}; // what the page sent (SPEC-137: `confirm_ms` of a production deploy)
  // A test can hold the answer (`__yuliusMock.holdCdDeploy = promise`): the checks and a promotion
  // take a while, and a refusal comes after them (SPEC-189).
  if (db.holdCdDeploy) { await db.holdCdDeploy; db.holdCdDeploy = null; }
  if (prod && String((body && body.confirm) || '').trim() !== sandbox.slug) fail(422, 'invalid', `type the project's slug '${sandbox.slug}' to confirm a production deploy`);
  if (env.state !== 'ready') fail(409, 'conflict', `CD ${env.label} is ${env.state === 'empty' ? 'empty' : 'not defined'}`);
  const used = env.secrets.filter((s) => s.state === 'agents_use').map((s) => s.name);
  const it = used.length === 1 ? 'it' : 'them';
  // The server names the others waiting for a person in the same refusal (SPEC-237 CAU-002).
  const others = env.secrets.filter((s) => s.state === 'not_allowed').map((s) => s.name);
  const also = others.length ? `. Also, a person who manages ${others.join(', ')} allows ${others.length === 1 ? 'it' : 'them'} for production deploys` : '';
  if (used.length) fail(409, 'conflict', `nothing ran: agents use ${used.join(', ')} (copies into .env files or hosts the proxy sends ${it} to), so production deploys never get ${it} and nobody can allow ${it} for them. Production names a separate secret of its own in [cd.${name}] secrets of yulius.toml, added on the Secrets page (${ORIGIN}/s/${encodeURIComponent(sandbox.slug)}/secrets?section=agents); or a person first revokes the .env copies and hosts of ${used.join(', ')}${also}`);
  if (env.secrets.some((s) => s.state !== 'ready')) fail(409, 'conflict', `nothing ran: a person who manages ${env.secrets.filter((s) => s.state !== 'ready').map((s) => s.name).join(', ')} allows using it outside the proxy on the Secrets page`);
  // A production deploy waiting for its proof on dev refuses another at once (SPEC-438).
  const rb = env.rollback || {};
  if (prod && rb.waiting) fail(409, 'conflict', `nothing ran: ${rb.waiting}`);
  if (cd.runs.some((r) => r.environment === name && progressCd(r, db.cdRunMs).state === 'running')) fail(409, 'conflict', `a deploy to ${env.label} is running`);
  // SPEC-438: production whose rollback is unproven for its commit deploys dev first and waits for
  // its drill (a test opts in with `__yuliusMock.cdProveOnDev`; the seed's production is blocked).
  if (prod && db.cdProveOnDev && rb.blocked) {
    const dev = cd.environments.find((e) => e.name === (rb.drill_environment || 'dev'));
    const login = db.me.user.login;
    const at = String(env.promote ? env.promotes_from : env.head).slice(0, 7);
    db.nextId += 1;
    const proving = cdRun(`cd_${db.nextId}`, dev.name, dev.branch, dev.head, 'running', 0, login, { stage: 'dev', note: `deployed to prove the rollback of production: production deploys at ${at} once this deploy's rollback drill passes (asked by ${login})` });
    cd.runs.unshift(proving);
    rb.waiting = `Production deploys at ${at} once the rollback drill of ${dev.name} passes (asked by ${login})`;
    return cdSummary(proving);
  }
  db.nextId += 1;
  const run = cdRun(`cd_${db.nextId}`, name, env.branch, env.head || '0000000', 'running', 0, db.me.user.login, { stage: env.stage, ...(prod && env.promote ? { note: `promoted the integration branch to '${env.branch}'` } : {}) });
  cd.runs.unshift(run);
  return cdSummary(run);
});
// A rollback to a kept release (SPEC-415): refused as the server refuses it, else a run of kind
// rollback whose release is deployed at once on the page.
route('POST', `/api/sandboxes/${ID}/cd/${ID}/rollback`, async ({ db, p, body }) => {
  const sandbox = sandboxOf(db, p[0]);
  const cd = cdOf(db, p[0]);
  const name = p[1] === 'production' ? 'prod' : p[1];
  const env = cd.environments.find((e) => e.name === name);
  if (!env) fail(409, 'conflict', `CD ${name} is not defined: add [cd.${name}] to yulius.toml on the protected branch`);
  const prod = env.stage === 'prod';
  need(sandbox, prod ? 'admin' : 'write');
  db.lastCdRollback = body || {};
  // A test can hold the answer (`__yuliusMock.holdCdRollback = promise`): the server's checks
  // take a while, as a deploy's do (#1171).
  if (db.holdCdRollback) { await db.holdCdRollback; db.holdCdRollback = null; }
  if (prod && String((body && body.confirm) || '').trim() !== sandbox.slug) fail(422, 'invalid', `type the project's slug '${sandbox.slug}' to confirm a production deploy`);
  const rb = env.rollback || {};
  if (!rb.command && !env.deploy) fail(409, 'conflict', `nothing is deployed to ${env.label} that a rollback could redeploy: [cd.${name}] of yulius.toml on ${env.branch} runs no deploy command`);
  if (!rb.command) fail(409, 'conflict', `rollback is not configured for ${env.label}: add \`rollback\` and \`migrations\` to [cd.${name}] of yulius.toml on ${env.branch}`);
  const part = (rb.parts || []).find((x) => x.name === ((body && body.part) || ''));
  if (!part) fail(409, 'conflict', `${env.label} has no part '${body && body.part}'`);
  const wanted = (body && body.release) || part.previous;
  const target = part.releases.find((r) => r.release === wanted);
  if (!target) fail(409, 'conflict', wanted ? `${wanted} is not one of the releases Yulius keeps for ${env.label}` : `${env.label} has no earlier release to roll back to`);
  if (target.release === part.current) fail(409, 'conflict', `${target.release} is already deployed to ${env.label}`);
  if (target.blocked) fail(409, 'conflict', `nothing ran: ${target.blocked}`);
  if (cd.runs.some((r) => r.environment === name && progressCd(r, db.cdRunMs).state === 'running')) fail(409, 'conflict', `a deploy to ${env.label} is running`);
  db.nextId += 1;
  const run = cdRun(`cd_${db.nextId}`, name, env.branch, target.commit, 'running', 0, db.me.user.login, {
    stage: env.stage, kind: 'rollback', steps: [{ part: part.name, release: target.release }],
    note: `rolling ${env.label} from ${part.current} to ${target.release}`,
    output: `[yulius] rollback: ${target.release}\nswitching to ${target.release}\n[yulius] verify: scripts/cd/verify.sh ${name}\nGET /health 200\n[yulius] done\n`,
  });
  run.deploy = rb.command;
  cd.runs.unshift(run);
  const at = part.releases.indexOf(target);
  part.current = target.release;
  part.previous = part.releases[at + 1] ? part.releases[at + 1].release : null;
  for (const r of part.releases) r.current = r === target;
  return cdSummary(run);
});
route('GET', `/api/sandboxes/${ID}/cd/runs/${ID}`, ({ db, p }) => {
  const run = cdOf(db, p[0]).runs.find((r) => r.run_id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  return { ...progressCd(run, db.cdRunMs), created: undefined };
});
route('POST', `/api/sandboxes/${ID}/cd/runs/${ID}/cancel`, ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  const run = cdOf(db, p[0]).runs.find((r) => r.run_id === p[1]);
  if (!run) fail(404, 'not_found', 'not found');
  need(sandbox, run.stage === 'prod' ? 'admin' : 'write');
  if (progressCd(run, db.cdRunMs).state !== 'running') fail(409, 'conflict', 'the run already ended');
  run.state = 'cancelled';
  run.reason = `cancelled by ${db.me.user.login}`;
  run.ended_at = new Date().toISOString();
  return cdSummary(run);
});

route('GET', `/api/sandboxes/${ID}/hygiene`, ({ db, p }) => clone(ciOf(db, p[0]).hygiene));
route('POST', `/api/sandboxes/${ID}/hygiene/scan`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const hygiene = ciOf(db, p[0]).hygiene;
  hygiene.scanned_at = new Date().toISOString();
  return clone(hygiene);
});
route('POST', `/api/sandboxes/${ID}/hygiene/cleanup`, async ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  // A test can hold the answer (`__yuliusMock.holdHygieneCleanup = promise`): the scans, GitHub's
  // deletions and the refetch take a while (SPEC-269), and make it fail (`failHygieneCleanup`).
  if (db.holdHygieneCleanup) { await db.holdHygieneCleanup; db.holdHygieneCleanup = null; }
  if (db.failHygieneCleanup) fail(502, 'upstream', db.failHygieneCleanup);
  const hygiene = ciOf(db, p[0]).hygiene;
  const force = Boolean(body && body.force);
  const wanted = body && Array.isArray(body.items) && body.items.length ? body.items : null;
  const removed = [];
  const skipped = [];
  hygiene.items = hygiene.items.filter((item) => {
    const chosen = wanted ? wanted.some((w) => w.kind === item.kind && w.name === item.name) : (item.safe || force);
    if (!chosen) return true;
    if (!item.safe && !force) { skipped.push({ kind: item.kind, name: item.name, reason: `${item.reason}; pass force to delete unmerged work` }); return true; }
    removed.push({ kind: item.kind, name: item.name });
    return false;
  });
  hygiene.scanned_at = new Date().toISOString();
  hygiene.last_cleanup = { at: hygiene.scanned_at, by: db.me.user.login, automatic: false, removed, skipped };
  return { removed, skipped, report: clone(hygiene) };
});

// ---- Skills, workflows, automations, MCP

// A believable SKILL.md: frontmatter, headings, steps, a checklist, a code block and a table.
function skillContent(skill) {
  return `---
name: ${skill.name}
description: ${skill.description}
---

# ${skill.name}

Use this skill when the task matches the description above. Keep changes small and **verify them** before you report.

## Steps

1. Read \`AGENTS.md\` and the task spec.
2. Make the smallest complete change.
3. Verify with tests and report *evidence*, not intentions.

## Checklist

- [x] The spec names the goal and the plan
- [ ] Tests cover the new behaviour
- [ ] The PR description links the spec

> Ask before changing public APIs or the database schema.

## Commands

\`\`\`bash
cargo test --workspace
scripts/dev check
\`\`\`

| Check | When |
| --- | --- |
| Unit tests | every change |
| UI contracts | web changes |

See [the contributing guide](https://example.com/contributing) for the details.
`;
}
// The sandbox repository's files, as the files API serves them (root `sandbox`, or a task's
// worktree as `task:<id>`), kept in memory per sandbox and root. Repository skills are files here
// (.agents/skills/<name>/SKILL.md, .claude/skills/<name>/SKILL.md), as on the server, so editing or
// adding one through the files API shows in the skill catalog.
const REPO_SKILL = /^(\.agents\/skills|\.claude\/skills)\/([a-z0-9][a-z0-9-]*)\/SKILL\.md$/;
function mockSha(text) {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i += 1) { h ^= text.charCodeAt(i); h = Math.imul(h, 0x01000193) >>> 0; }
  return (h.toString(16).padStart(8, '0') + text.length.toString(16)).padEnd(64, '0').slice(0, 64);
}
function repoTree(db, sid, root = 'sandbox') {
  db.repoTrees = db.repoTrees || {};
  const key = `${sid}|${root}`;
  if (!db.repoTrees[key]) {
    const files = new Map();
    for (const skill of db.skills.filter((sk) => sk.source === 'repository')) files.set(skill.path, skillContent(skill));
    files.set('README.md', `# ${(sandboxOf(db, sid).repo || {}).name || sandboxOf(db, sid).slug}\n\nThe ${sandboxOf(db, sid).name} storefront.\n`);
    files.set('AGENTS.md', '# Agents\n\nRead the task spec first. Keep changes small; run the tests before you report.\n');
    files.set('src/api/checkout.rs', 'pub fn cart_total(cart: &Cart) -> Money {\n    cart.subtotal()\n}\n');
    files.set('docs/specs/2026-10-10-improve-the-code.md', '# Improve the code\n\n## Goal\nSmaller handlers.\n\n## Plan\n- [ ] Split the checkout handler\n');
    db.repoTrees[key] = { files, dirs: new Set() };
  }
  return db.repoTrees[key];
}
function repoPath(raw) {
  const path = String(raw || '').replace(/^\/+|\/+$/g, '');
  if (path.split('/').some((part) => part === '..' || part === '.git')) fail(403, 'forbidden', 'that path is outside the folder or reserved');
  return path;
}
const isDir = (tree, path) => path === '' || tree.dirs.has(path) || [...tree.files.keys(), ...tree.dirs].some((f) => f.startsWith(`${path}/`));
const parentOf = (path) => (path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '');
function skillCatalog(db, sid) {
  const tree = repoTree(db, sid);
  const repo = [...tree.files.keys()].map((path) => [path, path.match(REPO_SKILL)]).filter(([, m]) => m).map(([path, m]) => {
    const text = tree.files.get(path);
    const description = text.match(/^---\n[\s\S]*?^description:\s*(.+)$[\s\S]*?\n---/m);
    return { name: m[2], description: description ? description[1].replace(/^["']|["']$/g, '').trim() : '', source: 'repository', path, enabled: true };
  });
  return [...repo, ...db.skills.filter((sk) => sk.source !== 'repository')];
}
// A task's changes and commits (docs/api.md "Task changes", #28): synthetic but
// consistent with the overview's counts, so the Git page's review shows believable diffs.
const CHANGE_FILES = [
  ['src/api/checkout.rs', 'rs'], ['src/domain/tax.rs', 'rs'], ['src/api/cart.rs', 'rs'], ['tests/checkout_test.rs', 'rs'],
  ['web/src/pages/Checkout.tsx', 'tsx'], ['web/src/components/CartSummary.tsx', 'tsx'], ['web/src/api/client.ts', 'ts'],
  ['docs/specs/checkout.md', 'md'], ['migrations/0007_tax_rules.sql', 'sql'], ['Cargo.toml', 'toml'], ['src/lib.rs', 'rs'],
  ['web/src/styles/checkout.css', 'css'], ['.agents/skills/checkout/SKILL.md', 'md'], ['config/tax.yaml', 'yaml'],
  ['src/domain/money.rs', 'rs'], ['web/src/hooks/useCart.ts', 'ts'], ['README.md', 'md'], ['src/api/mod.rs', 'rs'],
  ['web/src/components/TaxBreakdown.tsx', 'tsx'], ['tests/tax_rules_test.rs', 'rs'], ['src/domain/discount.rs', 'rs'],
  ['web/src/pages/Cart.tsx', 'tsx'], ['docs/adr/0012-tax-engine.md', 'md'],
];
const CODE = {
  rs: ['use crate::domain::{Cart, Money};', 'pub fn cart_total(cart: &Cart, rules: &TaxRules) -> Result<Money, CheckoutError> {', '    let subtotal = cart.subtotal();', '    let tax = rules.tax_for(&cart.region)?;', '    let discount = cart.discount().unwrap_or_default();', '    Ok(subtotal + tax - discount)', '}', '', '#[derive(Debug, Clone, PartialEq)]', 'pub struct TaxLine { pub label: String, pub amount: Money }', 'impl TaxRules {', '    pub fn for_region(region: &Region) -> Option<&TaxRule> {', '        self.rules.iter().find(|rule| rule.applies_to(region))', '    }', '}', '#[test]', 'fn totals_include_tax() {', '    assert_eq!(cart_total(&cart(), &rules()).unwrap(), Money::eur(12_30));', '}'],
  tsx: ['import { useCart } from "../hooks/useCart";', 'export function CartSummary({ cart }: Props) {', '  const { total, tax } = useCart(cart);', '  return (', '    <section className="cart-summary">', '      <TaxBreakdown lines={tax.lines} />', '      <p className="total">{format(total)}</p>', '    </section>', '  );', '}', '', "const format = (money: Money) => money.toLocaleString('en', { style: 'currency', currency: money.currency });"],
  ts: ["export async function getCart(id: string): Promise<Cart> {", "  const res = await fetch(`/api/carts/${id}`);", "  if (!res.ok) throw new ApiError(res.status, await res.text());", '  return res.json();', '}', '', 'export type Cart = { id: string; lines: CartLine[]; region: string };'],
  md: ['# Checkout', '', '## Goal', 'Customers see the tax for their region before they pay.', '', '## Plan', '- [x] Tax rules per region', '- [x] Cart totals with tax', '- [ ] Checkout page shows the breakdown', '', 'Totals are computed on the server; the page only formats them.'],
  sql: ['CREATE TABLE tax_rules (', '  id BIGSERIAL PRIMARY KEY,', '  region TEXT NOT NULL,', '  rate_basis_points INTEGER NOT NULL,', '  valid_from DATE NOT NULL', ');', 'CREATE INDEX tax_rules_region ON tax_rules (region, valid_from);'],
  toml: ['[dependencies]', 'rust_decimal = "1.36"', 'serde = { version = "1", features = ["derive"] }', 'thiserror = "2"'],
  css: ['.cart-summary {', '  display: grid;', '  gap: 8px;', '}', '.cart-summary .total { font-weight: 600; }'],
  yaml: ['regions:', '  - code: PL', '    rate: 23', '  - code: DE', '    rate: 19', '  - code: FR', '    rate: 20'],
};
function taskChanges(db, task) {
  const sandbox = sandboxOf(db, task.sandbox_id);
  const n = task.number;
  const count = (n * 7) % 23 + 1;
  let adds = (n * 131) % 900 + 12;
  let dels = (n * 37) % 200;
  const files = [];
  for (let i = 0; i < count; i += 1) {
    const [path, ext] = CHANGE_FILES[(i + n) % CHANGE_FILES.length];
    const left = count - i;
    const reserve = adds >= left ? left - 1 : 0; // every later file keeps at least one line when it can
    const add = i === count - 1 ? Math.max(0, adds) : Math.max(adds >= left ? 1 : 0, Math.min(adds - reserve, Math.round(adds / left * (0.6 + ((i * 7 + n) % 9) / 10))));
    const del = i === count - 1 ? dels : Math.min(dels, Math.round(dels / left * (((i * 5 + n) % 7) / 4)));
    adds -= add;
    dels -= del;
    const status = del === 0 && i % 3 === 0 ? 'added' : 'modified';
    const lines = CODE[ext] || CODE.ts;
    const hunks = [];
    let oldLine = status === 'added' ? 0 : 10 + ((i * 13) % 40);
    let newLine = status === 'added' ? 1 : oldLine;
    let a = add;
    let d = del;
    let k = i;
    while (a > 0 || d > 0) {
      const chunkA = Math.min(a, 6 + ((k * 3) % 14));
      const chunkD = Math.min(d, (k * 2) % 5);
      const body = [];
      if (status !== 'added') for (let c = 0; c < 3; c += 1) body.push({ kind: 'ctx', old: oldLine + c, new: newLine + c, text: lines[(k + c) % lines.length] });
      const oStart = oldLine;
      const nStart = newLine;
      if (status !== 'added') { oldLine += 3; newLine += 3; }
      for (let c = 0; c < chunkD; c += 1) body.push({ kind: 'del', old: oldLine++, new: null, text: lines[(k + c + 5) % lines.length] });
      for (let c = 0; c < chunkA; c += 1) body.push({ kind: 'add', old: null, new: newLine++, text: lines[(k + c + 2) % lines.length] });
      const oldCount = body.filter((l) => l.kind !== 'add').length;
      const newCount = body.filter((l) => l.kind !== 'del').length;
      hunks.push({ header: `@@ -${oStart},${oldCount} +${nStart},${newCount} @@`, lines: body });
      a -= chunkA;
      d -= chunkD;
      oldLine += 20 + (k % 30);
      newLine += 20 + (k % 30);
      k += 1;
    }
    files.push({ path, old_path: null, status, insertions: add, deletions: del, binary: false, hunks });
  }
  const profile = sandbox.profile || {};
  return { base: profile.integration_branch || sandbox.default_branch, head: task.branch, base_sha: '2c9e41f07a1d', head_sha: `${(n * 2654435761 >>> 0).toString(16)}f00d`, ahead: (n * 3) % 11 + 1, behind: n % 3, uncommitted: n % 4 === 0 ? 2 : 0, files, truncated: false };
}
function taskCommits(task) {
  const n = task.number;
  const subjects = [`feat: ${task.title.toLowerCase()}`, 'test: cover the new rules', 'refactor: split the handler', 'docs: update the task spec', 'fix: rounding of tax lines', 'chore: format'];
  const count = (n * 3) % 11 + 1;
  return Array.from({ length: Math.min(count, 12) }, (_, i) => ({
    sha: `${((n * 40503 + i * 2654435761) >>> 0).toString(16).padStart(8, '0')}${'ab12cd34ef56ab78cd90ef12ab34cd56'.slice(0, 32)}`,
    subject: subjects[i % subjects.length], author: `task #${n} (claude)`, at: iso((i * 37 + 5) * MIN), files: (i * 3) % 7 + 1, insertions: (i * 41 + n) % 160 + 3, deletions: (i * 13 + n) % 40,
  }));
}
// Where a task's worktree is, as the server says it (SPEC-343): a task gets its branch when created
// and its worktree when it starts; a test removes one with `__yuliusMock.tasks[i].worktree = 'gone'`.
function worktreeOf(task) {
  if (task.worktree) return task.worktree;
  return hasStarted(task) && !task.neverRan ? 'present' : 'not_created';
}
// Changes and commits are read from the worktree: refused, as the server does, without one.
function noWorktree(task) {
  const state = worktreeOf(task);
  if (state === 'gone') return json(409, { error: { code: 'conflict', message: "the task's worktree is gone; its branch and pull request are on GitHub" } });
  if (state === 'not_created') return json(409, { error: { code: 'conflict', message: 'the task has not started yet, so it has no worktree to read changes from' } });
  return null;
}
route('GET', `/api/tasks/${ID}/changes`, ({ db, p }) => {
  const task = taskOf(db, p[0]);
  if (!task.branch) return json(404, { error: { code: 'not_found', message: 'This task has no branch yet.' } });
  return noWorktree(task) || taskChanges(db, task);
});
route('GET', `/api/tasks/${ID}/commits`, ({ db, p }) => { const task = taskOf(db, p[0]); return task.branch ? noWorktree(task) || taskCommits(task) : []; });
route('GET', `/api/sandboxes/${ID}/skills`, ({ db, p }) => { sandboxOf(db, p[0]); return skillCatalog(db, p[0]); });
route('GET', `/api/sandboxes/${ID}/skills/${ID}`, ({ db, p }) => {
  const skill = skillCatalog(db, p[0]).find((s) => s.name === p[1]);
  if (!skill) fail(404, 'not_found', 'not found');
  if (skill.source === 'repository') return { name: skill.name, content: repoTree(db, p[0]).files.get(skill.path) };
  const stored = db.skills.find((s) => s.name === p[1]);
  if (stored.content === undefined) stored.content = skillContent(stored);
  return { name: stored.name, content: stored.content };
});
// PUT {enabled} toggles an instance or Open Mercato skill (SetSkillEnabled; repository skills: 422).
route('PUT', `/api/sandboxes/${ID}/skills/${ID}`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  if (typeof body.enabled !== 'boolean') fail(422, 'invalid', 'missing field `enabled`');
  const skill = skillCatalog(db, p[0]).find((s) => s.name === p[1]);
  if (!skill) fail(404, 'not_found', 'not found');
  if (skill.source === 'repository') fail(422, 'invalid', 'repository skills are always available inside the repository');
  if (skill.source === 'instance' && !db.me.user.is_instance_admin) fail(403, 'forbidden', 'instance skills are managed by instance administrators');
  db.skills.find((s) => s.name === p[1]).enabled = body.enabled;
  return json(204);
});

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

// ------------------------------------------------------------------ script watches (SPEC-630)
const watchOf = (db, id) => {
  const w = db.watches.find((x) => x.id === id);
  if (!w) fail(404, 'not_found', 'not found');
  return w;
};
const watchesChanged = (db, sandbox) => emit(db, { type: 'watches.updated', sandbox_id: sandbox });
function watchDefinition(body) {
  if (!body.script || !String(body.script).trim()) fail(422, 'invalid', 'a watch needs a script');
  if (Boolean(body.every) === Boolean(body.cron)) fail(422, 'invalid', 'a watch runs either every interval (every) or on a cron schedule (cron)');
  if (body.every && !/^\d+[smhd]$/.test(body.every)) fail(422, 'invalid', 'an interval is a number and s, m, h or d, like 15m, from 1 minute to 7 days');
  return { script: body.script, every: body.every || null, cron: body.cron || null, utc_offset_minutes: Number(body.utc_offset_minutes) || 0, expiry: body.expiry || null, timeout_seconds: body.timeout_seconds || 300, secrets: body.secrets || [] };
}
route('GET', `/api/sandboxes/${ID}/watches`, ({ db, p }) => db.watches.filter((w) => w.sandbox_id === p[0]));
route('POST', `/api/sandboxes/${ID}/watches`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  if (!/^[a-z0-9][a-z0-9-]{0,39}$/.test(body.name || '')) fail(422, 'invalid', 'a watch\'s name is 1 to 40 lowercase letters, digits and dashes, starting with a letter or a digit, like disk-report');
  if (db.watches.some((w) => w.sandbox_id === p[0] && w.name === body.name)) fail(409, 'conflict', 'this project already has a watch of that name');
  db.nextId += 1;
  const w = { id: `wt_${db.nextId}`, sandbox_id: p[0], name: body.name, ...watchDefinition(body), owner_id: db.me.user.id, owner: db.me.user.login, created_via: 'ui', created_at: new Date().toISOString(), state: 'active', ended_reason: null, next_run_at: isoIn(MIN), last_started_at: null, last_ended_at: null, last_exit: null, last_failure: null, last_output: null, last_errors: null, failures: 0, runs: 0, posts: 0, pending_posts: 0, can_edit: true, can_remove: true };
  db.watches.push(w);
  watchesChanged(db, p[0]);
  return json(201, w);
});
route('PUT', `/api/watches/${ID}`, ({ db, p, body }) => {
  const w = watchOf(db, p[0]);
  if (!w.can_edit) fail(403, 'forbidden', 'only its owner changes a watch');
  if (body.name && body.name !== w.name) fail(422, 'invalid', 'a watch\'s name is the key of its notices and does not change: remove it and create one with the new name');
  Object.assign(w, watchDefinition(body));
  watchesChanged(db, w.sandbox_id);
  return w;
});
route('DELETE', `/api/watches/${ID}`, ({ db, p }) => {
  const w = watchOf(db, p[0]);
  if (!w.can_remove) fail(403, 'forbidden', 'only its owner or a project administrator removes a watch');
  db.watches = db.watches.filter((x) => x.id !== w.id);
  watchesChanged(db, w.sandbox_id);
  return json(204);
});
// Run now: the mock's run ends at once, exit 0, and posts its last line.
route('POST', `/api/watches/${ID}/run`, ({ db, p }) => {
  const w = watchOf(db, p[0]);
  if (!w.can_edit) fail(403, 'forbidden', 'only its owner runs a watch now');
  const now = new Date().toISOString();
  Object.assign(w, { last_started_at: now, last_ended_at: now, last_exit: 0, last_failure: null, failures: 0, runs: w.runs + 1, posts: w.posts + 1, last_output: `ran now (${w.runs + 1})` });
  watchesChanged(db, w.sandbox_id);
  return json(202, w);
});
function watchPaused(db, id, paused) {
  const w = watchOf(db, id);
  if (paused ? !(w.can_edit || w.can_remove) : !w.can_edit) fail(403, 'forbidden', paused ? 'only its owner or a project administrator pauses a watch' : 'only its owner resumes a watch');
  Object.assign(w, paused ? { state: 'paused', next_run_at: null } : { state: 'active', ended_reason: null, next_run_at: isoIn(w.every === '1d' ? DAY : HOUR) });
  watchesChanged(db, w.sandbox_id);
  return w;
}
route('POST', `/api/watches/${ID}/pause`, ({ db, p }) => watchPaused(db, p[0], true));
route('POST', `/api/watches/${ID}/resume`, ({ db, p }) => watchPaused(db, p[0], false));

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

// ---- Shells (UI-016): the user's terminals per sandbox; at most 8 live ones per user and sandbox.
/** Where a shell started, as its processes see it (the sandbox repository or the task's worktree). */
function shellFolder(db, shell) {
  const slug = (db.sandboxes.find((s) => s.id === shell.sandbox_id) || { slug: 'sandbox' }).slug;
  const task = shell.task_id ? db.tasks.find((t) => t.id === shell.task_id) : null;
  return task ? `/srv/yulius/sandboxes/${slug}/worktrees/${task.number}` : `/srv/yulius/sandboxes/${slug}/repo`;
}
const shellDto = (shell) => ({ id: shell.id, name: shell.name, task_id: shell.task_id, folder: shell.folder, created_at: shell.created_at });
route('POST', `/api/sandboxes/${ID}/browser/restart`, async ({ db, p }) => {
  const sandbox = sandboxOf(db, p[0]);
  need(sandbox, 'write');
  if (db.browserRestartFails) fail(502, 'upstream', 'Chrome could not restart.');
  const previous = db.browsers.get(sandbox.id);
  const next = new BrowserSession(db, sandbox);
  if (previous) {
    next.tabs = previous.tabs.map((tab) => ({ ...tab, action_requested: null }));
    for (const ws of previous.viewers.keys()) ws.serverClose(1011, 'browser stopped');
  }
  if (db.browserLockMessage) next.inputLocked = false;
  db.browsers.set(sandbox.id, next);
  if (db.holdBrowserRestartReply) await db.holdBrowserRestartReply;
  return json(204);
});
route('GET', `/api/sandboxes/${ID}/shells`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  return [...db.shells.values()].filter((shell) => shell.sandbox_id === p[0] && !shell.cockpit).map(shellDto);
});
route('POST', `/api/sandboxes/${ID}/shells`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  if (body.task_id) {
    const task = db.tasks.find((t) => t.id === body.task_id && t.sandbox_id === p[0]);
    if (!task) fail(404, 'not_found', 'not found');
  }
  const own = [...db.shells.values()].filter((shell) => shell.sandbox_id === p[0] && !shell.cockpit);
  if (own.length >= 8) fail(429, 'capacity', 'at most 8 terminals per sandbox; close one first');
  const name = typeof body.name === 'string' && body.name.trim() ? body.name.trim().slice(0, 40)
    : `Terminal ${[1, 2, 3, 4, 5, 6, 7, 8, 9].find((n) => !own.some((shell) => shell.name === `Terminal ${n}`))}`;
  db.nextId += 1;
  const shell = { id: `sh_${p[0]}_${db.nextId}`, sandbox_id: p[0], name, task_id: body.task_id || null, created_at: new Date().toISOString(), session: null };
  shell.folder = shellFolder(db, shell);
  db.shells.set(shell.id, shell);
  return json(201, shellDto(shell));
});
// The user's Cockpit (SPEC-021): one plain Claude Code session per sandbox, started on demand,
// never listed, renamed or closed as a terminal. `&cockpit=fail` makes it fail to start;
// `&cockpit=gone` answers the first call with a Cockpit whose process is already gone (a reboot);
// a test can hold the answer (`__yuliusMock.holdCockpit = promise`) to act while it starts;
// `__yuliusMock.rebootCockpits()` ends running ones abruptly; `switchCockpits()` moves them to
// another subscription (SPEC-074).
route('POST', `/api/sandboxes/${ID}/cockpit`, async ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  needClaude(db);
  const scenario = new URLSearchParams(location.search).get('cockpit');
  if (scenario === 'fail') fail(429, 'capacity', 'no subscription has capacity right now');
  // Held first, so a test acts while a start that then fails is under way.
  if (db.holdCockpit) await db.holdCockpit;
  if (db.cockpitFailsOnce) { db.cockpitFailsOnce = false; fail(429, 'capacity', 'no subscription has capacity right now'); }
  if (scenario === 'gone' && !db.cockpitGone) {
    db.cockpitGone = true;
    return { id: `ck_${p[0]}_gone`, name: 'Cockpit', task_id: null, folder: `/srv/yulius/sandboxes/studio/repo`, created_at: new Date().toISOString() };
  }
  let shell = [...db.shells.values()].find((s) => s.sandbox_id === p[0] && s.cockpit && !s.global);
  if (!shell) {
    db.nextId += 1;
    db.cockpitStarts = (db.cockpitStarts || 0) + 1;
    shell = { id: `ck_${p[0]}_${db.nextId}`, sandbox_id: p[0], name: 'Cockpit', task_id: null, created_at: new Date().toISOString(), session: null, cockpit: true, resumed: db.cockpitStarts > 1 };
    shell.folder = shellFolder(db, shell);
    db.shells.set(shell.id, shell);
  }
  return shellDto(shell);
});
// The person's Global Superagent (SPEC-427): one per person outside every sandbox, hosted by a
// sandbox they can work in; without one it is refused, as the server refuses it.
route('POST', '/api/superagent', async ({ db }) => {
  const host = db.sandboxes.find((s) => (RANK[s.access] || 0) >= RANK.write);
  if (!host) fail(409, 'conflict', 'the Global Superagent needs a sandbox you can work in (write access)');
  needClaude(db);
  // How often the page asked for it: one shared view asks once (SPEC-428 SAT-004).
  db.globalOpens = (db.globalOpens || 0) + 1;
  let shell = [...db.shells.values()].find((s) => s.global);
  if (!shell) {
    db.nextId += 1;
    shell = { id: `gs_${db.nextId}`, sandbox_id: host.id, name: 'Cockpit', task_id: null, created_at: new Date().toISOString(), session: null, cockpit: true, global: true, folder: '/srv/yulius/users/you/superagent/work' };
    db.shells.set(shell.id, shell);
  }
  return shellDto(shell);
});
// The Superagent's link to Yulius (SPEC-355): a test sets it with
// `__yuliusMock.setCockpitLink('sb_studio', 'lost' | 'recovered' | 'ok', lostAt)`; a restart
// ends the running Cockpit as `switched` and starts it again resuming its conversation.
route('GET', `/api/sandboxes/${ID}/cockpit/link`, async ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  return clone((db.cockpitLinks || {})[p[0]] || { state: 'unknown', lost_at: null });
});
route('POST', `/api/sandboxes/${ID}/cockpit/restart`, async ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  needClaude(db);
  if (db.cockpitRestartFails) fail(409, 'conflict', 'The Superagent could not restart: its process could not be ended, so it keeps running.');
  const old = [...db.shells.values()].find((s) => s.sandbox_id === p[0] && s.cockpit && !s.global);
  db.nextId += 1;
  db.cockpitStarts = (db.cockpitStarts || 0) + 1;
  const shell = { id: `ck_${p[0]}_${db.nextId}`, sandbox_id: p[0], name: 'Cockpit', task_id: null, created_at: new Date().toISOString(), session: null, cockpit: true, resumed: true };
  shell.folder = shellFolder(db, shell);
  if (old) {
    db.shells.delete(old.id);
    if (old.session) old.session.end(null, 'switched');
  }
  db.shells.set(shell.id, shell);
  db.cockpitLinks = { ...(db.cockpitLinks || {}), [p[0]]: { state: 'ok', lost_at: null } };
  return shellDto(shell);
});
// What the person's Superagent asks them to approve (SPEC-335): a test asks with
// `__yuliusMock.askSuperagent('sb_studio', { sandbox: 'product', prompt, title, options })`; an
// approval creates the task in that sandbox, as the server's `task_create` would. SPEC-442: with
// `action` ('update', 'message', 'stop') and `number`, it asks about that sandbox's task #number;
// an approval starts it (an update without options), adds the message (`prompt`) to its request
// or stops it.
const superagentRequests = (db, sid) => (db.superagentRequests || []).filter((r) => r.source === sid);
// A test can hold the reads (`__yuliusMock.holdList = promise`): an answered card then stays on screen.
route('GET', `/api/sandboxes/${ID}/superagent/requests`, async ({ db, p }) => {
  if (db.holdList) { const held = db.holdList; await held; if (db.holdList === held) db.holdList = null; }
  return superagentRequests(db, p[0]).map((r) => clone(r.view));
});
route('POST', `/api/sandboxes/${ID}/superagent/requests/${ID}`, async ({ db, p, body }) => {
  // A test can hold the answer (`__yuliusMock.holdAnswer = promise`) to look at the card meanwhile.
  if (db.holdAnswer) await db.holdAnswer;
  const request = superagentRequests(db, p[0]).find((r) => r.view.id === p[1]);
  if (!request) fail(404, 'not_found', 'not found');
  if ((body.revision ?? 0) !== request.view.revision) fail(409, 'conflict', 'the Superagent changed this request since you read it: read it again');
  // A secret's value the vault would refuse leaves the request waiting (SPEC-487 SEC-002).
  if (body.approve && request.view.action === 'secret' && String(body.value || '').trim().length < 8) fail(422, 'invalid', 'the value cannot be stored: it is shorter than 8 characters');
  // A production release takes the slug typed, checked before the request is taken (SPEC-487 REL-001).
  if (body.approve && ['deploy', 'rollback', 'promote'].includes(request.view.action) && String(body.confirm || '').trim() !== request.view.sandbox.slug) fail(422, 'invalid', `type the project's slug \`${request.view.sandbox.slug}\` to confirm`);
  db.superagentRequests = db.superagentRequests.filter((r) => r !== request);
  emit(db, { type: 'superagent.requests', sandbox_id: p[0] });
  // A secret's value typed on the panel (SPEC-487 SEC-002): stored, never answered back.
  if (request.view.action === 'secret') {
    if (!body.approve) return { outcome: 'declined' };
    db.superagentSecrets = [...(db.superagentSecrets || []), { name: request.view.title, value: body.value }];
    return { outcome: 'approved', secret: request.view.title, stored: 'created' };
  }
  // A production release or onboarding (SPEC-487 REL-001): the slug typed, as the server checks it.
  if (['deploy', 'rollback', 'promote', 'onboard'].includes(request.view.action)) {
    if (!body.approve) return { outcome: 'declined' };
    db.superagentReleases = [...(db.superagentReleases || []), { action: request.view.action, confirm: body.confirm ?? null }];
    // The merge-first staging target's deploy records the person's request (SPEC-650 PST-004).
    const env = request.view.options && request.view.options.environment;
    if (request.view.action === 'deploy' && env === 'staging') {
      return { outcome: 'approved', staging: { id: 'sr_panel', revision: '9f3c2a1b7e4d5f6a', state: 'testing', asked_by: db.me.user.login, waiting: 'Waiting for green tests on 9f3c2a1' }, note: 'The person approved.' };
    }
    return { outcome: 'approved', note: 'The person approved.' };
  }
  // A decision the Superagent left to its person (SPEC-487 XRQ-005): the answer is kept for it.
  if (request.view.action === 'ask') {
    db.superagentAnswers = [...(db.superagentAnswers || []), body.approve ? 'yes' : 'no'];
    return body.approve ? { outcome: 'approved', answer: 'yes' } : { outcome: 'declined', answer: 'no' };
  }
  if (!body.approve) return { outcome: 'declined' };
  const target = db.sandboxes.find((s) => s.id === request.view.sandbox.id);
  if (!target || !['write', 'admin'].includes(target.access)) fail(404, 'not_found', 'not found');
  if (request.view.task) {
    const task = db.tasks.find((t) => t.sandbox_id === target.id && t.number === request.view.task.number);
    if (!task) fail(404, 'not_found', 'not found');
    if (request.view.action === 'update' && request.view.starts_now) task.status = 'queued';
    if (request.view.action === 'message') task.prompt = `${task.prompt}\n\nMessage from ${db.me.user.login}:\n${request.view.prompt}`;
    if (request.view.action === 'stop') task.status = 'stopped_cancelled';
    task.updated_at = new Date().toISOString();
    recount(db);
    emit(db, { type: 'task.updated', task: summary(task) });
    return { outcome: 'approved', sandbox: target.slug, task: { task_id: task.id, number: task.number, title: task.title, status: task.status } };
  }
  const number = Math.max(0, ...db.tasks.filter((t) => t.sandbox_id === target.id).map((t) => t.number)) + 1;
  const title = request.view.title || request.view.prompt.split('\n')[0].slice(0, 60);
  const id = `tsk_${target.id.slice(3)}_${number}`;
  const opts = request.view.options || {};
  const prepared = opts.prepared === true;
  const model = opts.model?.trim();
  // With neither agent nor model, Claude Code (SPEC-620 CDM-001).
  const named = opts.harness?.trim() || (model ? undefined : 'claude');
  const drawn = named === 'auto' && !model;
  const harness = drawn ? drawHarness(db) : chosenHarness(named, model);
  const task = {
    id, sandbox_id: target.id, number, title, harness, harness_choice: drawn ? 'random' : 'chosen',
    status: prepared ? 'prepared' : 'queued', activity: null,
    branch: `feat/${number}-${title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 40)}`,
    origin: 'agent', created_by: { login: db.me.user.login, id: db.me.user.id }, created_at: new Date().toISOString(), updated_at: new Date().toISOString(),
    archived: false, account_label: null, stepsList: [],
    ...taskModelSettings(harness, { model, effort: opts.effort }), prompt: request.view.prompt,
    delivery: null, mode: request.view.options.mode || 'goal', auto: null, supertask: false,
  };
  db.tasks.push(task);
  recount(db);
  emit(db, { type: 'task.updated', task: summary(task) });
  return { outcome: 'approved', sandbox: target.slug, task: { task_id: id, number, title, status: task.status } };
});
route('PATCH', `/api/sandboxes/${ID}/shells/${ID}`, ({ db, p, body }) => {
  need(sandboxOf(db, p[0]), 'write');
  const shell = db.shells.get(p[1]);
  if (!shell || shell.sandbox_id !== p[0] || shell.cockpit) fail(404, 'not_found', 'not found');
  const name = typeof body.name === 'string' ? body.name.trim() : '';
  if (!name || name.length > 40) fail(422, 'invalid', 'a shell name has 1 to 40 characters and no control characters');
  shell.name = name;
  return shellDto(shell);
});
route('DELETE', `/api/sandboxes/${ID}/shells/${ID}`, ({ db, p }) => {
  need(sandboxOf(db, p[0]), 'write');
  const shell = db.shells.get(p[1]);
  if (!shell || shell.sandbox_id !== p[0] || shell.cockpit) fail(404, 'not_found', 'not found');
  if (shell.session) shell.session.end(null);
  db.shells.delete(shell.id);
  return json(204);
});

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

// ---- Analytics and status

const tokenTotals = (runs, tasks, input, output, cacheRead, cacheWrite, unknown) => ({ runs, tasks, input, output, cache_read: cacheRead, cache_write: cacheWrite, unknown_usage_runs: unknown });

// GET /api/analytics/reviews (SPEC-493 REV-006): the review of the pull requests merged in the
// range; `db.reviews` replaces the mock's figures, and `db.failReviews` fails the read.
route('GET', '/api/analytics/reviews', ({ db, query }) => {
  if (db.failReviews) fail(500, 'internal', 'the mock failed this read');
  if (query.get('sandbox') && !db.sandboxes.some((s) => s.id === query.get('sandbox'))) fail(404, 'not_found', 'not found');
  return db.reviews || {
    range: { sandbox: query.get('sandbox'), from: query.get('from'), to: query.get('to') },
    pull_requests: 12, first_rounds_requesting_changes: 5, first_rounds_without_report: 1, median_rounds: 2,
    rounds_by_model: [{ model: 'claude-fable-5-2', rounds: 21 }, { model: 'claude-opus-5-5', rounds: 6 }], no_fable_rounds: 2,
    re_reviews_after_changes: 8, re_reviews_asking_again: 3, rounds_after_approval: 4, rounds_after_approval_asking: 1,
  };
});

// GET /api/analytics/merge-queue (SPEC-493 MQC-005): `db.mergeQueue` replaces the mock's
// figures, and `db.failMergeQueue` fails the read.
route('GET', '/api/analytics/merge-queue', ({ db, query }) => {
  if (db.failMergeQueue) fail(500, 'internal', 'the mock failed this read');
  if (query.get('sandbox') && !db.sandboxes.some((s) => s.id === query.get('sandbox'))) fail(404, 'not_found', 'not found');
  return db.mergeQueue || {
    range: { sandbox: query.get('sandbox'), from: query.get('from'), to: query.get('to') },
    days: [], formed: 9, merged: 6, dissolved: 3, dissolved_by: { member_left: 2, bisected: 1 },
    dissolved_recent: [
      { at: '2026-11-16T15:02:00Z', sandbox: 'app', why: 'member_failed', reason: "merge train #12, #14 (run r9): #14's own run at 1a2b3c4 ended failed: it leaves the candidate" },
      { at: '2026-11-16T13:40:00Z', sandbox: 'app', why: 'bisected', reason: 'merge train #10, #11 (run r7): its CI run failed; the first 1 are tested again without the rest' },
    ],
    merges: 14, median_arm_to_merge_minutes: 31.5,
    ci_minutes: { passed: 588, failed: 120, failed_outside: 406, cancelled: 114, rerun: 12, outside_share: 0.423 },
    ci_minutes_by_day: [],
  };
});

// GET /api/analytics/ci-load (SPEC-497): `db.ciLoad` replaces the mock's figures.
route('GET', '/api/analytics/ci-load', ({ db, query }) => db.ciLoad || {
  range: { sandbox: null, from: query.get('from'), to: query.get('to') },
  hours: [
    { hour: '2026-11-16T18', minutes: 60, wait_job_minutes: 648, busy_percent: 27.5, held_cpus: 52.3, measured_cpus: 17.1 },
    { hour: '2026-11-16T19', minutes: 60, wait_job_minutes: 904, busy_percent: 29.0, held_cpus: 55.8, measured_cpus: 18.4 },
  ],
  wait_job_minutes: 1552, peak_wait_job_minutes: 904, busy_percent: 28.3,
});

// GET /api/analytics/docker (SPEC-494 DFJ-013): `db.dockerAnalytics` replaces the mock's figures.
route('GET', '/api/analytics/docker', ({ db, query }) => {
  if (query.get('sandbox') && !db.sandboxes.some((s) => s.id === query.get('sandbox'))) fail(404, 'not_found', 'not found');
  return db.dockerAnalytics || {
    range: { sandbox: query.get('sandbox'), from: query.get('from'), to: query.get('to') },
    weeks: [
      { week: '2026-11-09', restarts: 2, gave_way: 38, needs_you: 2, ci_containers: 22, ci_networks: 13, ci_swept: 35 },
      { week: '2026-11-16', restarts: 1, gave_way: 3, needs_you: 0, ci_containers: 4, ci_networks: 1, ci_swept: 0 },
    ],
    restarts: 3, gave_way: 41, needs_you: 2, ci_containers: 26, ci_networks: 14, ci_swept: 35,
  };
});

route('GET', '/api/analytics/summary', ({ db, query }) => {
  if (query.get('sandbox') && !db.sandboxes.some((s) => s.id === query.get('sandbox'))) fail(404, 'not_found', 'not found');
  if (db.failAnalyticsSummary) fail(500, 'internal', 'the mock failed this read');
  if (db.analyticsSummary) return db.analyticsSummary;
  const fromDay = query.get('from');
  const toDay = query.get('to');
  const to = Date.parse(toDay || new Date().toISOString().slice(0, 10));
  const from = Date.parse(fromDay || new Date(to - 29 * DAY).toISOString().slice(0, 10));
  const days = Math.max(1, Math.round((to - from) / DAY) + 1);
  const perDay = [];
  for (let i = 0; i < days; i += 1) {
    const date = new Date(from + i * DAY).toISOString().slice(0, 10);
    const weekday = new Date(date).getUTCDay();
    const base = weekday === 0 || weekday === 6 ? 0 : 3;
    const count = (hashString(date + query.get('sandbox')) % 5) + base;
    // The cohort's runs and switches that day (SPEC-110): about 31 min of agent work a task.
    const vary = (hashString(`${date}w`) % 7) / 10 + 0.7;
    perDay.push({ date, count, active_ms: count ? Math.round(count * 31 * MIN * vary) : null, median_active_ms: count ? Math.round(26 * MIN * vary) : null,
      input: count ? Math.round(count * 340e3 * vary) : null, output: count ? Math.round(count * 43e3 * vary) : null, switches: Math.round(count * 0.15 * vary * 2) });
  }
  const total = perDay.reduce((a, d) => a + d.count, 0);
  const scale = total / 120;
  const runs = Math.round(total * 1.3);
  const unknown = Math.round(total * 0.1);
  const n = (v) => Math.round(v * scale);
  const codexTasks = Math.round(total * 0.3);
  const googleTasks = Math.round(total * 0.2);
  const codexRuns = Math.round(runs * 0.3);
  const googleRuns = Math.round(runs * 0.2);
  const harnessUsage = (harness, median, p90, tokens) => ({
    harness, ...tokens, finished_runs: tokens.runs,
    median_wall_ms: tokens.runs ? median * MIN : null, p90_wall_ms: tokens.runs ? p90 * MIN : null,
  });
  return {
    range: { sandbox: query.get('sandbox') || null, from: fromDay || null, to: toDay || null },
    tasks: {
      total,
      closed: Math.round(total * 0.62),
      by_status: { closed: Math.round(total * 0.62), stopped_cancelled: Math.round(total * 0.12), running: 3, done: 2, failed_spawn_error: 1, stopped_crashed: 2 },
      by_harness: { claude: total - codexTasks - googleTasks, codex: codexTasks, antigravity: googleTasks },
      by_origin: { ui: Math.round(total * 0.8), automation: Math.round(total * 0.15), import: Math.round(total * 0.05) },
    },
    tasks_per_day: perDay,
    duration_ms: { median: 47 * MIN, p90: 3.2 * HOUR, total_wall: total * 58 * MIN, total_active: total * 31 * MIN, median_active: 26 * MIN, p90_active: 1.4 * HOUR },
    tokens: tokenTotals(runs, total, n(41e6), n(5.2e6), n(310e6), null, unknown),
    tokens_by_model: [
      { model: 'claude-opus-4', ...tokenTotals(Math.round(runs * 0.6), Math.round(total * 0.6), n(26e6), n(3.1e6), n(200e6), null, 0) },
      { model: 'claude-sonnet-4', ...tokenTotals(Math.round(runs * 0.3), Math.round(total * 0.3), n(12e6), n(1.7e6), n(90e6), null, 0) },
      { model: 'unknown', ...tokenTotals(unknown, unknown, null, null, null, null, unknown) },
    ],
    tokens_by_harness: [
      harnessUsage('claude', 30, 80, tokenTotals(runs - codexRuns - googleRuns, total - codexTasks - googleTasks, n(25e6), n(3e6), n(250e6), null, 0)),
      harnessUsage('codex', 18, 45, tokenTotals(codexRuns, codexTasks, n(10e6), n(1.2e6), n(60e6), null, 0)),
      harnessUsage('antigravity', 24, 64, tokenTotals(googleRuns, googleTasks, n(6e6), n(1e6), null, null, unknown)),
    ].filter((row) => row.runs),
    tokens_by_account: [
      ...db.accounts.filter((a) => a.status !== 'pending_login').map((a, i) => ({ account_id: a.id, account_label: a.label, ...(isAdmin(db) && a.email ? { account_email: a.email } : {}), ...tokenTotals(Math.round(runs / (i + 2)), Math.round(total / (i + 2)), n(14e6 / (i + 1)), n(1.8e6 / (i + 1)), null, null, 0) })),
      { account_id: 'acc_deleted', account_label: null, ...tokenTotals(2, 1, n(1e6), n(0.1e6), null, null, 0) },
    ],
    switches: { total: Math.round(total * 0.15) },
    feedback: { correct: Math.round(total * 0.3), incorrect: Math.round(total * 0.06) },
    truncated: false,
  };
});
// ---- Stages (SPEC-137): the Pipeline page, waterfalls and the Dashboard's overview.

// One stage row: subject, kind, name, job, environment, ended, failed, p50 and p90 minutes, and for
// CI jobs and CD runs what they used (SPEC-154): CPU p50/p90 minutes and peak memory p50/p90 MiB.
const STAGE_ROWS = [
  ['ci_run', 'run', 'run', null, null, 46, 5, 14, 23],
  ['ci_run', 'queue', 'queue', null, null, 49, 0, 1.5, 9],
  ['ci_run', 'queue', 'queue · waiting for a lane', null, null, 12, 0, 4, 11],
  ['ci_run', 'queue', 'queue · waiting for disk', null, null, 3, 0, 7, 12],
  ['ci_run', 'job', 'quality', null, null, 46, 3, 12, 19, [31, 52, 2048, 3584]],
  ['ci_run', 'stage', 'lint', 'quality', null, 44, 1, 2.5, 3.5],
  ['ci_run', 'stage', 'unit', 'quality', null, 43, 2, 6, 9],
  ['ci_run', 'job', 'e2e', null, null, 46, 2, 9, 13, [14, 20, 1536, 2304]],
  ['task', 'state', 'queued', null, null, 31, 0, 6, 48],
  ['task', 'state', 'needs_you', null, null, 18, 0, 22, 190],
  ['task', 'step', 'step', null, null, 212, 4, 18, 55],
  ['task', 'delivery', 'pr_open', null, null, 27, 0, 52, 240],
  ['task', 'wait', 'merge_armed', null, null, 24, 2, 19, 41],
  ['cd_run', 'run', 'run', null, 'dev', 14, 3, 3.2, 6, [2.5, 4, 512, 900]],
  ['cd_run', 'deploy', 'deploy', null, 'dev', 14, 2, 2.4, 4.5],
  ['cd_run', 'verify', 'verify', null, 'dev', 12, 1, 0.4, 0.9],
  ['cd_run', 'run', 'run', null, 'prod', 4, 0, 5, 7],
  ['cd_run', 'wait', 'confirmation', null, 'prod', 4, 0, 0.3, 0.8],
];

function stageRows(query) {
  const want = (key, value) => !query.get(key) || query.get(key) === value;
  return STAGE_ROWS
    .filter(([subject, , , job, env]) => want('subject', subject) && want('environment', env) && want('job', job))
    .map(([subject, kind, name, job, env, count, failed, p50, p90, used]) => ({
      subject_kind: subject, kind, name, job, environment: env, count, failed, running: name === 'run' && subject === 'ci_run' ? 1 : 0,
      backfilled: subject === 'ci_run' ? 6 : 0, p50_ms: Math.round(p50 * MIN), p90_ms: Math.round(p90 * MIN), max_ms: Math.round(p90 * 1.6 * MIN), total_ms: Math.round(count * p50 * 1.2 * MIN),
      ...(used ? { cpu_p50_ms: Math.round(used[0] * MIN), cpu_p90_ms: Math.round(used[1] * MIN), memory_peak_p50_mb: used[2], memory_peak_p90_mb: used[3] } : {}),
    }))
    .sort((a, b) => b.total_ms - a.total_ms);
}

function stageDays(query) {
  const to = Date.parse(query.get('to') || new Date().toISOString().slice(0, 10));
  const from = Date.parse(query.get('from') || new Date(to - 29 * DAY).toISOString().slice(0, 10));
  const days = [];
  for (let at = from; at <= to; at += DAY) days.push(new Date(at).toISOString().slice(0, 10));
  return days;
}

route('GET', `/api/sandboxes/${ID}/stages/summary`, ({ db, p, query }) => {
  if (!db.sandboxes.some((s) => s.id === p[0])) fail(404, 'not_found', 'not found');
  const stages = stageRows(query);
  const [subject, kind, ...rest] = (query.get('trend') || 'ci_run:run:run').split(':');
  const name = rest.join(':');
  const row = STAGE_ROWS.find((r) => r[0] === subject && r[1] === kind && r[2] === name) || STAGE_ROWS[0];
  const days = stageDays(query).map((date) => {
    const weekday = new Date(date).getUTCDay();
    if (weekday === 0 || weekday === 6) return { date, count: 0, p50_ms: null, p90_ms: null };
    const vary = (hashString(date + name) % 9) / 10 + 0.6;
    return { date, count: 1 + (hashString(date) % 4), p50_ms: Math.round(row[7] * vary * MIN), p90_ms: Math.round(row[8] * vary * MIN) };
  });
  const delivery = [
    { environment: 'dev', deployments: 14, passed: 11, per_week: 2.6, lead_time_p50_ms: 5.5 * HOUR, lead_time_p90_ms: 19 * HOUR, lead_time_count: 23, change_failure_rate: 3 / 14, time_to_restore_p50_ms: 47 * MIN, restores: 3 },
    { environment: 'prod', deployments: 4, passed: 4, per_week: 0.9, lead_time_p50_ms: 2.1 * DAY, lead_time_p90_ms: 4.5 * DAY, lead_time_count: 23, change_failure_rate: 0, time_to_restore_p50_ms: null, restores: 0 },
  ];
  return {
    from: days[0], to: days[days.length - 1], stages, trend: { subject_kind: subject, kind, name, days }, delivery,
    options: { jobs: ['e2e', 'quality'], environments: ['dev', 'prod'], kinds: ['delivery', 'deploy', 'job', 'queue', 'run', 'stage', 'state', 'step', 'verify', 'wait'] },
    reused_runs: 3, truncated: false,
  };
});

function stageSpan(subjectKind, subjectId, key, kind, name, startMin, tookMin, extra = {}) {
  const start = Date.now() - startMin * MIN;
  const ended = tookMin === null ? null : start + tookMin * MIN;
  return {
    subject_kind: subjectKind, subject_id: subjectId, key, parent_key: null, kind, name, environment: null, job: null,
    started_at: new Date(start).toISOString(), ended_at: ended === null ? null : new Date(ended).toISOString(),
    duration_ms: ended === null ? null : Math.round(tookMin * MIN), outcome: ended === null ? null : 'passed', source: 'recorded', detail: {}, ...extra,
  };
}

// A busy running run (SPEC-165, the screenshot of task #155): eight jobs waited 6 to 9 min for a
// job slot (9.1 min in, so the 8 min tick would crowd "now"), as `ci::exec` records it (`wait:<job id>@…` beside the job's `job:<job id>@…`), each
// with its checkout; four are still running, one of them with a failed stage. Two more still wait
// for a slot (#536): `ci::exec` opened their waits when they began, and they have no job span yet.
// Jobs are listed in the order they began waiting: prototypes began before gateway, started after.
const BUSY_JOBS = [
  ['shared', 6, 0.5], ['engine', 6, null], ['prototypes', 6.5, 0.15], ['package (gateway)', 6.2, null],
  ['package (broker)', 6.8, 0.7], ['package (deployer)', 7.5, null], ['package (mcp/browser)', 8.2, 0.7], ['package (mcp/email)', 8.6, null],
];

const BUSY_WAITING = ['package (mcp/slack)', 'package (mcp/github)'];

function busyTimeline(id) {
  const s = (...args) => stageSpan('ci_run', id, ...args);
  const spans = [
    s('queue@1', 'queue', 'queue', 9.1, 0.02, { detail: { reference: 'branch/quartio', reason: null } }),
    s('run@1', 'run', 'run', 9.08, null, { detail: { reference: 'branch/quartio', sha: '9f3c2a1b7e4d', requested_by: 'yulius' } }),
    s('prepare@1', 'prepare', 'commit', 9.08, 0.005),
  ];
  BUSY_JOBS.forEach(([name, waited, ran], i) => {
    const asked = 9.05 - i * 0.01;
    const at = asked - waited;
    const job = `job:j${i}@1`;
    // The last one just started: its job span is there, its wait not ended yet (SPEC-385 WSL-004).
    const just = i === BUSY_JOBS.length - 1;
    spans.push(s(`wait:j${i}@1`, 'wait', 'job slot', asked, just ? null : waited, { job: name, ...(just ? {} : { outcome: 'started' }), detail: { cpus: 4, memory_mb: 8192 } }));
    spans.push(s(job, 'job', name, at, ran, { job: name, detail: ran === null ? {} : { cpu_ms: Math.round(ran * 3 * MIN), memory_peak_mb: 900 } }));
    spans.push(s(`${job}/checkout`, 'prepare', 'checkout', at, 0.01, { parent_key: job, job: name }));
    if (name === 'engine') spans.push(s(`${job}/stage:1`, 'stage', 'build', at - 0.01, null, { parent_key: job, job: name }));
    // Still running, but a stage of it already failed.
    if (name === 'package (deployer)') spans.push(s(`${job}/stage:1`, 'stage', 'lint', at - 0.01, 0.5, { parent_key: job, job: name, outcome: 'failed' }));
  });
  // Asked 8.5 and 8.4 min ago: "waiting 8 min so far", 30 s from either rounding edge. As
  // `ci::exec` writes it: `job` the matrix job's definition, its display name in `detail.name`.
  BUSY_WAITING.forEach((name, i) => {
    spans.push(s(`wait:j${BUSY_JOBS.length + i}@1`, 'wait', 'job slot', 8.5 - i * 0.1, null, { job: 'package', detail: { cpus: 4, memory_mb: 8192, name } }));
  });
  return { spans, related: [] };
}

// A short run (about 2 min, SPEC-165 review): its axis steps by 30 s, "quality" was requeued after
// its process host was lost (two waits, two job spans), "e2e" was cancelled while it waited (its
// wait ended `cancelled`, no job span) and "security" was skipped.
function shortTimeline(id) {
  const s = (...args) => stageSpan('ci_run', id, ...args);
  return { spans: [
    s('queue@1', 'queue', 'queue', 2, 0.05, { detail: { reference: 'pr/221', reason: null } }),
    s('run@1', 'run', 'run', 1.95, 1.9, { detail: { reference: 'pr/221', sha: '4be81c0d2a9f', requested_by: 'yulius' } }),
    s('prepare@1', 'prepare', 'commit', 1.95, 0.01),
    s('wait:j0@1', 'wait', 'job slot', 1.94, 0.1, { job: 'quality', outcome: 'started' }),
    s('job:j0@1', 'job', 'quality', 1.84, 0.3, { job: 'quality', outcome: 'error', detail: { reason: 'the job’s process host was lost' } }),
    s('wait:j9@1', 'wait', 'job slot', 1.94, 0.2, { job: 'e2e', outcome: 'cancelled', detail: { name: 'e2e' } }),
    // Checked nothing (exit 78, ADR-0133): skipped, not passed.
    s('wait:j5@1', 'wait', 'job slot', 1.9, 0.05, { job: 'security', outcome: 'started' }),
    s('job:j5@1', 'job', 'security', 1.85, 0.1, { job: 'security', outcome: 'skipped', detail: { exit_code: 78 } }),
    s('wait:j0@2', 'wait', 'job slot', 1.54, 0.3, { job: 'quality', outcome: 'started' }),
    s('job:j0@2', 'job', 'quality', 1.24, 1.1, { job: 'quality' }),
  ], related: [] };
}

function mockTimeline(kind, id) {
  const s = (...args) => stageSpan(kind, id, ...args);
  if (kind === 'ci_run' && id === 'ci_s4') return busyTimeline(id);
  if (kind === 'ci_run' && id === 'ci_s3') return shortTimeline(id);
  if (kind === 'ci_run') {
    const failed = id === 'ci_s2';
    return { spans: [
      s('queue@1', 'queue', 'queue', 47, 2, { detail: { reference: 'pr/218', reason: null } }),
      s('run@1', 'run', 'run', 45, 14, { outcome: failed ? 'failed' : 'passed', detail: { reference: 'pr/218', sha: '0d7e5f3a1c2b', requested_by: 'yulius' } }),
      s('prepare@1', 'prepare', 'commit', 45, 0.2),
      // A slot free at once: `ci::exec` still records the (0 ms) wait, which says nothing.
      s('wait:j1@1', 'wait', 'job slot', 44.8, 0, { job: 'quality', outcome: 'started' }),
      s('wait:j2@1', 'wait', 'job slot', 44.8, 0, { job: 'test', outcome: 'started' }),
      s('job:j1@1', 'job', 'quality', 44.8, 12, { job: 'quality', detail: { cpu_ms: 31 * MIN, memory_peak_mb: 2048, disk_written_mb: 640 } }),
      s('job:j1@1/checkout', 'prepare', 'checkout', 44.8, 0.5, { parent_key: 'job:j1@1', job: 'quality' }),
      s('job:j1@1/stage:1', 'stage', 'lint', 44.3, 3, { parent_key: 'job:j1@1', job: 'quality' }),
      s('job:j1@1/stage:2', 'stage', 'unit', 41.3, 8.5, { parent_key: 'job:j1@1', job: 'quality', detail: { tests_passed: 1234, tests_flaky: 2, tests_skipped: 3 } }),
      // The failed job's figures, as long as the reported screenshot's (#986): its tip wraps.
      s('job:j2@1', 'job', failed ? 'test (2/2)' : 'e2e', 44.8, 13.8, { job: 'test', outcome: failed ? 'failed' : 'passed', detail: failed ? { tests_passed: 1457, tests_skipped: 4, cpu_ms: 40, memory_peak_mb: 7, disk_written_mb: 0, exit_code: 101 } : {} }),
      s('job:j2@1/stage:1', 'stage', 'integration', 44.6, 13.6, { parent_key: 'job:j2@1', job: 'test', outcome: failed ? 'failed' : 'passed', detail: failed ? { tests_passed: 310, tests_failed: 1 } : {} }),
    ], related: [] };
  }
  if (kind === 'cd_run') {
    const e = { environment: 'dev' };
    return { spans: [
      s('prepare', 'prepare', 'checks', 92, 0.4, e),
      s('run', 'run', 'run', 91.6, 3.4, { ...e, outcome: 'failed', detail: { branch: 'quartio', sha: '7d1e0c9b8a7f', requested_by: 'task #12' } }),
      s('run/deploy', 'deploy', 'deploy', 91.5, 3.2, { ...e, parent_key: 'run', outcome: 'failed' }),
      s('run/deploy/stage:1', 'stage', 'build', 91.5, 2.1, { ...e, parent_key: 'run/deploy' }),
      s('run/deploy/stage:2', 'stage', 'upload', 89.4, 1.1, { ...e, parent_key: 'run/deploy', outcome: 'failed' }),
    ], related: [] };
  }
  return { spans: [
    s('state@1', 'state', 'queued', 300, 12),
    s('state@2', 'state', 'working', 288, 40),
    s('step:a', 'step', 'Spec written and validated', 285, 20, { detail: { output_tokens: 18400, input_tokens: 220000, active_ms: 17 * MIN } }),
    s('state@3', 'state', 'needs_you', 248, 22, { outcome: null }),
    s('state@4', 'state', 'working', 226, null),
    s('step:b', 'step', 'Spans stored for tasks, CI and CD', 224, 60),
    s('delivery@1', 'delivery', 'pr_open', 150, 52, { outcome: 'merged_integration', detail: { pr: 221 } }),
    s('wait@1', 'wait', 'merge_armed', 120, 22, { outcome: 'merged' }),
    s('wait@2', 'wait', 'merge_armed', 10, null, { outcome: null }),
  ], related: [
    stageSpan('ci_run', 'ci_s3', 'queue@1', 'queue', 'queue', 140, 4),
    stageSpan('ci_run', 'ci_s3', 'run@1', 'run', 'run', 136, 16, { detail: { reference: 'pr/221', sha: '4be81c0d2a9f', requested_by: 'yulius' } }),
  ] };
}

route('GET', `/api/sandboxes/${ID}/stages/timeline`, ({ db, p, query }) => {
  if (!db.sandboxes.some((s) => s.id === p[0])) fail(404, 'not_found', 'not found');
  const [kind, ...rest] = (query.get('subject') || '').split(':');
  const id = rest.join(':');
  if (!['task', 'ci_run', 'cd_run'].includes(kind) || !id) fail(422, 'invalid', 'subject must be task:<id>, ci_run:<id> or cd_run:<id>');
  // A deploy still running (SPEC-238): its checks done, its deploy running its "build" stage.
  const deploying = kind === 'cd_run' && cdOf(db, p[0]).runs.find((r) => r.run_id === id && r.state === 'running');
  if (deploying) {
    const s = (...args) => stageSpan(kind, id, ...args);
    const e = { environment: deploying.environment };
    const since = (Date.now() - deploying.created) / MIN;
    return { subject_kind: kind, subject_id: id, related: [], spans: [
      s('prepare', 'prepare', 'checks', since, 0.01, e),
      s('run', 'run', 'run', since - 0.01, null, e),
      s('run/deploy', 'deploy', 'deploy', since - 0.01, null, { ...e, parent_key: 'run' }),
      s('run/deploy/stage:1', 'stage', 'build', since - 0.01, null, { ...e, parent_key: 'run/deploy' }),
    ] };
  }
  return { subject_kind: kind, subject_id: id, ...mockTimeline(kind, id) };
});

const SPAN_COLUMNS = ['subject_kind', 'subject_id', 'key', 'parent_key', 'kind', 'name', 'environment', 'job', 'started_at', 'ended_at', 'duration_ms', 'outcome', 'source', 'detail'];
route('GET', `/api/sandboxes/${ID}/stages/spans`, ({ db, p, query }) => {
  if (!db.sandboxes.some((s) => s.id === p[0])) fail(404, 'not_found', 'not found');
  const format = query.get('format') || 'json';
  if (format !== 'json' && format !== 'csv') fail(422, 'invalid', 'format must be json or csv');
  const rows = [...mockTimeline('ci_run', 'ci_s2').spans, ...mockTimeline('cd_run', 'cd_s2').spans];
  if (format === 'json') return rows;
  const cell = (v) => {
    const text = v === null || v === undefined ? '' : typeof v === 'object' ? JSON.stringify(v) : String(v);
    return /[",\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
  };
  const csv = [SPAN_COLUMNS.join(','), ...rows.map((r) => SPAN_COLUMNS.map((c) => cell(r[c])).join(','))].join('\r\n');
  return new Response(`${csv}\r\n`, { status: 200, headers: { 'Content-Type': 'text/csv; charset=utf-8', 'Content-Disposition': `attachment; filename="yulius-stages-${query.get('from') || 'start'}-${query.get('to') || 'now'}.csv"` } });
});

const TASK_ROW_COLUMNS = ['task_id', 'sandbox', 'number', 'title', 'status', 'origin', 'harness', 'harnesses', 'models', 'accounts', 'created_at', 'closed_at', 'attempts', 'wall_ms', 'active_ms', 'input_tokens', 'output_tokens', 'cache_read_tokens', 'cache_write_tokens', 'unknown_usage_runs', 'switches', 'feedback', 'feedback_correct', 'feedback_incorrect'];
route('GET', '/api/analytics/tasks', ({ db, query }) => {
  const format = query.get('format') || 'json';
  if (format !== 'json' && format !== 'csv') fail(422, 'invalid', 'format must be json or csv');
  const sandboxFilter = query.get('sandbox');
  const rows = db.tasks.filter((t) => !sandboxFilter || t.sandbox_id === sandboxFilter).map((t) => {
    const known = t.number !== 6;
    return {
      task_id: t.id, sandbox: (db.sandboxes.find((s) => s.id === t.sandbox_id) || {}).slug || t.sandbox_id, number: t.number, title: t.title, status: t.status,
      origin: t.origin, harness: t.harness, harnesses: t.harness, models: known ? t.model : '', accounts: t.account_label || '',
      created_at: t.created_at, closed_at: t.status === 'closed' ? t.updated_at : null, attempts: 1, wall_ms: Date.now() - Date.parse(t.created_at),
      active_ms: known ? 41 * MIN : null, input_tokens: known ? 182340 : null, output_tokens: known ? 23410 : null, cache_read_tokens: known ? 1204000 : null,
      cache_write_tokens: null, unknown_usage_runs: known ? 0 : 1, switches: t.number === 9 ? 1 : 0, feedback: null, feedback_correct: 0, feedback_incorrect: 0,
    };
  });
  if (format === 'csv') {
    const cell = (v) => {
      if (v === null || v === undefined) return '';
      let text = String(v);
      if (typeof v === 'string' && /^[=+\-@\t\r]/.test(text)) text = `'${text}`;
      return /[",\r\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
    };
    const csv = [TASK_ROW_COLUMNS.join(','), ...rows.map((r) => TASK_ROW_COLUMNS.map((k) => cell(r[k])).join(','))].join('\r\n');
    return new Response(`${csv}\r\n`, { status: 200, headers: { 'Content-Type': 'text/csv; charset=utf-8', 'Content-Disposition': `attachment; filename="yulius-tasks-${query.get('from') || 'start'}-${query.get('to') || 'now'}.csv"` } });
  }
  return rows;
});
route('GET', '/api/status/github-reset', ({ db }) => db.githubReset);
route('GET', '/api/status', async ({ db }) => {
  const wobble = (Date.now() / 1000) % 60;
  const admin = db.me.user.is_instance_admin || db.me.user.is_superadmin;
  const view = {
    github_budget: db.githubBudget || { limit: 5000, remaining: 3700, used: 1300, unattributed_minimum: 169, resets_at: Math.floor(Date.now() / 1000) + 900,
      attempts: { display: 1200, ci_statuses: 48, merges: 56, staging: 100, imports: 3, other: 74 }, not_modified: 350, display_paused: false },
    github_reset_at_ms: db.githubReset,
    // Disk total unknown on purpose: unknown metrics are null, never zero.
    vm: { cpu_percent: 22 + Math.sin(wobble) * 9, cpu_count: 8, memory_used_bytes: 9.4 * 2 ** 30, memory_total_bytes: 16 * 2 ** 30, disk_used_bytes: 141 * 2 ** 30, disk_total_bytes: null, load: [1.21, 0.97, 0.74], load_1m: 1.21, uptime_s: 9 * 86400 + 3600 * 4 },
    sessions: { live: db.tasks.filter((t) => t.status === 'running').length, limit: db.sessionLimit, queued: db.tasks.filter((t) => t.status === 'queued').length + db.sessionQueue },
    // Tasks with a live process (TaskStatus::is_live), not the cards' "working" count (#170).
    sandboxes: db.sandboxes.map((s) => ({ id: s.id, slug: s.slug, name: s.name, gate_notices: db.ci[s.id]?.gate_notices || [], live_sessions: db.tasks.filter((t) => t.sandbox_id === s.id && !t.archived && ['starting', 'running', 'switching', 'stopping'].includes(t.status)).length })),
    accounts: db.accounts.map((a) => (admin
      ? { label: a.label, ...(a.email ? { email: a.email } : {}), provider: a.provider, status: a.status, usage: a.usage, id: a.id, last_error: a.last_error, in_use_by: a.in_use_by }
      : { label: a.label, provider: a.provider, status: a.status, usage: a.usage, id: a.id })),
    contained: db.me.instance.contained,
  };
  if (!db.holdNextStatus) return view;
  db.holdNextStatus = false;
  const response = json(200, view);
  await new Promise((resolve) => { db.releaseStatus = resolve; });
  const text = response.text.bind(response);
  response.text = async () => { const body = await text(); db.statusReadTaken = true; return body; };
  return response;
});
// ------------------------------------------------------------------ instance updates (ADR-18)

const UPDATE_COMMITS = [
  { title: 'An update banner and update now', author: 'MrFishPL' },
  { title: 'A solid wordmark beside the mark, with a quiet tagline', author: 'MrFishPL' },
  { title: 'Keep the streamed browser live over a real link', author: 'BartlomiejNowak04' },
  { title: 'Drag and drop files into the editor and Claude', author: 'MrFishPL' },
];
/** How long each phase of a mock update takes (ms). */
const UPDATE_STEP_MS = 1500;
const UPDATE_STATES = ['building', 'pausing', 'restarting', 'resuming'];
const short7 = (sha) => (sha ? sha.slice(0, 7) : null);

function updateView(db) {
  const u = db.update;
  const superadmin = Boolean(db.me.user.is_superadmin);
  const running = u.run && UPDATE_STATES.includes(u.run.state);
  const view = { current: { commit: u.current, short: short7(u.current) }, phase: running ? u.run.state : null, helper_installed: null, available: null, check: null, run: null };
  if (!superadmin) return view;
  view.helper_installed = u.helper;
  view.check = u.checkedAt ? { checked_at: u.checkedAt, error: null, via: 'app', relation: u.offer ? 'behind' : 'up_to_date', head: u.offer || u.current } : { checked_at: null, error: null, via: null, relation: null, head: null };
  if (u.offer && u.checkedAt) {
    view.available = {
      commit: u.offer, short: short7(u.offer), relation: 'behind', count: UPDATE_COMMITS.length,
      summary: `${UPDATE_COMMITS.slice(0, 3).map((c) => c.title).join(' · ')} and ${UPDATE_COMMITS.length - 3} more`,
      commits: UPDATE_COMMITS.map((c, i) => ({ sha: `${i}${u.offer.slice(1)}`, short: `${i}${u.offer.slice(1, 7)}`, title: c.title, author: c.author, date: iso(i * HOUR) })),
    };
  }
  if (u.run) view.run = clone(u.run);
  return view;
}

function moveUpdate(db, state, patch = {}) {
  const run = db.update.run;
  if (!run) return;
  Object.assign(run, { state, state_since: new Date().toISOString(), progress: null, tasks: null, deploys: [], step: null }, patch);
  run.can_cancel = state === 'building' || state === 'pausing';
  run.can_proceed = state === 'pausing';
  if (!UPDATE_STATES.includes(state)) run.finished_at = new Date().toISOString();
  emit(db, { type: 'update.updated', phase: UPDATE_STATES.includes(state) ? state : null });
}

function enterRestarting(db) {
  moveUpdate(db, 'restarting', db.update.run.restart
    ? { step: 'stopping', message: 'Stopping the server. Agent sessions keep running.' }
    : { step: 'installing', message: 'Installing the new version.' });
}

/** Walks a started update through its phases, like the server and helper do. */
function runUpdate(db, id) {
  const live = () => db.update.run && db.update.run.id === id && UPDATE_STATES.includes(db.update.run.state);
  if (db.update.build === 'hold') {
    Object.assign(db.update.run, { step: 'compiling', progress: { done: 120, total: 340 }, message: 'Building the new version. Tasks keep working meanwhile.' });
    return;
  }
  const steps = 4;
  // A running deploy holds the update one more step after its build (SPEC-342).
  const wait = db.update.deploying === '1' ? UPDATE_STEP_MS : 0;
  if (wait) {
    later(() => {
      if (!live() || db.update.run.state !== 'building') return;
      Object.assign(db.update.run, {
        step: 'built', progress: { done: 340, total: 340 },
        message: 'Built. Waiting for 2 deploy(s) to finish before pausing tasks; new deploys are refused until the update installed.',
        deploys: [{ sandbox: 'studio', environment: 'dev', kind: 'cd', run: 'cdr_waiting' }, { sandbox: 'studio', environment: 'dev-vm', kind: 'environment', run: 'env_waiting' }],
      });
      emit(db, { type: 'update.updated', phase: 'building' });
    }, UPDATE_STEP_MS + 100);
  }
  // The helper checks the release signature after fetching, before compiling (SPEC-700).
  const signature = {
    verified: { state: 'verified', ed25519: 'valid', ml_dsa_65: 'valid', key: '009674df0f8bdbe5', reason: 'Signed with key 009674df0f8bdbe5: Ed25519 and ML-DSA-65 both verify.' },
    unsigned: { state: 'unsigned', ed25519: 'valid', ml_dsa_65: 'missing', key: '009674df0f8bdbe5', reason: 'Not hybrid-signed: the ML-DSA-65 half is missing.' },
    refused: { state: 'invalid', ed25519: 'valid', ml_dsa_65: 'invalid', key: '009674df0f8bdbe5', reason: 'The ML-DSA-65 half of the signature does not verify.', required: true },
  }[db.update.signature];
  if (signature) {
    Object.assign(db.update.run, { signature: { id: `${id}-build`, commit: db.update.run.target.commit, required: false, checked_at: Date.now(), ...signature } });
  }
  if (signature && signature.required) {
    later(() => {
      if (!live()) return;
      moveUpdate(db, 'failed', { message: 'The update failed; nothing changed.', error: `Refused: ${signature.reason} This instance requires a verified release signature (YULIUS_UPDATE_REQUIRE_SIGNATURE); nothing was built.` });
    }, UPDATE_STEP_MS / 2);
    return;
  }
  for (let i = 1; i <= steps; i += 1) {
    later(() => {
      if (!live() || db.update.run.state !== 'building') return;
      db.update.run.progress = { done: Math.round((340 * i) / steps), total: 340 };
      db.update.run.step = 'compiling';
      db.update.run.message = 'Building the new version. Tasks keep working meanwhile.';
      emit(db, { type: 'update.updated', phase: 'building' });
    }, (UPDATE_STEP_MS * i) / steps);
  }
  later(() => {
    if (!live()) return;
    moveUpdate(db, 'pausing', { step: 'pausing', message: 'Pausing tasks: 2 of 3 paused.', tasks: { paused: 2, total: 3, waiting: [{ id: 'tsk_x', number: 4, title: 'Fix the flaky export test', sandbox: 'studio' }], deadline: new Date(Date.now() + 30 * MIN).toISOString() } });
    if (db.update.deploying === 'drain') {
      Object.assign(db.update.run, { message: 'Waiting for 1 deploy(s) to finish before restarting.', can_proceed: false, deploys: [{ sandbox: 'studio', environment: 'dev', kind: 'cd', run: 'cdr_late' }] });
    }
  }, UPDATE_STEP_MS + 100 + wait);
  later(() => {
    if (!live()) return;
    enterRestarting(db);
  }, UPDATE_STEP_MS * 2 + wait);
  later(() => {
    if (!live()) return;
    if (!db.update.fail) db.update.current = db.update.run.target.commit;
    moveUpdate(db, 'resuming', { step: 'resuming', message: 'Resuming tasks: 1 of 3.', progress: { done: 1, total: 3 } });
  }, UPDATE_STEP_MS * 3 + wait);
  later(() => {
    if (!live()) return;
    if (db.update.fail) {
      moveUpdate(db, 'rolled_back', { message: 'The update was rolled back; the previous version runs.', error: 'The new server did not become healthy within 120 s (HTTP 500). The previous version and its database were restored.', log_tail: ['yulius update-helper: checking', 'yulius update-helper: rolling_back'] });
    } else {
      db.update.offer = null;
      // The new version's re-check of sandboxes' Docker (SPEC-203 HST-012).
      const docker = db.docker.mode === 'rebuild'
        ? { ok: false, commit: db.update.current, checked_at: Date.now(), error: null, lines: [{ name: 'kernel modules', outcome: 'failed', detail: 'cannot load overlay: modprobe: FATAL: Module overlay not found' }, { name: 'sandbox Docker', outcome: 'failed', detail: 'the kernel lacks overlay, which a sandbox engine needs' }] }
        : db.docker.mode === 'kept'
          ? keptHostCheck(db.update.current, Date.now())
          : { ok: true, commit: db.update.current, checked_at: Date.now(), error: null, lines: [] };
      if (db.docker.mode === 'kept') db.docker.hostCheck = docker;
      moveUpdate(db, 'succeeded', { message: `Updated to ${short7(db.update.current)}.`, docker });
    }
  }, UPDATE_STEP_MS * 4 + wait);
}

// `__yuliusMock.holdUpdateReads = true`: each read answers what it saw when it arrived, once
// `releaseUpdate()` lets it go (the newest first); `updateReadsTaken` counts the held answers the
// page has read, after which it handles them at once (#502).
route('GET', '/api/update', async ({ db }) => {
  const view = updateView(db);
  if (!db.holdUpdateReads) return view;
  await new Promise((resolve) => db.updateHolds.push(resolve));
  const response = json(200, view);
  const text = response.text.bind(response);
  response.text = async () => { const body = await text(); db.updateReadsTaken += 1; return body; };
  return response;
});
route('GET', '/api/disk', ({ db }) => clone(db.disk));
route('GET', '/api/connections', ({ db }) => clone(db.connections));
route('POST', '/api/admin/update/check', ({ db }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  db.update.checkedAt = new Date().toISOString();
  return updateView(db);
});
route('POST', '/api/admin/update', ({ db, body }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  if (body.confirm !== true) fail(422, 'invalid', 'confirm the update: tasks pause while the server restarts');
  const u = db.update;
  if (!u.helper) fail(409, 'conflict', 'the update helper is not installed on this server (see the operations guide)');
  if (u.run && UPDATE_STATES.includes(u.run.state)) fail(409, 'conflict', 'an update is already running');
  if (!u.offer || body.commit !== u.offer) fail(409, 'conflict', `${short7(body.commit || '')} is not the update on offer; check for updates again`);
  const now = new Date().toISOString();
  db.nextId += 1;
  u.run = {
    id: `upd_${db.nextId}`, target: { commit: u.offer, short: short7(u.offer) }, from: { commit: u.current, short: short7(u.current) },
    summary: updateView(db).available.summary, state: 'building', step: 'fetching', message: 'Fetching the new version from GitHub.',
    progress: null, tasks: null, deploys: [], error: null, log_tail: [], requested_by: db.me.user.login, started_at: now, state_since: now, finished_at: null, can_cancel: true, can_proceed: false,
  };
  emit(db, { type: 'update.updated', phase: 'building' });
  runUpdate(db, u.run.id);
  return json(202, updateView(db));
});
/** Walks a started restart through its phases: nothing to build (SPEC-432 RST-002). */
function runRestart(db, id) {
  const live = () => db.update.run && db.update.run.id === id && UPDATE_STATES.includes(db.update.run.state);
  later(() => {
    if (!live()) return;
    enterRestarting(db);
  }, UPDATE_STEP_MS);
  later(() => {
    if (!live()) return;
    moveUpdate(db, 'resuming', { step: 'resuming', message: 'Resuming tasks: 1 of 3.', progress: { done: 1, total: 3 } });
  }, UPDATE_STEP_MS * 2);
  later(() => {
    if (!live()) return;
    moveUpdate(db, 'succeeded', { message: 'Restarted.' });
  }, UPDATE_STEP_MS * 3);
}

route('POST', '/api/admin/restart', ({ db, body }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  if (body.confirm !== true) fail(422, 'invalid', 'confirm the restart: tasks pause while the server restarts');
  const u = db.update;
  if (!u.helper) fail(409, 'conflict', 'the update helper is not installed on this server (see the operations guide)');
  if (u.run && UPDATE_STATES.includes(u.run.state)) fail(409, 'conflict', 'an update or restart is already running');
  const now = new Date().toISOString();
  db.nextId += 1;
  u.run = {
    id: `upd_${db.nextId}`, restart: true, target: { commit: u.current, short: short7(u.current) }, from: { commit: u.current, short: short7(u.current) },
    summary: 'Restart', state: 'pausing', step: 'pausing', message: 'Pausing tasks: 2 of 3 paused.',
    progress: null, tasks: { paused: 2, total: 3, waiting: [{ id: 'tsk_x', number: 4, title: 'Fix the flaky export test', sandbox: 'studio' }], deadline: new Date(Date.now() + 30 * MIN).toISOString() },
    deploys: [], error: null, log_tail: [], requested_by: db.me.user.login, started_at: now, state_since: now, finished_at: null, can_cancel: true, can_proceed: true,
  };
  emit(db, { type: 'update.updated', phase: 'pausing' });
  runRestart(db, u.run.id);
  return json(202, updateView(db));
});
route('POST', '/api/admin/update/cancel', ({ db }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  const run = db.update.run;
  if (!run || !['building', 'pausing'].includes(run.state)) fail(409, 'conflict', 'no update can be cancelled now (it is restarting or done)');
  moveUpdate(db, 'cancelled', run.restart
    ? { error: `Cancelled by ${db.me.user.login}; Yulius was not restarted.`, message: 'Cancelled; Yulius was not restarted.' }
    : { error: `Cancelled by ${db.me.user.login}; nothing was installed.`, message: 'Cancelled; nothing was installed.' });
  return updateView(db);
});
route('POST', '/api/admin/update/proceed', ({ db }) => {
  if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only');
  if (!db.update.run || db.update.run.state !== 'pausing') fail(409, 'conflict', 'the update is not pausing tasks');
  if (db.update.run.can_proceed) enterRestarting(db);
  return updateView(db);
});

const OWN_ENGINE_FIX = 'to use Docker’s packages, as the base does, run in that sandbox `sudo apt-get install -y docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin` (apt replaces docker.io; the engine switches when it next starts, after it was idle); never `sudo apt-get remove docker.io`, which hides the base’s Docker too';
const SMOKE_CHECKS = [
  ['a run older than the engine gets the socket', '/var/run/docker.sock'],
  ['its refusal names the reason', 'the sandbox’s Docker engine is not available: Docker is turned off'],
  ['docker run --rm hello-world in the old run', 'Hello from Docker!'],
  ['docker build in the old run', 'built-in-the-sandbox'],
  ['docker compose up (two services) in the old run', 'probe-1 exited with code 0'],
];

/** `docker=kept`: a re-check whose safe fixes failed (a helper unit from before SPEC-203 keeps
 * /etc read-only) while its own "sandbox Docker" verdict holds (#674). */
function keptHostCheck(commit, checkedAt) {
  const lines = [
    { name: 'needrestart', outcome: 'failed', detail: 'cannot write /etc/needrestart/conf.d/yulius.conf: Read-only file system (os error 30)' },
    { name: 'host Docker units', outcome: 'ok', detail: 'not installed' },
    { name: 'kernel modules', outcome: 'failed', detail: 'cannot write /etc/modules-load.d/yulius-docker.conf: Read-only file system (os error 30)' },
    { name: 'update helper', outcome: 'failed', detail: 'cannot write /etc/modules-load.d after an update; run `sudo yulius host setup`' },
    { name: 'sandbox Docker', outcome: 'ok', detail: 'each isolated sandbox gets its own engine at /var/run/docker.sock (DOCKER_HOST) on first use' },
  ];
  return { ok: false, commit, checked_at: checkedAt, error: null, lines };
}

function sandboxDockerView(db) {
  const d = db.docker;
  const base = { own_engine_fix: OWN_ENGINE_FIX, smoke: clone(d.smoke), host_check: null, own_engines: [], rebuild: null };
  if (d.mode === 'legacy') {
    return { ...base, ok: false, isolated: false, base: null, host_dockerd: false, detail: 'sandboxes are not isolated on this server, so they get no Docker: run Yulius contained (YULIUS_CONTAINED=true in yulius.service) with the isolation prerequisites, which `sudo yulius host setup` installs; `sudo -u yulius yulius doctor --contained` says what is missing' };
  }
  if (d.mode === 'rebuild') {
    return {
      ...base, ok: false, isolated: true, host_dockerd: true, base: { id: 'base-3', dockerd: false },
      detail: 'the current sandbox base (base-3) has no `dockerd` though the host has one: a new base is being built; until then only a sandbox with Docker installed in it gets an engine',
      rebuild: { building_since: iso(2 * MIN), pending_since: null, starts_at: null, ready_by: isoIn(MIN), last_build_secs: 190, error: null },
      own_engines: [{ sandbox: '6b76ccc7-0000-4000-8000-000000000001', name: 'quartio/product', dockerd: 'usr/sbin/dockerd' }],
      host_check: { ok: false, commit: db.update.current, checked_at: Date.now() - 20 * MIN, error: null, lines: [{ name: 'host Docker units', outcome: 'changed', detail: 'disabled and stopped docker.service' }, { name: 'kernel modules', outcome: 'failed', detail: 'cannot load overlay: modprobe: FATAL: Module overlay not found' }, { name: 'sandbox Docker', outcome: 'failed', detail: 'the kernel lacks overlay, which a sandbox engine needs' }] },
    };
  }
  if (d.mode === 'kept' && d.hostCheck === undefined) d.hostCheck = db.update.fail || db.update.offer ? null : keptHostCheck(db.update.current, Date.now() - 41 * MIN);
  const hostCheck = d.mode === 'kept' ? d.hostCheck : null;
  return { ...base, ok: true, isolated: true, host_dockerd: true, base: { id: 'base-9', dockerd: true }, host_check: hostCheck, detail: 'each isolated sandbox gets its own engine at /var/run/docker.sock (DOCKER_HOST) on first use; `sudo yulius doctor --docker-smoke` proves it on this host' };
}

// The Claude Code sandboxes run (SPEC-461 CCM-008..CCM-010).
const CLAUDE_DEFAULT_MODEL = 'claude-opus-5-5';
const CLAUDE_HOST_FIX = 'Yulius installs a release that knows it at its next check (every hour, or "Check now" in Settings, Instance, Claude Code); to fix it at once, install one on the host: `sudo npm install -g @anthropic-ai/claude-code@latest`.';

function claudeState(mode) {
  const base = { mode, channel: 'latest', chosen: null, configChannel: 'latest', version: '2.1.322', previous: '2.1.311', source: 'yulius', host: '2.1.311', latest: '2.1.322', stable: '2.1.311', checkedAt: Date.now() - 12 * MIN, checking: false, result: 'installed', unknown: [], refused: [], error: null, movesStopped: null };
  if (mode === 'incident') return { ...base, version: '2.1.311', previous: '2.1.292', source: 'host', result: null, checkedAt: null, latest: null, stable: null, unknown: [CLAUDE_DEFAULT_MODEL] };
  if (mode === 'ahead') return { ...base, version: '2.1.311', previous: '2.1.292', source: 'host', result: 'refused', unknown: [CLAUDE_DEFAULT_MODEL], refused: [{ version: '2.1.322', missing: [CLAUDE_DEFAULT_MODEL] }] };
  if (mode === 'gap') return { ...base, version: '2.1.400', previous: '2.1.322', latest: '2.1.400', unknown: ['claude-haiku-4-5'], result: 'up_to_date', movesStopped: 'Running tasks are no longer moved to 2.1.400: the session of task #9 ended as it restarted on it. Sessions that start or continue still get it; choose Off to run the host’s Claude Code instead.' };
  if (mode === 'failed') return { ...base, result: 'failed', error: 'registry.npmjs.org is unreachable' };
  if (mode === 'unread') return { ...base, result: 'up_to_date', unread: true };
  return base;
}

function claudeView(db) {
  const c = db.claude;
  if (c.mode === 'unmanaged') {
    return { managed: false, unmanaged: 'sandboxes are not isolated on this server, so they run the host’s Claude Code as it is and Yulius keeps nothing current: run Yulius contained (YULIUS_CONTAINED=true in yulius.service) with the isolation prerequisites, which `sudo yulius host setup` installs', channel: 'latest', channel_source: 'config', config_channel: 'latest', channel_set_by: null, channel_set_at: null, version: null, source: null, host_version: null, latest: null, stable: null, checked_at: null, checking: false, result: null, result_text: null, default_model: CLAUDE_DEFAULT_MODEL, models_read: false, models_unread: null, unknown_models: [], problem: null, fix: null, refused: [], behind: [], moves_stopped: null };
  }
  const lacksDefault = c.unknown.includes(CLAUDE_DEFAULT_MODEL);
  const gap = (version, missing) => `${version} does not know ${missing.map((m) => (m === CLAUDE_DEFAULT_MODEL ? `${m} (Yulius's default model)` : m)).join(', ')}`;
  const resultText = {
    installed: `Installed ${c.version}: new runs use it.`,
    up_to_date: `Up to date: runs get ${c.version}.`,
    refused: `Refused, nothing was installed: ${c.refused.map((r) => gap(r.version, r.missing)).join('; ')}.`,
    failed: `The check failed: ${c.error}.`,
  }[c.result] || null;
  const newestRefused = c.refused.length && c.refused[c.refused.length - 1].version === c.latest ? c.latest : null;
  const off = c.channel === 'off';
  return {
    managed: true, unmanaged: null,
    channel: c.channel, channel_source: c.chosen ? 'settings' : 'config', config_channel: c.configChannel,
    channel_set_by: c.chosen ? c.chosen.by : null, channel_set_at: c.chosen ? c.chosen.at : null,
    version: off ? c.host : c.version, source: off ? 'host' : c.source, host_version: c.host,
    latest: c.latest, stable: c.stable, checked_at: c.checkedAt ? new Date(c.checkedAt).toISOString() : null,
    checking: c.checking, result: off ? null : c.result, result_text: off ? null : resultText,
    default_model: CLAUDE_DEFAULT_MODEL, models_read: !c.unread, unknown_models: c.unknown,
    models_unread: c.unread ? `The binary of Claude Code ${c.version} could not be read for the models it knows, so whether it knows ${CLAUDE_DEFAULT_MODEL}, Yulius's default model, is not known. It is read again whenever this page is opened; \`yulius doctor --contained\` names the install.` : null,
    problem: lacksDefault ? `Claude Code ${c.version} does not know ${CLAUDE_DEFAULT_MODEL}, Yulius's default model: tasks still ask for it by id, but what a session picks by itself (its model picker, a model alias, its subagents) is an older model.` : null,
    fix: !lacksDefault ? null
      : newestRefused ? `No Claude Code release knows it yet (${newestRefused}, the newest, does not): the default model is ahead of Claude Code, so choose a model it knows for tasks until a release does.`
        : off ? 'Claude Code updates are off: choose Latest in Settings, Instance, Claude Code, or install a newer one on the host: `sudo npm install -g @anthropic-ai/claude-code@latest`.'
          : CLAUDE_HOST_FIX,
    refused: c.result === 'refused' ? c.refused : [],
    // Running tasks whose session started before the release (CCM-013).
    behind: db.tasks.filter((t) => CLI_BEHIND.has(t.id) && t.status === 'running' && c.previous !== c.version)
      .map((t) => ({ sandbox: t.sandbox_id.slice(3), number: t.number, title: t.title, version: c.previous })),
    moves_stopped: c.movesStopped,
  };
}

/** A mock check takes two seconds: the incident's ends with 2.1.322 installed, any other up to date. */
function claudeCheck(db) {
  const c = db.claude;
  if (c.checking || c.channel === 'off') return;
  c.checking = true;
  later(() => {
    c.checking = false;
    c.checkedAt = Date.now();
    c.latest = c.latest || '2.1.322';
    c.stable = c.stable || '2.1.311';
    if (c.mode === 'ahead') return;
    if (c.unknown.includes(CLAUDE_DEFAULT_MODEL)) {
      Object.assign(c, { previous: c.version, version: '2.1.322', source: 'yulius', unknown: [], refused: [], result: 'installed', error: null });
    } else {
      Object.assign(c, { result: 'up_to_date', error: null });
    }
  }, 2000);
}

route('GET', '/api/admin/claude-code', async ({ db }) => {
  superadminOnly(db);
  const view = claudeView(db);
  // A test can keep a read's answer back (`claude.holdRead = promise`, or `claude_hold_read=1`
  // with `claude.releaseRead()`): the view is read when it is asked and answered when the promise
  // resolves, as an answer that is slow on the wire; when the promise is rejected the read fails
  // (500). `readsHeld` counts the answers kept back now, and `lateAnswers` lists what each late
  // answer said (its channel, and whether a check ran), so a test sees that it is the older word.
  const hold = db.claude.holdRead;
  if (hold) {
    db.claude.readsHeld = (db.claude.readsHeld || 0) + 1;
    let lost = false;
    try { await hold; } catch { lost = true; } finally { db.claude.readsHeld -= 1; }
    if (lost) fail(500, 'internal', 'the mock failed this read');
    db.claude.lateAnswers = [...(db.claude.lateAnswers || []), `${view.channel}${view.checking ? ', checking' : ''}`];
  }
  return view;
});
route('POST', '/api/admin/claude-code/check', ({ db }) => {
  superadminOnly(db);
  if (db.claude.mode === 'unmanaged') fail(409, 'conflict', claudeView(db).unmanaged);
  claudeCheck(db);
  return json(202, claudeView(db));
});
route('PUT', '/api/admin/claude-code/channel', ({ db, body }) => {
  superadminOnly(db);
  if (db.claude.mode === 'unmanaged') fail(409, 'conflict', claudeView(db).unmanaged);
  // `claude_channel_fail=1`: the change is refused, until a test clears `claude.channelFails`.
  if (db.claude.channelFails) fail(500, 'internal', 'the mock refused this change');
  const channel = body ? body.channel : null;
  if (channel !== null && !['latest', 'stable', 'off'].includes(channel)) fail(422, 'invalid', 'the channel must be latest, stable or off');
  const c = db.claude;
  c.channel = channel || c.configChannel;
  c.chosen = channel ? { by: db.me.user.login, at: new Date().toISOString() } : null;
  // A channel change is checked at once.
  claudeCheck(db);
  return claudeView(db);
});

route('GET', '/api/admin/sandbox-docker', ({ db }) => { superadminOnly(db); return sandboxDockerView(db); });
route('POST', '/api/admin/sandbox-docker/smoke', ({ db }) => {
  superadminOnly(db);
  const d = db.docker;
  if (d.mode === 'legacy') fail(409, 'conflict', sandboxDockerView(db).detail);
  if (d.smoke && d.smoke.state === 'running') fail(409, 'conflict', 'a Docker smoke test is running already');
  const run = { state: 'running', started_by: db.me.user.login, started_at: new Date().toISOString(), finished_at: null, checks: [], error: null };
  d.smoke = run;
  const schedule = d.clock?.setTimeout ?? later;
  SMOKE_CHECKS.forEach(([name, detail], i) => {
    schedule(() => {
      if (d.smoke !== run || run.state !== 'running') return;
      const failed = d.smokeFails && i === 2;
      run.checks.push({ name, ok: !failed, detail: failed ? 'toomanyrequests: You have reached your pull rate limit' : detail });
      if (failed || i === SMOKE_CHECKS.length - 1) {
        run.state = failed ? 'failed' : 'passed';
        run.finished_at = new Date().toISOString();
      }
    }, 1000 * (i + 1));
  });
  return json(202, sandboxDockerView(db));
});

// Leftovers (SPEC-215): a removed product sandbox's parts, a done task's build cache, a worktree
// no task owns, everything else of the removed sandbox and the host's Docker data.
const GB = 1e9;
function leftoverItems() {
  const product = '/var/lib/yulius/sandboxes/6b76ccc7-0000-4000-8000-000000000001';
  const item = (id, kind, path, bytes, auto, reason, extra = {}) => ({ id, kind, path, bytes, auto, deletable: kind !== 'host-docker', reason, sandbox: null, task: null, ...extra });
  return [
    item('a1', 'removed-worktrees', `${product}/worktrees`, 48 * GB, true, 'the sandbox product was removed', { sandbox: 'product' }),
    item('a2', 'removed-system', '/var/lib/yulius/sysroots/6b76ccc7-0000-4000-8000-000000000001', 31 * GB, true, 'the sandbox product was removed', { sandbox: 'product' }),
    item('a3', 'task-cache', '/var/lib/yulius/sandboxes/d62be476/worktrees/de8d2402/target', 23 * GB, true, 'target of task #193: done, quiet for 30 minutes', { sandbox: 'yulius', task: 193 }),
    item('m1', 'removed-sandbox', product, 6 * GB, false, 'everything of the removed sandbox product: its clone, sessions, transcripts and export, kept unless a person deletes them', { sandbox: 'product' }),
    item('m2', 'orphan-worktree', '/var/lib/yulius/sandboxes/d62be476/worktrees/wt-206', 2.7 * GB, false, 'a worktree no task owns (it may hold uncommitted work)', { sandbox: 'yulius' }),
    item('h1', 'host-docker', '/var/lib/docker', null, false, 'the host’s own Docker data (docker-ce): Yulius does not use it; remove it on the host if nothing else does'),
  ];
}

function leftoversView(db) {
  const l = db.leftovers;
  const items = l.items || [];
  const deletable = items.filter((i) => i.deletable);
  return {
    items: clone(items), scanned_at: l.scannedAt, data_dir: '/var/lib/yulius',
    total_bytes: deletable.reduce((n, i) => n + (i.bytes || 0), 0),
    safe_bytes: deletable.filter((i) => i.auto).reduce((n, i) => n + (i.bytes || 0), 0),
    disk_used: 312 * 1024 ** 3, disk_total: 386 * 1024 ** 3,
    job: clone(l.job), next_auto_at: isoIn(40 * MIN),
    // Removed sandboxes whose files were kept (SPEC-276 RDA-012): one per removed-sandbox item.
    kept: items.filter((i) => i.kind === 'removed-sandbox').map((i) => ({
      id: `removed-${i.sandbox}`, slug: i.sandbox, removed_at: isoIn(-3 * 24 * 60 * MIN), bytes: i.bytes, purge_requested: false,
    })),
    // The automatic round 20 minutes ago (SPEC-276 RDA-009).
    last_auto: { action: 'delete', running: false, actor: 'yulius', total: 2, done: 2, deleted: 2, freed: 3 * 1024 ** 3, kept: [], failed: [], started_at: isoIn(-20 * MIN), ended_at: isoIn(-20 * MIN) },
  };
}

function leftoverJob(db, action, total) {
  const l = db.leftovers;
  if (l.job && l.job.running) fail(409, 'conflict', 'a leftovers scan or deletion runs');
  l.job = { action, running: true, actor: db.me.user.login, total, done: 0, deleted: 0, freed: 0, kept: [], failed: [], started_at: new Date().toISOString(), ended_at: null };
  return l.job;
}

route('GET', '/api/admin/leftovers', ({ db }) => { superadminOnly(db); return leftoversView(db); });
route('POST', '/api/admin/leftovers/scan', ({ db }) => {
  superadminOnly(db);
  const job = leftoverJob(db, 'scan', 0);
  later(() => {
    db.leftovers.items = db.leftovers.none ? [] : leftoverItems();
    db.leftovers.scannedAt = new Date().toISOString();
    Object.assign(job, { running: false, ended_at: new Date().toISOString() });
  }, 800);
  return leftoversView(db);
});
route('POST', '/api/admin/leftovers/delete', ({ db, body }) => {
  superadminOnly(db);
  const l = db.leftovers;
  const items = l.items || [];
  const chosen = body.all_safe ? items.filter((i) => i.auto) : items.filter((i) => (body.ids || []).includes(i.id));
  if (!body.all_safe && chosen.length !== (body.ids || []).length) fail(422, 'invalid', 'not in the last scan (scan again)');
  if (!chosen.length) fail(422, 'invalid', 'nothing to delete');
  const job = leftoverJob(db, 'delete', chosen.length);
  chosen.forEach((item, i) => {
    later(() => {
      job.done += 1;
      if (item.deletable) {
        job.deleted += 1;
        job.freed += item.bytes || 0;
        l.items = l.items.filter((x) => x.id !== item.id);
      } else {
        job.kept.push(`${item.path}: reported only: the host's own data`);
      }
      if (i === chosen.length - 1) Object.assign(job, { running: false, ended_at: new Date().toISOString() });
    }, 600 * (i + 1));
  });
  return leftoversView(db);
});

// Resource limits (SPEC-459): the server's formulas on this mock's host.
const LIMITS_HOST = { cpus: 64, memory_bytes: 755 * 1024 ** 3, disk_bytes: 3500e9 };
const LIMITS_OLD_HOST = { cpus: 12, memory_bytes: 47 * 1024 ** 3, disk_bytes: 387e9 };
const LIMITS = [
  { key: 'max_sessions', label: 'Live sessions', env: 'YULIUS_MAX_SESSIONS', suffix: '', min: 1, max: 1024, formula: 'half the CPUs plus 2, at most one per 2 GiB of memory, at least 2', sized: (c, m) => Math.max(2, Math.min(Math.floor(c / 2) + 2, Math.floor(m / 2))) },
  { key: 'ci_max_jobs', label: 'CI jobs at once', env: 'YULIUS_CI_MAX_JOBS', suffix: '', min: 1, max: 64, formula: 'a sixth of the CPUs plus 2, at most 64', sized: (c) => Math.min(64, Math.floor(c / 6) + 2) },
  { key: 'ci_lanes', label: 'CI runs at once per sandbox', env: 'YULIUS_CI_LANES', suffix: '', min: 1, max: 8, formula: 'one per 32 CPUs plus 2, at most 8', sized: (c) => Math.min(8, Math.floor(c / 32) + 2) },
  { key: 'sandbox_memory_gb', label: 'Sandbox memory', env: 'YULIUS_SANDBOX_MEMORY_GB', suffix: 'GiB', min: 1, max: 755, restart: true, formula: 'the host\u2019s memory minus an eighth (at least 4 GiB kept back), at least 2 GiB', sized: (c, m) => Math.max(2, Math.floor(m - Math.max(m / 8, 4))) },
  { key: 'sandbox_disk_gb', label: 'Sandbox disk quota', env: 'YULIUS_SANDBOX_DISK_GB', suffix: 'GB', min: 0, max: 1000000, formula: 'a quarter of the data disk, at least 100 GB, at most half the disk', sized: (c, m, d) => Math.max(1, Math.min(Math.max(Math.floor(d / 4), 100), Math.floor(d / 2))) },
  { key: 'cd_run_disk_gb', label: 'CD run disk', env: 'YULIUS_CD_RUN_DISK_GB', suffix: 'GB', min: 1, max: 10000, formula: 'a twentieth of the data disk, at least 20 GB, at most half the disk', sized: (c, m, d) => Math.max(1, Math.min(Math.max(Math.floor(d / 20), 20), Math.floor(d / 2))) },
];
function limitView(db, l) {
  const state = db.limits;
  const hostSized = l.sized(LIMITS_HOST.cpus, LIMITS_HOST.memory_bytes / 1024 ** 3, LIMITS_HOST.disk_bytes / 1e9);
  const saved = state.settings[l.key] || null;
  const unit = state.unit[l.key] ?? null;
  const pinned = saved ? saved.value : unit;
  const source = saved && saved.value !== null ? 'settings' : !saved && unit !== null ? 'unit' : 'default';
  const value = source === 'default' ? hostSized : pinned;
  // A unit value was recorded on the old host until it is kept; a setting is saved on this one.
  const configuredOn = source === 'unit' ? (state.kept ? LIMITS_HOST : LIMITS_OLD_HOST) : source === 'settings' ? LIMITS_HOST : null;
  return {
    key: l.key, label: l.label, env: l.env, suffix: l.suffix, value, source, host_sized: hostSized, formula: l.formula, unit_value: unit,
    setting: saved ? { value: saved.value, set_by: saved.by, set_at: saved.at } : null,
    configured_on: configuredOn, stale: configuredOn === LIMITS_OLD_HOST && value !== hostSized,
    min: l.min, max: l.max, live: !l.restart, restart_needed: Boolean(l.restart) && value !== state.runningMemory,
  };
}
const limitsView = (db) => ({ host: clone(LIMITS_HOST), limits: LIMITS.map((l) => limitView(db, l)) });
function limitOf(key) {
  const l = LIMITS.find((x) => x.key === key);
  if (!l) fail(404, 'not_found', 'no such limit');
  return l;
}
// The instance's address (SPEC-466 MVC-010): GitHub's answer about the sign-in callback, what to
// register in the App, and the last move.
const addressView = (db) => ({
  public_url: ORIGIN,
  github: db.me.instance.github_configured ? {
    state: db.address.state,
    reason: db.address.state === 'unknown' ? 'GitHub: timed out' : null,
    callback_url: `${ORIGIN}/api/auth/github/callback`,
    homepage_url: ORIGIN,
    settings_url: 'https://github.com/organizations/Quartio-Studio/settings/apps/yulius-quartio-studio',
    checked_at: new Date().toISOString(),
  } : null,
  moved: db.address.moved ? { from: 'https://old.yulius.example', to: ORIGIN, at: '2026-11-11T10:04:00Z', queued: 7, left: 2, failed: 1 } : null,
});
route('GET', '/api/admin/instance/address', ({ db }) => { superadminOnly(db); db.address.answered += 1; return addressView(db); });
route('POST', '/api/admin/instance/address/check', ({ db }) => { superadminOnly(db); db.address.answered += 1; return addressView(db); });

// The move to another host (SPEC-470 MVB-020, MVB-021): the root helper and its command are played
// here. A request is taken after half a step, a checklist grows a line every half step, and a
// move freezes the mock at its cutover (nothing answers, as `goOffline`) until the page has
// asked twice in vain; then the new instance answers at this address, or (`move=redirect`) this
// address redirects, or (`move=rollback`) the old instance answers again.
const MOVE_API = '/api/admin/instance/migration';
const MOVE_ID = '7c1e09ab';
const MOVE_KEY = `ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIE9mVGhlTW9ja0tleUZvclRoZU1vdmVPbmx5 yulius-migrate-${MOVE_ID}`;
const MOVE_ADDRESS = '185.189.47.160';
const moveLine = (name, outcome, detail) => ({ name, outcome, detail });

function migrationState(mode) {
  return {
    mode, helper: mode !== 'nohelper', stepMs: 500, ackMs: 20000, plans: 0, serial: 0,
    request: null,
    // `lost`: a move whose helper was killed while it prepared the new host.
    run: mode === 'lost' ? {
      id: 'mock-0-move', action: 'move', target: 'root@new.yulius.example', ssh_port: 22, public_url: null, data_disks: [], max_downtime: null,
      state: 'lost', exit_code: null, error: null, started_at: iso(9 * MIN), updated_at: iso(4 * MIN), ended_at: null,
    } : null,
    moving: mode === 'cli' || mode === 'lost' ? {
      id: MOVE_ID, target: 'root@new.yulius.example', phase: 'Prepare', public_key: null, new_url: 'https://new.yulius.example',
      updated_at: iso(4 * MIN), by_command: mode === 'cli',
      lines: [moveLine('old host', 'ok', 'ubuntu 24.04, x86_64, 12 CPUs, 47.0 GiB of memory'), moveLine('packages', 'changed', 'installed 43 packages of the old host')],
    } : null,
    arrived: mode === 'arrived' ? {
      id: MOVE_ID, target: `root@${MOVE_ADDRESS}`, from: 'https://old.yulius.example', to: ORIGIN, finished_at: iso(2 * HOUR),
      lines: movePlanLines({ target: `root@${MOVE_ADDRESS}`, public_url: ORIGIN, data_disks: [] }).concat(moveFinishLines(ORIGIN)),
    } : null,
    frozen: false, redirects: false, missed: 0,
    // What the page has read of a running command, by phase: a move goes on to its freeze only
    // once its Prepare phase was read, so a test sees it whatever the pace.
    seen: {},
    // `holdReads = true`: each read answers what it saw when it arrived, once `releaseReads()`
    // lets it go (`holds` are those waiting).
    holdReads: false, holds: [],
    // `holdAt = 'Prepare' | 'Copy' | 'frozen'`: a move stays in its preparation, in its copy
    // (the instance answers), or frozen, for as long as a test looks at that state; any other
    // value lets it go on.
    holdAt: null,
    // `probeHangs = true`: while frozen, a request that follows no redirect is never answered.
    probeHangs: false,
  };
}

/** The plan's checklist for `values`. */
function movePlanLines(values) {
  const url = values.public_url || 'https://185-189-47-160.sslip.io';
  const host = url.replace('https://', '');
  const disks = values.data_disks || [];
  return [
    moveLine('old host', 'ok', 'ubuntu 24.04, x86_64, 12 CPUs, 47.0 GiB of memory; yulius.service runs as yulius with 275.8 GiB used where its data is'),
    moveLine('one-time key', 'ok', `signs in to ${values.target} (its host key: SHA256:abcDEF123 (ED25519))`),
    moveLine('yulius build', 'changed', 'copied this build to /var/lib/yulius-migrate/yulius'),
    moveLine('new host', 'ok', `ubuntu 26.04, x86_64, systemd 259, 64 CPUs, 755.0 GiB of memory, at ${MOVE_ADDRESS}`),
    moveLine('disk space', 'ok', disks.length
      ? `will make ${disks.length === 2 ? 'a mirror' : 'ext4'} of ${disks.join(' and ')} for the data directory (275.8 GiB to copy)`
      : '1.8 TiB free where the data directory goes, at most 275.8 GiB to copy'),
    moveLine('link', 'ok', '112.0 MiB/s to the new host'),
    moveLine('downtime', 'ok', 'the instance runs during the copy (about 42 min for up to 275.8 GiB at that rate); then it is frozen for about 9 min: up to 6388083 entries are counted four times (about 55000 a second here, twice on each host), what changed during the last pass is sent, and the new instance starts. It is measured again before the freeze'),
    moveLine('public URL', 'manual', `${url} (was ${ORIGIN}): ${host} leads to nowhere, not to ${MOVE_ADDRESS}. Change its DNS record when the checklist says the new instance runs (lower its TTL now)`),
    moveLine('GitHub App', 'manual', `GitHub does not accept the new sign-in address yet: open https://github.com/organizations/Quartio-Studio/settings/apps/yulius-quartio-studio and add the callback URL ${url}/api/auth/github/callback and the homepage ${url}`),
    moveLine('packages', 'ok', '43 packages of the old host are installed while preparing'),
    moveLine('settings', 'ok', 'carries the unit with 2 drop-ins and 3 key, environment and other files'),
    moveLine('update helper', 'ok', 'its units and the installed commit are carried'),
    moveLine('move helper', 'ok', 'its units are carried, and its path unit is enabled on the new host as it is here'),
    moveLine('reverse proxy', 'ok', `Caddy’s configuration is carried for ${host}`),
    moveLine('firewall', 'ok', 'ufw’s rules are carried and enabled at the end'),
  ];
}

const MOVE_PREPARE = [
  moveLine('packages', 'changed', 'installed 43 packages of the old host'),
  moveLine('software', 'changed', 'copied 1.2 GiB outside apt'),
  moveLine('unit', 'changed', 'wrote the unit, 2 drop-ins and the environment file'),
  moveLine('reverse proxy', 'changed', 'Caddy serves the new host name'),
];
// The warm copy (SPEC-465): passes while the instance runs, then the estimate it measured.
const MOVE_COPY = [
  moveLine('copy', 'changed', 'pass 1: 6388083 of 6388083 entries sent (275.8 GiB) in 42 min while the instance runs; the new host: 6388083 changed entries installed; checksum as announced'),
  moveLine('copy', 'changed', 'pass 2: 1204 of 6388083 entries sent (310.4 MiB) in 2 min while the instance runs; the new host: 1204 changed entries installed; checksum as announced'),
  moveLine('downtime', 'ok', 'about 9 min frozen: the entries are counted four times (116 s each, twice on each host), what changes meanwhile takes about 6 s to send, the new host’s sync 3 s, and the start about 20 s'),
];
const MOVE_CUTOVER = [
  moveLine('old instance', 'changed', 'yulius.service is frozen: every Yulius process is paused until the new one runs'),
  moveLine('copy', 'changed', 'the frozen pass: 37 of 6388083 entries sent (2.1 MiB); the new host: 37 changed entries installed, 0 removed that the old host no longer holds; checksum and length as announced'),
  moveLine('copy proven', 'ok', '6388083 entries and 275.8 GiB in 14 folders, the same on both hosts'),
  moveLine('new instance', 'changed', 'yulius.service runs build 9c1e7d3'),
  moveLine('old instance', 'changed', 'yulius.service stays frozen and is disabled: it never runs beside the new one'),
];
function moveFinishLines(url) {
  return [
    moveLine('HTTPS', 'ok', `${url} answers from the new host`),
    moveLine('tasks', 'ok', '7 tasks that were live are back in the queue'),
    moveLine('one-time key', 'changed', 'removed from the new host’s authorized_keys'),
    moveLine('one-time key (old host)', 'changed', 'deleted'),
    moveLine('remote clients', 'manual', `laptops point at the old URL: \`yulius remote\` follows the old URL’s redirect by itself while the old host answers; in Claude Code \`claude mcp remove yulius\`, then \`claude mcp add --transport http yulius ${url}/mcp\``),
    moveLine('old host', 'manual', 'it keeps a frozen copy with master.key and every secret. `sudo yulius instance migrate --abort` here goes back, once the new instance is stopped on the new host'),
  ];
}

function moveCan(m) {
  const waiting = Boolean(m.request && m.request.state === 'requested');
  const running = Boolean(m.run && m.run.state === 'running');
  const lines = m.moving ? m.moving.lines : [];
  const ended = m.run && m.run.state === 'ended';
  const planned = ended && m.run.action === 'plan' && m.run.exit_code === 0 && m.moving && !m.moving.public_key && !lines.some((l) => l.outcome === 'failed');
  const lost = Boolean(m.run && m.run.state === 'lost');
  const stopped = (ended && m.run.action === 'move' && m.run.exit_code !== 0) || (lost && m.run.action === 'move');
  const recorded = running ? m.run.action !== 'abort'
    : Boolean(lost || (m.moving && !['done', 'aborted'].includes(m.moving.phase)) || (ended && m.run.exit_code !== 0));
  return {
    plan: m.helper && !waiting && !running,
    move: m.helper && !waiting && !running && Boolean(planned || stopped) && !(m.moving && m.moving.by_command),
    abort: m.helper && !waiting && !(running && m.run.action === 'abort') && recorded,
  };
}

function migrationView(db) {
  const m = db.migration;
  // A request nobody took for long enough is said to be unanswered.
  if (m.request && m.request.state === 'requested' && Date.now() - m.request.at > m.ackMs) m.request.state = 'unanswered';
  const request = m.request ? { id: m.request.id, action: m.request.action, state: m.request.state, requested_at: new Date(m.request.at).toISOString() } : null;
  if (m.run && m.run.state === 'running' && m.moving) m.seen[m.moving.phase] = (m.seen[m.moving.phase] || 0) + 1;
  return clone({ public_url: ORIGIN, helper_installed: m.helper, update_running: false, request, run: m.run, move: m.moving, arrived: m.arrived, can: moveCan(m) });
}

/** Plays the helper: takes the request, then walks `steps` (functions) half a step apart while its run stands. */
function playMove(db, request, values, steps) {
  const m = db.migration;
  const live = () => m.run && m.run.id === request.id && m.run.state === 'running';
  later(() => {
    if (m.request !== request || m.mode === 'unanswered') return;
    m.request = null;
    const now = new Date().toISOString();
    m.run = { id: request.id, action: request.action, ...values, state: 'running', exit_code: null, error: null, started_at: now, updated_at: now, ended_at: null };
    if (m.mode === 'refused') {
      // A checklist that is there stays: it is an earlier run's.
      if (m.moving) m.moving = { ...m.moving, earlier: true };
      Object.assign(m.run, { target: null, ssh_port: null, public_url: null, data_disks: [], max_downtime: null, state: 'refused', ended_at: now, error: 'The request was refused: an update is running (yulius-update.service): ask again once it has finished.' });
      return;
    }
    // What an earlier run recorded is not this run's: it is not shown until the command wrote
    // its own checklist, and it is still there when the command refuses (it changes nothing).
    const recorded = m.moving;
    // An abort names no host: its checklist is of the move that was recorded.
    if (recorded && recorded.target) m.lastTarget = recorded.target;
    m.moving = null;
    m.seen = {};
    if (recorded && request.action !== 'abort' && values.target !== recorded.target && !['Plan', 'done', 'aborted'].includes(recorded.phase)) {
      later(() => {
        if (!live()) return;
        const at = new Date().toISOString();
        Object.assign(m.run, { state: 'ended', exit_code: 2, error: `a move to ${recorded.target} is recorded here: finish it with the same command`, updated_at: at, ended_at: at });
        m.moving = { ...recorded, earlier: true };
      }, m.stepMs / 2);
      return;
    }
    const next = (index) => {
      if (!live()) return;
      if (index >= steps.length) return;
      const wait = steps[index]();
      // A step may ask to be tried again (the freeze waits for the page).
      later(() => next(wait === 'again' ? index : index + 1), m.stepMs / 2);
    };
    later(() => next(0), m.stepMs / 2);
  }, m.stepMs / 2);
}

function moveSay(db, phase, line) {
  const m = db.migration;
  const target = m.run.target || (m.moving && m.moving.target) || m.lastTarget || '';
  if (!m.moving) m.moving = { id: MOVE_ID, target, phase, lines: [], public_key: null, new_url: null, updated_at: new Date().toISOString(), by_command: false, earlier: false };
  m.moving.phase = phase;
  if (line) m.moving.lines.push(line);
  m.moving.updated_at = new Date().toISOString();
  m.run.updated_at = m.moving.updated_at;
}

function moveEnd(db, exitCode, phase) {
  const m = db.migration;
  const now = new Date().toISOString();
  Object.assign(m.run, { state: 'ended', exit_code: exitCode, updated_at: now, ended_at: now });
  if (phase && m.moving) m.moving.phase = phase;
}

function movePlanSteps(db, values, thenSteps) {
  const m = db.migration;
  const url = values.public_url || 'https://185-189-47-160.sslip.io';
  const first = m.mode === 'key' && m.plans === 0;
  const lines = movePlanLines(values);
  if (m.mode === 'planfail') lines[4] = moveLine('disk space', 'failed', '12.0 GiB and 800000 inodes free where the data directory goes; the copy needs up to 275.8 GiB and 6388083 inodes. Blank disks there: /dev/vdc (1.8 TiB), /dev/vdd (1.8 TiB): name one, or two for a mirror, with --data-disk');
  if (first) {
    // A move asked from the page never signs in as root does: the plan ends with the line to add.
    return [
      () => moveSay(db, 'Plan', lines[0]),
      () => {
        moveSay(db, 'Plan', moveLine('one-time key', 'manual', `is not on the new host yet (its host key: SHA256:abcDEF123 (ED25519)). This run never signs in as root does (root's keys, its ssh configuration, a password): add this line to root's ~/.ssh/authorized_keys on the new host, then ask again: ${MOVE_KEY}`));
        m.moving.public_key = MOVE_KEY;
        m.plans += 1;
        moveEnd(db, 0, 'Plan');
      },
    ];
  }
  const steps = lines.map((line) => () => {
    moveSay(db, 'Plan', line);
    // `newUrlSaid`: what the checklist names as the new URL instead (a test of what is linked).
    if (line.name === 'public URL') m.moving.new_url = m.newUrlSaid || url;
  });
  steps.push(thenSteps ? () => {} : () => { m.plans += 1; moveEnd(db, m.mode === 'planfail' ? 1 : 0, 'Plan'); });
  return thenSteps ? steps.concat(thenSteps) : steps;
}

function moveSteps(db, values) {
  const m = db.migration;
  const url = values.public_url || 'https://185-189-47-160.sslip.io';
  const steps = [];
  for (const line of MOVE_PREPARE) {
    steps.push(() => {
      if (m.mode === 'fail' && line.name === 'software') {
        moveSay(db, 'Prepare', moveLine('software', 'failed', 'the new host: tar: /usr/local: Cannot write: No space left on device'));
        moveEnd(db, 1, 'Prepare');
        return;
      }
      moveSay(db, 'Prepare', line);
    });
  }
  steps.push(() => {
    // The page reads the preparation before the copy begins.
    if (!m.seen.Prepare || m.holdAt === 'Prepare') return 'again';
    moveSay(db, 'Copy', MOVE_COPY[0]);
    return undefined;
  });
  for (const line of MOVE_COPY.slice(1)) steps.push(() => moveSay(db, 'Copy', line));
  steps.push(() => {
    // The instance answers during the copy: the page reads it before anything freezes.
    if (!m.seen.Copy || m.holdAt === 'Copy') return 'again';
    if (values.max_downtime != null && values.max_downtime < 9) {
      moveSay(db, 'Copy', moveLine('downtime', 'failed', `Estimated freeze of 9 min exceeds the ${values.max_downtime} min limit after five passes.`));
      moveEnd(db, 1, 'Copy');
      return undefined;
    }
    // The cutover freezes the instance: nothing answers until the new one runs.
    moveSay(db, 'Cutover', MOVE_CUTOVER[0]);
    m.frozen = true;
    m.missed = 0;
    db.goOffline();
    return undefined;
  });
  for (const line of MOVE_CUTOVER.slice(1, 3)) steps.push(() => moveSay(db, 'Cutover', line));
  if (m.mode === 'rollback') {
    steps.push(() => moveSay(db, 'Cutover', moveLine('new instance', 'failed', 'yulius.service did not report the old host’s build within 120 s (`journalctl -u yulius.service` says why)')));
    steps.push(() => moveSay(db, 'Cutover', moveLine('old instance', 'changed', 'thawed: it runs as before')));
    steps.push(() => moveSay(db, 'Cutover', moveLine('new host', 'manual', 'the copy in /var/lib/yulius there was started and is no longer a clean copy: remove it there before running the move again')));
    steps.push(() => {
      // The page asked in vain while it was frozen: now the old instance answers again.
      if (m.missed < 2 || m.holdAt === 'frozen') return 'again';
      moveEnd(db, 1, 'Cutover');
      m.frozen = false;
      db.goOnline();
      return undefined;
    });
    return steps;
  }
  for (const line of MOVE_CUTOVER.slice(3)) steps.push(() => moveSay(db, 'Cutover', line));
  for (const line of moveFinishLines(url)) steps.push(() => moveSay(db, 'Finish', line));
  steps.push(() => {
    if (m.missed < 2 || m.holdAt === 'frozen') return 'again';
    const lines = m.moving.lines;
    if (m.mode === 'redirect') {
      // The old instance stays frozen for good; its proxy redirects to the new URL.
      moveEnd(db, 0, 'done');
      m.redirects = true;
      return undefined;
    }
    // The name leads to the new host now: the new instance answers here, with the checklist
    // the move left it and nothing of the old host's helper.
    Object.assign(m, { run: null, request: null, moving: null, frozen: false, arrived: { id: MOVE_ID, target: values.target, from: ORIGIN, to: url, finished_at: new Date().toISOString(), lines } });
    db.goOnline();
    return undefined;
  });
  return steps;
}

function moveAbortSteps(db) {
  return [
    () => moveSay(db, 'Abort', moveLine('old instance', 'changed', 'yulius.service runs here again and is enabled')),
    () => moveSay(db, 'Abort', moveLine('one-time key', 'changed', 'removed from the new host’s authorized_keys')),
    () => { moveEnd(db, 0, 'aborted'); },
  ];
}

route('GET', MOVE_API, async ({ db }) => {
  superadminOnly(db);
  const view = migrationView(db);
  const m = db.migration;
  if (m.holdReads) await new Promise((resolve) => m.holds.push(resolve));
  return view;
});
route('POST', MOVE_API, ({ db, body }) => {
  superadminOnly(db);
  const m = db.migration;
  const action = body.action;
  if (!['plan', 'move', 'abort'].includes(action)) fail(422, 'invalid', 'no such action');
  if (action === 'abort' && body.max_downtime != null) fail(422, 'invalid', 'an abort names no freeze limit');
  const values = action === 'abort' ? { target: null, ssh_port: null, public_url: null, data_disks: [], max_downtime: null } : {
    target: String(body.target || '').trim(),
    ssh_port: body.ssh_port === undefined || body.ssh_port === null ? 22 : body.ssh_port,
    public_url: body.public_url ? String(body.public_url).trim().replace(/\/$/, '') : null,
    max_downtime: body.max_downtime ?? null,
    data_disks: (body.data_disks || []).map((d) => String(d).trim()).filter(Boolean),
  };
  if (action !== 'abort') {
    if (!values.target) fail(422, 'invalid', 'the new host is missing');
    if (!/^[A-Za-z0-9._:[\]-]+(@[A-Za-z0-9._:[\]-]+)?$/.test(values.target) || values.target.startsWith('-')) fail(422, 'invalid', 'the new host must be `root@host` or `host`');
    if (values.target.includes('@') && !values.target.startsWith('root@')) fail(422, 'invalid', 'the new host is reached as root: `root@host`');
    if (values.max_downtime != null && (!Number.isSafeInteger(values.max_downtime) || values.max_downtime < 1)) fail(422, 'invalid', 'the longest freeze must be at least one whole minute');
    if (!Number.isInteger(values.ssh_port) || values.ssh_port < 1 || values.ssh_port > 65535) fail(422, 'invalid', 'the SSH port must be 1 to 65535');
    if (values.public_url && !/^https:\/\/[A-Za-z0-9][A-Za-z0-9.-]*$/.test(values.public_url)) fail(422, 'invalid', 'the public URL must be `https://host`, with nothing after it');
    if (values.data_disks.length > 2) fail(422, 'invalid', 'data disks: one, or two for a mirror');
    if (!values.data_disks.every((d) => /^\/dev\/[A-Za-z0-9._/-]+$/.test(d) && !d.includes('..'))) fail(422, 'invalid', 'a data disk must be a device of the new host: `/dev/…`');
  }
  const host = values.target ? values.target.split('@').pop() : null;
  if (action === 'move' && body.confirm !== host) fail(422, 'invalid', 'type the new host’s name to confirm: root on this host will give this instance’s data to it');
  if (!m.helper) fail(409, 'conflict', 'the move helper is not enabled on this server (the operations guide has its units)');
  const can = migrationView(db).can;
  if (m.request && m.request.state === 'requested') fail(409, 'conflict', 'another request is waiting for the move helper');
  if (action === 'plan' && !can.plan) fail(409, 'conflict', 'a move is running: wait for its end, or abort it');
  if (action === 'move') {
    const same = m.run && m.run.target === values.target && m.run.ssh_port === values.ssh_port && m.run.public_url === values.public_url
      && (m.run.max_downtime ?? null) === values.max_downtime && JSON.stringify(m.run.data_disks) === JSON.stringify(values.data_disks);
    if (!can.move || !same) fail(409, 'conflict', 'show the plan for these values first: a move is the plan you saw');
  }
  if (action === 'abort' && !can.abort) fail(409, 'conflict', 'no move is recorded on this host: nothing to abort');
  m.serial += 1;
  const request = { id: `mock-${m.serial}-${action}`, action, state: 'requested', at: Date.now() };
  (m.asked = m.asked || []).push({ action, ...values, confirm: body.confirm === undefined ? null : body.confirm });
  if (action === 'abort' && m.run && m.run.state === 'running') {
    // The helper sees the abort, stops the command (before it froze anything it just ends),
    // then runs the abort.
    const stopped = m.run;
    m.request = request;
    later(() => {
      if (m.run === stopped && stopped.state === 'running') Object.assign(stopped, { state: 'ended', exit_code: null, ended_at: new Date().toISOString() });
      playMove(db, request, values, moveAbortSteps(db));
    }, m.stepMs / 2);
    return json(202, migrationView(db));
  }
  m.request = request;
  const steps = action === 'plan' ? movePlanSteps(db, values, null)
    : action === 'move' ? movePlanSteps(db, values, moveSteps(db, values))
      : moveAbortSteps(db);
  playMove(db, request, values, steps);
  return json(202, migrationView(db));
});
route('GET', '/api/admin/limits', ({ db }) => { superadminOnly(db); return limitsView(db); });
route('PUT', `/api/admin/limits/${ID}`, ({ db, body, p }) => {
  superadminOnly(db);
  const l = limitOf(p[0]);
  if (!body || body.value === undefined) fail(422, 'invalid', 'missing field `value`');
  // As the server reads it: a whole number or null, never a number in a string.
  const { value } = body;
  if (value !== null && !(Number.isSafeInteger(value) && value >= 0)) fail(422, 'invalid', 'value: expected a whole number or null');
  if (value !== null && !(value >= l.min && value <= l.max)) fail(422, 'invalid', `${l.label} must be between ${l.min} and ${l.max}${l.suffix ? ` ${l.suffix}` : ''}`);
  db.limits.settings[l.key] = { value, by: db.me.user.login, at: new Date().toISOString() };
  if (db.limits.failAfterSave) fail(500, 'internal', 'the audit entry could not be written');
  return limitsView(db);
});
route('DELETE', `/api/admin/limits/${ID}`, ({ db, p }) => { superadminOnly(db); delete db.limits.settings[limitOf(p[0]).key]; return limitsView(db); });
route('POST', '/api/admin/limits/adapt', ({ db }) => {
  superadminOnly(db);
  for (const l of limitsView(db).limits.filter((x) => x.stale)) db.limits.settings[l.key] = { value: null, by: db.me.user.login, at: new Date().toISOString() };
  return limitsView(db);
});
route('POST', '/api/admin/limits/keep', ({ db }) => { superadminOnly(db); db.limits.kept = true; return limitsView(db); });

function jevView(db) {
  const j = db.jev;
  const source = j.key ? 'settings' : j.config ? 'config' : null;
  return { configured: Boolean(source), source, set_at: j.key ? j.setAt : null, set_by: j.key ? j.setBy : null, config_present: j.config, config_error: null };
}
const superadminOnly = (db) => { if (!db.me.user.is_superadmin) fail(403, 'forbidden', 'superadmin only'); };
route('GET', '/api/admin/jev', ({ db }) => { superadminOnly(db); return jevView(db); });
route('PUT', '/api/admin/jev', ({ db, body }) => {
  superadminOnly(db);
  const key = String(body.key || '').trim();
  if (key.length < 8 || /\s/.test(key)) fail(422, 'invalid', 'the Jev key must be 8-4096 printable characters without spaces');
  Object.assign(db.jev, { key, setAt: new Date().toISOString(), setBy: db.me.user.login });
  return jevView(db);
});
route('DELETE', '/api/admin/jev', ({ db }) => { superadminOnly(db); db.jev.key = null; return jevView(db); });
route('POST', '/api/admin/jev/adopt', ({ db }) => {
  superadminOnly(db);
  if (!db.jev.config) fail(409, 'conflict', 'YULIUS_JEV_API_KEY_FILE holds no usable key');
  Object.assign(db.jev, { key: 'from-config', setAt: new Date().toISOString(), setBy: db.me.user.login });
  return jevView(db);
});
route('POST', '/api/admin/jev/test', ({ db }) => {
  superadminOnly(db);
  const key = db.jev.key || (db.jev.config ? 'from-config' : null);
  if (!key) return { ok: false, result: 'none', message: 'No Jev key is set.', latency_ms: null };
  if (key.includes('bad')) return { ok: false, result: 'refused', message: 'Jev refused this key. Check it and save it again.', latency_ms: 210 };
  return { ok: true, result: 'ok', message: 'Jev answered: the key works.', latency_ms: 240 };
});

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

// The instance Vidoc key (SPEC-195 VDK-002): the Jev key's routes, for Vidoc.
function vidocView(db) {
  const v = db.vidoc;
  const source = v.key ? 'settings' : v.config ? 'config' : null;
  return { configured: Boolean(source), source, set_at: v.key ? v.setAt : null, set_by: v.key ? v.setBy : null, config_present: v.config, config_error: null, enabled: !v.offAt, disabled_at: v.offAt, disabled_by: v.offBy };
}
route('GET', '/api/admin/vidoc', ({ db }) => { superadminOnly(db); return vidocView(db); });
route('PUT', '/api/admin/vidoc', ({ db, body }) => {
  superadminOnly(db);
  const key = String(body.key || '').trim();
  if (key.length < 8 || /\s/.test(key)) fail(422, 'invalid', 'the Vidoc key must be 8-4096 printable characters without spaces');
  Object.assign(db.vidoc, { key, setAt: new Date().toISOString(), setBy: db.me.user.login });
  return vidocView(db);
});
// The instance Vidoc switch (SPEC-356 VIO-001): off for every project, the key kept.
route('PUT', '/api/admin/vidoc/enabled', ({ db, body }) => {
  superadminOnly(db);
  if (typeof body.enabled !== 'boolean') fail(422, 'invalid', 'enabled must be true or false');
  if (db.vidoc.fail) fail(500, 'internal', 'the store is busy');
  if (body.enabled) Object.assign(db.vidoc, { offAt: null, offBy: null });
  else if (!db.vidoc.offAt) Object.assign(db.vidoc, { offAt: new Date().toISOString(), offBy: db.me.user.login });
  return vidocView(db);
});
route('DELETE', '/api/admin/vidoc', ({ db }) => { superadminOnly(db); db.vidoc.key = null; return vidocView(db); });
route('POST', '/api/admin/vidoc/adopt', ({ db }) => {
  superadminOnly(db);
  if (!db.vidoc.config) fail(409, 'conflict', 'YULIUS_VIDOC_API_KEY_FILE holds no usable key');
  Object.assign(db.vidoc, { key: 'from-config', setAt: new Date().toISOString(), setBy: db.me.user.login });
  return vidocView(db);
});
route('POST', '/api/admin/vidoc/test', ({ db }) => {
  superadminOnly(db);
  const key = db.vidoc.key || (db.vidoc.config ? 'from-config' : null);
  if (!key) return { ok: false, result: 'none', message: 'No Vidoc key is set.', latency_ms: null };
  if (key.includes('bad')) return { ok: false, result: 'refused', message: 'Vidoc refused this key. Check it and save it again.', latency_ms: 180 };
  return { ok: true, result: 'ok', message: 'Vidoc answered: the key works and vidoc-1 is available.', latency_ms: 160 };
});

// The pool's tokens over 7 rolling days (SPEC-110), priced as Opus 5.5 ($4 in, $20 out, $0.20
// cache read, $5 cache write per million).
const poolSpend = (k) => {
  const t = { input: Math.round(2.1e6 * k), output: Math.round(1.4e6 * k), cache_read: Math.round(310e6 * k), cache_write: Math.round(9e6 * k) };
  return { ...t, cost_usd: (t.input * 4 + t.output * 20 + t.cache_read * 0.2 + t.cache_write * 5) / 1e6 };
};
function poolTokens() {
  const perDay = [0.6, 0.9, 0.4, 1.1, 1.3, 0.8, 1.2].map(poolSpend);
  const sum = (key) => perDay.reduce((a, d) => a + d[key], 0);
  return {
    last_24h: perDay[6],
    last_7d: { input: sum('input'), output: sum('output'), cache_read: sum('cache_read'), cache_write: sum('cache_write'), cost_usd: sum('cost_usd') },
    per_day: perDay,
    unknown_usage_runs: 1,
    unpriced_runs: 0,
  };
}

// GET /api/capacity (`CapacityView`, ROT-013): the pool, burn rate and forecast. The mock's pool
// burns faster than it refills and tasks waited this week, so it recommends one more subscription.
route('GET', '/api/capacity', ({ db }) => {
  const admin = db.me.user.is_instance_admin || db.me.user.is_superadmin;
  const threshold = 98;
  const healthy = db.accounts.filter((a) => a.status === 'ok' || a.status === 'limited');
  const left = (key) => {
    const known = healthy.map((a) => a.usage && a.usage[key] && a.usage[key].used_percent).filter(Number.isFinite);
    return known.length ? known.reduce((sum, used) => sum + Math.max(0, threshold - used), 0) : null;
  };
  // `available` is for a task of the default model, Opus 5.5: its weekly window binds it too
  // (SPEC-464, SPEC-493). While no subscription can run Fable, a task set to it is placed with
  // its fallback, Opus 5.5 (SPEC-482): `fallback_model` says so.
  const runs = (own) => (a) => healthy.includes(a) && ['primary', 'secondary', own].every((key) => !(a.usage && a.usage[key] && a.usage[key].used_percent >= threshold));
  const fallback = !db.accounts.some(runs('weekly_fable')) && db.accounts.some(runs('weekly_opus'));
  const isAvailable = runs('weekly_opus');
  const paused = db.tasks.filter((t) => t.status === 'waiting_capacity');
  return {
    threshold,
    subscriptions: healthy.length,
    unknown_usage: healthy.filter((a) => !(a.usage && a.usage.secondary && Number.isFinite(a.usage.secondary.used_percent))).length,
    available: db.accounts.filter(isAvailable).length,
    weekly_left: left('secondary'),
    five_hour_left: left('primary'),
    burn_24h: 2.4,
    burn_7d: 1.9,
    burn_per_day: [1.2, 1.6, null, 1.9, 2.2, 2.0, 2.4],
    paused_hours_per_day: [0, 0, 1.5, 0, 2, 0.5, 2.5],
    runs_out_at: isoIn(1.6 * DAY),
    paused_hours_7d: 6.5,
    active_hours_7d: 118,
    needed: healthy.length + 1,
    add: 1,
    recommendation: 'Add about 1 subscription to stop pausing',
    paused_tasks: paused.length,
    resumes_at: null,
    fallback_model: fallback ? 'claude-opus-5-5' : null,
    accounts: db.accounts.map((a) => ({
      label: a.label, provider: a.provider || 'anthropic', status: a.status, usage: a.usage, available: isAvailable(a),
      ...(admin ? { id: a.id, in_use_by: a.in_use_by, ...(a.email ? { email: a.email } : {}) } : {}),
    })),
    tokens: poolTokens(),
    // The instance's sessions (SPEC-512 PRK-008): what the limit counts, and apart from it the
    // parked, idle (Done) and queued ones.
    sessions: {
      working: db.tasks.filter((t) => ['starting', 'running', 'switching', 'stopping'].includes(t.status) && t.activity !== 'done').length,
      limit: db.sessionLimit,
      idle: db.tasks.filter((t) => t.status === 'running' && t.activity === 'done').length,
      parked: db.tasks.filter((t) => t.status === 'parked').length,
      queued: db.tasks.filter((t) => t.status === 'queued').length,
      park_after_ms: 30 * MIN,
    },
  };
});

// ------------------------------------------------------------------ sessions (SES-001..005)

// Session documents: task sessions and Claude Code sessions people uploaded with `yulius onboard`,
// seeded on first use. Transcripts are normalized entries as the server returns them (redacted).
function sessionDocs(db) {
  if (db.sessionDocs) return db.sessionDocs;
  const text = (t) => ({ type: 'text', text: t, truncated: false });
  const call = (id, name, summary, input, diff = null) => ({ type: 'tool_call', id, name, summary, input: JSON.stringify(input, null, 2), diff });
  const result = (id, t, isError = false) => ({ type: 'tool_result', tool_use_id: id, text: t, is_error: isError, truncated: false });
  const entry = (line, role, blocks, extra = {}) => ({ line, role, at: extra.at || null, sidechain: Boolean(extra.sidechain), blocks });
  const checkout = [
    entry(0, 'user', [text('Add Stripe checkout to the cart page. Use the test keys from .env.')], { at: iso(3 * DAY) }),
    entry(1, 'assistant', [{ type: 'thinking', text: 'I should read the env file and the cart component first.', truncated: false }, text('I’ll look at the cart and the environment first.'), call('t1', 'Read', '/repo/.env', { file_path: '/repo/.env' })], { at: iso(3 * DAY - MIN) }),
    entry(2, 'user', [result('t1', '     1→STRIPE_SECRET_KEY=[REDACTED:env-value]\n     2→PORT=3000')]),
    entry(3, 'assistant', [text('Adding the checkout session endpoint with an idempotency key, so a double click never charges twice.'), call('t2', 'Edit', 'src/api/checkout.ts', { file_path: 'src/api/checkout.ts' }, { path: 'src/api/checkout.ts', hunks: [{ old: 'export async function checkout(cart) {\n  return null;\n}', new: 'export async function checkout(cart, key) {\n  return stripe.checkout.sessions.create(toSession(cart), { idempotencyKey: key });\n}' }] })]),
    entry(4, 'user', [result('t2', 'The file src/api/checkout.ts has been updated.')]),
    entry(5, 'assistant', [call('t3', 'Bash', 'npm test -- checkout', { command: 'npm test -- checkout', description: 'Run the checkout tests' })]),
    entry(6, 'user', [result('t3', 'PASS src/api/checkout.test.ts (4 tests)')]),
    entry(7, 'assistant', [text('Checkout works with Stripe test mode; the webhook verifies signatures before fulfilling orders.')], { at: iso(3 * DAY - 20 * MIN) }),
  ];
  const flaky = [
    entry(0, 'user', [text('Why is the e2e login test flaky on CI?')], { at: iso(5 * DAY) }),
    entry(1, 'assistant', [call('b1', 'Bash', 'npx playwright test login', { command: 'npx playwright test login' })]),
    entry(2, 'user', [result('b1', 'Error: Timed out 5000ms waiting for expect(locator).toBeVisible()\n  at e2e/login.spec.ts:15', true)]),
    entry(3, 'assistant', [call('g1', 'Grep', 'waitForTimeout in e2e', { pattern: 'waitForTimeout', path: 'e2e' })], { sidechain: true }),
    entry(4, 'user', [result('g1', 'e2e/login.spec.ts:14:  await page.waitForTimeout(500);\ne2e/signup.spec.ts:9:  await page.waitForTimeout(300);\ne2e/cart.spec.ts:21:  await page.waitForTimeout(250);\ne2e/admin.spec.ts:7:  await page.waitForTimeout(500);\ne2e/search.spec.ts:30:  await page.waitForTimeout(100);')]),
    entry(5, 'assistant', [call('e1', 'Edit', 'e2e/login.spec.ts', { file_path: 'e2e/login.spec.ts' }, { path: 'e2e/login.spec.ts', hunks: [{ old: '  await page.waitForTimeout(5000);', new: '  await expect(page.getByRole(\'heading\')).toBeVisible();' }] })]),
    entry(6, 'user', [result('e1', '<tool_use_error>String to replace not found in file.\nString:   await page.waitForTimeout(5000);</tool_use_error>', true)]),
    entry(7, 'assistant', [call('e2', 'Edit', 'e2e/cart.spec.ts', { file_path: 'e2e/cart.spec.ts' }, { path: 'e2e/cart.spec.ts', hunks: [{ old: '  await page.waitForTimeout(250);', new: '' }] })]),
    entry(8, 'user', [result('e2', 'The file e2e/cart.spec.ts has been updated.')]),
    entry(9, 'assistant', [call('w1', 'Write', 'e2e/wait.ts', { file_path: 'e2e/wait.ts' }, { path: 'e2e/wait.ts', hunks: [{ old: '', new: 'export async function signedIn(page) {\n  await page.waitForURL(/dashboard/);\n}' }] })]),
    entry(10, 'user', [result('w1', 'File created successfully at: e2e/wait.ts')]),
    entry(11, 'assistant', [text('The test sleeps 500 ms instead of waiting for the session cookie; on a slow runner the redirect is not done yet. Waiting for the dashboard heading fixes it.')]),
    // A write the server cut at its bound (#350): no line count is claimed.
    entry(12, 'assistant', [call('w2', 'Write', 'e2e/fixtures/users.json', { file_path: 'e2e/fixtures/users.json' }, { path: 'e2e/fixtures/users.json', hunks: [{ old: '', new: Array.from({ length: 400 }, (_, i) => `  { "id": ${i}, "email": "user${i}@example.test" },`).join('\n') }], truncated: true })]),
    entry(13, 'user', [result('w2', 'File created successfully at: e2e/fixtures/users.json')]),
    // 16 lines of 60 characters: it scrolls on a phone only (#363).
    entry(14, 'assistant', [call('b2', 'Bash', 'npx playwright test --list', { command: 'npx playwright test --list' })]),
    entry(15, 'user', [result('b2', Array.from({ length: 16 }, (_, i) => `[chromium] › e2e/login.spec.ts:${String(i + 1).padStart(2, '0')} › signs in with a link`.padEnd(60, '.')).join('\n'))]),
    // Hook context the server cut at its bound (#380).
    entry(16, 'user', [{ type: 'meta', text: ['Hook context: flaky test history', '', ...Array.from({ length: 400 }, (_, i) => `- run ${i + 1}: e2e/login.spec.ts timed out after 5000ms`)].join('\n').slice(0, 16384), truncated: true }]),
    // Review round 1 of SPEC-177: hunks, a result whose call is not on the page, a cut command
    // output and a command run twice are told apart.
    entry(17, 'assistant', [call('m1', 'MultiEdit', 'e2e/login.spec.ts', { file_path: 'e2e/login.spec.ts' }, { path: 'e2e/login.spec.ts', hunks: [1, 2].map((n) => ({ old: Array.from({ length: 30 }, (_, i) => `  await page.waitForTimeout(${n}${i});`).join('\n'), new: Array.from({ length: 30 }, (_, i) => `  await expect(page.getByRole('heading', { name: 'Step ${n}${i}' })).toBeVisible();`).join('\n') })) })]),
    entry(18, 'user', [result('m1', 'Applied 2 edits to e2e/login.spec.ts')]),
    entry(19, 'user', [result('gone1', Array.from({ length: 40 }, (_, i) => `e2e/report-${i}.json`).join('\n')), result('gone2', Array.from({ length: 40 }, (_, i) => `e2e/trace-${i}.zip`).join('\n'))]),
    entry(20, 'user', [{ type: 'meta', text: `<local-command-stdout>${Array.from({ length: 40 }, (_, i) => `Usage line ${i}`).join('\n')}`, truncated: true }]),
    entry(21, 'assistant', [call('b3', 'Bash', 'npx playwright test login', { command: 'npx playwright test login' })]),
    entry(22, 'user', [result('b3', Array.from({ length: 40 }, (_, i) => `  ✓ ${i + 1} [chromium] › e2e/login.spec.ts:${i + 1}`).join('\n'))]),
    // Long code blocks: one, then two in one message (review round 2).
    entry(23, 'assistant', [text(`Before:\n\`\`\`ts\n${Array.from({ length: 40 }, (_, i) => `await page.waitForTimeout(${i});`).join('\n')}\n\`\`\``)]),
    entry(24, 'assistant', [text(['After:', '```ts', ...Array.from({ length: 40 }, (_, i) => `await expect(page.getByText('${i}')).toBeVisible();`), '```', 'And the helper:', '```ts', ...Array.from({ length: 40 }, (_, i) => `export const step${i} = ${i};`), '```'].join('\n'))]),
    // A MultiEdit cut past its hunks names what it shows (review round 2).
    entry(25, 'assistant', [call('m2', 'MultiEdit', 'e2e/steps.ts', { file_path: 'e2e/steps.ts' }, { path: 'e2e/steps.ts', hunks: [{ old: 'a', new: 'b' }, { old: 'c', new: 'd' }], truncated: true })]),
    entry(26, 'user', [result('m2', 'Applied 21 edits to e2e/steps.ts')]),
  ];
  // Claude Code's wrappers as recorded (a slash command, its output, a `!` command, reminders).
  const meta = (t) => ({ type: 'meta', text: t });
  const webhook = [
    entry(0, 'user', [meta('Caveat: The messages below were generated by the user while running local commands. DO NOT respond to these messages or otherwise consider them in your response unless the user explicitly asks you to.')]),
    entry(1, 'user', [meta('<command-name>/goal</command-name>\n            <command-message>goal</command-message>\n            <command-args>Payment webhook ships on green CI</command-args>')], { at: iso(9 * HOUR + 2 * MIN) }),
    entry(2, 'user', [meta('<local-command-stdout>Goal set: Payment webhook ships on green CI</local-command-stdout>')]),
    entry(3, 'user', [meta('<system-reminder>\nThe date is 2026-10-13.\n</system-reminder>')]),
    entry(4, 'user', [text('Payment webhook: verify Stripe signatures and retry fulfilment with backoff.')], { at: iso(9 * HOUR) }),
    entry(5, 'assistant', [text('I’ll verify the signature with the webhook secret and queue fulfilment with three retries and exponential backoff.')]),
    entry(6, 'user', [meta('[Request interrupted by user]')]),
    entry(7, 'user', [meta('<bash-input>ls src/webhooks</bash-input>')]),
    entry(8, 'user', [meta('<bash-stdout>stripe.ts\nretry.ts</bash-stdout><bash-stderr></bash-stderr>')]),
    entry(9, 'system', [meta('<local-command-stderr>Error: Error during compaction: Conversation too long.</local-command-stderr>')]),
    entry(10, 'user', [meta('A session-scoped Stop hook is now active with condition: "Payment webhook ships on green CI".')]),
    entry(11, 'assistant', [call('w9', 'Write', 'src/webhooks/fixtures.ts', { file_path: 'src/webhooks/fixtures.ts' }, { path: 'src/webhooks/fixtures.ts', hunks: [{ old: '', new: Array.from({ length: 60 }, (_, i) => `export const event${i} = { id: 'evt_${i}', type: 'checkout.session.completed' };`).join('\n') }] })]),
    entry(12, 'user', [result('w9', 'File created successfully at: src/webhooks/fixtures.ts')]),
    // A skill's body, loaded as context (SPEC-090): the TUI does not print it.
    entry(13, 'user', [meta(['Base directory for this skill: /home/dev/.claude/skills/retry-policy', '', '# Retry policy — back-off for fulfilment', '─'.repeat(40), '', ...Array.from({ length: 36 }, (_, i) => `- Rule ${i + 1}: back off before attempt ${i + 2}.`)].join('\n'))]),
    // Claude Code woke the idle session when its background reviewer stopped (#913): no prompt.
    entry(14, 'user', [text('<task-notification>\n<task-id>a8f93b704fcd18284</task-id>\n<tool-use-id>toolu_01R2gWiaRe77</tool-use-id>\n<output-file>/tmp/claude-0/s/tasks/a8f93b704fcd18284.output</output-file>\n<status>completed</status>\n<summary>Agent "Review" finished</summary>\n<note>This agent stopped with background work of its own still running.</note>\n<result>The gate is still running, so I\'ll wait for it to finish.</result>\n<usage><subagent_tokens>79955</subagent_tokens><tool_uses>26</tool_uses><duration_ms>146878</duration_ms></usage>\n</task-notification>')], { at: iso(9 * HOUR - 17 * MIN) }),
    // A wake-up the server cut inside its result (review round 1 of SPEC-328).
    entry(15, 'user', [{ type: 'text', text: '<task-notification>\n<task-id>m1</task-id>\n<status>completed</status>\n<summary>Monitor "ci" stream ended</summary>\n<result>CI passed on the first', truncated: true }]),
  ];
  const task = (id, number) => db.tasks.find((t) => t.id === id && t.number === number);
  const docs = [];
  const add = (doc) => docs.push({ bytes: 4096, redactions: 0, git_branch: 'main', continued_in: null, ...doc });
  const t12 = task('tsk_studio_12', 12);
  const t4 = task('tsk_studio_4', 4);
  if (t12) add({ id: 'ses_task_12', sandbox_id: 'sb_studio', kind: 'task', task_id: t12.id, harness: t12.harness, session_id: 'b1f0-12', title: t12.title, author: t12.created_by, git_branch: t12.branch, started_at: iso(2 * HOUR), ended_at: iso(MIN), imported_at: null, transcript: checkout.slice(0, 4) });
  if (t4) add({ id: 'ses_task_4', sandbox_id: 'sb_studio', kind: 'task', task_id: t4.id, harness: t4.harness, session_id: 'b1f0-04', title: t4.title, author: t4.created_by, git_branch: t4.branch, started_at: iso(10 * HOUR), ended_at: iso(9 * HOUR), imported_at: null, transcript: webhook });
  add({ id: 'ses_imp_checkout', sandbox_id: 'sb_studio', kind: 'imported', task_id: null, session_id: '5d2c-checkout', title: 'Add Stripe checkout to the cart page', author: { login: 'mkarp' }, started_at: iso(3 * DAY), ended_at: iso(3 * DAY - 20 * MIN), imported_at: iso(2 * DAY), redactions: 3, bytes: 182000, transcript: checkout });
  add({ id: 'ses_imp_flaky', sandbox_id: 'sb_studio', kind: 'imported', task_id: null, session_id: '7a1e-flaky', title: 'Why is the e2e login test flaky on CI?', author: { login: 'anna-q' }, git_branch: 'fix/e2e', started_at: iso(5 * DAY), ended_at: iso(5 * DAY - 30 * MIN), imported_at: iso(4 * DAY), bytes: 64000, transcript: flaky });
  db.sessionDocs = docs;
  return docs;
}

function sessionView(db, doc) {
  const sandbox = sandboxOf(db, doc.sandbox_id);
  const write = (RANK[sandbox.access] || 0) >= RANK.write;
  const admin = sandbox.access === 'admin';
  const taskRef = (id) => {
    const t = id ? db.tasks.find((x) => x.id === id) : null;
    return t ? { id: t.id, number: t.number, title: t.title, status: t.status } : null;
  };
  const imported = doc.kind === 'imported';
  return {
    id: doc.id, sandbox_id: doc.sandbox_id, kind: doc.kind, title: doc.kind === 'task' && taskRef(doc.task_id) ? taskRef(doc.task_id).title : doc.title,
    harness: doc.harness || 'claude', session_id: doc.session_id, author: doc.author, task: taskRef(doc.task_id), continued_in: taskRef(doc.continued_in),
    git_branch: doc.git_branch, started_at: doc.started_at, ended_at: doc.ended_at, imported_at: doc.imported_at, bytes: doc.bytes, redactions: doc.redactions,
    can_continue: imported && write, can_delete: imported && (admin || (write && doc.author && doc.author.login === db.me.user.login)), hits: [],
  };
}

function sessionDocOf(db, id) {
  const doc = sessionDocs(db).find((d) => d.id === id);
  if (!doc || !db.sandboxes.some((s) => s.id === doc.sandbox_id)) fail(404, 'not_found', 'No such session');
  return doc;
}

/** The searchable text of an entry, like the server's index passage. */
function entryText(entry) {
  return entry.blocks.map((b) => [b.text, b.name && `${b.name} ${b.summary}`, b.diff && b.diff.hunks.map((x) => x.new).join('\n')].filter(Boolean).join('\n')).join('\n');
}

function snippetOf(text, words) {
  const lower = text.toLowerCase();
  const at = Math.max(0, Math.min(...words.map((w) => { const i = lower.indexOf(w); return i < 0 ? Infinity : i; })) - 40);
  const window = text.slice(at, at + 160);
  const parts = [];
  let rest = window;
  while (rest) {
    const lowerRest = rest.toLowerCase();
    let best = null;
    for (const w of words) { const i = lowerRest.indexOf(w); if (i >= 0 && (best === null || i < best[0])) best = [i, w.length]; }
    if (!best) { parts.push({ text: rest, hit: false }); break; }
    if (best[0] > 0) parts.push({ text: rest.slice(0, best[0]), hit: false });
    parts.push({ text: rest.slice(best[0], best[0] + best[1]), hit: true });
    rest = rest.slice(best[0] + best[1]);
  }
  return [...(at > 0 ? [{ text: '…', hit: false }] : []), ...parts];
}

route('GET', `/api/sandboxes/${ID}/sessions`, ({ db, p, query }) => {
  sandboxOf(db, p[0]);
  const kind = query.get('kind') || '';
  if (kind && !['all', 'task', 'imported'].includes(kind)) fail(422, 'invalid', 'kind must be all, task or imported');
  const author = (query.get('author') || '').toLowerCase();
  const q = (query.get('q') || '').trim();
  const words = q.toLowerCase().split(/\s+/).filter(Boolean);
  const docs = sessionDocs(db).filter((d) => d.sandbox_id === p[0]);
  const authors = [...new Set(docs.map((d) => d.author && d.author.login).filter(Boolean))].sort();
  let views = docs
    .filter((d) => (!kind || kind === 'all' || d.kind === kind) && (!author || (d.author && d.author.login.toLowerCase() === author)))
    .sort((a, b) => Date.parse(b.ended_at || 0) - Date.parse(a.ended_at || 0))
    .map((d) => ({ doc: d, view: sessionView(db, d) }));
  if (words.length) {
    views = views.map(({ doc, view }) => {
      const hits = doc.transcript
        .map((e) => ({ e, text: entryText(e) }))
        .filter(({ text }) => words.every((w) => text.toLowerCase().includes(w)))
        .slice(0, 3)
        .map(({ e, text }) => ({ line: e.line, role: e.role === 'user' && e.blocks.every((b) => b.type === 'tool_result') ? 'tool' : e.role, snippet: snippetOf(text, words) }));
      return { doc, view: { ...view, hits } };
    }).filter(({ view }) => view.hits.length);
  }
  return { sessions: views.map(({ view }) => view), authors, total: views.length, query: q || null };
});
route('GET', `/api/sessions/${ID}`, ({ db, p }) => sessionView(db, sessionDocOf(db, p[0])));
route('GET', `/api/sessions/${ID}/transcript`, ({ db, p, query }) => {
  const doc = sessionDocOf(db, p[0]);
  const from = Number(query.get('from') || 0);
  const limit = Math.min(500, Math.max(1, Number(query.get('limit') || 200)));
  const entries = doc.transcript.filter((e) => e.line >= from).slice(0, limit);
  const last = entries.length ? entries[entries.length - 1].line : from;
  const more = doc.transcript.some((e) => e.line > last) && entries.length === limit;
  return { session: sessionView(db, doc), entries, next: more ? last + 1 : null, skipped_lines: 0 };
});
// A task's live session for the people watching it (SPEC-179 WAT-001): its session document's
// entries, grown by `appendTranscript` as the session writes. The size is the entries' JSON.
route('GET', `/api/tasks/${ID}/transcript`, ({ db, p, query }) => {
  const task = taskOf(db, p[0]);
  db.transcriptReads = (db.transcriptReads || 0) + 1;
  (db.transcriptQueries = db.transcriptQueries || []).push(query.toString());
  // Tests make the next reads fail as a server restarting would (`failTranscriptReads = 1`).
  if (db.failTranscriptReads > 0) {
    db.failTranscriptReads -= 1;
    fail(502, 'unavailable', 'The server is restarting.');
  }
  const doc = sessionDocs(db).find((d) => d.kind === 'task' && d.task_id === task.id);
  if (!doc) return { session_id: null, doc_id: null, entries: [], next: null, end: 0, bytes: 0, earlier: false, skipped_lines: 0 };
  const lines = doc.transcript;
  const end = lines.length ? lines[lines.length - 1].line + 1 : 0;
  const bytes = JSON.stringify(lines).length;
  const from = query.has('from') ? Number(query.get('from')) : null;
  const limit = Math.min(500, Math.max(1, Number(query.get('limit') || 200)));
  const base = { session_id: doc.session_id, doc_id: null, next: null, bytes, earlier: false, skipped_lines: 0 };
  if (from !== null && Number(query.get('seen')) === bytes && query.get('session') === doc.session_id) return { ...base, entries: [], end: from };
  if (from === null) return { ...base, doc_id: doc.id, entries: lines.slice(-limit), end, earlier: lines.length > limit };
  const entries = lines.filter((e) => e.line >= from).slice(0, limit);
  const more = entries.length === limit && lines.some((e) => e.line > entries[entries.length - 1].line);
  return { ...base, entries, next: more ? entries[entries.length - 1].line + 1 : null, end: more ? entries[entries.length - 1].line + 1 : end };
});
route('POST', `/api/sessions/${ID}/continue`, ({ db, p }) => {
  const doc = sessionDocOf(db, p[0]);
  const sandbox = sandboxOf(db, doc.sandbox_id);
  need(sandbox, 'write');
  if (doc.kind !== 'imported') fail(422, 'invalid', 'a task’s session is continued from its task');
  if (sandbox.onboarding === 'pending' || sandbox.onboarding === 'preparing') fail(409, 'conflict', 'this project is being prepared; tasks can start once the preparation task has made it ready (or an admin skips it)');
  const existing = doc.continued_in ? db.tasks.find((t) => t.id === doc.continued_in) : null;
  if (existing) return summary(existing);
  needClaude(db);
  const number = Math.max(0, ...db.tasks.filter((t) => t.sandbox_id === sandbox.id).map((t) => t.number)) + 1;
  const id = `tsk_${sandbox.id.slice(3)}_${number}`;
  const task = {
    id, sandbox_id: sandbox.id, number, title: doc.title, harness: 'claude', status: 'starting', activity: null,
    branch: `feat/${doc.title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 40)}`,
    origin: 'import', created_by: { login: db.me.user.login }, created_at: new Date().toISOString(), updated_at: new Date().toISOString(),
    archived: false, account_label: null, stepsList: [], model: 'claude-opus-4', effort: 'default', prompt: doc.title, delivery: null,
  };
  db.tasks.push(task);
  doc.continued_in = id;
  recount(db);
  later(() => touch(db, task, { status: 'running', activity: 'working', account_label: 'Claude #1' }), 900);
  return summary(task);
});
route('DELETE', `/api/sessions/${ID}`, ({ db, p }) => {
  const doc = sessionDocOf(db, p[0]);
  if (doc.kind !== 'imported') fail(422, 'invalid', 'a task’s session is deleted with its task');
  if (!sessionView(db, doc).can_delete) fail(403, 'forbidden', 'only the person who uploaded a session or an admin can delete it');
  db.sessionDocs = db.sessionDocs.filter((d) => d.id !== doc.id);
  return json(204);
});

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

// ------------------------------------------------------------------ fake WebSocket

class MockSocket {
  constructor(path) {
    this.path = path;
    this.readyState = 0;
    this.binaryType = 'blob';
    this.onopen = null;
    this.onmessage = null;
    this.onclose = null;
    this.onerror = null;
    this.server = null;
    setTimeout(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      if (this.onopen) this.onopen({});
      if (this.server && this.server.open) this.server.open(this);
    }, 40);
  }

  send(data) {
    if (this.readyState !== 1) throw new Error('WebSocket is not open');
    setTimeout(() => { if (this.readyState === 1 && this.server && this.server.receive) this.server.receive(this, data); }, 0);
  }

  close(code = 1000, reason = '') {
    if (this.readyState === 3) return;
    this.readyState = 3;
    if (this.server && this.server.closed) this.server.closed(this);
    setTimeout(() => { if (this.onclose) this.onclose({ code, reason, wasClean: true }); }, 0);
  }

  /** Server → client message (string or ArrayBuffer). */
  push(data) {
    if (this.readyState !== 1) return;
    setTimeout(() => { if (this.readyState === 1 && this.onmessage) this.onmessage({ data }); }, 0);
  }

  /** Server-initiated close. */
  serverClose(code = 1000, reason = '') {
    if (this.readyState === 3) return;
    this.readyState = 3;
    if (this.server && this.server.closed) this.server.closed(this);
    setTimeout(() => { if (this.onclose) this.onclose({ code, reason, wasClean: code === 1000 }); }, 10);
  }
}

function terminalFrame(kind, seq, text) {
  const payload = typeof text === 'string' ? enc.encode(text) : text;
  const buffer = new ArrayBuffer(9 + payload.length);
  const view = new DataView(buffer);
  view.setUint8(0, kind);
  view.setBigUint64(1, BigInt(seq), false);
  new Uint8Array(buffer, 9).set(payload);
  return buffer;
}

// ANSI helpers
const E = '\x1b[';
const c = (n, s) => `${E}38;5;${n}m${s}${E}0m`;
const bold = (s) => `${E}1m${s}${E}0m`;
const dim = (s) => `${E}2m${s}${E}0m`;

const SCRIPT_CLAUDE = [
  `${c(255, '⏺')} I'll continue with the checkout handlers. Reading the current state first.`,
  `${c(255, '⏺')} ${bold('Read')}(src/api/checkout.rs)`,
  `  ${dim('⎿  Read 142 lines')}`,
  `${c(255, '⏺')} ${bold('Search')}(pattern: "fn cart_total", path: "src/")`,
  `  ${dim('⎿  Found 2 files')}`,
  `${c(255, '⏺')} ${bold('Update')}(src/api/checkout.rs)`,
  `  ${dim('⎿  Updated src/api/checkout.rs with 18 additions and 4 removals')}`,
  `     ${c(242, '41')} ${c(114, '+    let tax = rules.tax_for(&cart.region)?;')}`,
  `     ${c(242, '42')} ${c(114, '+    let total = cart.subtotal() + tax - discount;')}`,
  `     ${c(242, '43')} ${c(203, '-    let total = cart.subtotal();')}`,
  `${c(255, '⏺')} ${bold('yulius')} - steps_update (MCP)(step: "Implement checkout API", status: "in_progress", note: "tax rules wired")`,
  `  ${dim('⎿  Step 3/7 updated')}`,
  `${c(255, '⏺')} ${bold('Bash')}(cargo test -p checkout)`,
  `  ${dim('⎿  running 14 tests')}`,
  `     ${c(114, 'test cart::totals_include_tax ... ok')}`,
  `     ${c(114, 'test cart::discount_never_negative ... ok')}`,
  `     ${c(114, 'test result: ok. 14 passed; 0 failed')}`,
  `${c(255, '⏺')} The API is running at ${c(39, 'http://localhost:20003/api/cart')} — I opened it in the sandbox browser.`,
  `${c(255, '⏺')} ${bold('yulius')} - scope_claim (MCP)(pattern: "src/api/**")`,
  `  ${dim('⎿  Claimed src/api/**; no overlap with other tasks')}`,
  `${c(173, '✻')} ${c(173, 'Pondering…')} ${dim('(esc to interrupt)')}`,
  `${c(255, '⏺')} Done with this step. Anything else before I write the UI wiring?`,
];

// A collapsed tool group as Claude Code's full-screen transcript shows it: a click on it expands
// the calls it groups, another click collapses them (task #25).
const GROUP_CLOSED = `${c(255, '⏺')} Searched for 2 patterns, read 1 file ${dim('(click to expand)')}`;
const GROUP_OPEN = `${c(255, '⏺')} Searched for 2 patterns, read 1 file`;
const GROUP_CALLS = [
  `  ${dim('⎿')}  ${bold('Search')}(pattern: "checkout", path: "src/")`,
  `  ${dim('⎿')}  ${bold('Search')}(pattern: "loyalty_points", path: "src/")`,
  `  ${dim('⎿')}  ${bold('Read')}(src/api/tax.rs)`,
];

// A URL longer than a row (?wrapurl=1, SPEC-339): three rows of a 140-column terminal, eleven of
// a 40-column one.
const WRAPPED_LEAD = 'Sign in at ';
const WRAPPED_URL = 'https://example.com/admin/connectors?tab=all&page=2&sort=name&filter=active&view=compact'
  + '&columns=name,owner,status,updated&return=%2Fadmin%2Fconnectors%2Fsettings%2Fsecurity%2Fsigning-keys'
  + '&hint=rotate-the-signing-key-before-the-next-deploy&after=%2Fadmin%2Fdeploys%2Fproduction%2Fchecklist'
  + '&note=the-old-key-stays-valid-for-twenty-four-hours-after-the-rotation&state=done';

/** Persistent fake PTY for one task: a scroll region above a native-looking footer. */
class TermSession {
  constructor(db, task) {
    this.db = db;
    this.task = task;
    this.seq = 0;
    this.lines = [];
    // Lines scrolled up from the bottom (the full-screen TUI scrolls its own transcript).
    this.scroll = 0;
    this.input = '';
    this.viewers = new Set();
    this.cols = 120;
    this.rows = 36;
    this.parkedScreen = null;
    // ?othercols=N[&otherrows=M]: another, active viewer sets the size (N×M) until this one types
    // or clicks into the terminal, as on the server (F 2026-10-10); this viewer's own size is kept
    // for then.
    const params = new URLSearchParams(location.search);
    const otherCols = Number(params.get('othercols'));
    const otherRows = Number(params.get('otherrows'));
    this.otherController = Number.isFinite(otherCols) && otherCols >= 20;
    if (this.otherController) {
      this.cols = Math.min(400, otherCols);
      if (Number.isFinite(otherRows) && otherRows >= 8) this.rows = Math.min(200, otherRows);
    }
    this.viewerSize = null;
    // ?classic=1: a run started before Claude Code was made to draw full screen (SPEC-310), still on
    // its classic renderer after the updates that froze and thawed it: the main screen without
    // mouse reporting, and a viewer gets only the visible screen (SPEC-326).
    this.classic = params.get('classic') === '1';
    // ?wrapurl=1: a URL longer than a row, cut as Claude Code cuts it (SPEC-339, #940).
    this.wrapUrl = params.get('wrapurl') === '1';
    // ?still=1: the agent prints no more of its script after the first screen, so a test that reads
    // or points at its lines finds them where they were drawn however slowly it runs (SPEC-412).
    this.still = params.get('still') === '1';
    // ?blank=1: a task that has not started has no session yet, so its screen is blank as on the
    // server, and the view says over it what the task waits for (SPEC-689 QWT-004).
    this.blank = params.get('blank') === '1';
    this.script = SCRIPT_CLAUDE;
    this.scriptIndex = 0;
    this.timer = null;
    this.exited = !LIVE.has(task.status);
    this.writeHeader();
  }

  sandbox() {
    return this.db.sandboxes.find((s) => s.id === this.task.sandbox_id) || { slug: 'x', access: 'read' };
  }

  writeHeader() {
    const cwd = `/srv/yulius/sandboxes/${this.sandbox().slug}/worktrees/${this.task.number}`;
    {
      const w = 54;
      const row = (s, visible) => `${c(173, '│')} ${s}${' '.repeat(Math.max(0, w - 3 - visible))}${c(173, '│')}`;
      this.lines.push(
        c(173, `╭${'─'.repeat(w - 2)}╮`),
        row(`${c(173, '✻')} Welcome to ${bold('Claude Code')}!`, 26),
        row('', 0),
        row(dim('/help for help, /status for your current setup'), 46),
        row('', 0),
        row(dim(`cwd: ${cwd}`), 5 + cwd.length),
        c(173, `╰${'─'.repeat(w - 2)}╯`),
        '',
      );
    }
    // A multi-line prompt shows as lines (a bare \n would only move the cursor down).
    this.lines.push(...`${c(245, '>')} ${this.task.prompt || this.task.title}`.split('\n'), '');
    if (this.task.number === 10 && this.task.sandbox_id === 'sb_studio') {
      this.lines.push(
        `${c(255, '⏺')} The deploy needs an AWS console session. I can't sign in for you.`,
        `${c(255, '⏺')} ${bold('yulius')} - browser_request_user_action (MCP)(tab: "tab-aws", reason: "Sign in to AWS")`,
        `  ${dim('⎿  Tab highlighted for the user')}`,
        `${c(214, '!')} Please sign in to AWS in the sandbox browser: ${c(39, `${ORIGIN}/s/studio/browser?tab=tab-aws`)}`,
        `  Docs for the deploy role: ${c(39, 'https://docs.aws.amazon.com/IAM/latest/UserGuide/id_roles.html')}`,
      );
    } else {
      this.lines.push(GROUP_CLOSED);
      for (const line of this.script.slice(0, 6)) this.lines.push(line);
      this.scriptIndex = 6;
      if (this.wrapUrl) {
        // Claude Code lays out its rows itself: a URL longer than a row is cut at the right edge and
        // continued on the next rows at the text's indent, after cursor moves, not soft wraps
        // (SPEC-339). Cut when drawn, for the session's width; twelve rows, enough down to 36
        // columns (unused ones blank).
        const cut = (cols) => {
          const first = Math.max(1, cols - 2 - WRAPPED_LEAD.length);
          const rest = Math.max(1, cols - 2);
          const rows = [`${c(255, '⏺')} ${WRAPPED_LEAD}${c(39, WRAPPED_URL.slice(0, first))}`];
          for (let at = first; at < WRAPPED_URL.length; at += rest) rows.push(`  ${c(39, WRAPPED_URL.slice(at, at + rest))}`);
          return rows;
        };
        for (let i = 0; i < 12; i += 1) this.lines.push((cols) => cut(cols)[i] || '');
      }
      // File references in every form the terminal links to the editor (F 2026-10-10) — a bare
      // path, `path:line:col` in backticks, a name in parentheses, an absolute path with #L, an OSC 8
      // file:// hyperlink — and some it must not: a missing file, a path above the worktree, .git,
      // a URL (a web link) and an OSC 8 link outside the worktree.
      const osc8 = (uri, label) => `\x1b]8;;${uri}\x1b\\${label}\x1b]8;;\x1b\\`;
      this.lines.push(
        `${c(255, '⏺')} Spec: docs/specs/2026-10-10-improve-the-code.md`,
        `  ${dim('⎿')}  See \`src/api/checkout.rs:2:5\`, (AGENTS.md), ${cwd}/README.md#L3 and ${osc8(`file://${cwd}/src/api/checkout.rs#L1`, 'the checkout source')}`,
        `  ${dim('⎿')}  ${dim('Not links:')} docs/missing.md, ../outside.md, .git/config, https://example.com/docs/guide.md, ${osc8('file:///etc/hosts', 'hosts')}`,
      );
    }
    if (this.exited) this.lines.push('', dim(`Session ended (${this.task.status}).`));
  }

  // The bottom of Claude Code as it really looks: the input between two rules, then the status line
  // (the repository and the task's branch, as Yulius would configure it) and the mode line —
  // contained runs use --dangerously-skip-permissions, so "bypass permissions on" — with the
  // background shells and agents when there are any.
  footer() {
    const sep = dim('─'.repeat(Math.max(10, this.cols - 1)));
    const prompt = `${bold('❯')} ${this.input}`;
    const sandbox = this.sandbox();
    const repo = (sandbox.repo && sandbox.repo.name) || sandbox.slug;
    const branch = this.task.branch || sandbox.default_branch || 'main';
    const status = ` ${c(114, '→')} ${c(80, repo)} ${c(75, 'git:(')}${c(203, branch)}${c(75, ')')}`;
    const contained = !(this.db.me.instance && this.db.me.instance.contained === false);
    const extras = [];
    if (!this.exited && this.task.number % 2 === 0) extras.push(c(80, '1 shell'));
    const mode = contained
      ? ` ${c(204, '⏵⏵ bypass permissions on')}${extras.length ? '' : dim(' (shift+tab to cycle)')}`
      : ` ${dim('? for shortcuts')}`;
    return { sep, prompt, status, mode: `${mode}${extras.map((x) => ` ${dim('·')} ${x}`).join('')}` };
  }

  regionBottom() {
    return Math.max(3, this.rows - 5);
  }

  /** A transcript line as drawn: a line may be a function of the width (?wrapurl=1). */
  drawn(line) {
    return typeof line === 'function' ? line(this.cols) : line;
  }

  snapshot() {
    if (this.parkedScreen) return this.parkedScreen.text;
    if (this.blank && !hasStarted(this.task)) return `${E}2J${E}H`;
    const bottom = this.regionBottom();
    const end = this.lines.length - this.scroll;
    const visible = this.lines.slice(Math.max(0, end - bottom), end).map((line) => this.drawn(line));
    while (visible.length < bottom) visible.unshift(''); // bottom-align like a scrolled TUI
    const f = this.footer();
    // Like Claude Code 2.1.292: full screen (alternate buffer) with mouse reporting, so the wheel
    // scrolls the transcript inside the app (#34). An old run (`?classic=1`, every session of the
    // page) draws the main screen without mouse reporting.
    let out = this.classic ? `${E}?1049l${E}?1000l${E}?1006l${E}?25l${E}2J${E}r${E}H` : `${E}?1049h${E}?1000h${E}?1006h${E}?25l${E}2J${E}r${E}H`;
    out += visible.join('\r\n');
    out += `${E}1;${bottom}r`;
    out += `${E}${bottom + 1};1H${f.sep}${E}${bottom + 2};1H${E}2K${f.prompt}${E}${bottom + 3};1H${f.sep}${E}${bottom + 4};1H${E}2K${f.status}${E}${bottom + 5};1H${E}2K${f.mode}`;
    out += `${E}${bottom + 2};${3 + this.input.length}H${E}?25h`;
    return out;
  }

  broadcast(text) {
    this.seq += 1;
    const frame = terminalFrame(1, this.seq, text);
    for (const ws of this.viewers) ws.push(frame);
  }

  sendSnapshot(ws) {
    ws.push(terminalFrame(2, this.seq, this.snapshot()));
  }

  appendLine(line) {
    this.lines.push(line);
    if (this.lines.length > 400) this.lines.splice(0, this.lines.length - 400);
    if (this.scroll) {
      // New output while scrolled up: back to the bottom, as the real TUI does.
      this.scroll = 0;
      this.broadcast(this.snapshot());
      return;
    }
    const bottom = this.regionBottom();
    this.broadcast(`${E}?25l${E}1;${bottom}r${E}${bottom};1H\r\n${E}2K${line}${E}${bottom + 2};${3 + this.input.length}H${E}?25h`);
  }

  redrawPrompt() {
    const bottom = this.regionBottom();
    this.broadcast(`${E}${bottom + 2};1H${E}2K${this.footer().prompt}`);
  }

  canWrite() {
    return (RANK[this.sandbox().access] || 0) >= RANK.write
      && (LIVE.has(this.task.status) || this.task.status === 'parked')
      && ownerOf(this.task).login === this.db.me.user.login;
  }

  // Like the server: a viewer with write access controls the size unless another one does.
  state(_ws) {
    const write = this.canWrite();
    const { cols, rows } = this.parkedScreen || this;
    return JSON.stringify({ type: 'state', attempt_seq: this.parkedScreen ? null : 1, parked_screen: Boolean(this.parkedScreen), harness: this.task.harness, cols, rows, can_write: write, controller: write && !this.otherController, status: this.task.status });
  }

  sendStates() {
    for (const ws of this.viewers) ws.push(this.state(ws));
  }

  open() {}

  receive(ws, data) {
    let msg;
    try { msg = JSON.parse(data); } catch { return; }
    if (msg.type === 'hello') {
      // A test can hold a task terminal's first screen (`window.__yuliusHoldTerminal = promise`,
      // set by an init script) to act in the view before the terminal shows; once released, this
      // session stays open for good (`released` is per session).
      const hold = window.__yuliusHoldTerminal;
      if (hold && !this.released) { hold.then(() => { this.released = true; this.receive(ws, data); }); return; }
      this.viewers.add(ws);
      if (this.canWrite() && msg.cols && msg.rows) this.viewerSize = [msg.cols, msg.rows];
      if (this.canWrite() && !this.otherController && msg.cols && msg.rows) { this.cols = Math.max(20, Math.min(400, msg.cols)); this.rows = Math.max(8, Math.min(200, msg.rows)); }
      ws.push(this.state(ws));
      this.sendSnapshot(ws);
      this.ensureTicking();
    } else if (msg.type === 'resize') {
      if (!this.canWrite()) return;
      this.viewerSize = [msg.cols, msg.rows];
      if (!this.otherController) this.applySize(msg.cols, msg.rows);
    } else if (msg.type === 'take_control') {
      this.takeControl();
    } else if (msg.type === 'input') {
      if (!this.canWrite()) { ws.push(JSON.stringify({ type: 'error', code: 'forbidden', message: 'Input requires write access to the repository.' })); return; }
      if (this.otherController && !msg.scroll) this.takeControl(); // the typist controls
      this.onInput(String(msg.data || ''));
    }
    // `active` / `idle`: the other mock viewer is always active, so presence alone moves nothing.
  }

  closed(ws) {
    this.viewers.delete(ws);
    if (this.viewers.size === 0) this.stopTicking();
  }

  /** The PTY takes a new size: every viewer gets the state and a redraw. */
  applySize(cols, rows) {
    const c2 = Math.max(20, Math.min(400, cols));
    const r2 = Math.max(8, Math.min(200, rows));
    if (c2 === this.cols && r2 === this.rows) { this.sendStates(); return; }
    this.cols = c2;
    this.rows = r2;
    this.seq += 1;
    for (const viewer of this.viewers) { viewer.push(this.state(viewer)); viewer.push(terminalFrame(2, this.seq, this.snapshot())); }
  }

  /** This viewer takes the size from the other one: the PTY takes its window's size at once. */
  takeControl() {
    if (!this.otherController) return;
    this.otherController = false;
    if (this.viewerSize) this.applySize(this.viewerSize[0], this.viewerSize[1]);
    else this.sendStates();
  }

  /** A wheel report (SGR button 64 up, 65 down) scrolls the transcript by a line, as Claude Code does (SPEC-280). */
  wheel(button) {
    const most = Math.max(0, this.lines.length - this.regionBottom());
    const next = Math.min(most, Math.max(0, this.scroll + (button === 64 ? 1 : button === 65 ? -1 : 0)));
    if (next === this.scroll) return;
    this.scroll = next;
    this.broadcast(this.snapshot());
  }

  /** A primary click at 1-based `row` toggles the collapsed tool group drawn there, if any. */
  click(row) {
    const bottom = this.regionBottom();
    if (row < 1 || row > bottom) return;
    const index = this.lines.length - this.scroll - bottom + row - 1;
    const line = this.lines[index];
    if (line === GROUP_CLOSED) {
      this.lines.splice(index, 1, GROUP_OPEN, ...GROUP_CALLS);
    } else if (line === GROUP_OPEN) {
      this.lines.splice(index, 1 + GROUP_CALLS.length, GROUP_CLOSED);
    } else {
      return;
    }
    this.broadcast(this.snapshot());
  }

  /**
   * A primary release at another column of the press's row ends a drag: like Claude Code 2.1.292,
   * the program copies the text it selected with OSC 52 (task #149).
   */
  release(col, row) {
    const press = this.pressed;
    this.pressed = null;
    const bottom = this.regionBottom();
    if (!press || press[1] !== row || press[0] === col || row < 1 || row > bottom) return;
    const line = this.drawn(this.lines[this.lines.length - this.scroll - bottom + row - 1]);
    if (!line) return;
    const text = line.replace(/\x1b\[[0-9;]*m/g, '').slice(Math.min(press[0], col) - 1, Math.max(press[0], col)).trim();
    const bytes = new TextEncoder().encode(text);
    this.broadcast(`\x1b]52;c;${btoa(String.fromCharCode(...bytes))}\x07`);
  }

  onInput(data) {
    // Mouse reports (the viewer's wheel and clicks) are not typed text: a wheel turn scrolls, a
    // primary press clicks, its release after a drag copies the dragged text.
    const typed = data.replace(/\x1b\[<(\d+);(\d+);(\d+)([Mm])/g, (_, button, col, row, kind) => {
      if (Number(button) !== 0) this.wheel(Number(button));
      else if (kind === 'M') { this.pressed = [Number(col), Number(row)]; this.click(Number(row)); }
      else this.release(Number(col), Number(row));
      return '';
    });
    for (const ch of typed.replace(/\x1b\[[AB]/g, '')) {
      if (ch === '\r' || ch === '\n') this.submit();
      else if (ch === '\x7f' || ch === '\b') { this.input = this.input.slice(0, -1); this.redrawPrompt(); }
      else if (ch === '\x03') { this.input = ''; this.redrawPrompt(); this.appendLine(dim('Interrupted by user')); }
      else if (ch === '\x1b') { this.appendLine(dim('(esc) interrupted')); }
      else if (ch === '\t') { /* no completion in the mock */ }
      else if (ch >= ' ' && this.input.length < 200) { this.input += ch; this.broadcast(ch); }
    }
  }

  submit() {
    const text = this.input.trim();
    this.input = '';
    this.redrawPrompt();
    if (!text) return;
    this.appendLine(`${c(245, '>')} ${text}`);
    if (text === '/exit') {
      this.appendLine(dim('Goodbye.'));
      this.finish('closed', 0);
      return;
    }
    if (text === '/lag') {
      this.appendLine(dim('(mock) closing this viewer with code 4008 to exercise reconnect…'));
      setTimeout(() => { for (const ws of [...this.viewers]) ws.serverClose(4008, 'lagged'); }, 300);
      return;
    }
    if (text === '/help') {
      this.appendLine(dim('Mock commands: /exit (close task), /lag (force reconnect), /model, anything else gets a canned reply.'));
      return;
    }
    if (text.startsWith('/model')) {
      this.appendLine(`  ${dim('⎿')}  Model set to ${bold(this.task.model)} (mock)`);
      return;
    }
    touch(this.db, this.task, { activity: 'working' });
    const replies = [
      `${c(255, '⏺')} Understood: “${text.slice(0, 60)}”. Let me look at the relevant files.`,
      `${c(255, '⏺')} ${bold('Read')}(docs/specs/2026-10-07-${this.task.branch.replace('feat/', '')}.md)`,
      `  ${dim('⎿  Read 64 lines')}`,
      /aws|login|browser/i.test(text)
        ? `${c(214, '!')} Open the sign-in tab: ${c(39, `${ORIGIN}/s/${this.sandbox().slug}/browser?tab=tab-aws`)}`
        : `${c(255, '⏺')} Preview is at ${c(39, `http://localhost:${this.sandbox().port_base || 20000}/`)}`,
      `${c(255, '⏺')} I'll update the plan and continue.`,
    ];
    replies.forEach((line, i) => setTimeout(() => { if (!this.exited) this.appendLine(line); }, 400 + i * 450));
    setTimeout(() => { if (!this.exited) touch(this.db, this.task, { activity: 'waiting' }); }, 400 + replies.length * 450);
  }

  finish(status, code) {
    this.exited = true;
    this.stopTicking();
    touch(this.db, this.task, { status, activity: null, account_label: null });
    for (const ws of this.viewers) ws.push(JSON.stringify({ type: 'exit', status, code }));
    this.sendStates();
  }

  notice(text) {
    this.appendLine(c(141, text));
    for (const ws of this.viewers) ws.push(JSON.stringify({ type: 'notice', text }));
  }

  taskChanged() {
    const live = LIVE.has(this.task.status);
    if (live && this.exited) {
      this.exited = false;
      this.appendLine(dim(`Resuming session (${this.task.harness})…`));
      this.sendStates();
    } else if (!live && !this.exited) {
      this.exited = true;
      this.stopTicking();
      this.appendLine(dim(`Session ended (${this.task.status}).`));
      for (const ws of this.viewers) ws.push(JSON.stringify({ type: 'exit', status: this.task.status, code: this.task.status === 'closed' ? 0 : null }));
      this.sendStates();
    } else {
      this.sendStates();
    }
    this.ensureTicking();
  }

  ensureTicking() {
    if (this.still || this.timer || this.viewers.size === 0) return;
    if (!(this.task.status === 'running' && this.task.activity === 'working')) return;
    this.timer = setInterval(() => {
      if (this.task.status !== 'running' || this.task.activity !== 'working' || this.scriptIndex >= this.script.length) {
        if (this.scriptIndex >= this.script.length && this.task.activity === 'working') {
          this.appendLine(`${c(173, '✻')} ${dim('Waiting for your input.')}`);
          touch(this.db, this.task, { activity: 'waiting' });
        }
        this.stopTicking();
        return;
      }
      this.appendLine(this.script[this.scriptIndex]);
      this.scriptIndex += 1;
      if (this.scriptIndex === 12) this.advanceStep();
    }, 1300);
  }

  advanceStep() {
    const list = this.task.stepsList;
    const index = list.findIndex((s) => s.status === 'in_progress');
    if (index < 0) return;
    list[index] = { ...list[index], status: 'done', updated_by: `task #${this.task.number} (${this.task.harness})`, updated_at: new Date().toISOString(), note: 'tests green' };
    if (list[index + 1]) list[index + 1] = { ...list[index + 1], status: 'in_progress', updated_by: `task #${this.task.number} (${this.task.harness})`, updated_at: new Date().toISOString() };
    emit(this.db, { type: 'steps.updated', task_id: this.task.id });
    touch(this.db, this.task);
  }

  stopTicking() {
    clearInterval(this.timer);
    this.timer = null;
  }
}

/**
 * Fake bash behind a sandbox terminal (`state` has attempt_seq and harness null). It outlives its
 * viewers like the real shell: a reload or another tab reattaches and gets the screen so far.
 */
class ShellSession {
  constructor(db, shell, slug) {
    this.db = db;
    this.shell = shell;
    this.slug = slug;
    this.seq = 0;
    this.input = '';
    this.viewers = new Set();
    this.cols = 100;
    this.rows = 30;
    // Whether a viewer has said its size (its hello or a resize): until then cols × rows is only
    // this mock's start, which tests must not take for the page's (#924).
    this.sized = false;
    const cwd = shell.task_id ? `~/sandbox/worktrees/${shell.task_id}` : '~/sandbox';
    // Like bash with Yulius's PROMPT_COMMAND: the working directory as OSC 7 before each prompt.
    this.prompt = `\x1b]7;file://sandbox${shell.folder || ''}\x1b\\${c(114, `you@${slug}`)}:${c(39, cwd)}$ `;
    this.screen = `${dim('Contained sandbox shell (mock). Try: ls, pwd, git status, exit')}\r\n${this.prompt}`;
    if (shell.cockpit) {
      // A plain Claude Code session (mock): its welcome and prompt; /exit ends it.
      this.prompt = `${c(39, '>')} `;
      this.screen = `${c(208, '✻')} Welcome to Claude Code${shell.resumed ? dim(' · resumed your last conversation') : ''}\r\n${dim(`  cwd: ${shell.folder}`)}\r\n\r\n${this.prompt}`;
    }
  }

  out(text) {
    this.seq += 1;
    this.screen = (this.screen + text).slice(-8000);
    for (const ws of this.viewers) ws.push(terminalFrame(1, this.seq, text));
  }

  open() {}

  receive(ws, data) {
    let msg;
    try { msg = JSON.parse(data); } catch { return; }
    if (msg.type === 'hello') {
      // A test can hold a shell's first screen too (`window.__yuliusHoldShell = promise`); once
      // released, this session stays open for good (`released` is per session).
      const hold = window.__yuliusHoldShell;
      if (hold && !this.released) { hold.then(() => { this.released = true; this.receive(ws, data); }); return; }
      this.viewers.add(ws);
      if (msg.cols && msg.rows) { this.cols = msg.cols; this.rows = msg.rows; this.sized = true; }
      ws.push(JSON.stringify({ type: 'state', attempt_seq: null, harness: null, cols: this.cols, rows: this.rows, can_write: true, controller: true, status: 'running' }));
      ws.push(terminalFrame(2, this.seq, `${E}2J${E}H${this.screen}`));
    } else if (msg.type === 'resize') {
      if (msg.cols && msg.rows) { this.cols = msg.cols; this.rows = msg.rows; this.sized = true; }
    } else if (msg.type === 'input') {
      for (const ch of String(msg.data || '')) {
        if (ch === '\r') this.run();
        else if (ch === '\x7f') { if (this.input) { this.input = this.input.slice(0, -1); this.out('\b \b'); } }
        else if (ch === '\x03') { this.input = ''; this.out(`^C\r\n${this.prompt}`); }
        else if (ch >= ' ') { this.input += ch; this.out(ch); }
      }
    }
  }

  run() {
    const cmd = this.input.trim();
    this.input = '';
    const outputs = {
      ls: 'AGENTS.md  Cargo.toml  README.md  docs  src  tests',
      pwd: this.shell.folder || `/srv/yulius/sandboxes/${this.slug}/repo`,
      'git status': 'On branch main\r\nYour branch is up to date with \'origin/main\'.\r\n\r\nnothing to commit, working tree clean',
      whoami: 'you',
    };
    if (this.shell.cockpit) {
      if (cmd === '/exit') { this.out('\r\n'); this.end(0); return; }
      if (cmd === '/clear') { this.out(`${E}2J${E}H${this.prompt}`); return; }
      this.out(`\r\n${cmd ? `${c(208, '⏺')} ${cmd.endsWith('?') ? 'Good question. (mock answer)' : 'Done. (mock)'}\r\n\r\n` : ''}${this.prompt}`);
      return;
    }
    if (cmd === 'exit') {
      this.out('\r\nlogout\r\n');
      this.end(0);
      return;
    }
    const result = cmd ? outputs[cmd] ?? `bash: ${cmd.split(' ')[0]}: command not found (mock shell)` : '';
    this.out(`\r\n${result ? `${result}\r\n` : ''}${this.prompt}`);
  }

  /** The shell process ended: the server sends `exit` and closes every viewer's socket. */
  end(code, status = 'closed') {
    for (const ws of [...this.viewers]) {
      ws.push(JSON.stringify({ type: 'exit', status, code }));
      setTimeout(() => ws.serverClose(1000, 'shell ended'), 50);
    }
    this.viewers.clear();
    this.db.shells.delete(this.shell.id);
  }

  closed(ws) { this.viewers.delete(ws); }
}

/** Starts a sign-in for `accountId`, replacing (cancelling) one still running, as the server does. */
function startLogin(db, accountId) {
  // Like the server, a replaced sign-in that already holds its credential is sealed (SPEC-515).
  for (const session of db.logins.values()) if (session.accountId === accountId && !session.done) { if (session.status === 'signed_in') session.succeed(); else session.end('cancelled', null); }
  db.nextId += 1;
  const loginId = `login_${accountId}_${db.nextId}`;
  db.logins.set(loginId, new LoginSession(db, accountId));
  return loginId;
}

/** A Google sign-in link as long as the Antigravity CLI 1.5.10's (704 characters), synthetic. */
const GOOGLE_SIGN_IN_URL = `https://accounts.google.com/o/oauth2/v2/auth?access_type=offline&client_id=mock.apps.googleusercontent.com&code_challenge_method=S256&prompt=consent&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Foauth2callback&response_type=code&scope=${encodeURIComponent('openid email profile https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile')}&state=`.padEnd(704, 'x');

/**
 * Fake provider login for the account login terminal: a fixed 1000×40 PTY; `state.status`
 * goes running → ok | error | cancelled and the exit frame carries the same status. Tokens are
 * masked. Enter signs in; the code `fail` makes the sign-in fail as the CLI's would (SPEC-243).
 * An Antigravity sign-in says `signed_in` instead and runs on for the CLI's setup until it is
 * ended through the cancel route, which then answers `ok` (SPEC-515).
 */
/** Why the mock's sign-in fails: what the server's exit frame and a first sign-in's error say. */
const SIGN_IN_FAILED = 'the sign-in ended without producing a token (exit code 1)';

class LoginSession {
  constructor(db, accountId) {
    this.db = db;
    this.accountId = accountId;
    this.seq = 0;
    this.input = '';
    this.ws = null;
    this.done = false;
    this.status = 'running';
    this.code = null;
  }

  out(text) {
    this.seq += 1;
    if (this.ws) this.ws.push(terminalFrame(1, this.seq, text));
  }

  open() {}

  receive(ws, data) {
    let msg;
    try { msg = JSON.parse(data); } catch { return; }
    if (msg.type === 'hello') {
      this.ws = ws;
      ws.push(JSON.stringify(this.state()));
      this.seq += 1;
      // A Codex subscription's sign-in is Codex's device code (SPEC-503), an Antigravity one the
      // Antigravity CLI's Google sign-in with its 704-character link (SPEC-505), a Claude one
      // Claude's.
      ws.push(terminalFrame(2, this.seq, (this.google() ? [
        bold('Antigravity CLI'),
        '',
        ' You are currently not signed in. Sign in with Google:',
        ` ${c(39, GOOGLE_SIGN_IN_URL)}`,
        '',
        'Press Enter once signed in (in mock mode; "fail" fails):',
        '> ',
      ] : this.codex() ? [
        bold('codex login --device-auth'),
        '',
        'Follow these steps to sign in with ChatGPT using device code authorization:',
        `1. Open this link in your browser and sign in to your account: ${c(39, 'https://auth.openai.com/codex/device')}`,
        `2. Enter this one-time code: ${bold('MOCK-1234')}`,
        '',
        'Press Enter once it is approved (in mock mode; "fail" fails):',
        '> ',
      ] : [
        bold('Claude Code login'),
        '',
        'Open this URL in your browser and approve access:',
        c(39, 'https://claude.ai/oauth/authorize?code=true&client_id=mock&state=xyz'),
        '',
        'Paste the authorization code here (any text in mock mode; "fail" fails), then press Enter:',
        '> ',
      ]).join('\r\n')));
      if (this.done) ws.push(JSON.stringify({ type: 'exit', status: this.status, code: this.code, cause: this.cause }));
    } else if (msg.type === 'input' && !this.done) {
      for (const ch of String(msg.data || '')) {
        if (ch === '\r') { this.finish(); return; }
        if (ch === '\x7f') { if (this.input) { this.input = this.input.slice(0, -1); this.out('\b \b'); } } else if (ch >= ' ') { this.input += ch; this.out('*'); }
      }
    }
  }

  /** Whether the account signing in is an Antigravity subscription. */
  google() {
    const account = this.db.accounts.find((a) => a.id === this.accountId);
    return Boolean(account && account.provider === 'google');
  }

  /** Whether the account signing in is a Codex subscription. */
  codex() {
    const account = this.db.accounts.find((a) => a.id === this.accountId);
    return Boolean(account && account.provider === 'openai');
  }

  state() {
    return { type: 'state', attempt_seq: null, harness: this.google() ? 'antigravity' : this.codex() ? 'codex' : 'claude', cols: 1000, rows: 40, can_write: !this.done, controller: true, status: this.status };
  }

  finish() {
    // The Antigravity CLI's setup after the sign-in takes its answers (SPEC-515).
    if (this.status === 'signed_in') { this.input = ''; this.out('\r\n'); return; }
    const account = this.db.accounts.find((a) => a.id === this.accountId);
    if (this.input === 'fail') {
      this.out(`\r\n${c(203, this.codex() ? 'Error logging in with device code: the code was not approved.' : 'OAuth error: the authorization code was not accepted.')}\r\n`);
      if (account) {
        // Like the server: a working account keeps its state and notes the failed re-login, one
        // Claude refused keeps needing a sign-in with Claude's reason, and only a first sign-in
        // that fails is an error (SPEC-483 SGN-001).
        const working = account.status === 'ok' || account.status === 'limited';
        if (working) account.last_error = `re-login failed: ${SIGN_IN_FAILED}`;
        else if (account.status === 'relogin') account.last_error = account.last_error || SIGN_IN_FAILED;
        else Object.assign(account, { status: 'error', last_error: SIGN_IN_FAILED });
        emit(this.db, { type: 'account.updated', account: withBilling(account) });
      }
      this.end('error', 1, SIGN_IN_FAILED);
      return;
    }
    if (this.google()) {
      // Like agy: the token file is written now, and its setup goes on (SPEC-515).
      this.input = '';
      this.status = 'signed_in';
      this.out(`\r\n${c(114, '✔')} Signed in with Google.\r\n Help improve Antigravity: may Google use your data to improve its models? (y/N) `);
      if (this.ws) this.ws.push(JSON.stringify(this.state()));
      return;
    }
    this.succeed();
  }

  /** The credential is sealed: the account is connected and the sign-in ends `ok`. */
  succeed() {
    const account = this.db.accounts.find((a) => a.id === this.accountId);
    this.out(this.google() ? `\r\n${c(114, '✔')} Antigravity is set up.\r\n` : this.codex() ? `\r\n${c(114, '✔')} Successfully logged in.\r\n` : `\r\nToken: sk-ant-oat01-[REDACTED]\r\n${c(114, '✔')} Logged in. Credentials stored encrypted for this account.\r\n`);
    if (account) {
      this.db.unsignedAccounts.delete(account.id);
      Object.assign(account, { status: 'ok', last_error: null, usage: { primary: { used_percent: 3.0, resets_at: isoIn(5 * HOUR), window_minutes: 300 }, secondary: { used_percent: 1.0, resets_at: isoIn(7 * DAY), window_minutes: 10080 }, observed_at: new Date().toISOString() } });
      emit(this.db, { type: 'account.updated', account: withBilling(account) });
      // Like the server, the email of the Claude account is read right after the sign-in ended
      // and arrives as a later update (SPEC-244 SUB-003).
      setTimeout(() => {
        if (!account.email) account.email = 'signed-in@example.com';
        emit(this.db, { type: 'account.updated', account: withBilling(account) });
      }, 300);
    }
    this.end('ok', 0);
  }

  /** Ends the sign-in with `status` (ok | error | cancelled) and tells the viewer, a failed one with `cause`. */
  end(status, code, cause = undefined) {
    if (this.done) return;
    this.done = true;
    this.status = status;
    this.code = code;
    this.cause = cause;
    if (this.ws) {
      this.ws.push(JSON.stringify(this.state()));
      this.ws.push(JSON.stringify({ type: 'exit', status, code, cause }));
    }
  }

  closed() { this.ws = null; }
}

/**
 * Fake shared browser for one sandbox (SPEC-002 ADR-15): tabs, a page drawn on a canvas and sent
 * as video — encoded in the browser with WebCodecs (VP8, which every engine with WebCodecs
 * encodes; the real server sends H.264) — or as JPEG frames when a viewer asks for pixels or
 * WebCodecs is missing. Clicks and keys change the drawn page; copy answers with the typed text.
 */
/** What the server answers a click or a key while the host's browser policy is missing. */
// The refusal with the reason a test may set (`browserLockMessage`, SPEC-493 fix 10b).
const inputLocked = (db) => (db.browserLockMessage ? { ...INPUT_LOCKED, code: 'input_locked_until_restart', message: db.browserLockMessage } : INPUT_LOCKED);
const INPUT_LOCKED = { type: 'error', code: 'input_locked', message: "clicks and keys are off in this browser: the host's browser policy is not in force, so Chrome's own file dialogs and developer tools would reach the host's files. An administrator runs `sudo yulius host setup` on the host" };

class BrowserSession {
  constructor(db, sandbox) {
    this.db = db;
    this.sandbox = sandbox;
    this.inputLocked = db.browserLocked;
    this.viewers = new Map(); // ws → 'video' | 'pixels'
    this.size = { width: 1280, height: 800 };
    this.cursor = { x: 200, y: 200 };
    this.typed = new Map();
    this.next = 3;
    this.renderPending = false;
    this.encoder = null; // VideoEncoder
    this.encoderSize = null;
    this.config = null; // the video_config message
    this.needKey = true;
    this.frameNo = 0;
    this.acked = 0; // video frames the viewer acknowledged (flow control, F 2026-10-10)
    const port = sandbox.port_base || 20000;
    this.tabs = [
      { id: 'tab-app', title: `Checkout — localhost:${port + 3}`, url: `http://localhost:${port + 3}/`, active: true, action_requested: null },
      { id: 'tab-aws', title: 'Amazon Web Services Sign-In', url: 'https://signin.aws.amazon.com/', active: false, action_requested: sandbox.id === 'sb_studio' ? { reason: 'Sign in to AWS so task #10 can deploy', task_id: 'tsk_studio_10' } : null },
    ];
  }

  open(ws) {
    this.viewers.set(ws, 'video');
    ws.push(JSON.stringify({ type: 'tabs', tabs: this.tabs }));
    ws.push(JSON.stringify({ type: 'viewport', ...this.size }));
    this.announce(ws);
  }

  /** Tells a viewer what it gets and starts its stream from a keyframe. */
  announce(ws) {
    const wanted = this.viewers.get(ws);
    const video = wanted === 'video' && typeof VideoEncoder === 'function';
    if (wanted === 'video' && !video) this.viewers.set(ws, 'pixels');
    ws.push(JSON.stringify(video ? { type: 'stream', mode: 'video' } : { type: 'stream', mode: 'pixels', reason: wanted === 'video' ? 'the mock browser cannot encode video here' : undefined }));
    if (video && this.config) ws.push(JSON.stringify(this.config));
    this.needKey = true;
    this.render();
  }

  receive(ws, data) {
    let msg;
    try { msg = JSON.parse(data); } catch { return; }
    const tab = this.tabs.find((t) => t.id === msg.tab_id);
    const activate = (target) => { for (const t of this.tabs) t.active = t === target; };
    switch (msg.type) {
      case 'viewport':
        this.size = { width: Math.max(320, Math.min(1920, msg.width | 0)) & ~1, height: Math.max(240, Math.min(1200, msg.height | 0)) & ~1 };
        this.broadcast(JSON.stringify({ type: 'viewport', ...this.size }));
        this.render();
        break;
      case 'view':
        this.viewers.set(ws, msg.mode === 'pixels' ? 'pixels' : 'video');
        this.announce(ws);
        break;
      case 'watch':
        // The display shows one tab: watching brings it to the front.
        if (tab) { activate(tab); this.sendTabs(); this.render(); }
        break;
      case 'open': {
        this.next += 1;
        const url = msg.url || `http://127.0.0.1:8081/browser/welcome?sandbox=${this.sandbox.id}`;
        let host = url;
        try { host = new URL(url).host || 'New tab'; } catch { /* keep raw */ }
        const created = { id: `tab-${this.next}`, title: msg.url ? host : 'Welcome', url, active: true, action_requested: null };
        this.tabs.push(created);
        activate(created);
        this.sendTabs();
        this.render();
        break;
      }
      case 'navigate':
        if (tab) { tab.url = msg.url; try { tab.title = new URL(msg.url).host || msg.url; } catch { tab.title = msg.url; } this.sendTabs(); this.render(); }
        break;
      case 'activate':
        if (tab) { activate(tab); this.sendTabs(); this.render(); }
        break;
      case 'history':
      case 'reload':
        this.render();
        break;
      case 'close':
        if (tab) {
          const wasActive = tab.active;
          this.tabs = this.tabs.filter((t) => t !== tab);
          if (wasActive && this.tabs.length) this.tabs[this.tabs.length - 1].active = true;
          this.sendTabs();
          this.render();
        }
        break;
      case 'copy':
        ws.push(JSON.stringify({ type: 'clipboard', text: this.typed.get(msg.tab_id) || '' }));
        break;
      case 'ack':
        // Flow control of the video: the mock streams too little to pace.
        this.acked = Math.max(this.acked, Number(msg.frames) || 0);
        break;
      case 'keyframe':
        this.needKey = true;
        this.render();
        break;
      case 'mouse': {
        const shown = this.tabs.find((t) => t.active);
        if (!shown || msg.event === 'wheel') break;
        if (this.inputLocked && msg.event !== 'move') { ws.push(JSON.stringify(inputLocked(this.db))); break; }
        this.cursor = { x: msg.x, y: msg.y };
        if (msg.event === 'down' && shown.id === 'tab-aws' && shown.action_requested && msg.x > 60 && msg.x < 360 && msg.y > 330 && msg.y < 380) {
          shown.action_requested = null;
          shown.title = 'AWS Management Console';
          shown.url = 'https://console.aws.amazon.com/';
          this.sendTabs();
        }
        this.render();
        break;
      }
      case 'paste': {
        // As the server (SPEC-639): a paste over 32 KiB is refused; one the page does not take
        // (the mock's `pasteUnread`) is answered `paste_failed`.
        const shown = this.tabs.find((t) => t.active);
        if (!shown || typeof msg.text !== 'string') break;
        if (this.inputLocked) { ws.push(JSON.stringify(inputLocked(this.db))); break; }
        this.pastes = [...(this.pastes || []), msg.text];
        if (new TextEncoder().encode(msg.text).length > 32 * 1024) {
          ws.push(JSON.stringify({ type: 'error', code: 'invalid', message: 'invalid input: text exceeds 32768 bytes' }));
        } else if (this.db.browserPasteUnread) {
          ws.push(JSON.stringify({ type: 'error', code: 'paste_failed', message: 'the paste did not reach the page: the page did not take it. Click where the text goes and paste again' }));
        } else {
          this.typed.set(shown.id, ((this.typed.get(shown.id) || '') + msg.text).slice(-80));
          this.render();
        }
        break;
      }
      case 'key': {
        const shown = this.tabs.find((t) => t.active);
        if (!shown) break;
        if (this.inputLocked && msg.event !== 'up') { ws.push(JSON.stringify(inputLocked(this.db))); break; }
        const typed = this.typed.get(shown.id) || '';
        if (msg.event === 'down' && msg.key === 'Backspace') this.typed.set(shown.id, typed.slice(0, -1));
        else if (msg.event === 'down' && typeof msg.key === 'string' && msg.key.length === 1) this.typed.set(shown.id, (typed + msg.key).slice(-80));
        else if (msg.event === 'char' && msg.text) this.typed.set(shown.id, (typed + msg.text).slice(-80));
        this.render();
        break;
      }
      default:
        break;
    }
  }

  closed(ws) {
    this.viewers.delete(ws);
  }

  broadcast(data) {
    for (const ws of this.viewers.keys()) ws.push(data);
  }

  sendTabs() {
    this.broadcast(JSON.stringify({ type: 'tabs', tabs: this.tabs }));
  }

  render() {
    if (this.renderPending || this.viewers.size === 0) return;
    this.renderPending = true;
    setTimeout(() => { this.renderPending = false; this.drawFrame(); }, 60);
  }

  /** The video encoder for the current size (re-created on a resize, announced to viewers). */
  videoEncoder() {
    const { width, height } = this.size;
    if (this.encoder && this.encoderSize && this.encoderSize.width === width && this.encoderSize.height === height) return this.encoder;
    if (this.encoder) { try { this.encoder.close(); } catch { /* closed */ } }
    this.encoderSize = { width, height };
    this.config = { type: 'video_config', codec: 'vp8', description: '', width, height };
    this.needKey = true;
    try {
      this.encoder = new VideoEncoder({
        output: (chunk) => {
          const bytes = new Uint8Array(10 + chunk.byteLength);
          bytes[0] = 4;
          bytes[1] = chunk.type === 'key' ? 1 : 0;
          new DataView(bytes.buffer).setBigUint64(2, BigInt(Math.max(0, Math.round(chunk.timestamp))), false);
          chunk.copyTo(bytes.subarray(10));
          for (const [ws, mode] of this.viewers) if (mode === 'video') ws.push(bytes.buffer.slice(0));
        },
        error: () => { this.encoder = null; },
      });
      this.encoder.configure({ codec: 'vp8', width, height, bitrate: 2_000_000, framerate: 30, latencyMode: 'realtime' });
    } catch {
      this.encoder = null;
    }
    for (const [ws, mode] of this.viewers) if (mode === 'video') ws.push(JSON.stringify(this.config));
    return this.encoder;
  }

  async drawFrame() {
    if (this.db.holdPath === 'frames' && !this.db.released) {
      if (!this.heldFrame) this.heldFrame = this.db.held.then(() => this.render());
      return;
    }
    const tab = this.tabs.find((t) => t.active);
    if (!tab || this.viewers.size === 0) return;
    const { width, height } = this.size;
    const canvas = typeof OffscreenCanvas !== 'undefined' ? new OffscreenCanvas(width, height) : Object.assign(document.createElement('canvas'), { width, height });
    const g = canvas.getContext('2d');
    const aws = tab.id === 'tab-aws';
    const welcome = /\/browser\/welcome/.test(tab.url);
    g.fillStyle = '#ffffff';
    g.fillRect(0, 0, width, height);
    g.fillStyle = aws ? '#232f3e' : '#0f172a';
    g.fillRect(0, 0, width, 56);
    g.fillStyle = '#ffffff';
    g.font = 'bold 20px system-ui, sans-serif';
    g.fillText(aws ? 'aws' : welcome ? 'Welcome' : 'Checkout (dev)', 24, 36);
    g.fillStyle = '#111827';
    g.font = 'bold 28px system-ui, sans-serif';
    g.fillText(welcome ? `Browser of ${this.sandbox.name || this.sandbox.slug}` : tab.title, 60, 120);
    g.font = '15px ui-monospace, monospace';
    g.fillStyle = '#6b7280';
    g.fillText(welcome ? `localhost:${(this.sandbox.port_base || 20000) + 3} is listening` : tab.url, 60, 150);
    g.strokeStyle = '#d1d5db';
    g.lineWidth = 1;
    g.strokeRect(60, 250, 300, 40);
    g.fillStyle = '#111827';
    g.font = '16px system-ui, sans-serif';
    g.fillText(this.typed.get(tab.id) || (aws ? 'Account ID or alias' : 'Search products…'), 72, 276);
    if (aws && tab.action_requested) {
      g.fillStyle = '#ff9900';
      g.fillRect(60, 330, 300, 50);
      g.fillStyle = '#111827';
      g.font = 'bold 18px system-ui, sans-serif';
      g.fillText('Sign in (click me)', 130, 362);
    } else if (aws) {
      g.fillStyle = '#16a34a';
      g.font = 'bold 18px system-ui, sans-serif';
      g.fillText('✓ Signed in — the agent can continue.', 60, 362);
    } else if (!welcome) {
      for (let i = 0; i < 3; i += 1) {
        g.fillStyle = '#f3f4f6';
        g.fillRect(60 + i * 240, 330, 220, 160);
        g.fillStyle = '#374151';
        g.font = '15px system-ui, sans-serif';
        g.fillText(['Espresso cup', 'Pour-over kit', 'Grinder'][i], 76 + i * 240, 520);
      }
    }
    g.fillStyle = '#9ca3af';
    g.font = '12px system-ui, sans-serif';
    g.fillText(`Mock sandbox browser · ${this.sandbox.name} · ${width}×${height}`, 60, height - 20);
    const modes = [...this.viewers.values()];
    if (modes.includes('video')) {
      const encoder = this.videoEncoder();
      if (encoder && encoder.state === 'configured') {
        this.frameNo += 1;
        const frame = new VideoFrame(canvas, { timestamp: this.frameNo * 33_333 });
        encoder.encode(frame, { keyFrame: this.needKey });
        frame.close();
        this.needKey = false;
      }
    }
    if (!modes.includes('pixels')) return;
    let blob;
    if (canvas.convertToBlob) blob = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.8 });
    else blob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/jpeg', 0.8));
    if (!blob) return;
    const jpeg = new Uint8Array(await blob.arrayBuffer());
    const frame = new Uint8Array(33 + jpeg.length);
    frame[0] = 3;
    const id = tab.id.padEnd(32, ' ').slice(0, 32);
    for (let i = 0; i < 32; i += 1) frame[1 + i] = id.charCodeAt(i);
    frame.set(jpeg, 33);
    for (const [ws, mode] of this.viewers) if (mode === 'pixels') ws.push(frame.buffer.slice(0));
  }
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
