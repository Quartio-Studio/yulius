// The mock's seeded database.

import { clone, DAY, HOUR, iso, isoIn, LIVE, MIN, MOCK_ATTACHMENTS, ORIGIN, PRESETS, relabel } from './base.js';
import { chainAfter, manualClock, mockHeldBy, recount, savedConnections } from './helpers.js';
import { becomeGuest, guestPlayground, MOCK_GUEST_CODE, preparationTask } from './routes/sandboxes.js';
import { seedCi } from './routes/ci.js';
import { seedCd } from './routes/cd.js';
import { claudeState } from './routes/host.js';
import { migrationState } from './routes/move.js';
import { mockDigest, mockHandoffs } from './routes/notify.js';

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
    // asari=0: no project holds an Asari AI key (SPEC-704).
    asariKey: params.get('asari') !== '0',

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

/** The mock's database, for views built without it (a subscription's email by its label). */
let seededDb = null;

export { seed, seededDb };
