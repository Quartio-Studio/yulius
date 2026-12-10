// Shared helpers for the suites. Tests run the UI in mock mode: a static file server and
// assets/mock.js stand in for `yulius serve`, so no server, account or model is needed.
import { setTimeout as delay } from 'node:timers/promises';
import { createRequire } from 'node:module';
import { afterEach, beforeEach, type Browser, type Screen } from '@e2e-dev/web';
import type { Frame, Request } from 'playwright-core';
import { expect, type App, type Locator, type TextMatch } from 'e2e';
import { surface } from '../chromium.ts';

/**
 * A UI path in mock mode (`?mock=1`, hash routing). `options` are further mock switches, such as
 * `&signedout=1` (see crates/yulius-server/web/README.md, "Run the mock locally").
 */
export const mock = (path: string, options = '') => `/?mock=1${options}#${path}`;

const axeScript = createRequire(import.meta.url).resolve('axe-core/axe.min.js');

type Instrumented = Window & { __e2eErrors?: string[]; axe?: { run: Function } };

/**
 * Loads axe-core into every page and records uncaught errors, unhandled rejections and
 * `console.error` calls. Call it before `app.open`.
 */
export async function instrument(browser: Browser): Promise<void> {
  await browser.addInitScript({ path: axeScript });
  await browser.addInitScript(() => {
    const errors: string[] = [];
    (window as Instrumented).__e2eErrors = errors;
    addEventListener('error', (event) => errors.push(`uncaught: ${event.message}`));
    addEventListener('unhandledrejection', (event) => errors.push(`unhandled rejection: ${String(event.reason)}`));
    // e2e/serve.py sends the server's policy (ADR-0338): a load it refuses is only logged by the
    // browser, so the refusal itself is the error.
    addEventListener('securitypolicyviolation', (event) => errors.push(`refused by the policy: ${event.effectiveDirective} ${event.blockedURI}`), true);
    const original = console.error.bind(console);
    console.error = (...args: unknown[]) => {
      errors.push(`console.error: ${args.map(String).join(' ')}`);
      original(...args);
    };
  });
}

/**
 * Makes `app.open` and `browser.reload` of a mock page return only once the mock is installed, so
 * a test may touch `window.__yuliusMock` right after either (#446, #455): the page's load event
 * does not wait for the app's dynamic import of mock.js, which a busy machine delays.
 */
