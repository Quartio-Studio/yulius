import { test, type Browser } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, DRAG_GRIP, DRAG_HINT, editorShown, failOnPageErrors, MONACO_LOAD_MS, mock, pageErrors, tabGrips, bobClick, dropFiles, openBobWindow, openEditor, showSource } from './support.ts';

failOnPageErrors();

test('a file from the tree opens in an editor tab', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);

  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'README.md').click();
  // The first file loads Monaco: a condition with the cold load's budget, not the tab's 5 s (#356).
  await editorShown(browser);
  await showSource(screen);

  await expect(screen.getByRole('tab', /^README\.md/)).toHaveAttribute('aria-selected', 'true');
  await expect(screen.getByRole('textbox', 'Editor content')).toBeAttached();

  const folder = tree.getByRole('treeitem', /src$/);
  await expect(folder).toHaveAttribute('aria-expanded', 'false');
  await folder.click();
  await expect(folder).toHaveAttribute('aria-expanded', 'true');
});

// #394: Monaco's main chunk sets `window.monaco` long before the chunk that registers five of its
// services (ICodeLensCache, IInlayHintsCache…) has run, and the first editor fixes the services
// every editor gets. A file opened while Monaco loads must wait for all of it, not create an
// editor from the half-loaded `window.monaco`.
test('a second file opened while the editor loads waits for all of Monaco: one editor, no errors', async ({ app, browser, screen }) => {
  let release = () => {};
  const held = new Promise<void>((resolve) => { release = resolve; });
  let holds = 0;
  // The chunk that registers the services (`grep -l ICodeLensCache vendor/monaco/vs/*.js`): if a
  // Monaco update renames it, `holds` stays 0 and this test says so instead of holding nothing.
  await browser.route(/\/vendor\/monaco\/vs\/toggleHighContrast-[^/]*\.js$/, async (route) => { holds += 1; await held; await route.continue(); });
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'README.md').click();
  // Monaco's main chunk has run (it sets `window.monaco`); its services chunk is held back.
  await expect.poll(() => browser.evaluate(() => 'monaco' in window), { timeout: MONACO_LOAD_MS }).toBe(true);
  expect(holds, 'the services chunk was held back').toBe(1);
  await tree.getByRole('treeitem', 'AGENTS.md').click();
  release();
  await editorShown(browser);
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toBeVisible();
  await expect(screen.getByRole('tab', /^README\.md/)).toBeVisible();
  expect(await browser.evaluate(() => document.querySelectorAll('.ed-host .monaco-editor').length)).toBe(1);
  // The code lens and inlay hint contributions are made when the browser is idle; asked for by id,
  // they are made at once, and throw without their services.
  expect(await browser.evaluate(() => {
    type Ed = { getContribution(id: string): unknown };
    const [ed] = (window as unknown as { monaco: { editor: { getEditors(): Ed[] } } }).monaco.editor.getEditors();
    return ['css.editor.codeLens', 'editor.contrib.InlayHints'].map((id) => {
      try { return ed.getContribution(id) ? 'made' : 'missing'; } catch (error) { return String(error); }
    });
  })).toEqual(['made', 'made']);
});

type HeldMock = Window & { __yuliusMock: { held: Promise<void>; release(): void; repoFile(sandbox: string, path: string, text: string, root?: string): void } };
const releaseReads = (browser: Browser) => browser.evaluate(() => (window as unknown as HeldMock).__yuliusMock.release());
/** Holds the file reads again (the page was opened with them held, then released). */
const holdReads = (browser: Browser) => browser.evaluate(() => {
  const mock = (window as unknown as HeldMock).__yuliusMock;
  mock.held = new Promise((resolve) => { mock.release = () => resolve(); });
});
const tabPaths = (browser: Browser) => browser.evaluate(() => [...document.querySelectorAll('.ed-tab')].map((tab) => (tab as HTMLElement).dataset.path));

// #534 (SPEC-166): a file opened again before its first open showed it (a double-click on its row)
// waits for that open: one tab, while Monaco loads and after. The file reads are held so both
// clicks land before either read ends; the next file's read starts after they are answered.
test('a file clicked twice before its tab shows opens one tab, while the editor loads and after', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&hold=/api/sandboxes/sb_studio/files/content'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'AGENTS.md').dblclick();
  await releaseReads(browser);
  await editorShown(browser);
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toHaveAttribute('aria-selected', 'true');
  await tree.getByRole('treeitem', 'README.md').click();
  await expect(screen.getByRole('tab', /^README\.md/)).toHaveAttribute('aria-selected', 'true');
  expect(await tabPaths(browser)).toEqual(['AGENTS.md', 'README.md']);

  // Monaco loaded: a double-click is still two opens.
  await holdReads(browser);
  for (const folder of [/\bsrc$/, /\bapi$/]) {
    await tree.getByRole('treeitem', folder).click();
    await expect(tree.getByRole('treeitem', folder)).toHaveAttribute('aria-expanded', 'true');
  }
  await tree.getByRole('treeitem', 'checkout.rs').dblclick();
  await releaseReads(browser);
  await expect(screen.getByRole('tab', /^checkout\.rs/)).toHaveAttribute('aria-selected', 'true');
  for (const folder of [/\bdocs$/, /\bspecs$/]) {
    await tree.getByRole('treeitem', folder).click();
    await expect(tree.getByRole('treeitem', folder)).toHaveAttribute('aria-expanded', 'true');
  }
  await tree.getByRole('treeitem', '2026-10-10-improve-the-code.md').click();
  await expect(screen.getByRole('tab', /^2026-10-10-improve-the-code\.md/)).toHaveAttribute('aria-selected', 'true');
  expect(await tabPaths(browser)).toEqual(['AGENTS.md', 'README.md', 'src/api/checkout.rs', 'docs/specs/2026-10-10-improve-the-code.md']);
  expect(await browser.evaluate(() => document.querySelectorAll('.ed-host .monaco-editor').length)).toBe(1);
});

// SPEC-166 review: a path being opened in one folder is another file in the next folder. Its open,
// still on its way when the folder changes, neither shows nor stands in for the new folder's file.
test('a file opened while the folder switches shows the new folder’s file', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&hold=/api/sandboxes/sb_studio/files/content'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'AGENTS.md').click();
  await releaseReads(browser);
  await editorShown(browser);
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toHaveAttribute('aria-selected', 'true');
  const task = await browser.evaluate(() => (document.querySelector('select[aria-label="Folder"] option[value^="task:"]') as HTMLOptionElement).value);
  await browser.evaluate((root) => (window as unknown as HeldMock).__yuliusMock.repoFile('sb_studio', 'README.md', '# The task worktree\n', root), task);

  await holdReads(browser);
  await tree.getByRole('treeitem', 'README.md').click();
  // The Folder select, as the person changes it (no unsaved files: no question asked).
  await browser.evaluate((root) => {
    const select = document.querySelector('select[aria-label="Folder"]') as HTMLSelectElement;
    select.value = root;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  }, task);
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toHaveCount(0);
  await tree.getByRole('treeitem', 'README.md').click();
  await releaseReads(browser);
  await expect(screen.getByRole('tab', /^README\.md/)).toHaveAttribute('aria-selected', 'true');
  await expect.poll(() => browser.evaluate(() => (window as unknown as { monaco: { editor: { getEditors(): { getValue(): string }[] } } }).monaco.editor.getEditors()[0].getValue())).toBe('# The task worktree\n');
  // Its own text from the start: not the other folder's, reloaded as if changed on disk.
  expect(await browser.evaluate(() => document.body.innerText.includes('changed on disk and was reloaded'))).toBe(false);
  expect(await tabPaths(browser)).toEqual(['README.md']);
});

// Review of SPEC-148: one creation shared by every opening must not keep a failure: the next
// file opened makes the editor again, as before the creation was shared. Made once: a failure
// after Monaco made the editor (its setup threw) leaves no second editor behind.
for (const [where, when] of [['the editor could not be made', 'create'], ['the made editor could not be set up', 'setup']] as const) {
  test(`a file opened after ${where} makes it then, once`, async ({ app, browser, screen }) => {
    await browser.addInitScript((point) => {
      type Editor = { addCommand: (...args: unknown[]) => unknown };
      type Api = { editor: { create: (...args: unknown[]) => Editor; e2eOnce?: boolean } };
      let api: Api | undefined;
      let failed = false;
      const fail = () => { failed = true; throw new Error('the editor could not be made (on purpose)'); };
      // Monaco sets `window.monaco` (twice: its main chunk, then editor.main): its first editor fails.
      Object.defineProperty(window, 'monaco', { configurable: true, get: () => api, set: (next: Api) => {
        api = next;
        if (next.editor.e2eOnce) return;
        const create = next.editor.create;
        next.editor.create = (...args: unknown[]) => {
          if (!failed && point === 'create') fail();
          const made = create.apply(next.editor, args);
          if (!failed && point === 'setup') {
            const addCommand = made.addCommand;
            made.addCommand = () => { made.addCommand = addCommand; return fail(); };
          }
          return made;
        };
        next.editor.e2eOnce = true;
      } });
    }, when);
    await app.open(mock('/s/studio/t/12'));
    await openEditor(screen);
    const readme = screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md');
    await readme.click();
    // The failure is the page's (an unhandled rejection of the click); expected here, then cleared.
    const errors = () => browser.evaluate(() => (window as unknown as { __e2eErrors: string[] }).__e2eErrors);
    await expect.poll(errors, { timeout: MONACO_LOAD_MS }).toEqual([expect.stringContaining('the editor could not be made (on purpose)')]);
    await browser.evaluate(() => { (window as unknown as { __e2eErrors: string[] }).__e2eErrors.splice(0); });
    await readme.click();
    await editorShown(browser);
    await expect(screen.getByRole('tab', /^README\.md/)).toHaveAttribute('aria-selected', 'true');
    expect(await browser.evaluate(() => document.querySelectorAll('.ed-host .monaco-editor').length)).toBe(1);
  });
}

type WithMonaco = Window & { monaco: { editor: { getEditors(): { getRawOptions(): { wordWrap?: string } }[] } } };

/** The open editor's word wrap as Monaco has it ('on' or 'off'). */
const monacoWordWrap = (browser: Browser) =>
  browser.evaluate(() => (window as unknown as WithMonaco).monaco.editor.getEditors()[0].getRawOptions().wordWrap ?? 'off');

// F 2026-10-09: "In editor I should be able to select whether to break lines or not."
test('word wrap turns on and off from the toolbar and Alt+Z, and stays after a reload', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await showSource(screen);
  const content = screen.getByRole('textbox', 'Editor content');
  await expect(content).toBeAttached();

  const wrap = screen.getByRole('button', 'Word wrap');
  await expect(wrap).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(() => monacoWordWrap(browser)).toBe('off');

  await wrap.click();
  await expect(wrap).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(() => monacoWordWrap(browser)).toBe('on');

  // As in VS Code: Alt+Z (⌥Z) in the editor.
  await content.focus();
  await browser.keyboard.press('Alt+z');
  await expect(wrap).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(() => monacoWordWrap(browser)).toBe('off');
  await browser.keyboard.press('Alt+z');
  await expect(wrap).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(() => monacoWordWrap(browser)).toBe('on');
  // The shortcut toggles; it never types into the file (a typed character would mark it modified).
  await expect(screen.getByRole('tab', 'README.md')).toHaveAttribute('aria-selected', 'true');
  // The editor with its toolbar passes WCAG A/AA (explorer rows are 24 px targets).
  expect(await axeViolations(browser)).toEqual([]);

  // Kept in this browser: after a reload the editor opens wrapped.
  await browser.reload();
  await screen.getByRole('button', 'Editor').click();
  await expect(screen.getByRole('button', 'Word wrap')).toHaveAttribute('aria-pressed', 'true');
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await showSource(screen);
  await expect(screen.getByRole('textbox', 'Editor content')).toBeAttached();
  await expect.poll(() => monacoWordWrap(browser)).toBe('on');
});

