// The new-task composer, shown in the center when no task is selected.

import { enc } from './api.js';
import { h, icon, iconButton, setChildren, toast, errorToast, skeleton, openMenu, singleFlight, confirmDialog, act } from './dom.js';
import { openRuleEditor, ruleText } from './ruleeditor.js';
import { openStartMenu, renderStartChip, startKind, SUPERTASK_HELP, WHEN_I_DECIDE_HELP } from './startchoice.js';
import { allows } from './status.js';
import { splitCard, supertaskCard, checkRequest, intakeStatus } from './intake.js';
import { createMarkdownEditor } from './mdeditor.js';
import { SUBMIT_KEYS, SUBMIT_ARIA } from './shortcuts.js';
import { openScheduleDialog } from './actions.js';
import { attachPromptDrop, draftAttachments, withAttachments, openAttachment } from './filedrop.js';
import { createPromptInput, ATOM, FILE_MARK, FILE_MARK_END, PLACE_TYPE, placeFiles, withoutMarks } from './promptinput.js';
import { mentionOf, parsePrompt } from './promptparts.js';
import { whenLabel } from './format.js';
import { href, refreshRoute } from './router.js';
import { findModel, findEffort, modelFields, modelMenuItems, effortMenuItems, modelPreferences, RANDOM_AGENTS } from './models.js';
import { randomQuote } from './quotes.js';
import { brandSmoke } from './brandfx.js';
import { BRAND } from './brand.js';
import { antigravityConnected, claudeConnected, codexConnected, connectAccountStep } from './claude.js';
import { isPhone } from './theme.js';
import { draftFor, newDraft, otherDrafts, selectDraft, saveDraft, setDraftStarting, clearDraft, attachToDraft, onDraftChange } from './drafts.js';

// ---------------------------------------------------------------- composer

const AUTO = 'auto';
// The sandboxes whose Start onboarding was pressed in this tab and has not answered yet: a composer
// mounted again meanwhile (the person left and came back) still shows it loading.
const onboardingStarts = new Set();
const onboardingStartsChanged = new EventTarget();
// The sandboxes whose onboarding task a page is opening and announcing ("Onboarding started:
// opened #N."): a start then has no toast of its own, whichever composer it was pressed in.
const onboardingAnnounced = new Set();
// Auto is the default for the mode and the workflow: Jev decides when the task is created.
const MODES = [
  { id: AUTO, name: 'Auto mode', icon: 'zap', description: 'Jev decides: a goal for work to build, change or fix; a prompt for questions and research.' },
  { id: 'goal', name: 'Goal', icon: 'target', description: 'The agent keeps working until the goal is met.' },
  { id: 'prompt', name: 'Prompt', icon: 'send', description: 'Sent as a normal first message.' },
];

/**
 * New-task composer: a rounded prompt box whose bottom edge holds the
 * task's choices — mode and workflow (Auto by default: Jev decides), run after, model and effort
 * — and the ↑ Start button. Enter adds a line and continues Markdown lists (mdinput.js);
 * ⌘/Ctrl+Enter or ↑ starts. While intake decides, a calm status shimmers below the box, and the
 * split card takes its place there: nothing above it moves. Model and effort are remembered per
 * browser.
 */