function waitForTheMockOnEveryLoad(app: App, browser: Browser): void {
  // The app's own test for mock mode (app.js): `?mock=1`. Part of the page's first load, so it has
  // that budget (SPEC-412 FLD-002).
  const ready = async (interrupted = () => false, timeout = FIRST_LOAD_MS) => {
    let installed = false;
    await expect.poll(async () => {
      // The poll owns the deadline. A nested runner step could still be recorded as pending
      // when the last sample reaches that deadline and the caller handles the timeout.
      installed = await surface.page().evaluate(() => new URLSearchParams(location.search).get('mock') !== '1'
        || Boolean((window as { __yuliusMock?: unknown }).__yuliusMock));
      return installed || interrupted();
    }, {
      timeout,
      message: 'window.__yuliusMock was never installed (mock.js did not load or the app did not start)',
    }).toBe(true);
    return installed;
  };
  const open = app.open.bind(app);
  const reload = browser.reload.bind(browser);
  let firstOpen = true;
  Object.assign(app, { open: async (path?: string) => {
    const initial = firstOpen;
    firstOpen = false;
    const base = app.baseUrl;
    const target = initial && base ? URL.parse(path ?? '/', base) : null;
    if (!base || target?.searchParams.get('mock') !== '1' || target.origin !== new URL(base).origin) {
      await open(path);
      await ready();
      return;
    }

    const context = surface.context();
    const errorUrl = 'chrome-error://chromewebdata/';
    let recoveryDeadline: number | undefined;
    let backoff = 250;
    let navigate = (_timeout: number) => open(path);
    const budgetExhausted = (cause?: unknown) => new Error('Mock startup budget exhausted after net::ERR_NETWORK_CHANGED.', { cause });
    const remaining = () => {
      if (recoveryDeadline === undefined) return FIRST_LOAD_MS;
      const ms = Math.ceil(recoveryDeadline - performance.now());
      if (ms <= 0) throw budgetExhausted();
      return ms;
    };

    for (;;) {
      let documentInterrupted = false;
      let scriptInterrupted = false;
      let ordinaryFailure: string | undefined;
      const onFailure = (request: Request) => {
        if (request.serviceWorker()) return;
        const url = new URL(request.url());
        if (url.origin !== target.origin) return;
        try {
          if (request.frame() !== surface.page().mainFrame()) return;
        } catch {
          // A new tab's navigation may have no associated frame yet.
          return;
        }
        const doc = request.isNavigationRequest() && url.pathname === target.pathname && url.search === target.search;
        const script = request.resourceType() === 'script' && url.pathname.startsWith('/assets/') && url.pathname.endsWith('.js');
        if (!doc && !script) return;
        const code = request.failure()?.errorText;
        if (code !== 'net::ERR_NETWORK_CHANGED') ordinaryFailure = code ?? 'request failed';
        else if (doc) documentInterrupted = true;
        else scriptInterrupted = true;
      };

      // Once a page exists, observe a fresh error-page commit even when the previous
      // navigation already ended at the same chrome-error URL.
      const page = recoveryDeadline === undefined ? undefined : surface.page();
      const isErrorCommit = (frame: Frame) => frame === page?.mainFrame() && frame.url() === errorUrl;
      let errorCommitted = false;
      const onCommit = (frame: Frame) => { if (isErrorCommit(frame)) errorCommitted = true; };
      page?.on('framenavigated', onCommit);
      context.on('requestfailed', onFailure);
      try {
        try {
          await navigate(remaining());
        } catch (error) {
          // A recovery navigation receives the remaining budget. Its timer can
          // expire inside goto/reload, before the next call to remaining().
          const cause = error instanceof Error ? error.cause : undefined;
          if (recoveryDeadline !== undefined && !ordinaryFailure && cause instanceof Error &&
              'code' in cause && cause.code === 'OPERATION_TIMEOUT') throw budgetExhausted(error);
          if (!documentInterrupted || ordinaryFailure) throw error;
        }
        if (!documentInterrupted && await ready(() => scriptInterrupted || Boolean(ordinaryFailure), remaining())) return;
        if (ordinaryFailure) throw new Error(`window.__yuliusMock was never installed: ${ordinaryFailure}`);
        recoveryDeadline ??= performance.now() + FIRST_LOAD_MS;
        if (documentInterrupted) {
          if (!page) await browser.waitForURL(errorUrl, { timeout: remaining() });
          else if (!errorCommitted) await page.waitForEvent('framenavigated', { predicate: isErrorCommit, timeout: remaining() });
          navigate = (timeout) => browser.goto(target.href, { timeout });
        } else {
          // A goto with the same hash can stay in the interrupted document.
          navigate = (timeout) => reload({ timeout });
        }
      } finally {
        context.off('requestfailed', onFailure);
        page?.off('framenavigated', onCommit);
      }

      // Network changes arrive in bursts. Pace only confirmed recovery navigations
      // and charge every delay, navigation and mock-readiness check to the same deadline.
      console.warn(`[e2e] net::ERR_NETWORK_CHANGED interrupted mock startup. Recovering after ${backoff} ms.`);
      await delay(Math.min(backoff, remaining()));
      backoff = Math.min(backoff * 2, 2000);
    }
  } });
  Object.assign(browser, { reload: async (...args: Parameters<Browser['reload']>) => { await reload(...args); await ready(); } });
}

/**
 * Budget for a page's first load: its modules, the mock's install and its first reads, which a
 * starved runner (about a fifth of a CPU per thread) took longer than an assertion's 5 s to finish
 * (#354, ADR-0262). It bounds the first look at a page after `app.open` or a reload only
 * (`firstShown`), like `MONACO_LOAD_MS` and `TERMINAL_SHOW_MS`; every later wait keeps its budget.
 */
export const FIRST_LOAD_MS = 30_000;

/**
 * Waits within `FIRST_LOAD_MS` until the page just opened or reloaded shows `locator` (with
 * `text`, until it has that text). Use it for a test's first look at the page only: what the test
 * does next waits with the usual budgets, so a slow step after the first load still fails.
 */
export async function firstShown(locator: Locator, text?: TextMatch): Promise<void> {
  if (text === undefined) await expect(locator).toBeVisible({ timeout: FIRST_LOAD_MS });
  else await expect(locator).toHaveText(text, { timeout: FIRST_LOAD_MS });
}

/**
 * Registers hooks for the calling test file: every test loads axe-core and fails when the page
 * reported an error (uncaught exception, unhandled rejection, `console.error` or a load the
 * content security policy refused). Opening or
 * reloading a mock page also waits for the mock (`waitForTheMockOnEveryLoad`).
 */