// #325: Monaco on Chromium types through an EditContext on a plain div (not a textarea), and a
// task terminal that shows late must leave the keyboard there too.
test('the task terminal showing late does not take the keys typed into the Editor', async ({ app, browser, screen }) => {
  type Hold = { __yuliusHoldTerminal?: Promise<void>; __releaseTerminal?: () => void };
  await browser.addInitScript(() => {
    const w = window as unknown as Hold;
    w.__yuliusHoldTerminal = new Promise<void>((resolve) => { w.__releaseTerminal = resolve; });
  });
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await showSource(screen);
  const content = screen.getByRole('textbox', 'Editor content');
  await expect(content).toBeAttached();
  // The file has loaded: keys typed before it arrives are replaced by its content (SPEC-082
  // TST-003; before, the test typed into the empty model about one run in three).
  const text = () => browser.evaluate(() => (window as unknown as { monaco: { editor: { getEditors(): { getValue(): string }[] } } }).monaco.editor.getEditors()[0]?.getValue() ?? '');
  await expect.poll(text).toMatch(/^# studio/);
  await content.focus();
  await browser.keyboard.press('Control+Home');
  await browser.keyboard.type('abc');
  await browser.evaluate(() => (window as unknown as Hold).__releaseTerminal?.());
  await expect.poll(() => browser.evaluate(() => document.querySelector('.taskview .term-pending') === null)).toBe(true);
  await browser.keyboard.type('def');
  await expect.poll(text).toMatch(/^abcdef# studio/);
  expect(await browser.evaluate(() => document.activeElement?.closest('.monaco-editor') != null)).toBe(true);
});

// ---- SPEC-127: the notepad's smooth selection and teammates' presence, in the Editor.

type Ed = {
  setSelection(range: { startLineNumber: number; startColumn: number; endLineNumber: number; endColumn: number }): void;
  setScrollTop(top: number): void;
  revealLine(line: number): void;
  focus(): void;
  getModel(): { getValue(): string; getOffsetAt(position: { lineNumber: number; column: number }): number } | null;
  executeEdits(source: string, edits: { range: unknown; text: string }[]): void;
};
type EdWindow = Window & { monaco: { editor: { getEditors(): Ed[] }; Range: new (a: number, b: number, c: number, d: number) => unknown } };

/** A file of 200 lines, the fifth long enough to wrap. */
const LONG = Array.from({ length: 200 }, (_, i) => (i === 4 ? `long ${'word '.repeat(120)}end` : `line ${i + 1} of the long file`)).join('\n');

/** Opens the Editor with `long.md` (set in the mock repository first). */
async function openLong(app: { open(url: string): Promise<void> }, browser: Browser, screen: import('@e2e-dev/web').Screen, options = '') {
  await app.open(mock('/s/studio/t/12', options));
  await browser.evaluate((text) => (window as unknown as { __yuliusMock: { repoFile(s: string, p: string, t: string): void } }).__yuliusMock.repoFile('sb_studio', 'long.md', text), LONG);
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'long.md').click();
  await editorShown(browser);
  await expect(screen.getByRole('tab', /^long\.md/)).toHaveAttribute('aria-selected', 'true');
  await showSource(screen);
  await expect.poll(() => browser.evaluate(() => (window as unknown as EdWindow).monaco.editor.getEditors()[0].getModel()?.getValue().length ?? 0)).toBe(LONG.length);
}

const select = (browser: Browser, range: [number, number, number, number]) =>
  browser.evaluate(([a, b, c, d]) => {
    const ed = (window as unknown as EdWindow).monaco.editor.getEditors()[0];
    ed.focus();
    ed.setSelection({ startLineNumber: a, startColumn: b, endLineNumber: c, endColumn: d });
  }, range);

/**
 * The person's selection as Monaco lays it out (its boxes, see-through) and as drawn (the shapes
 * shown), in whole pixels of the window, top to bottom.
 */
const ownSelection = (browser: Browser) => browser.evaluate(() => {
  const root = document.querySelector('.ed-host .monaco-editor');
  const rect = (el: Element) => { const r = el.getBoundingClientRect(); return [Math.round(r.left), Math.round(r.top), Math.round(r.width), Math.round(r.height)]; };
  const order = (a: number[], b: number[]) => a[1] - b[1] || a[0] - b[0];
  const native = [...(root?.querySelectorAll('.view-overlays .selected-text') ?? [])];
  const shapes = [...(root?.querySelectorAll('.ed-layer .tl-own .tl-shape:not(.tl-gone)') ?? [])];
  return {
    monaco: native.map(rect).filter((r) => r[2] > 0).sort(order),
    drawn: shapes.map(rect).sort(order),
    nativePainted: native.some((el) => getComputedStyle(el).backgroundColor !== 'rgba(0, 0, 0, 0)'),
    radius: shapes[0] ? getComputedStyle(shapes[0]).borderRadius : '',
    transition: shapes[0] ? getComputedStyle(shapes[0]).transitionProperty : '',
    blurred: Boolean(root?.querySelector('.ed-layer .tl-own.tl-blurred')),
  };
});

/**
 * Waits until Monaco shows `boxes` boxes (a count, or a test of it) and the drawn shapes lie
 * exactly on them: a new selection is rendered in Monaco's next frame, so the old, equal drawing
 * must not pass for it.
 */
async function drawnOnMonaco(browser: Browser, boxes: number | ((n: number) => boolean)) {
  const wanted = typeof boxes === 'number' ? (n: number) => n === boxes : boxes;
  await expect.poll(async () => { const s = await ownSelection(browser); return wanted(s.monaco.length) && JSON.stringify(s.drawn) === JSON.stringify(s.monaco); }).toBe(true);
}

test('a selection in the editor is drawn rounded where Monaco lays it out, gliding, wrapped or not, scrolled', async ({ app, browser, screen }) => {
  await openLong(app, browser, screen);

  // Three lines: three rounded shapes on Monaco's three boxes, which are not painted themselves.
  await select(browser, [1, 3, 3, 5]);
  await drawnOnMonaco(browser, 3);
  let seen = await ownSelection(browser);
  expect(seen.nativePainted).toBe(false);
  expect(seen.radius).toBe('4px');
  expect(seen.transition).toContain('transform');
  expect(seen.blurred).toBe(false);

  // It moves: the shapes glide to the new boxes.
  await select(browser, [2, 1, 6, 3]);
  await drawnOnMonaco(browser, 5);

  // Word wrap off: the long line is one row; on: it is several, each its own shape.
  await select(browser, [5, 1, 5, 400]);
  await drawnOnMonaco(browser, 1);
  await screen.getByRole('button', 'Word wrap').click();
  await expect(screen.getByRole('button', 'Word wrap')).toHaveAttribute('aria-pressed', 'true');
  await select(browser, [5, 1, 5, 400]);
  await drawnOnMonaco(browser, (n) => n > 1);
  await screen.getByRole('button', 'Word wrap').click();
  await expect(screen.getByRole('button', 'Word wrap')).toHaveAttribute('aria-pressed', 'false');

  // Scrolled: a selection far down is drawn on its lines, and stays on them as the view scrolls.
  await select(browser, [120, 2, 140, 4]);
  await browser.evaluate(() => (window as unknown as EdWindow).monaco.editor.getEditors()[0].revealLine(130));
  await drawnOnMonaco(browser, (n) => n > 5);
  await browser.evaluate(() => (window as unknown as EdWindow).monaco.editor.getEditors()[0].setScrollTop(2600));
  await drawnOnMonaco(browser, (n) => n > 0);
  await browser.evaluate(() => (window as unknown as EdWindow).monaco.editor.getEditors()[0].setScrollTop(2200));
  await drawnOnMonaco(browser, (n) => n > 0);

  // Without the keyboard the selection is softer.
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'long.md').focus();
  await expect.poll(async () => (await ownSelection(browser)).blurred).toBe(true);
  await drawnOnMonaco(browser, (n) => n > 0);
});

/** The person's own page, or the teammate's window opened from it (`window.__bob`). */
type Who = 'me' | 'bob';
type Peer = { name: string; colour: string; expected: string; shapes: number; caret: boolean; start: string; end: string; head: string };

/** The teammates drawn in `who`'s editor, with their colour and the colour Notes gives them. */
const peersIn = (browser: Browser, who: Who) => browser.evaluate(async (whose) => {
  const w = (whose === 'bob' ? (window as unknown as { __bob: Window }).__bob : window) as Window & typeof globalThis;
  const { peerColour } = await import('/assets/textlayer.js') as { peerColour(id: string): string };
  const groups = [...w.document.querySelectorAll('.ed-host .ed-layer .tl-peer:not(.tl-leaving)')] as HTMLElement[];
  return groups.map((group) => {
    const caret = group.querySelector('.tl-caret') as HTMLElement;
    const probe = w.document.createElement('span');
    const userId = group.dataset.user ?? '';
    probe.style.color = peerColour(userId);
    w.document.body.append(probe);
    const expected = w.getComputedStyle(probe).color;
    probe.remove();
    return {
      name: group.querySelector('.tl-name')?.textContent ?? '',
      colour: w.getComputedStyle(caret).backgroundColor,
      expected,
      shapes: group.querySelectorAll('.tl-shape:not(.tl-gone)').length,
      caret: !caret.classList.contains('tl-off'),
      start: group.dataset.start ?? '',
      end: group.dataset.end ?? '',
      head: group.dataset.head ?? '',
    };
  });
}, who) as Promise<Peer[]>;

/** Runs `fn` with the editor of `who`'s window. */
const inEditor = <T extends import('@e2e-dev/web').JsonValue>(browser: Browser, who: Who, fn: string) =>
  browser.evaluate(([whose, body]) => {
    const w = (whose === 'bob' ? (window as unknown as { __bob: Window }).__bob : window) as unknown as EdWindow;
    const ed = w.monaco.editor.getEditors()[0];
    return new Function('ed', body)(ed);
  }, [who, fn]) as Promise<T>;

/**
 * Bob's editor shows `name` (opened from the tree, in his own signed-in window). His first opening
 * (`cold`) loads Monaco in his window and gets its budget; later ones the default.
 */
async function bobOpens(browser: Browser, name: string, { cold = false } = {}) {
  await bobClick(browser, '.ed-tree [role="treeitem"]', name);
  await expect.poll(() => browser.evaluate((file) => {
    const w = (window as unknown as { __bob: EdWindow & Window }).__bob;
    // Monaco's API only once his editor shows (`editorShown`, #394); his first opening loads it.
    return w.document.querySelector('.ed-tab.active')?.getAttribute('data-path') === file
      && w.document.querySelector('.ed-host .monaco-editor') !== null
      && Boolean(w.monaco.editor.getEditors()[0]?.getModel()?.getValue());
  }, name), cold ? { timeout: MONACO_LOAD_MS } : {}).toBe(true);
  // A Markdown file opens in its preview (SPEC-705): his carets and selections are Monaco's.
  if (name.endsWith('.md')) {
    await bobClick(browser, '.ed-preview-toggle[aria-pressed="true"]:not([hidden])');
    await expect.poll(() => browser.evaluate(() => (window as unknown as { __bob: Window }).__bob.document.querySelector('.ed-host:not([hidden]) .monaco-editor') !== null)).toBe(true);
  }
}

