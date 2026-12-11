// Session document routes.

import { DAY, fail, HOUR, ID, iso, json, MIN, route } from '../base.js';
import { later, need, RANK, recount, sandboxOf, summary, taskOf, touch } from '../helpers.js';
import { needClaude } from './auth.js';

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

export { sessionDocs };