export function failOnPageErrors(): void {
  beforeEach(async ({ app, browser }) => {
    await instrument(browser);
    waitForTheMockOnEveryLoad(app, browser);
  });
  afterEach(async ({ browser }) => {
    expect(await pageErrors(browser)).toEqual([]);
  });
}

/** Errors the page reported since it loaded. */
export function pageErrors(browser: Browser): Promise<string[]> {
  return browser.evaluate(() => (window as Instrumented).__e2eErrors ?? ['instrument() was not called before app.open']);
}

/**
 * WCAG 2.x A and AA violations axe-core finds on the page, one line per rule.
 *
 * `label-content-name-mismatch` is off: it counts text hidden from assistive technology (the
 * account button's `aria-hidden` avatar initials) and unread-count badges as the visible label,
 * although the visible name is part of the accessible name in both cases.
 */
export function axeViolations(browser: Browser): Promise<string[]> {
  return browser.evaluate(async () => {
    const result = await (window as Instrumented).axe!.run(document, {
      runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'] },
      rules: { 'label-content-name-mismatch': { enabled: false } },
    });
    return result.violations.map(
      (v: { impact: string; id: string; nodes: { target: string[] }[] }) =>
        `${v.impact} ${v.id}: ${v.nodes.map((node) => node.target.join(' ')).join(', ')}`,
    );
  });
}

/**
 * Budget for the Editor's first opening, which loads Monaco (about 120 files, 3.8 MB of script to
 * parse): on a starved runner that takes longer than an assertion's 5 s (#320, #356). It bounds
 * that one condition, not the steps after it.
 */
export const MONACO_LOAD_MS = 60_000;

/**
 * Waits until the Editor shows a Monaco editor, within Monaco's cold load (`MONACO_LOAD_MS`).
 * Monaco builds its view with the first file's model (the editor is made with none, #1087), so this
 * is also when that file is in it: a test that holds the file's read or join waits on that request
 * instead.
 * Touch `window.monaco.editor` only after it: Monaco's main chunk sets `window.monaco` before its
 * last chunk has registered its services, and the first call into the API fixes the services every
 * editor gets. A call in that gap (a poll of `getEditors()`) makes the editor's idle-time setup
 * throw "depends on UNKNOWN service ICodeLensCache" (#394).
 */
export async function editorShown(browser: Browser): Promise<void> {
  await expect.poll(() => browser.evaluate(() => document.querySelector('.ed-host .monaco-editor') !== null), {
    timeout: MONACO_LOAD_MS,
    message: 'the Editor never showed a Monaco editor (Monaco did not load, or no file reached it)',
  }).toBe(true);
}

/**
 * Budget for a task terminal's first screen (ADR-0251). The terminal shows once its core has
 * loaded (eight modules, xterm's stylesheet and the code font, terminal.js) and its server drew
 * the first screen, or at the latest `REVEAL_LIMIT_MS` (5 s, terminal-core.js) after it started,
 * which is after that load: an assertion's 5 s is shorter than the app's own limit, and a starved
 * runner missed it (#949). It bounds that one condition, not the steps after it.
 */
export const TERMINAL_SHOW_MS = 30_000;

/**
 * Waits until the task view's terminal shows its first screen, within `TERMINAL_SHOW_MS`. The task
 * view asks for the keyboard when it opens, and that request lands when the terminal shows, unless
 * the keyboard moved to another control since (SPEC-056 WUI-102, SPEC-641). A test that puts the
 * keyboard elsewhere on a task's page waits for this first when the order matters: the terminal
 * shows 30–100 ms after the sidebar (SPEC-082 TST-003).
 */
export async function terminalShown(browser: Browser): Promise<void> {
  await expect.poll(() => browser.evaluate(() => document.querySelector('.taskview .term') !== null
    && document.querySelector('.taskview .term-pending, .taskview .term-placeholder') === null), {
    timeout: TERMINAL_SHOW_MS,
    message: 'the task view’s terminal never showed its first screen (its core did not load or it never revealed)',
  }).toBe(true);
}

/**
 * Opens the Superagent where it lives (SPEC-132): first in the tools rail, under the tools toggle,
 * which shows the rail first when it is hidden. The rail's Superagent button closes it again.
 */
export async function openSuperagent(browser: Browser, screen: Screen): Promise<void> {
  // The page first: a Superagent opened before the page has its sandbox waits for it (SPEC-450).
  await firstShown(screen.getByRole('heading', { level: 1 }));
  if (await browser.locator('.rail:not([hidden])').count() === 0) await screen.getByRole('button', /^Show tools/).click();
  await screen.getByRole('navigation', 'Tools').getByRole('button', 'Superagent').click();
}