// SPEC-127 AC-127-1: two signed-in people (this page as mkarp, a second window as bob, the mock
// servers relaying to each other like the real one) see each other in the same file.
test('two people in one file see each other’s caret, name and selection in their colour, until one leaves', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await showSource(screen);
  await expect.poll(() => inEditor<number>(browser, 'me', 'return ed.getModel()?.getValue().length ?? 0')).toBeGreaterThan(0);

  // Bob signs in in his own window and opens the same file.
  await openBobWindow(browser);
  await bobClick(browser, '.rail button', 'Editor');
  await bobOpens(browser, 'README.md', { cold: true });

  // Each selects; each sees the other: their name, a caret and a selection in their colour.
  await inEditor(browser, 'me', 'ed.focus(); ed.setSelection({ startLineNumber: 1, startColumn: 3, endLineNumber: 1, endColumn: 8 })');
  await expect.poll(() => peersIn(browser, 'bob')).toEqual([expect.objectContaining({ name: 'mkarp', shapes: 1, caret: true, start: '2', end: '7', head: '7' })]);
  const mine = (await peersIn(browser, 'bob'))[0];
  expect(mine.colour).toBe(mine.expected);
  await inEditor(browser, 'bob', 'ed.focus(); ed.setSelection({ startLineNumber: 3, startColumn: 9, endLineNumber: 3, endColumn: 4 })');
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'bob', shapes: 1, caret: true })]);
  const bobs = (await peersIn(browser, 'me'))[0];
  expect(bobs.colour).toBe(bobs.expected);
  expect(bobs.colour).not.toBe(mine.colour);
  expect(Number(bobs.head)).toBeLessThan(Number(bobs.end)); // selected backwards: the caret at its start

  // Live: Bob moves, the person sees it move.
  await inEditor(browser, 'bob', 'ed.setSelection({ startLineNumber: 1, startColumn: 1, endLineNumber: 1, endColumn: 1 })');
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'bob', shapes: 0, caret: true, head: '0' })]);

  // Bob switches to another file: gone here; back: there again.
  await bobOpens(browser, 'AGENTS.md');
  await expect.poll(() => peersIn(browser, 'me')).toEqual([]);
  await bobClick(browser, '.ed-tab[data-path="README.md"]');
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'bob' })]);
  // …and Bob sees the person again, answered to his hello.
  await expect.poll(() => peersIn(browser, 'bob')).toEqual([expect.objectContaining({ name: 'mkarp', start: '2', end: '7' })]);

  // Bob closes the file: gone.
  await bobClick(browser, '.ed-tab.active .ed-tab-close');
  await expect.poll(() => peersIn(browser, 'me')).toEqual([]);

  // Bob opens it again, then closes the Editor: gone.
  await bobOpens(browser, 'README.md');
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'bob' })]);
  await bobClick(browser, '.rail button', 'Editor');
  await expect.poll(() => peersIn(browser, 'me')).toEqual([]);

  // The person closes the Editor (Bob's shown again first): gone for Bob.
  await bobClick(browser, '.rail button', 'Editor');
  await expect.poll(() => peersIn(browser, 'bob')).toEqual([expect.objectContaining({ name: 'mkarp' })]);
  await screen.getByRole('button', 'Editor').click();
  await expect.poll(() => peersIn(browser, 'bob')).toEqual([]);
  await browser.evaluate(() => (window as unknown as { __bob: Window }).__bob.close());
});

type FileMock = { __yuliusMock: {
  filePresence(event: Record<string, unknown>): void;
  filePresenceSent?: { path: string; sha256: string; session?: string; revision?: number; selection: { anchor: number; head: number } | null; hello: boolean }[];
  liveDoc(path: string): { session: string; revision: number } | null;
  live: { holdEdits: boolean };
  releaseEdits(): void;
} };
const teammateInFile = (browser: Browser, event: Record<string, unknown>) =>
  browser.evaluate((e) => (window as unknown as FileMock).__yuliusMock.filePresence(e), event);
const fileSent = (browser: Browser) => browser.evaluate(() => (window as unknown as FileMock).__yuliusMock.filePresenceSent ?? []);
const liveOf = (browser: Browser, path: string) => browser.evaluate((p) => (window as unknown as FileMock).__yuliusMock.liveDoc(p), path);

// SPEC-411 EDT-021: offsets are in the shared text at a revision; a teammate is placed through the
// steps since and the person's typing not confirmed yet.
test('a teammate in a file follows the shared text’s steps and the person’s typing, hides at another revision, and is answered', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await showSource(screen);
  await expect.poll(() => inEditor<number>(browser, 'me', 'return ed.getModel()?.getValue().length ?? 0')).toBeGreaterThan(0);
  // Shown: a hello naming the live document and its revision.
  const doc = await liveOf(browser, 'README.md');
  await expect.poll(async () => (await fileSent(browser)).some((u) => u.path === 'README.md' && u.hello && u.session === doc?.session && u.revision === 0)).toBe(true);
  const at = { session: doc?.session, revision: 0 };

  // Alice selects "studio" in the text ("# studio\n…"): drawn there, in her colour.
  const before = (await fileSent(browser)).length;
  await teammateInFile(browser, { path: 'README.md', user_id: 'usr_alice', name: 'alice', ...at, selection: { anchor: 2, head: 8 }, hello: true });
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'alice', shapes: 1, caret: true, start: '2', end: '8', head: '8' })]);
  const alice = (await peersIn(browser, 'me'))[0];
  expect(alice.colour).toBe(alice.expected);
  // Her hello is answered with where the person is.
  await expect.poll(async () => (await fileSent(browser)).slice(before).some((u) => u.selection !== null && !u.hello)).toBe(true);

  // The person types before her selection, still unconfirmed: it moves with the text…
  await browser.evaluate(() => { (window as unknown as FileMock).__yuliusMock.live.holdEdits = true; });
  await inEditor(browser, 'me', "ed.executeEdits('t', [{ range: { startLineNumber: 1, startColumn: 1, endLineNumber: 1, endColumn: 1 }, text: '>> ' }])");
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'alice', start: '5', end: '11' })]);
  // …and stays there once it is a step of the shared text, she still at revision 0.
  await browser.evaluate(() => (window as unknown as FileMock).__yuliusMock.releaseEdits());
  await expect.poll(async () => (await liveOf(browser, 'README.md'))?.revision).toBe(1);
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'alice', start: '5', end: '11' })]);

  // A revision the person has not had yet, or another document: hidden until it matches.
  await teammateInFile(browser, { path: 'README.md', user_id: 'usr_alice', name: 'alice', session: at.session, revision: 9, selection: { anchor: 0, head: 1 } });
  await expect.poll(() => peersIn(browser, 'me')).toEqual([]);
  await teammateInFile(browser, { path: 'README.md', user_id: 'usr_alice', name: 'alice', session: 'other', revision: 1, selection: { anchor: 0, head: 1 } });
  await expect.poll(() => peersIn(browser, 'me')).toEqual([]);
  await teammateInFile(browser, { path: 'README.md', user_id: 'usr_alice', name: 'alice', session: at.session, revision: 1, selection: { anchor: 0, head: 0 } });
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'alice', shapes: 0, head: '0' })]);

  // The person's own echo (another tab of theirs), another file and another folder draw nothing.
  await teammateInFile(browser, { path: 'README.md', user_id: 'usr_1', name: 'mkarp', client: 'other', ...at, selection: { anchor: 1, head: 3 } });
  await teammateInFile(browser, { path: 'AGENTS.md', user_id: 'usr_bob', name: 'bob', ...at, selection: { anchor: 1, head: 3 } });
  await teammateInFile(browser, { path: 'README.md', root: 'task:t_12', user_id: 'usr_carol', name: 'carol', ...at, selection: { anchor: 1, head: 3 } });
  // A teammate shown passes WCAG A/AA (the name tag's contrast, the drawn marks hidden from it).
  expect(await axeViolations(browser)).toEqual([]);
  expect((await peersIn(browser, 'me')).map((p) => p.name)).toEqual(['alice']);

  // She leaves: gone.
  await teammateInFile(browser, { path: 'README.md', user_id: 'usr_alice', name: 'alice', ...at, selection: null });
  await expect.poll(() => peersIn(browser, 'me')).toEqual([]);
});

/** The Editor's open files, in the strip's order. */
const editorTabs = (browser: Browser) => browser.evaluate(() => [...document.querySelectorAll('.ed-tabs [role="tab"]')].map((tab) => (tab as HTMLElement).dataset.path ?? ''));

// SPEC-127 EDT-011, AC-127-2: the open files' tabs move by drag, keyboard and menu.
test('the editor’s file tabs move by drag, Alt+arrows and the menu', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  for (const name of ['README.md', 'AGENTS.md']) {
    await tree.getByRole('treeitem', name).click();
    await editorShown(browser);
    await expect(screen.getByRole('tab', new RegExp(`^${name.replace('.', '\\.')}`))).toHaveAttribute('aria-selected', 'true');
  }
  await tree.getByRole('treeitem', /src$/).click();
  await tree.getByRole('treeitem', /api$/).click();
  await tree.getByRole('treeitem', 'checkout.rs').click();
  await expect.poll(() => editorTabs(browser)).toEqual(['README.md', 'AGENTS.md', 'src/api/checkout.rs']);
  // SPEC-434 MTB-004: each shows the grip and says, after its path, that it can be clicked or dragged.
  expect(await tabGrips(browser, '.ed-tabs')).toEqual(['README.md', 'AGENTS.md', 'src/api/checkout.rs']
    .map((path) => ({ title: `${path}\n${DRAG_HINT}`, grip: DRAG_GRIP })));

  // Drag checkout.rs before README.md: the press does not choose it, the open file stays.
  await screen.getByRole('tab', /^AGENTS\.md/).click();
  const from = await screen.getByRole('tab', /^checkout\.rs/).boundingBox();
  const to = await screen.getByRole('tab', /^README\.md/).boundingBox();
  if (!from || !to) throw new Error('tabs not laid out');
  await browser.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await browser.mouse.down();
  for (const x of [from.x - 10, to.x + to.width, to.x + to.width / 2, to.x + 4]) await browser.mouse.move(x, from.y + from.height / 2);
  await browser.mouse.up();
  await expect.poll(() => editorTabs(browser)).toEqual(['src/api/checkout.rs', 'README.md', 'AGENTS.md']);
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toHaveAttribute('aria-selected', 'true');

  // Alt+→ / Alt+← move the focused tab one place, the keyboard goes with it; the ends stop it.
  await screen.getByRole('tab', /^AGENTS\.md/).focus();
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toHaveAttribute('aria-keyshortcuts', 'Delete Backspace Alt+ArrowLeft Alt+ArrowRight');
  await browser.keyboard.press('Alt+ArrowLeft');
  expect(await editorTabs(browser)).toEqual(['src/api/checkout.rs', 'AGENTS.md', 'README.md']);
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toBeFocused();
  await browser.keyboard.press('Alt+ArrowLeft');
  await browser.keyboard.press('Alt+ArrowLeft');
  expect(await editorTabs(browser)).toEqual(['AGENTS.md', 'src/api/checkout.rs', 'README.md']);
  await browser.keyboard.press('Alt+ArrowRight');
  expect(await editorTabs(browser)).toEqual(['src/api/checkout.rs', 'AGENTS.md', 'README.md']);
  // Nothing was typed into the file or closed.
  await expect(screen.getByRole('tab', /^AGENTS\.md$/)).toHaveAttribute('aria-selected', 'true');

  // The tab's menu moves it without dragging (WCAG 2.5.7) and closes it.
  await browser.evaluate(() => {
    const tab = document.querySelector('.ed-tab[data-path="README.md"]') as HTMLElement;
    const box = tab.getBoundingClientRect();
    tab.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: box.left + 8, clientY: box.bottom }));
  });
  await expect(screen.getByRole('menuitem', 'Move right')).toHaveAttribute('aria-disabled', 'true');
  await screen.getByRole('menuitem', 'Move left').click();
  expect(await editorTabs(browser)).toEqual(['src/api/checkout.rs', 'README.md', 'AGENTS.md']);
  expect(await axeViolations(browser)).toEqual([]);
  await browser.evaluate(() => {
    const tab = document.querySelector('.ed-tab[data-path="src/api/checkout.rs"]') as HTMLElement;
    const box = tab.getBoundingClientRect();
    tab.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: box.left + 8, clientY: box.bottom }));
  });
  await screen.getByRole('menuitem', 'Close').click();
  expect(await editorTabs(browser)).toEqual(['README.md', 'AGENTS.md']);
});

