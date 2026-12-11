// Task routes.

import { taskInfo } from '../../status.js';
import { DEFAULT_EFFORT } from '../../models.js';
import { findModel } from '../../models.js';
import { agentOfHarness, agentOfProvider, aName } from '../../agents.js';
import { parsePrompt } from '../../promptparts.js';
import { clone, delay, fail, ID, json, LIVE, MOCK_GONE, MOCK_PNG, MOCK_SANDBOXES, MOCK_UPLOADS, route } from '../base.js';
import { chainAfter, detail, emit, hasStarted, later, mockHeldBy, need, needTaskTidy, needTaskWrite, ownerOf, pullOf, recount, sandboxOf, summary, taskOf, touch, WAITING } from '../helpers.js';
import { asariIn, needClaude, usableOf } from './auth.js';
import { preparationTask } from './sandboxes.js';
import { c } from '../terminals.js';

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
  // A model of Asari AI runs on the project's key, never on a subscription (SPEC-704 ASR-004).
  const asari = findModel(model)?.provider.id === 'asari';
  if (!prepared && asari && !asariIn(db, sandbox)) fail(409, 'asari_key_required', "Add Asari AI's key first: a task on Asari AI runs on the project's agent secret ASARI_API_KEY bound to api.asari.ai, and none is set up. A person who manages this project's secrets adds it in Secrets.");
  if (!prepared && !asari) needClaude(db, agentOfHarness(harness).provider);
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

export { automationHarness, chosenHarness, drawHarness, kindOf, providerOfTask, taskModelSettings };