/**
 * A Markdown file opens formatted (SPEC-705): switches the Editor's file in front, a Markdown one
 * in its preview, to its source in Monaco, for a test that types into it or reads Monaco's view.
 */
export async function showSource(screen: Screen): Promise<void> {
  const toggle = screen.getByRole('button', 'Markdown preview');
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
}

/**
 * Presses tool `name` in the tools rail: shows the rail when it is hidden and, for Editor, Shell
 * and Notes, opens the rail's More group first when it is closed (SPEC-703 MOR-001).
 */
export async function openTool(screen: Screen, name: 'Editor' | 'Shell' | 'Notes' | 'Browser' | 'Backlog' | 'Superagent'): Promise<void> {
  // The tools toggle is there once the page is: "Show tools…" while the rail is hidden.
  const toggle = screen.getByRole('button', /^(Show|Hide) tools/);
  await expect(toggle).toBeVisible();
  if ((await toggle.getAttribute('aria-label') ?? '').startsWith('Show tools')) await toggle.click();
  const rail = screen.getByRole('navigation', 'Tools');
  const more = rail.getByRole('button', 'More tools');
  if (['Editor', 'Shell', 'Notes'].includes(name)) {
    // More shows with the sandbox's tools (outside a sandbox only the Superagent is there).
    await expect(more).toBeVisible();
    if (await more.getAttribute('aria-expanded') !== 'true') await more.click();
  }
  // A prefix: the Browser's name also says when an agent needs the person's action.
  await rail.getByRole('button', new RegExp(`^${name}`)).click();
}

/** Shows the tools rail and opens the Editor in it. */
export async function openEditor(screen: Screen): Promise<void> {
  await openTool(screen, 'Editor');
}

/**
 * Drops `files` (name, text, type) on the first element matching `selector` as a drag from the
 * computer does: one drag event per entry of `steps`, all carrying the same DataTransfer.
 */
export async function dropFiles(browser: Browser, selector: string, files: [string, string, string][], steps = ['dragenter', 'dragover', 'drop']): Promise<void> {
  await browser.evaluate(([css, list, kinds]) => {
    const target = document.querySelector(css);
    if (!target) throw new Error(`no ${css}`);
    const data = new DataTransfer();
    for (const [name, text, type] of list) data.items.add(new File([text], name, { type }));
    for (const type of kinds) target.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, composed: true, dataTransfer: data }));
  }, [selector, files, steps] as [string, [string, string, string][], string[]]);
}

type Bobbing = Window & { __bob: Window };

/**
 * Opens a second window signed in as bob on task #12 of studio (the mock servers relay to each
 * other like the real one), as `__bob` of this page, and waits until its tools rail shows: shown
 * already (the person's choice, kept in this browser) or shown by its toggle.
 */
export async function openBobWindow(browser: Browser): Promise<void> {
  await browser.evaluate(() => { (window as unknown as Bobbing).__bob = window.open(`${location.origin}/?mock=1&as=bob#/s/studio/t/12`, 'bob', 'width=1280,height=900') as Window; });
  await expect.poll(() => browser.evaluate(() => {
    const buttons = [...(window as unknown as Bobbing).__bob.document.querySelectorAll('button')];
    const show = buttons.find((b) => (b.getAttribute('aria-label') ?? '').startsWith('Show tools'));
    if (show) show.click();
    return Boolean(show) || buttons.some((b) => (b.getAttribute('aria-label') ?? '').startsWith('Hide tools'));
  })).toBe(true);
}

/** Clicks the first element matching `selector` (with `label`) in Bob's window, once it is there. */
export async function bobClick(browser: Browser, selector: string, label = ''): Promise<void> {
  await expect.poll(() => browser.evaluate(([css, text]) => {
    const doc = (window as unknown as Bobbing).__bob.document;
    const el = [...doc.querySelectorAll(css)].find((node) => !text || (node.textContent ?? '').trim() === text || (node.getAttribute('aria-label') ?? '').startsWith(text)) as HTMLElement | undefined;
    if (!el) return false;
    el.click();
    return true;
  }, [selector, label]), { message: `click ${selector} ${label}` }).toBe(true);
}

/**
 * Waits until the page's live updates (`/api/events`) are connected. Like the server, the mock
 * announces a change only to the pages connected then, and a page's first connection reads nothing
 * again, so a change made before reaches the page only with its next read. A busy machine opens the
 * connection late (#506).
 */