type HoldMock = { __yuliusMock: { holdPresence: boolean; releasePresence(): void; keepaliveRequests: string[] } };

// Review round 1: closing a file, switching folder or leaving the page while an update is still on
// its way must still tell the others the person left.
test('a file closed, a folder switched or a page gone says the person left, even with an update on its way', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  // In its source: a person reading the preview shows no caret (SPEC-705).
  await showSource(screen);
  await expect.poll(async () => (await fileSent(browser)).some((u) => u.path === 'README.md' && u.selection !== null)).toBe(true);
  const last = async (path: string) => (await fileSent(browser)).filter((u) => u.path === path).at(-1);

  // An update on its way (held), then the file is closed: once answered, `null` follows.
  await browser.evaluate(() => { (window as unknown as HoldMock).__yuliusMock.holdPresence = true; });
  await inEditor(browser, 'me', 'ed.focus(); ed.setSelection({ startLineNumber: 1, startColumn: 1, endLineNumber: 1, endColumn: 4 })');
  await expect.poll(async () => (await last('README.md'))?.selection).toEqual({ anchor: 0, head: 3 });
  await screen.getByRole('tab', /^README\.md/).focus();
  await browser.keyboard.press('Delete');
  await expect.poll(() => editorTabs(browser)).toEqual([]);
  await browser.evaluate(() => (window as unknown as HoldMock).__yuliusMock.releasePresence());
  await expect.poll(async () => (await last('README.md'))?.selection).toBe(null);

  // Another folder: the open file is left.
  await tree.getByRole('treeitem', 'AGENTS.md').click();
  await showSource(screen);
  await expect.poll(async () => (await last('AGENTS.md'))?.selection).toEqual({ anchor: 0, head: 0 });
  const folder = (index: number) => browser.evaluate((i) => {
    const select = document.querySelector('select[aria-label="Folder"]') as HTMLSelectElement;
    select.value = select.options[i].value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  }, index);
  await folder(1); // Task #12 worktree
  await expect.poll(async () => (await last('AGENTS.md'))?.selection).toBe(null);
  await folder(0);

  // The page goes: `null` with a request that outlives it.
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await showSource(screen);
  await expect.poll(async () => (await last('README.md'))?.selection).toEqual({ anchor: 0, head: 0 });
  await browser.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pagehide')));
  await expect.poll(async () => (await last('README.md'))?.selection).toBe(null);
  expect(await browser.evaluate(() => (window as unknown as HoldMock).__yuliusMock.keepaliveRequests.some((url) => url.includes('/files/presence')))).toBe(true);
});

type WorkerLog = { __workers: { errors: string[]; ready: number } };

// #509: Monaco ends its editor worker once the last file is closed, also while the worker still
// loads its script; the cut load threw an uncaught NetworkError on the page (the test above, under
// load). The worker script is held here so that the close always lands mid-load.
test('an editor worker ended while its script loads raises no error, and the next file starts a new one (#509)', async ({ app, browser, screen }) => {
  // Each worker's own events as the page's `Worker` object gets them (only listened to).
  await browser.addInitScript(() => {
    const log = { errors: [] as string[], ready: 0 };
    (window as unknown as WorkerLog).__workers = log;
    window.Worker = class extends Worker {
      constructor(url: string | URL, options?: WorkerOptions) {
        super(url, options);
        this.addEventListener('error', (event) => log.errors.push(event.message));
        this.addEventListener('message', (event) => { if (event.data?.type === 'vscode-worker-ready') log.ready += 1; });
      }
    };
  });
  let release = () => {};
  const held = new Promise<void>((resolve) => { release = resolve; });
  let requests = 0;
  // If a Monaco update renames the worker script, `requests` stays 0 and the test says so.
  await browser.route(/\/vendor\/monaco\/vs\/assets\/editor\.worker-[^/]*\.js$/, async (route) => {
    requests += 1;
    if (requests === 1) await held;
    await route.continue();
  });
  const workers = () => browser.evaluate(() => (window as unknown as WorkerLog).__workers);
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await expect.poll(() => requests, { message: 'the editor worker asked for its script' }).toBe(1);

  // The last file closed: Monaco ends the worker while its script is held.
  await screen.getByRole('tab', /^README\.md/).focus();
  await browser.keyboard.press('Delete');
  await expect.poll(() => editorTabs(browser)).toEqual([]);
  await expect.poll(async () => (await workers()).errors.map((e) => (e.includes('NetworkError') ? 'NetworkError' : e))).toEqual(['NetworkError']);
  release();

  // The next file gets a new worker, which loads.
  await tree.getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await expect.poll(async () => (await workers()).ready, { timeout: MONACO_LOAD_MS }).toBe(1);
  expect(requests).toBe(2);
});

// #509, the other side: only an ended worker is quiet. A worker in use whose script fails to load
// is an error the page still reports.
test('an editor worker in use whose script fails to load is still an uncaught error (#509)', async ({ app, browser, screen }) => {
  let requests = 0;
  await browser.route(/\/vendor\/monaco\/vs\/assets\/editor\.worker-[^/]*\.js$/, async (route) => { requests += 1; await route.abort(); });
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await expect.poll(() => requests, { message: 'the editor worker asked for its script' }).toBe(1);
  // The browser's report of the worker's error, then Monaco's own (`onUnexpectedError`).
  await expect.poll(() => pageErrors(browser)).toEqual([
    expect.stringContaining("uncaught: Uncaught NetworkError: Failed to execute 'importScripts'"),
    'uncaught: Uncaught [object ErrorEvent]',
  ]);
  // Expected here: these two are taken off the list `failOnPageErrors()` checks after the test.
  await browser.evaluate(() => { (window as unknown as { __e2eErrors: string[] }).__e2eErrors.splice(0, 2); });
});

// Review round 1: the strip drawn again during a drag (a save ending, a tab closed) must not leave
// the dragged tab behind, detached and frozen.
test('a tab closed while another is dragged keeps the drag going, and the order applies on release', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  for (const name of ['README.md', 'AGENTS.md']) {
    await tree.getByRole('treeitem', name).click();
    await editorShown(browser);
    await expect(screen.getByRole('tab', new RegExp(`^${name.replace('.', '\\.')}`))).toHaveAttribute('aria-selected', 'true');
  }
  await tree.getByRole('treeitem', /src$/).click();
  await tree.getByRole('treeitem', /api$/).click();
  await tree.getByRole('treeitem', 'checkout.rs').click();
  await expect.poll(() => editorTabs(browser)).toEqual(['README.md', 'AGENTS.md', 'src/api/checkout.rs']);

  const from = await screen.getByRole('tab', /^checkout\.rs/).boundingBox();
  const to = await screen.getByRole('tab', /^AGENTS\.md/).boundingBox();
  if (!from || !to) throw new Error('tabs not laid out');
  await browser.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await browser.mouse.down();
  await browser.mouse.move(from.x - 10, from.y + from.height / 2);
  // README closes meanwhile (its close mark, as a click elsewhere would).
  await browser.evaluate(() => (document.querySelector('.ed-tab[data-path="README.md"] .ed-tab-close') as HTMLElement).click());
  const dragged = () => browser.evaluate(() => {
    const tab = document.querySelector('.ed-tab.dragging') as HTMLElement | null;
    return tab ? { path: tab.dataset.path, connected: tab.isConnected, moved: tab.style.transform } : null;
  });
  await browser.mouse.move(to.x + 4, from.y + from.height / 2);
  expect(await dragged()).toEqual({ path: 'src/api/checkout.rs', connected: true, moved: expect.stringMatching(/^translateX\(-\d/) });
  await browser.mouse.up();
  await expect.poll(() => editorTabs(browser)).toEqual(['src/api/checkout.rs', 'AGENTS.md']);
});

// #477: a redraw held back during a plain click on a tab runs after the click, so the element
// pressed is the one clicked (Firefox drops a click whose pressed element was replaced).
test('a tab clicked while a redraw is held back is the one clicked, and is chosen', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  for (const name of ['README.md', 'AGENTS.md']) {
    await tree.getByRole('treeitem', name).click();
    await editorShown(browser);
    await expect(screen.getByRole('tab', new RegExp(`^${name.replace('.', '\\.')}`))).toHaveAttribute('aria-selected', 'true');
  }
  await tree.getByRole('treeitem', /src$/).click();
  await tree.getByRole('treeitem', /api$/).click();
  await tree.getByRole('treeitem', 'checkout.rs').click();
  await expect.poll(() => editorTabs(browser)).toEqual(['README.md', 'AGENTS.md', 'src/api/checkout.rs']);

  // What the pressed tab and the clicked one are when the click arrives.
  await browser.evaluate(() => {
    const w = window as unknown as { __pressed: Element | null; __clicks: { same: boolean; connected: boolean; path: string }[] };
    w.__clicks = [];
    document.addEventListener('pointerdown', (event) => { w.__pressed = (event.target as Element).closest('.ed-tab'); }, true);
    document.addEventListener('click', (event) => {
      if (!event.isTrusted) return; // the close mark's own click below
      const tab = (event.target as Element).closest('.ed-tab') as HTMLElement | null;
      if (tab) w.__clicks.push({ same: tab === w.__pressed, connected: Boolean(w.__pressed && w.__pressed.isConnected), path: tab.dataset.path ?? '' });
    }, true);
  });
  const box = await screen.getByRole('tab', /^AGENTS\.md/).boundingBox();
  if (!box) throw new Error('tab not laid out');
  await browser.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await browser.mouse.down();
  // README closes meanwhile: the strip's redraw waits for the press to end.
  await browser.evaluate(() => (document.querySelector('.ed-tab[data-path="README.md"] .ed-tab-close') as HTMLElement).click());
  await browser.mouse.up();
  await expect.poll(() => editorTabs(browser)).toEqual(['AGENTS.md', 'src/api/checkout.rs']);
  expect(await browser.evaluate(() => (window as unknown as { __clicks: unknown[] }).__clicks)).toEqual([{ same: true, connected: true, path: 'AGENTS.md' }]);
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toHaveAttribute('aria-selected', 'true');
});