export function mountComposer(ctx, sandbox, draft) {
  const destroyers = [];
  const write = allows(sandbox.access, 'write');
  // What was typed, attached and chosen here waits in the sandbox's draft.
  const userId = ctx.store.state.me && ctx.store.state.me.user ? ctx.store.state.me.user.id : null;
  const remember = (options) => saveDraft(draft, options);
  // Files added to the prompt show in the tray above it, an image as a thumbnail drawn
  // from its file (an object URL of this view) or from its stored thumbnail after a reload, which
  // opens large; inside the text each sits as a placeholder, `Image N` for an image (N
  // its number in the tray), a file's name otherwise. `known` holds every file this view has seen,
  // so one deleted and brought back (undo, a cut and paste) is the same file; the draft keeps the
  // tray's files. A file opened in a tab has its own URL (`tabUrls`).
  const known = new Map();
  const urls = new Map();
  const tabUrls = new Map();
  const learn = () => { for (const item of draft.attached) known.set(item.path, item); };
  learn();
  const imageOf = (item) => {
    if (item.file && /^image\//.test(item.type || item.file.type || '')) {
      if (!urls.has(item.path)) urls.set(item.path, URL.createObjectURL(item.file));
      return urls.get(item.path);
    }
    return item.thumb || null;
  };
  const isImage = (item) => /^image\//.test(item.type || (item.file && item.file.type) || '');
  /** An image's number in the tray (1 for the first image), 0 when it is not there. */
  const imageNumber = (path) => draft.attached.filter(isImage).findIndex((item) => item.path === path) + 1;
  const prompt = createPromptInput({
    label: 'Task prompt',
    placeholder: 'Describe what you want to build, fix or find out. Paste or drop images where they belong. Lists and Markdown work.',
    keyshortcuts: SUBMIT_ARIA,
    face: (path) => {
      const item = known.get(path);
      if (!item) return null;
      if (!isImage(item)) return { name: item.name };
      const n = imageNumber(path);
      return { name: item.name, image: true, label: n ? `Image ${n}` : 'Image' };
    },
    known: (path) => known.has(path),
    onChange: () => {
      // A composer gone (an upload that ended after the person left) no longer speaks for the draft.
      if (destroyed) return;
      draft.text = prompt.value;
      keepAttached();
      remember();
      renderTray();
      // Editing the prompt withdraws a split proposal made for the old text.
      if (split) clearSplit();
    },
    onSubmit: () => start(),
    onOpen: (path) => openFile(path),
    // The tray is part of each undo step: undo brings a removed file back in its place.
    attached: { read: () => [...draft.attached], write: (list) => { draft.attached = list; } },
  });
  /** Opens a file of the prompt: an image previews, another file opens in a tab or downloads. */
  function openFile(path) {
    const item = known.get(path);
    if (!item) return;
    const image = imageOf(item);
    if (!image && !item.file) return;
    openAttachment(item, { image, url: (blob) => {
      if (!tabUrls.has(path)) tabUrls.set(path, URL.createObjectURL(blob));
      return tabUrls.get(path);
    } });
  }
  prompt.setValue(draft.text);
  /** The tray keeps every file it has and gains one the text holds without it (an undone ×). */
  function keepAttached() {
    const missing = [...new Set(prompt.paths())].filter((path) => !draft.attached.some((item) => item.path === path));
    const back = missing.map((path) => known.get(path)).filter(Boolean);
    if (!back.length) return;
    draft.attached = [...draft.attached, ...back];
    prompt.amend();
    prompt.refresh(); // its number
  }
  keepAttached();
  draft.text = prompt.value;
  /** The tray's files without a placeholder in the text: sent after the text, as older prompts. */
  const unplaced = () => { const placed = new Set(prompt.paths()); return draft.attached.filter((item) => !placed.has(item.path)); };

  // The tray: every uploaded file, in upload order. A thumbnail opens the file large;
  // × takes it out of the tray and its placeholders out of the text (one undo step); a file the
  // text does not hold yet has a button putting it at the caret, and every tile drags into the
  // text, where its placeholder lands (moving there when the text holds it).
  const tray = h('ul', { class: 'composer-attachments', 'aria-label': 'Attached files', hidden: true });
  let traySeen = null; // what the tray shows: drawn again only when that changes
  function renderTray() {
    const placed = new Set(prompt.paths());
    const seen = draft.attached.map((item) => `${item.path}\n${placed.has(item.path)}\n${Boolean(item.thumb || item.file)}`).join('\n\n');
    if (seen === traySeen && tray.childElementCount === draft.attached.length) return;
    traySeen = seen;
    let n = 0;
    tray.hidden = !draft.attached.length;
    setChildren(tray, draft.attached.map((item) => {
      const image = imageOf(item);
      const number = isImage(item) ? (n += 1) : 0;
      const face = [
        image ? h('img', { src: image, alt: '', draggable: 'false' }) : icon(isImage(item) ? 'image' : 'file', { size: 20 }),
        number ? h('span', { class: 'composer-attachment-number', 'aria-hidden': 'true' }, String(number)) : null,
        h('span', { class: 'composer-attachment-name' }, item.name),
      ];
      // Named as its placeholder is: "Image 2, shot.png".
      const named = number ? `Image ${number}, ${item.name}` : item.name;
      const open = image || item.file
        ? h('button', { type: 'button', class: 'composer-attachment-open', 'aria-label': `Open ${named}`, onClick: () => openFile(item.path) }, ...face)
        : h('span', { class: 'composer-attachment-open', title: `${item.name}: attach it again to open it here` }, ...face);
      const here = placed.has(item.path);
      const tile = h('li', { class: ['composer-attachment', !here && 'unplaced'], title: here ? item.name : `${item.name}: not in the text, sent after it` },
        open,
        here ? null : h('span', { class: 'sr-only' }, 'Not in the text: sent after it.'),
        write ? iconButton('x', `Remove ${item.name}`, () => removeFile(item), { class: 'composer-attachment-remove' }) : null,
        write && !here ? iconButton('plus', `Put ${item.name} in the text`, () => prompt.place(item.path), { class: 'composer-attachment-place' }) : null);
      if (write) {
        tile.draggable = true;
        tile.addEventListener('dragstart', (event) => {
          if (!event.dataTransfer) return;
          event.dataTransfer.effectAllowed = 'copyMove';
          event.dataTransfer.setData(PLACE_TYPE, item.path);
          event.dataTransfer.setData('text/plain', mentionOf(item.path));
        });
      }
      return tile;
    }));
  }
  /**
   * Takes a file out of the tray and its placeholders out of the text: one undo step. The keyboard
   * goes to the next file's tile (the one before, the prompt when none is left).
   */
  function removeFile(item) {
    if (prompt.readOnly || prompt.disabled) return;
    const index = draft.attached.indexOf(item);
    draft.attached = draft.attached.filter((other) => other !== item);
    if (!prompt.remove(item.path)) prompt.commit();
    prompt.refresh();
    renderTray();
    const tile = tray.children[Math.min(index, tray.children.length - 1)];
    const next = tile && tile.querySelector('button');
    if (next) next.focus({ preventScroll: true }); else prompt.focus({ preventScroll: true });
  }
  // A rendered, read-only view of the prompt (Preview), made on demand.
  const previewEl = h('div', { class: 'composer-preview', role: 'region', hidden: true, tabindex: 0, 'aria-label': 'Prompt preview' });
  let preview = null;
  let mode = MODES.some((m) => m.id === draft.mode) ? draft.mode : AUTO;
  let workflowId = draft.workflowId ?? AUTO;
  let workflows = [];
  // Run after another task of this sandbox: the new task waits until it is Done.
  let afterTaskId = draft.afterTaskId;
  // Or wait for a logical sentence over the sandbox's tasks, like `#12 done and #13 done`,
  // picked as conditions in the rule editor: `{ join, conditions }` or null.
  let startRule = draft.startRule;
  // Or run as a supertask: after the project's running tasks, then alone.
  let supertask = Boolean(draft.supertask);
  // Or prepare it: `{ at: null }` waits until the person starts it ("When I decide"),
  // `{ at: iso }` starts by itself then; null starts as chosen above.
  let prepare = draft.prepare || null;
  let split = null; // the split card while it shows
  // Asari AI's model is offered where the project's key is configured (SPEC-704 ASR-006).
  const place = () => ({ asari: Boolean((ctx.store.sandboxById(sandbox.id) || sandbox).asari) });
  const picks = modelPreferences(place());

  const chip = (label, onOpen, extra = {}) => {
    // The visible value is the accessible name, with a hidden "Mode: " prefix (WCAG 2.5.3).
    const button = h('button', { type: 'button', class: ['chip-btn', extra.class], 'aria-haspopup': 'menu', 'aria-expanded': 'false', title: label });
    button.addEventListener('click', () => onOpen(button));
    return button;
  };
  // The sandbox's workflows (instance first), read once; Auto chooses among them on the server.
  const workflowsRead = ctx.api.get(`/api/sandboxes/${enc(sandbox.id)}/workflows`).then((list) => {
    if (destroyed) return;
    workflows = Array.isArray(list) ? list : [];
    renderChips();
  }).catch(() => { /* workflows are optional */ });
  const modeChip = chip('Mode', openModeMenu);
  const workflowChip = chip('Workflow', openWorkflowMenu);
  const afterChip = chip('Run after', openAfterMenu);
  // Below the box: the intake status, then the split card, in one place.
  const intakeSlot = h('div', { class: 'intake-slot' });
  const modelChip = chip('Model', openModelMenu, { class: 'plain' });
  const effortChip = chip('Effort', openEffortMenu, { class: 'plain muted-chip' });
  const previewButton = h('button', { type: 'button', class: 'btn-icon composer-preview-toggle', 'aria-pressed': 'false', 'aria-label': 'Preview', title: 'Preview: the prompt formatted' }, icon('eye', { size: 16 }));
  const modeHint = h('span');
  const banner = h('div', { class: 'stack-sm' });
  const box = h('div', { class: 'composer-box' });
  const startButton = h('button', { type: 'button', class: 'btn btn-primary composer-send', 'aria-label': 'Start task', 'aria-keyshortcuts': SUBMIT_ARIA, title: `Start task (${SUBMIT_KEYS})` }, icon('up', { size: 18 }));
  // The keyboard way to start, shown quietly where there is a keyboard (not on phones).
  const hint = h('span', { class: 'composer-kbd' }, h('span', { class: 'kbd' }, SUBMIT_KEYS), ' to start');

  const quote = randomQuote();
  const niche = h('div', { class: 'brand-niche', 'aria-hidden': 'true' }, icon('logo', { size: 64 }));
  let stopSmoke = null;
  // The top bar: where you are (sandbox › New task, the page's heading) on the left; the GitHub
  // repository (opening it) and the branch new tasks start from on the right.
  const baseBranch = (sandbox.profile && sandbox.profile.integration_branch) || sandbox.default_branch || 'main';
  const tasksPath = `/s/${encodeURIComponent(sandbox.slug)}/tasks`;
  const repoBar = h('div', { class: 'composer-top' },
    h('nav', { class: 'composer-crumbs', 'aria-label': 'Breadcrumb' }, h('ol', null,
      h('li', null, h('a', { href: href(tasksPath), dataset: { route: tasksPath } }, sandbox.name)),
      h('li', { 'aria-current': 'page' }, icon('right', { size: 14 }), h('h1', { class: 'composer-title' }, 'New task')))),
    sandbox.repo ? h('div', { class: 'composer-repo-bar' },
      h('a', { class: 'composer-repo-link', href: sandbox.repo.url, target: '_blank', rel: 'noopener noreferrer', title: `Open ${sandbox.repo.owner}/${sandbox.repo.name} on GitHub` },
        icon('github', { size: 18 }), h('span', null, `${sandbox.repo.owner} / ${sandbox.repo.name}`)),
      h('span', { class: 'composer-branch', title: `New tasks branch from ${baseBranch}` }, icon('branch', { size: 16 }), h('span', null, baseBranch))) : null);
  function forgetUrls() {
    for (const map of [urls, tabUrls]) { for (const url of map.values()) URL.revokeObjectURL(url); map.clear(); }
  }
  setChildren(box,
    tray,
    prompt.el,
    previewEl,
    h('div', { class: 'composer-tools' }, modeChip, workflowChip, afterChip, h('div', { class: 'composer-right' }, previewButton, modelChip, effortChip, startButton)));
  // While the sandbox awaits onboarding, a centred message takes the card's place.
  const gate = h('section', { class: 'onboarding-gate', hidden: true, 'aria-labelledby': `onboarding-gate-${sandbox.id}` });
  // Says that onboarding finished and the task box is ready (the gate's text is rebuilt silently).
  // A live region without the status role: the page's own status messages stay the only ones.
  const gateNews = h('span', { class: 'sr-only', 'aria-live': 'polite', 'aria-atomic': 'true' });
  const draftName = (item) => parsePrompt(item.text).text.trim().split('\n')[0].slice(0, 80) || item.attached[0]?.name || 'Untitled draft';
  function openDrafts(anchor) {
    openMenu(anchor, [
      ...[draft, ...otherDrafts(draft)].map((item) => ({
        label: draftName(item), checked: item === draft,
        onSelect: () => { selectDraft(item); refreshRoute(); },
      })),
      { separator: true },
      { label: 'Discard current draft', danger: true, disabled: draft.starting, onSelect: async () => {
        if (await confirmDialog({ title: 'Discard this draft?', message: draftName(draft), confirmLabel: 'Discard draft', danger: true }) && !destroyed && !draft.starting) {
          clearDraft(draft);
          refreshRoute();
        }
      } },
    ]);
  }
  const draftsButton = chip('Drafts', openDrafts);
  setChildren(draftsButton, 'Drafts', icon('down', { size: 12 }));
  const draftControls = write ? h('div', { class: 'composer-drafts' },
    draftsButton, h('button', { type: 'button', class: 'chip-btn', onClick: () => { newDraft(draft); refreshRoute(); } }, icon('plus', { size: 14 }), 'New draft')) : null;
  const card = h('div', { class: 'composer-card' },
      // A brand's niche for its mark (hidden unless a brand shows it; styles.css "Brand details").
      niche,
      h('figure', { class: 'composer-quote' }, h('blockquote', null, `“${quote.text}”`), h('figcaption', null, `— ${quote.author}`)),
      banner,
      box,
      h('div', { class: 'composer-hint muted xs' }, modeHint, h('span', { class: 'composer-hint-sep', 'aria-hidden': 'true' }, ' · '), hint),
      draftControls,
      intakeSlot);
  const el = h('div', { class: 'composer' }, repoBar, card, gate, gateNews);
  // Files dropped (or an image pasted) on the prompt reach the new task's agent by path.
  attachPromptDrop(ctx, { box, prompt, label: 'Drop to add to the prompt', upload: draftAttachments(ctx, sandbox.id), onAttach: (items, place) => {
    // At the place kept when they came, in this composer; an upload that ends after the person
    // left still joins the draft, in the tray of the composer open then.
    const here = place && !destroyed;
    arriving = here;
    attachToDraft(draft, items);
    arriving = false;
    const paths = items.map((item) => item.path);
    if (here && items.every((item) => known.has(item.path))) place.insert(paths, draft.attached.filter((item) => paths.includes(item.path)));
  } });
  // Files arriving at their placeholder right now: attached from their paste's undo step on, not in
  // every step.
  let arriving = false;
  /**
   * The draft changed elsewhere: the tray shows the files it gained (in every undo step: they came
   * with no edit of this prompt).
   */
  function draftChanged(kind) {
    if (kind === 'retired') { refreshRoute(); return; }
    if (kind === 'starting') { renderBanner(); return; }
    learn();
    if (!arriving) prompt.adopt(draft.attached);
    prompt.refresh(); // numbers, or a thumbnail came
    renderTray();
  }
  renderTray();

  function renderChips() {
    const m = MODES.find((x) => x.id === mode);
    setChildren(modeChip, icon(m.icon, { size: 14 }), h('span', { class: 'sr-only' }, 'Mode: '), h('span', { class: 'chip-label' }, m.name), icon('down', { size: 12 }));
    modeChip.title = m.description;
    modeHint.textContent = mode !== AUTO ? m.description
      : workflowId === AUTO ? 'Jev picks goal or prompt mode and the workflow as the task starts.' : 'Jev picks goal or prompt mode as the task starts.';
    const wf = workflows.find((w) => w.id === workflowId);
    if (workflowId && workflowId !== AUTO && !wf && workflows.length) workflowId = AUTO; // deleted meanwhile
    const wfLabel = workflowId === AUTO ? 'Auto workflow' : wf ? wf.name : workflowId ? 'Workflow' : 'No workflow';
    setChildren(workflowChip, icon(workflowId === AUTO ? 'zap' : 'workflow', { size: 14 }), h('span', { class: 'sr-only' }, 'Workflow: '), h('span', { class: 'chip-label' }, wfLabel), icon('down', { size: 12 }));
    workflowChip.title = workflowId === AUTO ? 'Jev picks the workflow that fits, or none: features get a spec, research and questions do not' : wfLabel;
    const tasks = ctx.store.tasksOf(sandbox.id);
    const after = (tasks || []).find((t) => t.id === afterTaskId);
    if (afterTaskId && tasks && !after) {
      afterTaskId = ''; // gone (a kept draft waits for the list)
      // An open supertask card names "After #12": it answered a choice that is gone.
      // The keyboard in it lands in the prompt, as after a changed choice (startChanged).
      if (split) {
        const focused = split.el.contains(document.activeElement);
        clearSplit();
        if (focused) prompt.focus({ preventScroll: true });
      }
    }
    const rule = startRule ? ruleText(startRule) : '';
    // A kept time that has passed (a draft from yesterday) waits for the person instead: sending
    // it would be refused, and starting it now was not asked for.
    if (prepare && prepare.at && Date.parse(prepare.at) < Date.now() - 60e3) prepare = { at: null };
    const kind = startKind({ supertask, afterTaskId: after && after.id, rule, prepare });
    renderStartChip(afterChip, { kind, number: after && after.number, rule, at: prepare && prepare.at, prefix: 'Run after: ' });
    const at = prepare && prepare.at ? whenLabel(prepare.at) : '';
    afterChip.title = prepare ? (at ? `Starts by itself ${at}` : WHEN_I_DECIDE_HELP) : supertask ? SUPERTASK_HELP : rule ? `Starts by itself when ${rule}` : after ? `Runs after #${after.number} ${after.title} is done` : 'Starts right away; or pick a task to run after, or give a rule';
    // The send button says what it does: a prepared task is not started.
    startButton.setAttribute('aria-label', startAction());
    startButton.title = write ? `${startAction()} (${SUBMIT_KEYS})` : 'Requires write access';
    const found = findModel(picks.model);
    setChildren(modelChip, h('span', { class: 'sr-only' }, 'Model: '), h('span', { class: 'chip-label' }, found ? found.model.name : 'Random agent'), icon('down', { size: 12 }));
    modelChip.title = found ? `${found.provider.name} · ${found.model.name}` : `Agent: drawn for each task, ${RANDOM_AGENTS}`;
    // A model without effort levels (Haiku) hides the effort choice and sends none.
    effortChip.hidden = found?.model.efforts?.length === 0;
    const effort = findEffort(picks.effort);
    setChildren(effortChip, h('span', { class: 'sr-only' }, 'Effort: '), h('span', { class: 'chip-label' }, effort ? effort.name : 'Default effort'), icon('down', { size: 12 }));
    // Every choice shown here is the draft's.
    if (draft.mode !== mode || draft.workflowId !== workflowId || draft.afterTaskId !== afterTaskId || draft.startRule !== startRule || draft.supertask !== supertask || draft.prepare !== prepare) {
      Object.assign(draft, { mode, workflowId, afterTaskId, startRule, supertask, prepare });
      remember();
    }
  }

  function openModeMenu(anchor) {
    openMenu(anchor, MODES.map((m) => ({ label: m.name, icon: m.icon, description: m.description, checked: m.id === mode, onSelect: () => { mode = m.id; renderChips(); prompt.focus(); } })));
  }

  async function openWorkflowMenu(anchor) {
    // A menu opened right away still lists the sandbox's workflows: wait for their first read.
    await workflowsRead;
    if (!anchor.isConnected) return;
    const slug = encodeURIComponent(sandbox.slug);
    openMenu(anchor, [
      { label: 'Auto workflow', icon: 'zap', description: 'Jev picks the workflow that fits, or none: features get a spec, research and questions do not', checked: workflowId === AUTO, onSelect: () => { workflowId = AUTO; renderChips(); } },
      { label: 'No workflow', icon: 'x', description: 'The agent plans the work itself', checked: !workflowId, onSelect: () => { workflowId = ''; renderChips(); } },
      ...workflows.map((wf) => ({ label: `${wf.name}${wf.builtin ? ' (default)' : wf.scope === 'instance' ? ' (instance)' : ''}`, icon: 'workflow', description: wf.description || (Array.isArray(wf.steps) ? wf.steps.join(' → ') : null), checked: wf.id === workflowId, onSelect: () => { workflowId = wf.id; renderChips(); } })),
      // A playground's guest uses its workflows but manages none.
      ...(ctx.guest && ctx.guest() ? [] : [{ separator: true }, { label: 'Manage workflows…', icon: 'gear', onSelect: () => ctx.navigate(`/s/${slug}/workflows`) }]),
    ]);
  }

  /**
   * A new start choice: an open split or supertask card answered the old one (it names "After
   * #12" and its buttons would start the task differently), so it closes.
   */
  function startChanged() {
    if (split) clearSplit();
    renderChips();
    prompt.focus();
  }

  function openAfterMenu(anchor) {
    openStartMenu(anchor, ctx, sandbox, {
      kind: startKind({ supertask, afterTaskId, rule: startRule, prepare }),
      afterTaskId,
      at: prepare && prepare.at,
      onPick: ({ kind, task }) => {
        afterTaskId = kind === 'after' ? task.id : '';
        startRule = null;
        supertask = kind === 'supertask';
        prepare = kind === 'prepared' ? { at: null } : null;
        startChanged();
      },
      onRule: openRuleDialog,
      onTime: openTimeDialog,
    });
  }

  /** A start rule picked as conditions; the server checks it. */
  function openRuleDialog() {
    openRuleEditor({
      tasks: ctx.store.tasksOf(sandbox.id),
      value: startRule,
      onUse: (rule) => {
        startRule = rule;
        afterTaskId = '';
        supertask = false;
        prepare = null;
        startChanged();
      },
    });
  }

  /** What the send button does with the start choice. */
  function startAction() {
    if (!prepare) return 'Start task';
    return prepare.at ? 'Schedule task' : 'Prepare task';
  }

  /** At a time…: the task is prepared and starts by itself then. */
  function openTimeDialog() {
    openScheduleDialog({
      value: prepare && prepare.at,
      onUse: (at) => {
        prepare = { at };
        afterTaskId = '';
        startRule = null;
        supertask = false;
        startChanged();
      },
    });
  }

  function openModelMenu(anchor) {
    openMenu(anchor, modelMenuItems(picks.model, (id) => { picks.setModel(id); renderChips(); renderBanner(); prompt.focus(); }, place()));
  }

  function openEffortMenu(anchor) {
    openMenu(anchor, effortMenuItems(picks.model, picks.effort, (id) => { picks.setEffort(id); renderChips(); prompt.focus(); }));
  }


  // Preview: the prompt formatted, read-only, in the box's place; Edit (or a click) goes back.
  function setPreview(on) {
    if (on && !prompt.value.trim() && !unplaced().length) { toast('Nothing to preview yet.', { kind: 'info' }); return; }
    if (preview) { preview.destroy(); preview = null; }
    if (on) {
      // Each file shows where it sits in the formatted text.
      const { plain, paths } = prompt.model();
      let n = 0;
      const markdown = withoutMarks(plain).replace(new RegExp(ATOM, 'g'), () => `${FILE_MARK}${n++}${FILE_MARK_END}`);
      preview = createMarkdownEditor({ markdown, readOnly: true, frontmatter: false });
      // Each file shows where it sits in the formatted text, and opens from there.
      const shown = (item) => {
        const image = imageOf(item);
        const face = image ? h('img', { class: 'pi-preview-image', src: image, alt: item.name })
          : [icon('file', { size: 14 }), h('span', { class: 'pi-file-name' }, item.name)];
        return image || item.file
          ? h('button', { type: 'button', class: ['pi-preview-file', !image && 'pi-atom pi-file'], 'aria-label': `Open ${item.name}`, onClick: () => openFile(item.path) }, face)
          : h('span', { class: 'pi-atom pi-file', title: `${item.name}: attach it again to open it here` }, face);
      };
      placeFiles(preview.el, (i) => { const item = known.get(paths[i]); return item ? shown(item) : null; });
      // The files without a placeholder follow the text, as they are sent.
      const after = unplaced();
      setChildren(previewEl, preview.el, after.length ? h('div', { class: 'pi-preview-after', role: 'group', 'aria-label': 'Sent after the text' }, after.map(shown)) : null);
      previewEl.style.minHeight = `${prompt.el.offsetHeight}px`;
    } else {
      setChildren(previewEl, null);
    }
    previewEl.hidden = !on;
    prompt.hidden = on;
    box.classList.toggle('previewing', on);
    previewButton.setAttribute('aria-pressed', String(on));
    previewButton.title = on ? 'Back to editing the prompt' : 'Preview: the prompt formatted';
    if (!on) prompt.focus();
  }
  previewButton.addEventListener('click', () => setPreview(prompt.hidden === false));
  previewEl.addEventListener('dblclick', () => setPreview(false));
  previewEl.addEventListener('keydown', (event) => {
    // Enter on a file's button opens the file; only the Preview's own Enter goes back.
    if (event.key === 'Enter' && !event.metaKey && !event.ctrlKey && event.target !== previewEl) return;
    if (event.key === 'Escape' || (event.key === 'Enter' && !event.metaKey && !event.ctrlKey)) { event.preventDefault(); setPreview(false); }
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) { event.preventDefault(); start(); }
  });

  // The superadmin is reminded while no recovery code exists.
  let recovery = null;
  const me0 = ctx.store.state.me;
  if (me0 && me0.user && me0.user.is_superadmin) {
    ctx.api.get('/api/auth/recovery').then((state) => { recovery = state; if (!destroyed) renderBanner(); }).catch(() => {});
  }

  let gateKey = '';
  let opening = false;
  // The gate offered Start onboarding in this view: opening the task then is news to say.
  let offered = false;
  function renderBanner() {
    const sb = ctx.store.sandboxById(sandbox.id) || sandbox;
    const items = [];
    const me = ctx.store.state.me;
    if (me && me.user && me.user.is_superadmin && recovery && !recovery.available) {
      items.push(h('div', { class: 'banner banner-danger' }, icon('warn'),
        h('span', { class: 'banner-text' }, h('strong', null, recovery.locked ? 'Password recovery is disabled. ' : 'No recovery code yet. '), 'Without a recovery code a forgotten superadmin password cannot be reset.'),
        h('a', { class: 'btn btn-sm', href: href('/admin/users'), dataset: { route: '/admin/users' } }, 'Generate one')));
    }
    // Onboarding is mandatory: while it is `pending` or `preparing` the page
    // shows only the onboarding message, never the task input; the composer stays built, hidden.
    const preparing = sb.onboarding === 'pending' || sb.onboarding === 'preparing';
    const wasGated = !gate.hidden;
    // The onboarding task: `undefined` while the sandbox's tasks are not known (not read yet, or
    // reading them failed), `null` when they are and it is not among them.
    const list = ctx.store.tasksOf(sb.id);
    const prep = !preparing ? null : !list || ctx.store.tasksError(sb.id) ? undefined : list.find((t) => t.origin === 'onboarding') || null;
    if (sb.onboarding === 'pending') loadPlan(prep);
    // Rebuilt only when what it says changes (task events are frequent), and a rebuild keeps the
    // keyboard on its action.
    // While onboarding runs the page opens its task, where the session is: no message
    // stands in between, only a loading state until the task is known.
    const shown = sb.onboarding === 'pending'
      ? [onboardingStarts.has(sb.id) || [prep && prep.title, plans.get(planKey(prep)), branchOf(sb)]]
      : [prep === undefined ? (ctx.store.tasksError(sb.id) ? 'unknown' : 'loading') : prep ? 'open' : 'missing'];
    const connected = claudeConnected(me);
    const key = preparing ? JSON.stringify([sb.onboarding, sb.name, sb.slug, sb.access, prep && prep.number, prep && prep.status, connected, ...shown]) : '';
    if (key !== gateKey) {
      const before = gateKey ? JSON.parse(gateKey)[0] : null;
      const hadFocus = gate.contains(document.activeElement);
      setChildren(gate, preparing ? onboardingGate(sb, prep) : null);
      if (hadFocus && preparing) focusGate();
      // Onboarding finished: said in words (a start has its toast, an opened task speaks itself).
      if (before && before !== (preparing ? sb.onboarding : null)) {
        gateNews.textContent = preparing ? '' : 'Onboarding finished: the task box is ready.';
      }
    }
    gateKey = key;
    gate.hidden = !preparing;
    gate.setAttribute('aria-busy', String(Boolean(gate.querySelector('.onboarding-gate-loading'))));
    if (sb.onboarding === 'pending') offered = true;
    if (sb.onboarding === 'preparing' && prep) openOnboarding(sb, prep);
    card.hidden = preparing;
    el.classList.toggle('gated', preparing);
    if (!write) items.push(h('div', { class: 'banner' }, icon('lock'), h('span', { class: 'banner-text' }, 'Read-only (GitHub: read). You can watch tasks but not start them.')));
    // With an empty pool, offer the subscription the current model needs (Asari's needs none).
    else if (!connected && !codexConnected(me) && !antigravityConnected(me) && !preparing && !onAsari()) {
      items.push(connectAccountStep(me, 'Tasks start once one is usable.', findModel(picks.model)?.provider.harness));
    }
    setChildren(banner, items);
    startButton.disabled = !write || draft.starting;
    startButton.classList.toggle('busy', draft.starting);
    prompt.disabled = !write;
    prompt.readOnly = draft.starting;
    for (const control of [modeChip, workflowChip, afterChip, modelChip, effortChip]) control.disabled = draft.starting;
    startButton.title = !write ? 'Requires write access' : `${startAction()} (${SUBMIT_KEYS})`;
    // Onboarding landed while the page was open: the task box is ready for typing, unless the
    // person is busy elsewhere on the page.
    if (wasGated && !preparing && el.isConnected) {
      const idle = document.activeElement === document.body || el.contains(document.activeElement) || !document.activeElement;
      if (idle && !prompt.disabled && !isPhone()) prompt.focus();
    }
  }

  const branchOf = (sb) => (sb.profile && sb.profile.integration_branch) || baseBranch;

  /**
   * Opens the running onboarding's task in this page's place, once. Later than the
   * render that asks for it: the router mounts views synchronously, and this one may be mid-mount.
   */
  function openOnboarding(sb, prep) {
    // A view already left acts on nothing: its timer would take back the announcement of the page
    // that did open the task, and the start would then say so a second time.
    if (opening || destroyed) return;
    opening = true;
    // Said by this page: a start running meanwhile (pressed here or in a composer since left) says
    // nothing of its own.
    if (offered) onboardingAnnounced.add(sb.id);
    setTimeout(() => {
      if (destroyed || !el.isConnected) { opening = false; if (offered) onboardingAnnounced.delete(sb.id); return; }
      // Started here or elsewhere while this page offered it: a toast outlives the page it leaves.
      if (offered) toast(`Onboarding started: opened #${prep.number}.`, { kind: 'ok' });
      ctx.navigate(`/s/${encodeURIComponent(sb.slug)}/t/${prep.number}`, { replace: true });
      // A view kept after the navigation (none is today) may open it again.
      if (!destroyed) opening = false;
    }, 0);
  }

  // What exactly onboarding will do, `{ title, steps }`, whichever kind it is (`onboarding_prompt`
  // or `environment_prompt`): its task's own plan, or before that task exists (it is created when
  // onboarding starts) the plan it will get. Per task id, or `''` while there is no task.
  // `null` while it loads, `false` when it could not be read.
  const plans = new Map();
  const planKey = (task) => (task ? task.id : '');
  let destroyed = false;
  function loadPlan(task) {
    const key = planKey(task);
    if (plans.has(key)) return;
    plans.set(key, null);
    ctx.api.get(`/api/sandboxes/${enc(sandbox.id)}/onboarding/plan`)
      .then((plan) => {
        const steps = plan && Array.isArray(plan.steps) ? plan.steps.filter(Boolean) : [];
        plans.set(key, steps.length ? { title: plan.title, steps } : false);
      })
      .catch(() => plans.set(key, false))
      .finally(() => { if (!destroyed) renderBanner(); });
  }

  /**
   * What onboarding will do and its one action, Start onboarding; then a loading state until its
   * task opens. Only a task that cannot be read or is missing is said in words.
   */
  function onboardingGate(sb, prep) {
    const titleId = `onboarding-gate-${sandbox.id}`;
    const path = prep ? `/s/${encodeURIComponent(sb.slug)}/t/${prep.number}` : null;
    const ready = `The task box appears here by itself once it has finished and the repository passes the ${BRAND.name} format check.`;
    const loading = (title, line) => [
      h('h2', { id: titleId, class: 'onboarding-gate-title', tabindex: -1 }, title),
      h('p', null, line),
      // The region is `aria-busy` and its line says what loads: the bars are drawn only.
      h('div', { class: 'onboarding-gate-loading' }, skeleton(line, 3, { announce: false })),
    ];
    if (sb.onboarding === 'pending' && onboardingStarts.has(sb.id)) {
      return loading(`Starting onboarding ${sb.name}`, `${BRAND.name} is starting the agent’s session; it opens here in a moment.`);
    }
    if (sb.onboarding === 'preparing') {
      if (prep) return loading(`Opening onboarding ${sb.name}`, `Opening #${prep.number}, where the agent prepares this sandbox.`);
      if (prep === undefined && !ctx.store.tasksError(sb.id)) return loading(`Opening onboarding ${sb.name}`, 'Opening the onboarding task.');
      const title = h('h2', { id: titleId, class: 'onboarding-gate-title', tabindex: -1 }, `Onboarding ${sb.name}`);
      // The server's own reading of a preparing sandbox (`onboarding_status`), in the page's words.
      if (prep === undefined) return [title, h('p', null, `An agent is setting up this sandbox and adapting the repository to the ${BRAND.name} standards. ${ready}`)];
      return [title,
        h('p', null, 'The onboarding task is missing, so onboarding cannot finish by itself.'),
        h('p', { class: 'muted' }, allows(sb.access, 'admin')
          ? `As an administrator you can end the wait through the API: POST /api/sandboxes/${sb.id}/onboarding/skip.`
          : 'An administrator of this sandbox can end the wait.')];
    }
    const plan = plans.get(planKey(prep));
    const intro = 'Onboarding is one task an agent runs before any other in this sandbox';
    // Onboarding runs an agent: connecting Claude is its first step. A
    // start that failed before (for want of an account, or for a reason from before it was told
    // apart) is offered again once one is connected.
    const connected = claudeConnected(ctx.store.state.me);
    const failed = prep && typeof prep.status === 'string' && prep.status.startsWith('failed_');
    const start = failed ? 'Retry onboarding' : 'Start onboarding';
    return [
      h('h2', { id: titleId, class: 'onboarding-gate-title', tabindex: -1 }, `Onboard ${sb.name} first`),
      h('p', null, prep
        ? [`${intro}: `, h('a', { href: href(path), dataset: { route: path } }, `#${prep.number} ${prep.title}`), '. Its plan:']
        : plan ? `${intro}: ${plan.title}. Its plan:` : `${intro}.`),
      plan ? h('ol', { class: 'onboarding-gate-steps' }, plan.steps.map((step) => h('li', null, step)))
        : plan === null ? skeleton('Loading what onboarding will do…', 4) : null,
      h('p', null, `It changes documentation, configuration and CI only, never application code, and any change reaches ${branchOf(sb)} through a pull request. ${ready}`),
      connected ? null : connectAccountStep(ctx.store.state.me, 'Onboarding starts once one is usable.'),
      failed ? h('p', { class: 'onboarding-gate-failed' }, prep.status === 'failed_no_account'
        ? `Onboarding couldn’t start because no Claude account was usable.${connected ? ' One is usable now.' : ''}`
        : 'Onboarding couldn’t start last time.') : null,
      allows(sb.access, 'write')
        ? h('button', { type: 'button', class: 'btn btn-primary', disabled: !connected, title: connected ? null : 'Connect Claude first', onClick: () => approveOnboarding() }, start)
        : h('p', { class: 'muted' }, 'Someone with write access to the repository starts it here.'),
    ];
  }

  // One start per press: a double click must not send two approvals (singleFlight).
  // The gate loads at once and nothing in it can be pressed again; the approval answers once the
  // task's run has started, and the page then opens that task.
  const approveOnboarding = singleFlight(async () => {
    const away = () => !gate.contains(document.activeElement) && document.activeElement !== document.body && document.activeElement;
    if (onboardingStarts.has(sandbox.id)) return;
    const changed = () => onboardingStartsChanged.dispatchEvent(new Event('change'));
    onboardingStarts.add(sandbox.id);
    onboardingAnnounced.delete(sandbox.id);
    changed();
    await act(null, async () => {
      const updated = await ctx.api.post(`/api/sandboxes/${enc(sandbox.id)}/onboarding/approve`);
      await ctx.store.loadTasks(sandbox.id).catch(() => null);
      if (updated && updated.id) ctx.store.upsertSandbox(updated);
    }, {
      // A page opening the task (this one, or the one mounted again since) says so itself;
      // otherwise (the task could not be read, or no page offered it) this does.
      ok: () => !onboardingAnnounced.has(sandbox.id) && 'Onboarding started.',
      fail: 'Couldn’t start onboarding',
    });
    onboardingStarts.delete(sandbox.id);
    onboardingAnnounced.delete(sandbox.id);
    changed();
    // Back as it was (a failure), or a task that could not be read: the keyboard goes back to the
    // gate, unless the person moved it elsewhere while the start ran.
    if (!destroyed && !opening && !away()) focusGate();
  });

  /** Puts the keyboard on the gate's action, else its heading. */
  function focusGate() {
    const target = gate.querySelector('.btn') || gate.querySelector('h2');
    if (target) target.focus();
  }

  /** Whether the chosen model runs on Asari AI, on the project's key and no subscription. */
  function onAsari() {
    return findModel(picks.model)?.provider.id === 'asari';
  }

  /**
   * The request body of a new task with the composer's choices (`auto`: Jev decides);
   * `text` is the prompt as sent, its files in it.
   */
  function bodyFor(text, title) {
    const body = { prompt: text, mode };
    if (title) body.title = title;
    if (workflowId) body.workflow_id = workflowId;
    Object.assign(body, modelFields(picks.model));
    if (picks.effort) body.effort = picks.effort;
    return body;
  }

  async function createTask(body) {
    const task = await ctx.api.post(`/api/sandboxes/${enc(sandbox.id)}/tasks`, body);
    ctx.store.upsertTask(task);
    return task;
  }

  function opened(task) {
    const selected = draftFor(userId, sandbox.id) === draft;
    clearDraft(draft);
    if (selected) ctx.navigate(`/s/${encodeURIComponent(sandbox.slug)}/t/${task.number}`);
  }

  function clearSplit() {
    if (split) split.cancel();
    split = null;
    setChildren(intakeSlot, null);
  }

  // ---- working: the ↑ button spins at once; after a moment the box shimmers and a status line
  // below it says what is happening, so a quick answer never flashes and a slow one never looks
  // frozen. The prompt stays as it is (read-only) while it is being read.
  let status = null;
  let showTimer = 0;
  const autoStage = () => (mode === AUTO || workflowId === AUTO ? 'Choosing mode and workflow…' : prepare ? 'Preparing the task…' : 'Starting the task…');
  function working(text) {
    setDraftStarting(draft, true);
    if (status) { status.stage(text); return; }
    status = intakeStatus(text);
    clearTimeout(showTimer);
    showTimer = setTimeout(() => {
      if (!status) return;
      box.classList.add('thinking');
      setChildren(intakeSlot, status.el);
    }, 150);
  }
  function idle() {
    setDraftStarting(draft, false);
    clearTimeout(showTimer);
    box.classList.remove('thinking');
    if (status && intakeSlot.contains(status.el)) setChildren(intakeSlot, null);
    status = null;
    renderBanner();
  }

  /** Runs a creation chosen on the split card, with the working state. */
  async function busyRun(stage, work) {
    clearSplit();
    working(stage);
    await act(null, work, { fail: 'Couldn’t start the task' });
    idle();
  }

  /**
   * The gentle split card, below the box: parallel tasks, a chain, or one task. `text`
   * is the request's words (its files left out), `value` the prompt as sent; split tasks each get
   * the files after their text.
   */
  function showSplit(text, value) {
    split = splitCard(ctx, sandbox, text, {
      create: (list, chain) => busyRun(chain ? `Creating a chain of ${list.length} tasks…` : `Creating ${list.length} tasks…`, async () => {
        let first = null;
        let previous = null;
        for (const item of list) {
          const body = bodyFor(withAttachments(item.prompt, draft.attached), item.title);
          if (chain && previous) body.after_task_id = previous.id;
          const task = await createTask(body);
          first = first || task;
          previous = task;
        }
        toast(chain ? `Created a chain of ${list.length} tasks: each starts when the one before is done.` : `Created ${list.length} tasks.`, { kind: 'ok' });
        opened(first);
      }),
      keep: () => busyRun(autoStage(), async () => opened(await createTask(bodyFor(value)))),
      close: () => clearSplit(),
      // A task of another agent runs without a Claude account, and so does a
      // Random one while Codex or Antigravity is usable.
      codex: Boolean(bodyFor(value).harness) || onAsari() || (!findModel(picks.model) && (codexConnected(ctx.store.state.me) || antigravityConnected(ctx.store.state.me))),
    });
    setChildren(intakeSlot, split.el);
    const calm = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    split.el.scrollIntoView({ block: 'nearest', behavior: calm ? 'auto' : 'smooth' });
  }

  /** The body of the task as the person chose to start it: now, after a task, by a rule, as a supertask or prepared. */
  function chosenBody(value) {
    const body = bodyFor(value);
    if (afterTaskId) body.after_task_id = afterTaskId;
    if (startRule) body.start_rule = ruleText(startRule);
    if (supertask) body.supertask = true;
    if (prepare && prepare.at) body.start_at = prepare.at;
    else if (prepare) body.prepared = true;
    return body;
  }

  /**
   * The supertask proposal, below the box: broad work started now, after a task or by
   * a rule. A supertask cannot also wait for a task or a rule, so it replaces that choice.
   */
  function showSupertask(value) {
    const after = afterTaskId && (ctx.store.tasksOf(sandbox.id) || []).find((t) => t.id === afterTaskId);
    // The start chip's own label ("After #?" while the tasks are read).
    const replaces = afterTaskId ? `After #${after ? after.number : '?'}` : startRule ? `When ${ruleText(startRule)}` : '';
    split = supertaskCard({
      replaces,
      run: () => busyRun(autoStage(), async () => opened(await createTask({ ...bodyFor(value), supertask: true }))),
      keep: () => busyRun(autoStage(), async () => opened(await createTask(chosenBody(value)))),
      close: () => clearSplit(),
    });
    setChildren(intakeSlot, split.el);
    const calm = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    split.el.scrollIntoView({ block: 'nearest', behavior: calm ? 'auto' : 'smooth' });
    split.focus();
  }

  // One task per press: two presses must not start two sessions (singleFlight).
  const start = singleFlight(async () => {
    const text = prompt.text().trim();
    const value = withAttachments(prompt.value.trim(), unplaced());
    if (!text) { if (prompt.hidden) setPreview(false); prompt.focus(); toast('Write a prompt first.', { kind: 'warn' }); return; }
    if (split || prompt.disabled) return; // the card is open (its buttons decide), or starting is blocked
    // Started from this composer before the person left and came back: not twice.
    if (draft.starting) { toast('This task is already starting.', { kind: 'info' }); return; }
    try {
      // A request mixing separate workstreams gets the split card first; a chosen "Run after"
      // already decided how the work is scheduled. Broad work started another way gets the
      // supertask proposal; a supertask or a prepared task is one task by intent and
      // is never stopped. The check never blocks for long (≤ 4 s).
      if (!supertask && !prepare) {
        working('Reading your request…');
        const verdict = await checkRequest(ctx, sandbox, text);
        if (verdict.several && !afterTaskId && !startRule) {
          showSplit(text, value);
          return;
        }
        if (verdict.supertask) {
          showSupertask(value);
          return;
        }
      }
      working(autoStage());
      opened(await createTask(chosenBody(value)));
    } catch (error) {
      errorToast(error, 'Couldn’t start the task');
    } finally {
      idle();
    }
  });

  startButton.addEventListener('click', start);


  renderChips();

  destroyers.push(ctx.store.on('sandboxes', renderBanner));
  destroyers.push(ctx.store.on('me', renderBanner));
  // A kept "Run after" shows once the sandbox's tasks are read.
  destroyers.push(ctx.store.on('tasks', (sid) => { if (sid === sandbox.id) { renderBanner(); if (afterTaskId) renderChips(); } }));
  destroyers.push(onDraftChange(draft, draftChanged));
  const onStarts = () => { if (!destroyed) renderBanner(); };
  onboardingStartsChanged.addEventListener('change', onStarts);
  destroyers.push(() => onboardingStartsChanged.removeEventListener('change', onStarts));
  renderBanner();

  return {
    el,
    start() {
      // While onboarding comes first the keyboard lands on its action.
      if (!isPhone()) {
        if (card.hidden) focusGate();
        else if (!prompt.disabled) prompt.focus();
      }
      if (!stopSmoke) stopSmoke = brandSmoke(niche); // the brand's smoke, when its niche shows (brandfx.js)
    },
    destroy() { destroyed = true; forgetUrls(); remember({ now: true }); destroyers.forEach((off) => off()); if (stopSmoke) stopSmoke(); clearTimeout(showTimer); clearSplit(); if (preview) preview.destroy(); },
  };
}