export async function eventsConnected(browser: Browser): Promise<void> {
  type Sockets = { __yuliusMock: { eventSockets: Set<unknown> } };
  await expect.poll(() => browser.evaluate(() => (window as unknown as Sockets).__yuliusMock.eventSockets.size > 0), {
    message: 'the page never connected to its live updates (/api/events)',
  }).toBe(true);
}

/**
 * Changes a mock task as the server would announce it (`__yuliusMock.touchTask`), once the page
 * hears announcements (`eventsConnected`).
 */
export async function touchTask(browser: Browser, sandbox: string, number: number, changes: Record<string, unknown>): Promise<void> {
  type Touching = { __yuliusMock: { touchTask: (sandbox: string, number: number, changes: unknown) => void } };
  await eventsConnected(browser);
  await browser.evaluate(([s, n, c]) => (window as unknown as Touching).__yuliusMock.touchTask(s, n, c), [sandbox, number, changes] as const);
}

/**
 * How late `lateResizeObservers` makes every ResizeObserver answer by default. It outlasts a test's
 * waits for what shows, so a single measure fails every run; a poll of what an observer sets
 * gives it this much on top of its usual 5 s (`timeout: LATE_OBSERVER_MS + 5_000`).
 */
export const LATE_OBSERVER_MS = 2_000;

/**
 * Makes every ResizeObserver of the next pages answer `ms` late, as a loaded host does when it
 * delays the rendering update that runs them (#1003): a layout an observer sets is measured by
 * polling, never once. Entries of a target unobserved (or a disconnect) meanwhile are dropped, as
 * a real observer would never report them. Call it before `app.open`.
 */
export async function lateResizeObservers(browser: Browser, ms = LATE_OBSERVER_MS): Promise<void> {
  await browser.addInitScript((delay) => {
    const Native = window.ResizeObserver;
    window.ResizeObserver = class extends Native {
      constructor(callback: ResizeObserverCallback) {
        const watched = new Set<Element>();
        super((entries, observer) => {
          setTimeout(() => {
            const live = entries.filter((entry) => watched.has(entry.target));
            if (live.length) callback(live, observer);
          }, delay);
        });
        const observe = this.observe.bind(this);
        const unobserve = this.unobserve.bind(this);
        const disconnect = this.disconnect.bind(this);
        this.observe = (target, options) => { watched.add(target); observe(target, options); };
        this.unobserve = (target) => { watched.delete(target); unobserve(target); };
        this.disconnect = () => { watched.clear(); disconnect(); };
      }
    };
  }, ms);
}

/**
 * The new-task prompt's text as it shows (SPEC-124), each file in it as `[name]`: the prompt is a
 * text box with files inside its text, not a textarea, so it has no value to read.
 */
export function promptText(browser: Browser): Promise<string> {
  return browser.evaluate(() => {
    const input = document.querySelector('.composer-prompt');
    if (!input) return '';
    const copy = input.cloneNode(true) as HTMLElement;
    for (const atom of copy.querySelectorAll('.pi-atom')) atom.replaceWith(`[${atom.getAttribute('title') ?? ''}]`);
    return copy.textContent || '';
  });
}

/** Selects characters `start` to `end` of the new-task prompt's first line of text. */
export async function selectPromptText(browser: Browser, start: number, end: number): Promise<void> {
  await browser.evaluate(([from, to]) => {
    const text = [...document.querySelector('.composer-prompt')!.childNodes].find((n) => n.nodeType === 3)!;
    const range = document.createRange();
    range.setStart(text, from);
    range.setEnd(text, to);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
  }, [start, end]);
}

/** The names of the tabs of the tablist matching `strip` (a CSS selector), in order. */
export function tabNames(browser: Browser, strip: string): Promise<string[]> {
  return browser.evaluate((selector) => [...document.querySelectorAll<HTMLElement>(`${selector} [role="tab"]`)]
    .map((tab) => {
      const name = (tab.querySelector('.term-tab-name, .bp-tab-title, .ed-tab-name') || tab).cloneNode(true) as HTMLElement;
      // What shows: not a note kept for screen readers until it applies.
      for (const quiet of name.querySelectorAll('[hidden]')) quiet.remove();
      return name.textContent?.trim() ?? '';
    }), strip);
}