// #477 review: the redraw held back during a press still comes when no click follows (released
// off the tab), and a click on a tab closed during the press chooses nothing.
test('a press released off its tab still redraws the strip, and a tab closed while pressed is not chosen', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  for (const name of ['README.md', 'AGENTS.md']) {
    await tree.getByRole('treeitem', name).click();
    await editorShown(browser);
    await expect(screen.getByRole('tab', new RegExp(`^${name.replace('.', '\\.')}`))).toHaveAttribute('aria-selected', 'true');
  }
  await tree.getByRole('treeitem', /src$/).click();
  await tree.getByRole('treeitem', /api$/).click();
  await tree.getByRole('treeitem', 'checkout.rs').click();
  await expect.poll(() => editorTabs(browser)).toEqual(['README.md', 'AGENTS.md', 'src/api/checkout.rs']);
  const close = (path: string) => browser.evaluate((p) => (document.querySelector(`.ed-tab[data-path="${p}"] .ed-tab-close`) as HTMLElement).click(), path);

  // Pressed, README closed meanwhile, released below the strip: no click, the strip redraws.
  let box = await screen.getByRole('tab', /^AGENTS\.md/).boundingBox();
  if (!box) throw new Error('tab not laid out');
  await browser.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await browser.mouse.down();
  await close('README.md');
  await browser.mouse.move(box.x + box.width / 2, box.y + box.height * 4);
  await browser.mouse.up();
  await expect.poll(() => editorTabs(browser)).toEqual(['AGENTS.md', 'src/api/checkout.rs']);
  await expect(screen.getByRole('tab', /^checkout\.rs/)).toHaveAttribute('aria-selected', 'true');

  // The pressed tab itself closes during the press: the click on it chooses nothing.
  box = await screen.getByRole('tab', /^AGENTS\.md/).boundingBox();
  if (!box) throw new Error('tab not laid out');
  await browser.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await browser.mouse.down();
  await close('AGENTS.md');
  await browser.mouse.up();
  await expect.poll(() => editorTabs(browser)).toEqual(['src/api/checkout.rs']);
  await expect(screen.getByRole('tab', /^checkout\.rs/)).toHaveAttribute('aria-selected', 'true');
  expect(await inEditor(browser, 'me', 'return Boolean(ed.getModel()) && !ed.getModel().isDisposed()'), 'the open file’s model').toBe(true);
});

// #477 (SPEC-127 review round 2): the presence loop itself (unit, in the page). A file closed with
// an update on its way still leaves once that is answered, and nothing is armed after `destroy()`;
// refusals of access or input are not sent again, while too many requests and a lost one are.
test('a destroyed presence sends its waiting leave and arms no timer; only lost or throttled updates go again', async ({ app, browser }) => {
  await app.open(mock('/s/studio'));
  const result = await browser.evaluate(async () => {
    type Presence = { setShown(shown: boolean): void; soon(): void; destroy(options?: { going?: boolean }): void };
    type Create = (options: { put(body: unknown, options: { keepalive: boolean }): Promise<void>; state(): unknown; draw(): void; myId: string }) => Presence;
    const { createPresence } = await import('/assets/presence.js' as string) as { createPresence: Create };
    // The timers presence.js arms and has not cleared or run, told apart by where they were armed.
    const live = new Map<number, number>();
    const realSet = window.setTimeout;
    const realClear = window.clearTimeout;
    window.setTimeout = ((fn: () => void, ms?: number) => {
      if (!(new Error().stack ?? '').includes('/assets/presence.js')) return realSet(fn, ms);
      const id = realSet(() => { live.delete(id); fn(); }, ms);
      live.set(id, ms ?? 0);
      return id;
    }) as typeof window.setTimeout;
    window.clearTimeout = ((id?: number) => { if (id !== undefined) live.delete(id); realClear(id); }) as typeof window.clearTimeout;
    const settle = () => new Promise((resolve) => realSet(resolve, 0));
    try {
      // Destroyed with an update on its way: the leave waits for its answer, then goes once.
      const sent: { selection: unknown; keepalive: boolean }[] = [];
      const answers: { resolve(): void; reject(error: unknown): void }[] = [];
      const presence = createPresence({
        put: (body, { keepalive }) => {
          sent.push({ selection: (body as { selection: unknown }).selection, keepalive });
          return new Promise<void>((resolve, reject) => answers.push({ resolve, reject }));
        },
        state: () => ({ revision: 1, selection: { anchor: 0, head: 1 } }),
        draw: () => {},
        myId: 'me',
      });
      presence.setShown(true);
      presence.soon(); // a change while the hello is on its way: a timer armed
      const armedBefore = live.size;
      presence.destroy({ going: false });
      const afterDestroy = { sent: sent.length, timers: live.size };
      answers[0].resolve();
      await settle();
      const afterAnswer = { sent: sent.slice(1), timers: live.size };
      answers[1].reject({ status: 503 }); // the leave is not sent again
      await settle();
      const destroyed = { armedBefore, afterDestroy, afterAnswer, finally: { sent: sent.length, timers: live.size } };

      // Each refusal of the hello: is a retry armed?
      const retried: Record<string, number[]> = {};
      for (const status of [403, 404, 409, 422, 429, 503, 0]) {
        live.clear();
        const refused = createPresence({
          put: () => Promise.reject(status ? { status } : new Error('lost')),
          state: () => ({ revision: 1, selection: { anchor: 0, head: 0 } }),
          draw: () => {},
          myId: 'me',
        });
        refused.setShown(true);
        await settle();
        retried[status || 'lost'] = [...live.values()];
        for (const id of live.keys()) realClear(id);
        live.clear();
      }
      return { destroyed, retried };
    } finally {
      window.setTimeout = realSet;
      window.clearTimeout = realClear;
    }
  });
  expect(result.destroyed).toEqual({
    armedBefore: 1,
    afterDestroy: { sent: 1, timers: 0 },
    afterAnswer: { sent: [{ selection: null, keepalive: false }], timers: 0 },
    finally: { sent: 2, timers: 0 },
  });
  expect(result.retried).toEqual({ 403: [], 404: [], 409: [], 422: [], 429: [1000], 503: [1000], lost: [1000] });
});

// SPEC-181 EDT-013: at the Explorer's narrowest the label "Explorer" kept its width, so the header
// overflowed the Explorer and its Refresh button painted over the first file tab (task #168).
test('the Explorer header keeps its buttons inside the Explorer at its narrowest widths', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await expect(screen.getByRole('tab', /^README\.md/)).toBeVisible();
  const geometry = () => browser.evaluate(() => {
    const side = document.querySelector('.ed-side')!.getBoundingClientRect();
    const tab = document.querySelector('.ed-tab')!.getBoundingClientRect();
    const buttons = [...document.querySelectorAll('.ed-tree-head button')].map((button) => button.getBoundingClientRect());
    return {
      width: Math.round(side.width),
      buttons: buttons.length,
      outside: buttons.filter((box) => box.left < side.left - 0.5 || box.right > side.right + 0.5).length,
      overTab: buttons.filter((box) => box.right > tab.left + 0.5).length,
    };
  });
  // The separator's Home: the narrowest the person can drag it (140 px).
  await screen.getByRole('separator', 'Resize explorer').focus();
  await browser.keyboard.press('Home');
  await expect.poll(geometry).toEqual({ width: 140, buttons: 3, outside: 0, overTab: 0 });
  // The stylesheet's floor (a narrow panel): 120 px.
  await browser.evaluate(() => (document.querySelector('.ed-root') as HTMLElement).style.setProperty('--ed-side-w', '1px'));
  await expect.poll(geometry).toEqual({ width: 120, buttons: 3, outside: 0, overTab: 0 });
});

// SPEC-181 EDT-015: the file in front follows the disk. It used to be looked at only when its tab
// came to the front, so an agent's or a teammate's writes never showed while the person watched.
type LiveModel = {
  getValue(): string;
  getEOL(): string;
  getOffsetAt(position: { lineNumber: number; column: number }): number;
};
type LiveEditor = {
  getModel(): LiveModel | null;
  getPosition(): { lineNumber: number; column: number } | null;
  setPosition(position: { lineNumber: number; column: number }): void;
  trigger(source: string, handler: string, payload: unknown): void;
  focus(): void;
};
type LiveWindow = Window & {
  monaco: { editor: { getEditors(): LiveEditor[] } };
  __yuliusMock: {
    repoFile(sandbox: string, path: string, text: string): void;
    removeRepoFile(sandbox: string, path: string): void;
    repoFileTooLarge(sandbox: string, path: string): void;
    fileReads?: { path: string; known: string | null; whileSaving: boolean }[];
    holdSave: Promise<void> | null;
    holdReads?: (() => void)[] | null;
  };
};
const ON_DISK = 'alpha\nbeta\ngamma\n';
const writeDisk = (browser: Browser, text: string) => browser.evaluate((t) => (window as unknown as LiveWindow).__yuliusMock.repoFile('sb_studio', 'notes.txt', t), text);
const editorText = (browser: Browser) => browser.evaluate(() => (window as unknown as LiveWindow).monaco.editor.getEditors()[0]?.getModel()?.getValue() ?? '');
/** The file in front is looked at every 2 s: a condition with room for a few looks. */
const LOOKS_MS = 10_000;

async function openLiveFile(app: { open(url: string): Promise<void> }, browser: Browser, screen: import('@e2e-dev/web').Screen) {
  await app.open(mock('/s/studio/t/12'));
  await writeDisk(browser, ON_DISK);
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'notes.txt').click();
  await editorShown(browser);
  await expect.poll(() => editorText(browser)).toBe(ON_DISK);
  // The open's read and the activation's look have both been answered: what the disk does next is new.
  await expect.poll(() => browser.evaluate(() => ((window as unknown as LiveWindow).__yuliusMock.fileReads ?? []).filter((read) => read.path === 'notes.txt').length)).toBeGreaterThanOrEqual(2);
}

test('the file in front shows what others write on disk, with the cursor on its text, quietly and undoably', async ({ app, browser, screen }) => {
  await openLiveFile(app, browser, screen);
  // The cursor on "gamma"; a line arrives above it.
  await browser.evaluate(() => (window as unknown as LiveWindow).monaco.editor.getEditors()[0].setPosition({ lineNumber: 3, column: 3 }));
  await writeDisk(browser, 'zero\nalpha\nbeta\ngamma\n');
  await expect.poll(() => editorText(browser), { timeout: LOOKS_MS }).toBe('zero\nalpha\nbeta\ngamma\n');
  expect(await browser.evaluate(() => (window as unknown as LiveWindow).monaco.editor.getEditors()[0].getPosition())).toEqual({ lineNumber: 4, column: 3 });
  expect(await browser.evaluate(() => document.querySelector('.ed-status')?.textContent ?? '')).toContain('Saved');
  expect(await browser.evaluate(() => document.body.innerText.includes('changed on disk and was reloaded'))).toBe(false);
  // While nothing changes, the looks carry the known version and get no body.
  const reads = () => browser.evaluate(() => ((window as unknown as LiveWindow).__yuliusMock.fileReads ?? []).filter((read) => read.path === 'notes.txt'));
  const before = (await reads()).length;
  await expect.poll(async () => (await reads()).length, { timeout: LOOKS_MS }).toBeGreaterThan(before);
  expect((await reads()).slice(before).every((read) => typeof read.known === 'string' && read.known.length === 64)).toBe(true);
  // The reload is its own undo step.
  await browser.evaluate(() => { const ed = (window as unknown as LiveWindow).monaco.editor.getEditors()[0]; ed.focus(); ed.trigger('keyboard', 'undo', null); });
  expect(await editorText(browser)).toBe(ON_DISK);
});

type LiveText = { __yuliusMock: { liveDoc(path: string): { text: string } | null } };
type HeldSaves = { __yuliusMock: { live: { holdSaves: boolean; saves: { path: string }[] }; releaseSaves(): void } };
const holdSaves = (browser: Browser) => browser.evaluate(() => { (window as unknown as HeldSaves).__yuliusMock.live.holdSaves = true; });
const editorStatus = (browser: Browser) => browser.evaluate(() => document.querySelector('.ed-status')?.textContent ?? '');
const typeMine = (browser: Browser) => browser.evaluate(() => { const ed = (window as unknown as LiveWindow).monaco.editor.getEditors()[0]; ed.focus(); ed.setPosition({ lineNumber: 1, column: 1 }); ed.trigger('keyboard', 'type', { text: 'mine ' }); });

/**
 * SPEC-411 EDT-020: the person types (the save held, so the text stays unsaved) and the disk moves
 * on: the Editor says so and nothing is saved until a choice.
 */
async function conflictOn(app: { open(url: string): Promise<void> }, browser: Browser, screen: import('@e2e-dev/web').Screen, disk: (b: Browser) => Promise<unknown> = (b) => writeDisk(b, 'theirs\n')) {
  await openLiveFile(app, browser, screen);
  await holdSaves(browser);
  await typeMine(browser);
  await expect.poll(() => editorText(browser)).toBe(`mine ${ON_DISK}`);
  // The server has the person's typing before the disk moves: a look that reached it first would
  // take the disk's text as the saved one and the typing would land on it ("mine theirs"), no
  // conflict (#422 CI run 2c199307, reproduced by holding the edit until after a look).
  await expect.poll(() => browser.evaluate(() => (window as unknown as LiveText).__yuliusMock.liveDoc('notes.txt')?.text ?? null)).toBe(`mine ${ON_DISK}`);
  await disk(browser);
  await expect.poll(() => editorStatus(browser), { timeout: LOOKS_MS }).toMatch(/(Changed|Deleted) on disk/);
  await browser.evaluate(() => (window as unknown as HeldSaves).__yuliusMock.releaseSaves());
}

test('unsaved text is kept when the disk moves on, and Ctrl+S asks to keep it or take the disk’s', async ({ app, browser, screen }) => {
  await conflictOn(app, browser, screen);
  expect(await editorText(browser)).toBe(`mine ${ON_DISK}`);
  await expect(screen.getByRole('button', 'Keep mine')).toBeVisible();
  await expect(screen.getByRole('button', 'Take disk version')).toBeVisible();
  await expect(screen.getByRole('tab', /^notes\.txt\s*, modified/)).toBeVisible();
  await browser.keyboard.press('Control+s');
  const dialog = screen.getByRole('dialog', /changed on disk/);
  await expect(dialog.getByRole('button', 'Keep mine')).toBeVisible();
  await dialog.getByRole('button', 'Take disk version').click();
  await expect.poll(() => editorText(browser)).toBe('theirs\n');
  await expect.poll(() => editorStatus(browser)).not.toContain('Changed on disk');
  await expect.poll(() => editorStatus(browser)).toContain('Saved');
  // The disk's version is one undo step.
  await browser.evaluate(() => { const ed = (window as unknown as LiveWindow).monaco.editor.getEditors()[0]; ed.focus(); ed.trigger('keyboard', 'undo', null); });
  expect(await editorText(browser)).toBe(`mine ${ON_DISK}`);
});

// #571, SPEC-298: a file gone or no longer text keeps the person's text, and says why.
test('a file deleted under unsaved text offers Keep mine, which writes it again', async ({ app, browser, screen }) => {
  await conflictOn(app, browser, screen, (b) => b.evaluate(() => (window as unknown as LiveWindow).__yuliusMock.removeRepoFile('sb_studio', 'notes.txt')));
  await expect.poll(() => editorStatus(browser)).toContain('Deleted on disk');
  expect(await editorText(browser)).toBe(`mine ${ON_DISK}`);
  await expect(screen.getByRole('button', 'Take disk version')).toHaveCount(0);
  await screen.getByRole('button', 'Keep mine').click();
  await expect.poll(() => editorStatus(browser)).toContain('Saved');
  expect(await browser.evaluate(() => (window as unknown as { __yuliusMock: { repoTrees: Record<string, { files: Map<string, string> }> } }).__yuliusMock.repoTrees['sb_studio|sandbox'].files.get('notes.txt'))).toBe(`mine ${ON_DISK}`);
});

/**
 * Keep mine pressed while this tab's typing is still on its way (its step not back yet) writes
 * the text once the typing lands; it was given up, as a save without force (#1114's e2e run).
 */
test('Keep mine pressed before this tab’s typing is confirmed writes once it lands', async ({ app, browser, screen }) => {
  await openLiveFile(app, browser, screen);
  await browser.evaluate(() => { (window as unknown as { __yuliusMock: { live: { holdEdits: boolean } } }).__yuliusMock.live.holdEdits = true; });
  await typeMine(browser);
  await browser.evaluate(() => (window as unknown as LiveWindow).__yuliusMock.removeRepoFile('sb_studio', 'notes.txt'));
  await expect.poll(() => editorStatus(browser), { timeout: LOOKS_MS }).toContain('Deleted on disk');
  await screen.getByRole('button', 'Keep mine').click();
  await browser.evaluate(() => (window as unknown as { __yuliusMock: { releaseEdits(): void } }).__yuliusMock.releaseEdits());
  await expect.poll(() => editorStatus(browser)).toContain('Saved');
  expect(await browser.evaluate(() => (window as unknown as { __yuliusMock: { repoTrees: Record<string, { files: Map<string, string> }> } }).__yuliusMock.repoTrees['sb_studio|sandbox'].files.get('notes.txt'))).toBe(`mine ${ON_DISK}`);
});

/**
 * A waiting Keep mine answers the disk version it was pressed against: when the disk moves on
 * again before this tab's typing lands, nothing is written over the newer version (review of
 * #1114, round 4).
 */
test('a waiting Keep mine does not write over a disk that moved on again', async ({ app, browser, screen }) => {
  type Mock = { __yuliusMock: { live: { holdEdits: boolean; edits: unknown[]; saveAsks: { force: boolean }[] }; releaseEdits(): void; repoTrees: Record<string, { files: Map<string, string> }> } };
  const edits = () => browser.evaluate(() => (window as unknown as Mock).__yuliusMock.live.edits.length);
  const typeKey = (key: string) => browser.evaluate((k) => { const ed = (window as unknown as LiveWindow).monaco.editor.getEditors()[0]; ed.focus(); ed.trigger('keyboard', 'type', { text: k }); }, key);
  await conflictOn(app, browser, screen, (b) => b.evaluate(() => (window as unknown as LiveWindow).__yuliusMock.removeRepoFile('sb_studio', 'notes.txt')));
  await expect.poll(() => editorStatus(browser)).toContain('Deleted on disk');
  const confirmed = await edits();
  await browser.evaluate(() => { (window as unknown as Mock).__yuliusMock.live.holdEdits = true; });
  await typeKey('x');
  await screen.getByRole('button', 'Keep mine').click();
  await writeDisk(browser, 'theirs\n');
  await expect.poll(() => editorStatus(browser), { timeout: LOOKS_MS }).toContain('Changed on disk');
  await browser.evaluate(() => (window as unknown as Mock).__yuliusMock.releaseEdits());
  // A keystroke after the held one is sent only once that one's step is back.
  await expect.poll(edits).toBeGreaterThan(confirmed);
  await typeKey('y');
  await expect.poll(edits).toBeGreaterThan(confirmed + 1);
  expect(await browser.evaluate(() => (window as unknown as Mock).__yuliusMock.live.saveAsks.filter((ask) => ask.force).length)).toBe(0);
  expect(await browser.evaluate(() => (window as unknown as Mock).__yuliusMock.repoTrees['sb_studio|sandbox'].files.get('notes.txt'))).toBe('theirs\n');
  expect(await editorStatus(browser)).toContain('Changed on disk');
});

test('a disk back at the text’s version ends the conflict by itself', async ({ app, browser, screen }) => {
  await conflictOn(app, browser, screen);
  await writeDisk(browser, ON_DISK);
  await expect.poll(() => editorStatus(browser), { timeout: LOOKS_MS }).not.toContain('Changed on disk');
  // Unsaved, no longer in conflict: it saves itself.
  await expect.poll(() => browser.evaluate(() => (window as unknown as { __yuliusMock: { repoTrees: Record<string, { files: Map<string, string> }> } }).__yuliusMock.repoTrees['sb_studio|sandbox'].files.get('notes.txt')), { timeout: LOOKS_MS }).toBe(`mine ${ON_DISK}`);
  expect(await editorText(browser)).toBe(`mine ${ON_DISK}`);
});

test('taking the disk’s version of a file grown too large keeps the text and says why', async ({ app, browser, screen }) => {
  await conflictOn(app, browser, screen);
  await browser.evaluate(() => (window as unknown as LiveWindow).__yuliusMock.repoFileTooLarge('sb_studio', 'notes.txt'));
  await screen.getByRole('button', 'Take disk version').click();
  await expect(browser.locator('.toast-msg:has-text("no longer text the editor opens")')).toBeVisible();
  expect(await editorText(browser)).toBe(`mine ${ON_DISK}`);
  await expect(screen.getByRole('tab', /^notes\.txt\s*, modified/)).toBeVisible();
});

test('the Editor looks at the disk only while it is shown', async ({ app, browser, screen }) => {
  // The look's timer is held here, so each look happens when the test says.
  await app.open(mock('/s/studio/t/12'));
  await browser.evaluate(async () => {
    const { LOOK_MS } = await import('/assets/editorview.js');
    const w = window as unknown as Window & { __looks: (() => void)[] };
    w.__looks = [];
    const real = window.setInterval.bind(window);
    window.setInterval = ((fn: () => void, delay?: number, ...rest: unknown[]) => {
      if (delay === LOOK_MS) { w.__looks.push(fn); return 0; }
      return real(fn, delay, ...rest);
    }) as typeof window.setInterval;
  });
  await writeDisk(browser, ON_DISK);
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'notes.txt').click();
  await editorShown(browser);
  await expect.poll(() => editorText(browser)).toBe(ON_DISK);
  const reads = () => browser.evaluate(() => ((window as unknown as LiveWindow).__yuliusMock.fileReads ?? []).filter((read) => read.path === 'notes.txt').length);
  const look = () => browser.evaluate(() => (window as unknown as { __looks: (() => void)[] }).__looks.forEach((fn) => fn()));
  expect(await browser.evaluate(() => (window as unknown as { __looks: unknown[] }).__looks.length)).toBe(1);

  // Shown: the timer looks (it skips while the activation's look is still on its way).
  const shown = await reads();
  await expect.poll(async () => { await look(); return reads(); }).toBeGreaterThan(shown);

  await screen.getByRole('navigation', 'Tools').getByRole('button', 'Notes').click();
  const hidden = await reads();
  await writeDisk(browser, 'while hidden\n');
  await look();
  await look();
  expect(await reads()).toBe(hidden);

  // Back in front, it looks at once, before the timer's next look: that one look, no other.
  await screen.getByRole('navigation', 'Tools').getByRole('button', 'Editor').click();
  await expect.poll(() => editorText(browser)).toBe('while hidden\n');
  expect(await reads()).toBe(hidden + 1);
});

// Review of SPEC-181: Monaco gives inserted text the model's line ending, so a file that went from
// LF to CRLF on disk kept LF in the editor, and its next save rewrote every line ending.
test('a change of line endings on disk reaches the editor, and a BOM file keeps its cursor', async ({ app, browser, screen }) => {
  await openLiveFile(app, browser, screen);
  const eol = () => browser.evaluate(() => (window as unknown as LiveWindow).monaco.editor.getEditors()[0].getModel()?.getEOL());
  expect(await eol()).toBe('\n');
  await writeDisk(browser, 'alpha\r\nbeta\r\ngamma\r\n');
  await expect.poll(eol, { timeout: LOOKS_MS }).toBe('\r\n');
  expect(await editorText(browser)).toBe('alpha\r\nbeta\r\ngamma\r\n');

  // Monaco keeps a BOM out of its text: a line added above moves the cursor down, nothing more.
  await writeDisk(browser, '\uFEFFone\ntwo\n');
  await expect.poll(() => editorText(browser), { timeout: LOOKS_MS }).toBe('one\ntwo\n');
  expect(await eol()).toBe('\n');
  await browser.evaluate(() => (window as unknown as LiveWindow).monaco.editor.getEditors()[0].setPosition({ lineNumber: 2, column: 2 }));
  await writeDisk(browser, '\uFEFFzero\none\ntwo\n');
  await expect.poll(() => editorText(browser), { timeout: LOOKS_MS }).toBe('zero\none\ntwo\n');
  expect(await browser.evaluate(() => (window as unknown as LiveWindow).monaco.editor.getEditors()[0].getPosition())).toEqual({ lineNumber: 3, column: 2 });
});