/** Drags a splitter `dx` pixels sideways with the pointer. */
export async function drag(browser: Browser, splitter: Locator, dx: number): Promise<void> {
  const box = await splitter.boundingBox();
  if (!box) throw new Error('the splitter is not on screen');
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await browser.mouse.move(x, y);
  await browser.mouse.down();
  await browser.mouse.move(x + dx / 2, y);
  await browser.mouse.move(x + dx, y);
  await browser.mouse.up();
}

/**
 * Drags the tab `from` along its strip with the mouse, held by its grip, until its centre is just
 * inside the near edge of `to`: it lands before `to` coming from the right, after it from the left.
 */
export async function dragTab(browser: Browser, from: Locator, to: Locator): Promise<void> {
  const a = await from.boundingBox();
  const b = await to.boundingBox();
  if (!a || !b) throw new Error('tabs not laid out');
  const y = a.y + a.height / 2;
  const start = a.x + Math.min(12, a.width / 2);
  const centre = b.x < a.x ? b.x + 4 : b.x + b.width - 4;
  const end = start + centre - (a.x + a.width / 2);
  await browser.mouse.move(start, y);
  await browser.mouse.down();
  for (const step of [1, 2, 3, 4]) await browser.mouse.move(start + ((end - start) * step) / 4, y);
  await browser.mouse.up();
}

/**
 * How each tab of the tablist `strip` says it drags (SPEC-136, SPEC-434 MTB-004): its title and its
 * grip (decorative, first, an icon, the grab cursor, laid out).
 */
export function tabGrips(browser: Browser, strip: string): Promise<{ title: string; grip: Record<string, unknown> | null }[]> {
  return browser.evaluate((selector) => [...document.querySelectorAll<HTMLElement>(`${selector} [role="tab"]`)].map((tab) => {
    const grip = tab.querySelector<HTMLElement>('.tab-grip');
    const box = grip?.getBoundingClientRect();
    return {
      title: tab.title,
      grip: grip ? {
        hidden: grip.getAttribute('aria-hidden'), first: tab.firstElementChild === grip, svg: !!grip.querySelector('svg'), cursor: getComputedStyle(grip).cursor, shown: !!box && box.width > 0 && box.height > 0,
        // 4 px from what follows it, as on the Notes and sandbox tabs.
        gap: box && grip.nextSibling ? (() => {
          const range = document.createRange();
          range.selectNodeContents(grip.nextSibling as Node);
          return Math.round(range.getBoundingClientRect().left - box.right);
        })() : null,
      } : null,
    };
  }), strip);
}

/** A grip as `tabGrips` reads it on a tab that drags. */
export const DRAG_GRIP = { hidden: 'true', first: true, svg: true, cursor: 'grab', shown: true, gap: 4 };

/** The hint every tab that drags ends its title with. */
export const DRAG_HINT = 'Click to open, drag to reorder';

/** Opens the context menu of the element matching `selector` (a tab) as a right click does. */
export function tabMenu(browser: Browser, selector: string): Promise<void> {
  return browser.evaluate((query) => {
    const tab = document.querySelector(query) as HTMLElement;
    const box = tab.getBoundingClientRect();
    tab.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: box.left + 8, clientY: box.bottom }));
  }, selector);
}

/**
 * Whether the tabs of the tablist `strip` sit side by side where the layout puts them: no tab left
 * shifted by a drag (an inline transform) and each starting where the one before ends.
 */
export function tabsInPlace(browser: Browser, strip: string): Promise<boolean> {
  return browser.evaluate((selector) => {
    const tabs = [...document.querySelectorAll<HTMLElement>(`${selector} [role="tab"]`)];
    if (tabs.some((tab) => tab.style.transform)) return false;
    return tabs.every((tab, i) => i === 0 || Math.abs(tab.getBoundingClientRect().left - tabs[i - 1].getBoundingClientRect().right) < 1);
  }, strip);
}

/**
 * Presses the element matching `selector` (in a tab), moves the pointer `dx` px along the strip and
 * releases; answers whether its strip was ever being reordered meanwhile.
 */
export async function pressAndMove(browser: Browser, selector: string, dx: number): Promise<boolean> {
  const box = await browser.locator(selector).boundingBox();
  if (!box) throw new Error(`${selector} not laid out`);
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await browser.mouse.move(x, y);
  await browser.mouse.down();
  let reordering = false;
  for (const step of [1, 2, 3, 4]) {
    await browser.mouse.move(x + (dx * step) / 4, y);
    reordering ||= await browser.evaluate(() => !!document.querySelector('[role="tablist"].reordering'));
  }
  await browser.mouse.up();
  return reordering;
}