// SPEC-340: the folder picker offers the sandbox and every task worktree, each named by its branch,
// also with no task selected; one owned by another person opens read-only.
type FolderMock = Window & { __yuliusMock: { tasks: { number: number; sandbox_id: string; owner?: { login: string } }[] } };
const folderOptions = (browser: Browser) => browser.evaluate(() => [...(document.querySelector('select[aria-label="Folder"]') as HTMLSelectElement).options].map((o) => o.textContent));
const chooseFolder = (browser: Browser, label: string) => browser.evaluate((wanted) => {
  const select = document.querySelector('select[aria-label="Folder"]') as HTMLSelectElement;
  const option = [...select.options].find((o) => o.textContent === wanted);
  if (!option) throw new Error(`no folder ${wanted}`);
  select.value = option.value;
  select.dispatchEvent(new Event('change', { bubbles: true }));
}, label);
const statusText = (browser: Browser) => browser.evaluate(() => document.querySelector('.ed-status')?.textContent ?? '');

test('the folder picker lists every worktree by its branch, with no task selected', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio'));
  await openEditor(screen);
  await expect(screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md')).toBeVisible();

  // The sandbox first, then the task worktrees newest first; a queued task has none yet.
  await expect.poll(async () => (await folderOptions(browser)).slice(0, 4)).toEqual([
    'Sandbox · quartio', '#14 feat/start-the-preview-server', '#13 feat/improve-the-code', '#12 feat/checkout-api',
  ]);
  const options = await folderOptions(browser);
  expect(options.some((o) => o?.startsWith('#8 '))).toBe(false);
  expect(await statusText(browser)).toBe('Sandbox repository · quartio');

  await chooseFolder(browser, '#13 feat/improve-the-code');
  await expect.poll(() => statusText(browser)).toBe('Task #13 worktree · feat/improve-the-code');
  await expect(screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md')).toBeVisible();
  expect(await browser.evaluate(() => (document.querySelector('select[aria-label="Folder"]') as HTMLSelectElement).title)).toBe('#13 feat/improve-the-code');
});

test('a worktree another person owns opens read-only and says why', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio'));
  await browser.evaluate(() => {
    const task = (window as unknown as FolderMock).__yuliusMock.tasks.find((t) => t.sandbox_id === 'sb_studio' && t.number === 10);
    if (task) task.owner = { login: 'anna-q' };
  });
  await openEditor(screen);
  await expect.poll(async () => (await folderOptions(browser)).find((o) => o?.startsWith('#10 '))).toBe('#10 feat/aws-login-for-deploy (read-only)');
  await chooseFolder(browser, '#10 feat/aws-login-for-deploy (read-only)');
  await expect.poll(() => statusText(browser)).toBe('Read-only: Task #10 is another person’s · feat/aws-login-for-deploy');
  await expect(screen.getByRole('button', 'New file or folder')).toHaveCount(0);
  await expect(screen.getByRole('button', 'Upload files')).toHaveCount(0);

  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  expect(await browser.evaluate(() => (window as unknown as { monaco: { editor: { getEditors(): { getOption(id: number): boolean }[]; EditorOption: { readOnly: number } } } }).monaco.editor.getEditors()[0].getOption((window as unknown as { monaco: { editor: { EditorOption: { readOnly: number } } } }).monaco.editor.EditorOption.readOnly))).toBe(true);
  await expect.poll(() => statusText(browser)).toContain('Read-only: Task #10 is another person’s');
  expect(await axeViolations(browser)).toEqual([]);

  // Back in a folder they may change, the editor writes again.
  await chooseFolder(browser, '#12 feat/checkout-api');
  await tree.getByRole('treeitem', 'README.md').click();
  await expect.poll(() => browser.evaluate(() => (window as unknown as { monaco: { editor: { getEditors(): { getOption(id: number): boolean }[]; EditorOption: { readOnly: number } } } }).monaco.editor.getEditors()[0].getOption((window as unknown as { monaco: { editor: { EditorOption: { readOnly: number } } } }).monaco.editor.EditorOption.readOnly))).toBe(false);
  await expect(screen.getByRole('button', 'New file or folder')).toHaveCount(1);
  await expect(screen.getByRole('button', 'Upload files')).toHaveCount(1);
});

test('the folder picker keeps the sandbox and the selected task when the worktrees cannot be read', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&fail=/api/sandboxes/sb_studio/files/roots'));
  await openEditor(screen);
  await expect(screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md')).toBeVisible();
  await expect.poll(() => browser.evaluate(() => (window as unknown as { __yuliusMock: { failedReads: number } }).__yuliusMock.failedReads)).toBeGreaterThan(0);
  expect(await folderOptions(browser)).toEqual(['Sandbox', 'Task #12 worktree']);
});

// Review of SPEC-340: in another person's worktree Ctrl+S sends nothing, the explorer's menu offers
// nothing that writes, and a drop adds nothing and says why.
type ReadOnlyMock = FolderMock & { __yuliusMock: { saveRequests?: number; uploads?: unknown } };
test('another person’s worktree saves nothing, offers no writing menu items and takes no drop', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio'));
  await browser.evaluate(() => {
    const task = (window as unknown as FolderMock).__yuliusMock.tasks.find((t) => t.sandbox_id === 'sb_studio' && t.number === 10);
    if (task) task.owner = { login: 'anna-q' };
  });
  await openEditor(screen);
  await expect.poll(async () => (await folderOptions(browser)).some((o) => o === '#10 feat/aws-login-for-deploy (read-only)')).toBe(true);
  await chooseFolder(browser, '#10 feat/aws-login-for-deploy (read-only)');
  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await showSource(screen);
  await screen.getByRole('textbox', 'Editor content').focus();
  await browser.keyboard.press('Control+s');
  // A save would go out before the next file's read: once that file shows, none was sent.
  await tree.getByRole('treeitem', 'AGENTS.md').click();
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toHaveAttribute('aria-selected', 'true');
  await expect.poll(() => statusText(browser)).toContain('Read-only: Task #10 is another person’s');
  expect(await browser.evaluate(() => (window as unknown as ReadOnlyMock).__yuliusMock.saveRequests ?? 0)).toBe(0);

  // The explorer's menu on a folder: nothing that writes.
  await browser.evaluate(() => document.querySelector('.ed-row[data-path="src"]')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 80, clientY: 120 })));
  await expect(screen.getByRole('menuitem', 'Copy path')).toBeVisible();
  await expect(screen.getByRole('menuitem', /^New file/)).toHaveCount(0);
  await expect(screen.getByRole('menuitem', /^New folder/)).toHaveCount(0);
  await expect(screen.getByRole('menuitem', /^Delete/)).toHaveCount(0);
  await browser.keyboard.press('Escape');

  // A drop on the explorer: nothing is sent, and it says why.
  await dropFiles(browser, '.ed-row[data-path="src"]', [['notes.txt', 'hello\n', 'text/plain']]);
  await expect(browser.locator('.ed-side')).toContainText('This folder is read-only: the task is another person’s.');
  await expect(tree.getByRole('treeitem', 'notes.txt')).toHaveCount(0);
});

// #1087 (SPEC-452): the editor is made before the first file's read and join are back. Made without
// the `model` option, Monaco gave it an empty one of its own: text typed in that gap went into it,
// the file's model replaced it, and Monaco's inline suggestions threw "Model is disposed!" twice on
// it.
type JoinsMock = Window & { __yuliusMock: { live: { holdJoins: boolean; joins: { path: string }[] }; releaseJoins(): void } };
test('the editor offers nothing to type into until its first file is in it', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await browser.evaluate(() => { (window as unknown as JoinsMock).__yuliusMock.live.holdJoins = true; });
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  // The file's join is asked once the editor is made and the file read: the gap is open.
  await expect.poll(() => browser.evaluate(() => (window as unknown as JoinsMock).__yuliusMock.live.joins.some((j) => j.path === 'README.md')), { timeout: MONACO_LOAD_MS }).toBe(true);
  await expect(screen.getByRole('textbox', 'Editor content')).toHaveCount(0);

  await browser.evaluate(() => (window as unknown as JoinsMock).__yuliusMock.releaseJoins());
  await expect(screen.getByRole('tab', /^README\.md/)).toHaveAttribute('aria-selected', 'true');
  await showSource(screen);
  await screen.getByRole('textbox', 'Editor content').focus();
  await browser.keyboard.type('unsaved ');
  await expect(screen.getByRole('tab', /^README\.md\s*, modified/)).toBeVisible();
});

// Review of SPEC-340: the folder list arriving while "Switch folder?" is asked must not turn the
// answer into a switch to the folder already open. Asked now only for a file whose unsaved text met
// a change on disk (SPEC-411). The text is typed once the file is in the editor (#1087).
test('a folder chosen while the worktrees are read switches to it once the question is answered', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12', '&hold=/api/sandboxes/sb_studio/files/roots'));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await expect(screen.getByRole('tab', /^README\.md/)).toHaveAttribute('aria-selected', 'true');
  await showSource(screen);
  await browser.evaluate(() => { (window as unknown as { __yuliusMock: { live: { holdSaves: boolean } } }).__yuliusMock.live.holdSaves = true; });
  const content = screen.getByRole('textbox', 'Editor content');
  await content.focus();
  await browser.keyboard.type('unsaved ');
  await expect(screen.getByRole('tab', /^README\.md\s*, modified/)).toBeVisible();
  // The server has the typing before the disk moves on, as in `conflictOn`: the look of the file's
  // activation is still on its way here, and one that reached the server first would take the
  // disk's text as the saved one, the typing would land on it and nothing would be asked (#1087).
  await expect.poll(() => browser.evaluate(() => (window as unknown as LiveText).__yuliusMock.liveDoc('README.md')?.text.startsWith('unsaved ') ?? false)).toBe(true);
  await browser.evaluate(() => (window as unknown as { __yuliusMock: { repoFile(s: string, p: string, t: string): void } }).__yuliusMock.repoFile('sb_studio', 'README.md', 'theirs\n'));
  await expect.poll(() => statusText(browser), { timeout: LOOKS_MS }).toContain('Changed on disk');
  expect(await folderOptions(browser)).toEqual(['Sandbox', 'Task #12 worktree']);

  await chooseFolder(browser, 'Task #12 worktree');
  const dialog = screen.getByRole('dialog', /Switch folder/);
  await expect(dialog).toBeVisible();
  await browser.evaluate(() => (window as unknown as HeldMock).__yuliusMock.release());
  await expect.poll(async () => (await folderOptions(browser))[0]).toBe('Sandbox · quartio');
  await dialog.getByRole('button', 'Switch anyway').click();
  await expect.poll(() => statusText(browser)).toBe('Task #12 worktree · feat/checkout-api');
  expect(await browser.evaluate(() => (document.querySelector('select[aria-label="Folder"]') as HTMLSelectElement).value)).toMatch(/^task:/);
});

// #1931 (SPEC-705): a Markdown file opens formatted, not as its source: headings by level, the
// lists with their bullets and numbers, bold text. The Preview switch goes to the source and back,
// the preview follows the file's text, and other files have no switch.
const GUIDE = '# Guide\n\nIntro with **bold words**.\n\n## Steps\n\n1. First step\n2. Second step\n\n### Notes\n\n- One point\n- Another point\n';
type PreviewMock = { __yuliusMock: { repoFile(s: string, p: string, t: string): void } };
/** What the preview shows: headings, list markers, bold text and the text people read. */
const previewShown = (browser: Browser) => browser.evaluate(() => {
  const region = document.querySelector('[role="region"][aria-label="Markdown preview"]') as HTMLElement | null;
  if (!region || region.hidden || !region.getClientRects().length) return null;
  const marker = (el: Element) => getComputedStyle(el, '::before').content.replace(/^"|"$/g, '');
  return {
    headings: [...region.querySelectorAll('[role="heading"]')].map((el) => [Number(el.getAttribute('aria-level')), el.textContent, parseFloat(getComputedStyle(el).fontSize)]),
    bullets: [...region.querySelectorAll('.md-block[data-type="ul"]')].map((el) => [marker(el), el.textContent]),
    numbers: [...region.querySelectorAll('.md-block[data-type="ol"]')].map((el) => [marker(el), el.textContent]),
    bold: [...region.querySelectorAll('strong')].map((el) => [el.textContent, Number(getComputedStyle(el).fontWeight) >= 600]),
    text: region.innerText,
  };
});

test('a Markdown file opens formatted, its source one switch away; other files have no switch', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await browser.evaluate((text) => (window as unknown as PreviewMock).__yuliusMock.repoFile('sb_studio', 'guide.md', text), GUIDE);
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', 'guide.md').click();
  await editorShown(browser);
  await expect(screen.getByRole('tab', /^guide\.md/)).toHaveAttribute('aria-selected', 'true');

  await expect.poll(() => previewShown(browser).then((shown) => shown && shown.headings.length)).toBe(3);
  const shown = await previewShown(browser);
  expect(shown!.headings.map(([level, text]) => [level, text])).toEqual([[1, 'Guide'], [2, 'Steps'], [3, 'Notes']]);
  const sizes = shown!.headings.map(([, , size]) => size as number);
  expect(sizes[0], 'h1 larger than h2').toBeGreaterThan(sizes[1]);
  expect(sizes[1], 'h2 larger than h3').toBeGreaterThan(sizes[2]);
  // Numbered by the stylesheet's counter (getComputedStyle gives its expression, not its value).
  expect(shown!.numbers).toEqual([['counter(md-ol) ".', 'First step'], ['counter(md-ol) ".', 'Second step']]);
  expect(shown!.bullets).toEqual([['•', 'One point'], ['•', 'Another point']]);
  expect(shown!.bold).toEqual([['bold words', true]]);
  for (const mark of ['**', '# ', '1. ', '- ']) expect(shown!.text, `no "${mark}" shows`).not.toContain(mark);
  await expect(browser.locator('.ed-host')).toBeHidden();

  // The switch: the source in Monaco, and back.
  const toggle = screen.getByRole('button', 'Markdown preview');
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await expect(browser.locator('.ed-host')).toBeVisible();
  expect(await previewShown(browser)).toBeNull();
  await toggle.click();
  await expect.poll(() => previewShown(browser).then((s) => s && s.headings.length)).toBe(3);

  // The preview follows the file's text.
  await browser.evaluate((text) => (window as unknown as PreviewMock).__yuliusMock.repoFile('sb_studio', 'guide.md', text), `${GUIDE}\n## Later\n`);
  await expect.poll(() => previewShown(browser).then((s) => s && s.headings.map(([, text]) => text).join(',')), { timeout: LOOKS_MS }).toBe('Guide,Steps,Notes,Later');

  // A double-click on the preview goes to the source.
  await screen.getByRole('region', 'Markdown preview').dblclick();
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await expect(browser.locator('.ed-host')).toBeVisible();

  // Not Markdown: no preview, no switch.
  for (const folder of [/\bsrc$/, /\bapi$/]) {
    await tree.getByRole('treeitem', folder).click();
    await expect(tree.getByRole('treeitem', folder)).toHaveAttribute('aria-expanded', 'true');
  }
  await tree.getByRole('treeitem', 'checkout.rs').click();
  await expect(screen.getByRole('tab', /^checkout\.rs/)).toHaveAttribute('aria-selected', 'true');
  await expect(toggle).toBeHidden();
  expect(await previewShown(browser)).toBeNull();
  // Back on the Markdown tab: the choice it had (the source).
  await screen.getByRole('tab', /^guide\.md/).click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
});

// Review of SPEC-705: a Markdown file with no text yet (a new one) opens in its source, where it
// can be typed into: its preview would be blank and take no keys.
test('an empty Markdown file opens in its source and takes typing', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await browser.evaluate(() => (window as unknown as PreviewMock).__yuliusMock.repoFile('sb_studio', 'notes.md', ''));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'notes.md').click();
  await editorShown(browser);
  await expect(screen.getByRole('tab', /^notes\.md/)).toHaveAttribute('aria-selected', 'true');
  await expect(screen.getByRole('button', 'Markdown preview')).toHaveAttribute('aria-pressed', 'false');
  await expect(screen.getByRole('region', 'Markdown preview')).toBeHidden();
  await screen.getByRole('textbox', 'Editor content').focus();
  await browser.keyboard.type('# Hello');
  await expect.poll(() => editorText(browser)).toBe('# Hello');
  await expect(screen.getByRole('tab', /^notes\.md\s*, modified/)).toBeVisible();
});

// Review of SPEC-705: the last previewed file closed, or the folder switched from one, leaves the
// empty Editor: no preview and no switch.
test('closing a previewed file or switching folder from one leaves no preview behind', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  const region = screen.getByRole('region', 'Markdown preview');
  const toggle = screen.getByRole('button', 'Markdown preview');
  const emptyText = browser.locator('.ed-empty:has-text("Open a file from the explorer.")');
  await tree.getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await expect(region).toBeVisible();
  await browser.locator('.ed-tab[data-path="README.md"] .ed-tab-close').click();
  await expect(screen.getByRole('tab', /^README\.md/)).toHaveCount(0);
  await expect(region).toBeHidden();
  await expect(toggle).toBeHidden();
  await expect(emptyText).toBeVisible();

  await tree.getByRole('treeitem', 'AGENTS.md').click();
  await expect(region).toBeVisible();
  await expect.poll(async () => (await folderOptions(browser)).includes('#12 feat/checkout-api')).toBe(true);
  await chooseFolder(browser, '#12 feat/checkout-api');
  await expect.poll(() => statusText(browser)).toContain('Task #12 worktree');
  await expect(region).toBeHidden();
  await expect(toggle).toBeHidden();
  await expect(emptyText).toBeVisible();
});

// Review of SPEC-705: a link in the preview to another file of the folder opens it in the Editor, one
// to a heading scrolls there; web links open a new tab as before. The preview passes WCAG A/AA with
// a divider, code, a to-do and frontmatter; each tab keeps where its preview was scrolled; a
// person reading the preview shows teammates no caret.
const LINKED = `---\ntitle: Linked\n---\n\n# Linked\n\n[the agents](../AGENTS.md) · [install](#install-it) · [web](https://example.com/) · [bad](./50%.md) · [frag](#100%) · [out](../../x.md)\n\n---\n\n- [x] Done thing\n\n\`\`\`sh\nnpm ci\n\`\`\`\n\n${Array.from({ length: 80 }, (_, i) => `Paragraph ${i + 1}.`).join('\n\n')}\n\n## Install it\n\nRun it.\n`;
test('links in the preview open files and headings; it is accessible and keeps its scroll per tab', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await browser.evaluate((text) => (window as unknown as PreviewMock).__yuliusMock.repoFile('sb_studio', 'docs/linked.md', text), LINKED);
  await openEditor(screen);
  const tree = screen.getByRole('tree', 'Files');
  await tree.getByRole('treeitem', /\bdocs$/).click();
  await tree.getByRole('treeitem', 'linked.md').click();
  await editorShown(browser);
  const region = screen.getByRole('region', 'Markdown preview');
  await expect(region.getByRole('heading', { level: 1 })).toHaveText('Linked');
  expect(await axeViolations(browser)).toEqual([]);

  // A relative link opens that file in the Editor.
  const scrollTop = () => browser.evaluate(() => document.querySelector('.ed-preview')!.scrollTop);
  await region.getByRole('link', 'the agents').click();
  await expect(screen.getByRole('tab', /^AGENTS\.md/)).toHaveAttribute('aria-selected', 'true');
  await expect(region.getByRole('heading', { level: 1 })).toHaveText('Agents');
  await screen.getByRole('tab', /^linked\.md/).click();
  await expect(region.getByRole('heading', { level: 1 })).toHaveText('Linked');

  // A heading link scrolls the preview to it and opens nothing.
  expect(await scrollTop()).toBe(0);
  await region.getByRole('link', 'install').click();
  await expect.poll(() => browser.evaluate(() => {
    const preview = document.querySelector('.ed-preview')!.getBoundingClientRect();
    const heading = [...document.querySelectorAll('.ed-preview [role="heading"]')].find((el) => el.textContent === 'Install it')!.getBoundingClientRect();
    return heading.top >= preview.top - 1 && heading.bottom <= preview.bottom;
  })).toBe(true);
  const scrolled = await scrollTop();
  expect(scrolled).toBeGreaterThan(0);
  expect(await browser.evaluate(() => document.querySelectorAll('.ed-tab').length)).toBe(2);

  // Each tab keeps where its preview was: the other file shows from its top, this one where it was.
  await screen.getByRole('tab', /^AGENTS\.md/).click();
  await expect(region.getByRole('heading', { level: 1 })).toHaveText('Agents');
  expect(await scrollTop()).toBe(0);
  await screen.getByRole('tab', /^linked\.md/).click();
  await expect(region.getByRole('heading', { level: 1 })).toHaveText('Linked');
  expect(await scrollTop()).toBe(scrolled);

  // A web link keeps its new tab (noopener).
  await expect(region.getByRole('link', 'web')).toHaveAttribute('target', '_blank');

  // A link leaving the folder says so; a stray `%` is no escape and throws nothing (the page-error
  // check), the file it names is looked for as written.
  const tabsNow = await browser.evaluate(() => document.querySelectorAll('.ed-tab').length);
  await region.getByRole('link', 'out').click();
  await expect(browser.locator('.toast-msg:has-text("../../x.md is outside this folder.")')).toBeVisible();
  await region.getByRole('link', 'frag').click();
  await region.getByRole('link', 'bad').click();
  await expect(browser.locator('.toast-msg:has-text("Couldn’t open docs/50%.md")')).toBeVisible();
  expect(await browser.evaluate(() => document.querySelectorAll('.ed-tab').length)).toBe(tabsNow);
  // The heading link scrolled the preview, not the page.
  expect(await browser.evaluate(() => document.scrollingElement!.scrollTop)).toBe(0);
});

test('a person reading a preview shows teammates no caret; in the source they see it again', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/t/12'));
  await openEditor(screen);
  await screen.getByRole('tree', 'Files').getByRole('treeitem', 'README.md').click();
  await editorShown(browser);
  await expect(screen.getByRole('region', 'Markdown preview')).toBeVisible();
  await openBobWindow(browser);
  await bobClick(browser, '.rail button', 'Editor');
  await bobOpens(browser, 'README.md', { cold: true });
  // Bob selects: this page, in its preview, draws no one but still tells nothing of itself.
  await inEditor(browser, 'bob', 'ed.focus(); ed.setSelection({ startLineNumber: 1, startColumn: 3, endLineNumber: 1, endColumn: 5 })');
  await showSource(screen);
  await expect.poll(() => peersIn(browser, 'me')).toEqual([expect.objectContaining({ name: 'bob' })]);
  await expect.poll(() => peersIn(browser, 'bob')).toEqual([expect.objectContaining({ name: 'mkarp' })]);
  // Back to the preview: bob no longer sees a caret of this page's.
  await screen.getByRole('button', 'Markdown preview').click();
  await expect.poll(() => peersIn(browser, 'bob')).toEqual([]);
});

