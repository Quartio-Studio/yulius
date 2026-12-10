// Built-in code editor: a small VS Code-styled editor for quick changes
// and reviews — explorer, tabs and Monaco (VS Code's editor component) with syntax colors and
// suggestions (language services for JavaScript/TypeScript, JSON, CSS and HTML; keywords and
// words of the open files for other popular languages). Each user's view (the open files, the
// folder, the tab order, the cursor) lives in this browser tab; the text of an open file is shared
// live with everyone who has it open (livedoc.js: teammates see each other's keystrokes
// before anything is saved) and saves itself about a second after typing stops and whenever the
// person leaves it. The file in front follows the disk: looked at every 2 s while shown, a newer
// version replaces saved text for everyone; under unsaved text it is never overwritten
// silently: every Editor offers Keep mine or Take disk version. Word wrap is one switch
// for every open file — the toolbar button or ⌥Z / Alt+Z as in VS Code — off by default and kept
// per user in this browser.
//
// Like the notepads: the selection is drawn rounded and gliding (editorlayer.js), the
// people who have the same file open see each other's caret, name and selection in their colour
// (presence.js, relayed to the sandbox's writers and stored nowhere), and the tabs go in any order
// (drag, Alt+←/→, the tab's menu).
//
// A Markdown file opens formatted (mdeditor.js, read-only): headings, lists, bold text. The
// toolbar's eye switches that tab to its source in Monaco and back, as does a double-click on the
// preview; the preview follows the shared text, and a link to a line opens the source there. A
// file with no text yet opens in its source. Its links to files of the folder open them here, and
// to a heading (`#install-it`) scroll to it.

import { enc } from './api.js';
import { DRAG_TAB_HINT, h, icon, iconButton, setChildren, toast, errorToast, confirmDialog, openMenu, openModal, field, closableTabKeys, skeleton, act } from './dom.js';
import { allows } from './status.js';
import { token, activeTheme, onThemeChange, px, hexToken } from './theme.js';
import { readJson, writeJson } from './store.js';
import { SAVE_KEYS, WRAP_KEYS, WRAP_ARIA } from './shortcuts.js';
import { attachEditorDrop } from './filedrop.js';
import { createSplitter, layoutPrefs } from './splitter.js';
import { createEditorLayer } from './editorlayer.js';
import { createPresence, PRESENCE_SWEEP_MS, CLIENT_ID } from './presence.js';
import { textEdit } from './textlayer.js';
import { createLiveDoc } from './livedoc.js';
import { apply as applyOp, baseLength, fromChanges, targetLength, toEdits } from './livetext.js';
import { limitSize } from './format.js';
import { createTabDrag, movedBy } from './tabdrag.js';
import { createMarkdownEditor } from './mdeditor.js';

const MONACO_BASE = '/assets/vendor/monaco/vs';
const LANGUAGE_SERVICES = new Set(['javascript', 'typescript', 'json', 'css', 'scss', 'less', 'html']);
/** Word wrap preference per user in this browser: `true` wraps long lines (default off). */
const WRAP_KEY = 'yulius.editorWordWrap';
/** The explorer's narrowest width, and the room it always leaves the open file. */
const EXPLORER_MIN = 140;
const EDITOR_MIN = 240;
/** How often the file in front is looked at on disk while the Editor is shown. */
export const LOOK_MS = 2000;

/** ⌥Z / Alt+Z, the VS Code word-wrap toggle (`code` for macOS, where ⌥Z types "Ω"). */
function isWrapShortcut(event) {
  if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return false;
  return event.code === 'KeyZ' || (event.key || '').toLowerCase() === 'z';
}

// Keywords for popular languages without a language service in the browser.
const KEYWORDS = {
  python: 'False None True and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield print len range enumerate zip dict list set tuple str int float bool open isinstance super self __init__ __name__ __main__',
  rust: 'as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while Option Some None Result Ok Err Vec String Box Rc Arc println format vec impl derive',
  go: 'break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var nil true false error string int int64 float64 bool byte rune make new len cap append copy delete panic recover fmt',
  java: 'abstract assert boolean break byte case catch char class const continue default do double else enum extends final finally float for if implements import instanceof int interface long native new package private protected public return short static strictfp super switch synchronized this throw throws transient try void volatile while true false null String System Override List Map',
  kotlin: 'as break class continue do else false for fun if in interface is null object package return super this throw true try typealias val var when while by catch constructor data enum finally get import init internal lateinit open override private protected public sealed set suspend',
  c: 'auto break case char const continue default do double else enum extern float for goto if inline int long register restrict return short signed sizeof static struct switch typedef union unsigned void volatile while NULL include define ifdef ifndef endif printf malloc free',
  cpp: 'alignas alignof auto bool break case catch char class const constexpr const_cast continue decltype default delete do double dynamic_cast else enum explicit export extern false float for friend goto if inline int long mutable namespace new noexcept nullptr operator private protected public return short signed sizeof static static_cast struct switch template this throw true try typedef typename union unsigned using virtual void volatile while std vector string include',
  csharp: 'abstract as base bool break byte case catch char checked class const continue decimal default delegate do double else enum event explicit extern false finally fixed float for foreach goto if implicit in int interface internal is lock long namespace new null object operator out override params private protected public readonly ref return sbyte sealed short sizeof static string struct switch this throw true try typeof uint ulong unchecked unsafe ushort using var virtual void volatile while async await',
  php: 'abstract and array as break callable case catch class clone const continue declare default do echo else elseif empty enddeclare endfor endforeach endif endswitch endwhile extends final finally fn for foreach function global goto if implements include instanceof insteadof interface isset list match namespace new or print private protected public readonly require return static switch throw trait try unset use var while yield null true false',
  ruby: 'BEGIN END alias and begin break case class def defined? do else elsif end ensure false for if in module next nil not or redo rescue retry return self super then true undef unless until when while yield puts require attr_accessor',
  swift: 'associatedtype class deinit enum extension fileprivate func import init inout internal let open operator private protocol public rethrows static struct subscript typealias var break case continue default defer do else fallthrough for guard if in repeat return switch where while as Any catch false is nil super self Self throw throws true try async await',
  shell: 'if then else elif fi case esac for while until do done in function select time return exit export local readonly declare echo printf cd ls grep sed awk cat source set unset shift test',
  sql: 'SELECT FROM WHERE INSERT INTO VALUES UPDATE SET DELETE CREATE TABLE ALTER DROP INDEX VIEW JOIN LEFT RIGHT INNER OUTER ON GROUP BY ORDER HAVING LIMIT OFFSET AS AND OR NOT NULL IS IN LIKE BETWEEN DISTINCT COUNT SUM AVG MIN MAX PRIMARY KEY FOREIGN REFERENCES UNIQUE DEFAULT CASE WHEN THEN ELSE END UNION ALL EXISTS',
  lua: 'and break do else elseif end false for function goto if in local nil not or repeat return then true until while require print pairs ipairs table string',
  r: 'if else repeat while function for next break TRUE FALSE NULL Inf NaN NA library require data.frame list vector c print',
  scala: 'abstract case catch class def do else extends false final finally for forSome if implicit import lazy match new null object override package private protected return sealed super this throw trait try true type val var while with yield',
  dart: 'abstract as assert async await break case catch class const continue covariant default deferred do dynamic else enum export extends extension external factory false final finally for Function get hide if implements import in interface is late library mixin new null on operator part required rethrow return set show static super switch sync this throw true try typedef var void while with yield',
  dockerfile: 'FROM RUN CMD LABEL EXPOSE ENV ADD COPY ENTRYPOINT VOLUME USER WORKDIR ARG ONBUILD STOPSIGNAL HEALTHCHECK SHELL AS',
  yaml: 'true false null',
};

let monacoPromise = null;

/**
 * Loads Monaco once (AMD build; workers come from the same origin), resolving when all of
 * `editor.main` has run. `window.monaco` is no sign of that: Monaco's main chunk sets it before the
 * chunk that registers five of its services has run, and an editor made then lacks them.
 */
function loadMonaco() {
  if (monacoPromise) return monacoPromise;
  monacoPromise = new Promise((resolve, reject) => {
    const script = document.createElement('script');
    script.src = `${MONACO_BASE}/loader.js`;
    script.onload = () => {
      window.require.config({ paths: { vs: MONACO_BASE } });
      window.require(['vs/editor/editor.main'], () => {
        quietEndedWorkers(window.MonacoEnvironment);
        setupMonaco(window.monaco);
        resolve(window.monaco);
      }, (error) => reject(error));
    };
    script.onerror = () => reject(new Error('The editor couldn’t be loaded.'));
    document.head.append(script);
  }).catch((error) => { monacoPromise = null; throw error; });
  return monacoPromise;
}

/**
 * Monaco ends a worker it no longer needs (its editor worker once the last file is closed), also
 * while the worker still loads its script: the cut load throws in the worker, and an `error` event
 * nobody cancels is reported on the page as uncaught. Each worker of `editor.main`'s
 * `getWorker` cancels its errors once it is ended; a worker still in use reports them as before.
 */
function quietEndedWorkers(environment) {
  const getWorker = environment?.getWorker;
  if (typeof getWorker !== 'function') return;
  environment.getWorker = function (...args) {
    const worker = getWorker.apply(this, args);
    if (!(worker instanceof Worker)) return worker;
    let ended = false;
    const terminate = worker.terminate.bind(worker);
    worker.terminate = () => { ended = true; terminate(); };
    worker.addEventListener('error', (event) => { if (ended) event.preventDefault(); });
    return worker;
  };
}

// Monaco's chrome follows the tokens (brand, theme), not VS Code's blue (VS Code theme colour ids).
function defineEditorTheme(monaco) {
  // Colours as seen where the editor sits: a theme island (e.g. a dark work area on a light page) counts.
  const scope = document.querySelector('.ed-host') || document.body;
  const c = (name) => hexToken(name, scope);
  const well = c('--term-bg');
  const scheme = getComputedStyle(scope).colorScheme || activeTheme();
  monaco.editor.defineTheme('yulius', {
    base: scheme.includes('light') ? 'vs' : 'vs-dark',
    inherit: true,
    rules: [],
    colors: {
      'editor.background': well, 'editorGutter.background': well, 'minimap.background': well,
      'editor.foreground': c('--term-fg'),
      'editorCursor.foreground': c('--accent'),
      'editor.selectionBackground': c('--selection'),
      'editor.inactiveSelectionBackground': c('--accent-soft'),
      'editor.lineHighlightBackground': c('--surface-2'),
      'editorLineNumber.foreground': c('--text-faint'),
      'editorLineNumber.activeForeground': c('--text-2'),
      focusBorder: c('--accent'),
      'editorWidget.background': c('--surface-2'),
      'editorWidget.border': c('--border-strong'),
      'editorSuggestWidget.background': c('--surface-2'),
      'editorSuggestWidget.border': c('--border-strong'),
      'editorSuggestWidget.selectedBackground': c('--accent-soft'),
      'list.activeSelectionBackground': c('--accent-soft'),
      'list.hoverBackground': c('--surface-hover'),
      'input.background': c('--surface'),
      'input.border': c('--border-control'),
      'inputOption.activeBorder': c('--accent'),
      'button.background': c('--accent'),
      'button.foreground': c('--accent-ink'),
      'textLink.foreground': c('--accent-fg'),
      'scrollbarSlider.background': c('--border-strong'),
    },
  });
}

function setupMonaco(monaco) {
  // The editor's colours come from tokens.css and follow theme changes (theme.js).
  defineEditorTheme(monaco);
  onThemeChange(() => { defineEditorTheme(monaco); monaco.editor.setTheme('yulius'); });
  for (const [language, words] of Object.entries(KEYWORDS)) {
    const keywords = words.split(' ');
    monaco.languages.registerCompletionItemProvider(language, {
      provideCompletionItems(model, position) {
        const word = model.getWordUntilPosition(position);
        const range = { startLineNumber: position.lineNumber, endLineNumber: position.lineNumber, startColumn: word.startColumn, endColumn: word.endColumn };
        const seen = new Set();
        const suggestions = [];
        for (const keyword of keywords) {
          if (seen.has(keyword)) continue;
          seen.add(keyword);
          suggestions.push({ label: keyword, kind: monaco.languages.CompletionItemKind.Keyword, insertText: keyword, range });
        }
        // Identifiers of the open files of this language (Monaco's word suggestions stop
        // once another provider answers).
        for (const other of monaco.editor.getModels()) {
          if (other.getLanguageId() !== language) continue;
          for (const match of other.getValue().matchAll(/[A-Za-z_][A-Za-z0-9_]{2,}/g)) {
            const text = match[0];
            if (seen.has(text) || text === word.word || suggestions.length > 2000) continue;
            seen.add(text);
            suggestions.push({ label: text, kind: monaco.languages.CompletionItemKind.Text, insertText: text, range });
          }
        }
        return { suggestions };
      },
    });
  }
}

/** Monaco language id for a file name. */
function languageFor(monaco, path) {
  const name = path.split('/').pop() || '';
  const lower = name.toLowerCase();
  for (const language of monaco.languages.getLanguages()) {
    if ((language.filenames || []).some((f) => f.toLowerCase() === lower)) return language.id;
  }
  const dot = lower.lastIndexOf('.');
  const ext = dot >= 0 ? lower.slice(dot) : '';
  if (ext) {
    for (const language of monaco.languages.getLanguages()) {
      if ((language.extensions || []).includes(ext)) return language.id;
    }
  }
  if (lower === 'dockerfile' || lower.startsWith('dockerfile.')) return 'dockerfile';
  return 'plaintext';
}

/**
 * Editor panel view. getTask() returns the selected task (for its worktree).
 * Returns {el, headExtra, show, taskChanged}.
 */
export function createEditorView(ctx, sandbox, getTask) {
  const el = h('div', { class: 'panel-view ed' });
  if (!allows(sandbox.access, 'write')) {
    setChildren(el, h('div', { class: 'panel-msg' }, icon('lock', { size: 20 }), h('p', null, 'The editor requires write access on GitHub.')));
    return { el };
  }
  const api = ctx.api;
  const sid = enc(sandbox.id);
  let root = 'sandbox';
  let monaco = null;
  let editor = null;
  let layer = null; // the drawn selections
  let started = false;
  // {path, root, model, sha, saved, dirty, viewState, presence}; text instead of model while suspended
  const tabs = [];
  let active = null;
  let suspended = false; // another sandbox is in front: no Monaco models
  let shown = false; // the Editor is the tool in front
  const expanded = new Map(); // dir path → entries | null (loading)
  let dropTarget = null; // the folder a file drag is over: its row is marked, also when drawn again

  const folder = h('select', { class: 'select select-sm', 'aria-label': 'Folder' });
  // The folders the server lists: the sandbox and every task worktree on disk,
  // each with its branch and whether this person may change it; null until read.
  let roots = null;
  let rootsReading = null;
  let rootsAgain = false;
  let destroyed = false;
  const rootEntry = () => (roots ? roots.find((entry) => entry.root === root) : null) || null;
  // Unknown (not read yet, or not listed): the server still refuses what it must.
  const writable = () => { const entry = rootEntry(); return !entry || entry.writable; };
  function rootLabel(entry) {
    if (entry.root === 'sandbox') return entry.branch ? `Sandbox · ${entry.branch}` : 'Sandbox';
    const name = `#${entry.task_number} ${entry.branch || entry.task_title || 'worktree'}`;
    return entry.writable ? name : `${name} (read-only)`;
  }
  // Until the list is read (or when it cannot be): the sandbox, the selected task's worktree, and
  // the folder open now (a terminal link can open another task's worktree).
  function knownOptions() {
    const task = getTask();
    const options = [h('option', { value: 'sandbox' }, 'Sandbox')];
    if (task) options.push(h('option', { value: `task:${task.id}` }, `Task #${task.number} worktree`));
    if (root.startsWith('task:') && (!task || root !== `task:${task.id}`)) options.push(openOption());
    return options;
  }
  function openOption() {
    const other = (ctx.store.tasksOf(sandbox.id) || []).find((t) => `task:${t.id}` === root);
    return h('option', { value: root }, root === 'sandbox' ? 'Sandbox' : other ? `Task #${other.number} worktree` : 'Task worktree');
  }
  function folderOptions() {
    const options = roots ? roots.map((entry) => h('option', { value: entry.root }, rootLabel(entry))) : knownOptions();
    if (roots && !rootEntry()) options.push(openOption());
    setChildren(folder, options);
    folder.value = root;
    folder.title = folder.selectedOptions[0] ? folder.selectedOptions[0].textContent : '';
  }
  /** Reads the folders again (one read at a time; one more after it when asked meanwhile). */
  function loadRoots() {
    if (rootsReading) { rootsAgain = true; return rootsReading; }
    rootsReading = (async () => {
      try {
        const listed = await api.get(`/api/sandboxes/${sid}/files/roots`);
        const next = listed && Array.isArray(listed.roots) ? listed.roots : null;
        if (!destroyed && next && JSON.stringify(next) !== JSON.stringify(roots)) {
          roots = next;
          folderOptions();
          applyAccess();
        }
      } catch { /* it keeps offering what it offers */ } finally {
        rootsReading = null;
        if (rootsAgain && !destroyed) { rootsAgain = false; loadRoots(); }
      }
    })();
    return rootsReading;
  }
  folderOptions();
  folder.addEventListener('focus', () => { loadRoots(); });
  folder.addEventListener('change', async () => {
    // Taken now: the list read again while the question is asked redraws the picker on `root`.
    const wanted = folder.value;
    if (!(await leaveFolder())) {
      folder.value = root;
      return;
    }
    if (destroyed || wanted === root) { folder.value = root; return; }
    root = wanted;
    folder.value = root;
    folder.title = folder.selectedOptions[0] ? folder.selectedOptions[0].textContent : '';
    closeAll();
    expanded.clear();
    applyAccess();
    renderTree();
    loadDir('');
  });

  const tree = h('div', { class: 'ed-tree', role: 'tree', 'aria-label': 'Files' });
  const tabbar = h('div', { class: 'ed-tabs', role: 'tablist', 'aria-label': 'Open files' });
  const host = h('div', { class: 'ed-host' });
  // The Markdown file in front, formatted; its Monaco model stays set behind it (live text,
  // presence and the disk's looks go on as for the source).
  const previewEl = h('div', { class: 'ed-preview', role: 'region', 'aria-label': 'Markdown preview', tabindex: 0, hidden: true });
  let preview = null; // the read-only mdeditor, made for the first Markdown file
  let previewFrame = 0;
  const empty = h('div', { class: 'ed-empty' }, h('p', null, 'Open a file from the explorer.'), h('p', { class: 'muted xs' }, `${SAVE_KEYS} saves, ${WRAP_KEYS} wraps long lines. Teammates who open the same file edit it with you; changes save by themselves.`));

  // Word wrap: one editor option, so it applies to every open file at once.
  const me = (ctx.store && ctx.store.state.me && ctx.store.state.me.user) || {};
  const wrapKey = `${WRAP_KEY}.${me.id || me.login || 'anonymous'}`;
  let wordWrap = readJson(wrapKey, false) === true;
  const wrapButton = h('button', { type: 'button', class: 'btn-icon ed-wrap', 'aria-label': 'Word wrap', 'aria-keyshortcuts': WRAP_ARIA, onClick: () => setWordWrap(!wordWrap) }, icon('wrap', { size: 16 }));
  function renderWrap() {
    wrapButton.setAttribute('aria-pressed', String(wordWrap));
    wrapButton.title = `Word wrap: ${wordWrap ? 'on' : 'off'} (${WRAP_KEYS})`;
  }
  function setWordWrap(on) {
    wordWrap = on;
    writeJson(wrapKey, on);
    if (editor) editor.updateOptions({ wordWrap: on ? 'on' : 'off' });
    renderWrap();
  }
  renderWrap();
  const previewButton = h('button', { type: 'button', class: 'btn-icon ed-preview-toggle', 'aria-label': 'Markdown preview', hidden: true, onClick: () => { if (active && active.markdown) setPreview(active, !active.preview); } }, icon('eye', { size: 16 }));
  // Anywhere in the editor (Monaco, explorer, tabs, its toolbar): captured before Monaco, which would
  // otherwise type the character. Elsewhere ⌥Z / Alt+Z keeps its usual meaning (the terminal, fields).
  const wrapKeys = (event) => {
    if (!isWrapShortcut(event)) return;
    event.preventDefault();
    event.stopPropagation();
    if (!event.repeat) setWordWrap(!wordWrap);
  };
  el.addEventListener('keydown', wrapKeys, true);
  wrapButton.addEventListener('keydown', wrapKeys);
  folder.addEventListener('keydown', wrapKeys);
  const status = h('div', { class: 'ed-status' });
  const newButton = iconButton('plus', 'New file or folder', (event) => newEntryMenu(event.currentTarget, ''));
  const treeHead = h('div', { class: 'ed-tree-head' },
    h('span', { title: 'Explorer' }, 'Explorer'),
    newButton,
    iconButton('refresh', 'Refresh', () => refreshTree()));
  const side = h('div', { class: 'ed-side' }, treeHead, tree);
  const edRoot = h('div', { class: 'ed-root' }, side, h('div', { class: 'ed-main' }, tabbar, h('div', { class: 'ed-stage' }, host, previewEl, empty), status));
  setChildren(el, edRoot);

  // The explorer's width: dragged on its right edge and kept per user; the stylesheet keeps
  // it within the panel when the panel narrows (and ignores it on phones).
  const prefs = layoutPrefs(ctx);
  const explorerRange = () => ({ min: EXPLORER_MIN, max: Math.max(EXPLORER_MIN, edRoot.getBoundingClientRect().width - EDITOR_MIN) });
  function setExplorer(px) {
    if (px) edRoot.style.setProperty('--ed-side-w', `${Math.round(px)}px`);
    else edRoot.style.removeProperty('--ed-side-w');
  }
  setExplorer(prefs.get('explorer'));
  const explorerSplitter = createSplitter({
    label: 'Resize explorer',
    className: 'splitter-explorer',
    width: () => side.getBoundingClientRect().width,
    resize: (px) => { const { min, max } = explorerRange(); setExplorer(Math.max(min, Math.min(max, px))); },
    commit: () => prefs.set('explorer', side.getBoundingClientRect().width),
    reset: () => { prefs.clear('explorer'); setExplorer(null); },
    range: explorerRange,
  });
  side.append(explorerSplitter.el);
  // The panel's width changes the explorer's room: its separator keeps saying the true width.
  const sizeWatch = typeof ResizeObserver === 'function' ? new ResizeObserver(() => explorerSplitter.sync()) : null;
  if (sizeWatch) sizeWatch.observe(edRoot);

  const query = (path) => `root=${encodeURIComponent(root)}&path=${encodeURIComponent(path)}`;
  // Files dropped on the explorer or the editor, or picked with its upload button.
  const drop = attachEditorDrop({ ctx, sandboxId: sandbox.id, tree, host, head: treeHead, getRoot: () => root, canWrite: writable, markTarget: markDropTarget, activePath: () => (active ? active.path : null), reveal: (dir) => loadDir(dir), refresh: () => refreshTree(), open: (path) => openFile(path) });

  /**
   * A folder this person may not change (another person's task worktree): Monaco
   * is read-only and the explorer offers nothing that writes.
   */
  function applyAccess() {
    const can = writable();
    newButton.hidden = !can;
    drop.button.hidden = !can;
    if (editor) editor.updateOptions({ readOnly: !can });
    renderTree();
    renderStatus();
  }

  // ---------------------------------------------------------------- explorer
  async function loadDir(path) {
    expanded.set(path, null);
    renderTree();
    try {
      const listing = await api.get(`/api/sandboxes/${sid}/files?${query(path)}`);
      expanded.set(path, listing.entries || []);
      if (listing.truncated) toast(`Only the first ${listing.entries.length} entries of ${path || 'the folder'} are shown.`, { kind: 'info' });
    } catch (error) {
      expanded.delete(path);
      if (path === '') setChildren(tree, h('div', { class: 'panel-msg' }, error.status === 409 ? 'The editor opens once the sandbox repository has been cloned.' : (error.message || 'Couldn’t list files.')));
      else errorToast(error, 'Couldn’t list the folder');
      return;
    }
    renderTree();
  }

  async function refreshTree() {
    const dirs = [...expanded.keys()];
    for (const dir of dirs) {
      try {
        const listing = await api.get(`/api/sandboxes/${sid}/files?${query(dir)}`);
        expanded.set(dir, listing.entries || []);
      } catch {
        expanded.delete(dir);
      }
    }
    renderTree();
  }

  /** Marks the folder `path` a file drag is over (null: none); `renderTree` keeps the mark. */
  function markDropTarget(path) {
    dropTarget = path;
    for (const row of tree.querySelectorAll('.ed-row')) row.classList.toggle('ed-drop-target', path !== null && row.dataset.path === path);
  }

  function renderTree() {
    const rows = [];
    let busy = false;
    const walk = (dir, depth) => {
      const entries = expanded.get(dir);
      if (entries === null) { busy = true; rows.push(h('div', { class: 'ed-row ed-row-loading', style: { paddingLeft: `${8 + depth * 12}px` } }, skeleton('Loading the folder…', 1, { announce: false }))); return; }
      if (!entries) return;
      for (const entry of entries) {
        const isDir = entry.kind === 'dir';
        const open = isDir && expanded.has(entry.path);
        const row = h('div', {
          class: ['ed-row', active && active.path === entry.path && 'active', entry.kind === 'symlink' && 'muted', dropTarget === entry.path && 'ed-drop-target'],
          role: 'treeitem',
          'aria-expanded': isDir ? String(open) : null,
          title: entry.path,
          dataset: { path: entry.path, kind: entry.kind },
          style: { paddingLeft: `${8 + depth * 12}px` },
          tabindex: '0',
        },
        h('span', { class: 'ed-twisty' }, isDir ? (open ? '▾' : '▸') : ''),
        h('span', { class: 'ed-name' }, entry.name));
        const activate = () => {
          if (isDir) {
            if (open) { expanded.delete(entry.path); renderTree(); } else loadDir(entry.path);
          } else if (entry.kind === 'file') openFile(entry.path);
        };
        row.addEventListener('click', activate);
        row.addEventListener('keydown', (event) => { if (event.key === 'Enter') activate(); });
        row.addEventListener('contextmenu', (event) => {
          event.preventDefault();
          const can = writable();
          openMenu({ x: event.clientX, y: event.clientY }, [
            isDir && can ? { label: 'New file…', onSelect: () => createEntry(entry.path, 'file') } : null,
            isDir && can ? { label: 'New folder…', onSelect: () => createEntry(entry.path, 'dir') } : null,
            !isDir ? { label: 'Open', onSelect: () => openFile(entry.path) } : null,
            { label: 'Copy path', onSelect: () => navigator.clipboard && navigator.clipboard.writeText(entry.path) },
            can ? { separator: true } : null,
            can ? { label: 'Delete…', danger: true, onSelect: () => deleteEntry(entry) } : null,
          ].filter(Boolean));
        });
        rows.push(row);
        if (open) walk(entry.path, depth + 1);
      }
    };
    walk('', 0);
    setChildren(tree, rows.length ? rows : h('div', { class: 'ed-row muted' }, 'Empty folder'));
    // A folder still listed shows a shimmering row; the tree says it is busy until it is read.
    tree.setAttribute('aria-busy', String(busy));
  }

  function newEntryMenu(anchor, dir) {
    openMenu(anchor, [
      { label: 'New file…', onSelect: () => createEntry(dir, 'file') },
      { label: 'New folder…', onSelect: () => createEntry(dir, 'dir') },
    ]);
  }

  async function createEntry(dir, kind) {
    const input = h('input', { class: 'input', type: 'text', placeholder: kind === 'file' ? 'name.ext or sub/dir/name.ext' : 'folder name', autocomplete: 'off' });
    const modal = openModal({
      title: kind === 'file' ? `New file${dir ? ` in ${dir}` : ''}` : `New folder${dir ? ` in ${dir}` : ''}`,
      body: field('Name', input),
      actions: [
        { label: 'Cancel', value: false },
        { label: 'Create', kind: 'primary', value: 'create' },
      ],
    });
    input.addEventListener('keydown', (event) => { if (event.key === 'Enter') { event.preventDefault(); modal.close('create'); } });
    setTimeout(() => input.focus(), 30);
    const name = (await modal.result) === 'create' ? input.value.trim() : '';
    if (!name) return;
    const path = dir ? `${dir}/${name}` : name;
    if (!(await act(null, () => api.post(`/api/sandboxes/${sid}/files`, { root, path, kind }), { fail: `Couldn’t create ${path}` }))) return;
    await loadDir(dir);
    if (kind === 'file') openFile(path);
  }

  async function deleteEntry(entry) {
    const ok = await confirmDialog({
      title: `Delete ${entry.name}?`,
      message: entry.kind === 'dir' ? `The folder ${entry.path} and everything in it is deleted from the sandbox.` : `${entry.path} is deleted from the sandbox.`,
      confirmLabel: 'Delete',
      danger: true,
    });
    if (!ok) return;
    if (!(await act(null, () => api.del(`/api/sandboxes/${sid}/files?${query(entry.path)}`), { fail: `Couldn’t delete ${entry.path}` }))) return;
    for (const tab of [...tabs]) if (tab.path === entry.path || tab.path.startsWith(`${entry.path}/`)) closeTab(tab, true);
    const parent = entry.path.includes('/') ? entry.path.slice(0, entry.path.lastIndexOf('/')) : '';
    expanded.delete(entry.path);
    loadDir(parent);
  }

  // ---------------------------------------------------------------- presence
  // Each open file has its presence; only the one in front is shown, while the Editor is shown,
  // its sandbox is in front and the page is visible. Offsets travel in the shared text at a
  // revision of its live document: this tab speaks once its own typing is
  // confirmed (its text is then the server's at that revision), and places the others through the
  // steps since and its unconfirmed typing; someone at a revision not reached yet is hidden.
  const myId = me.id || null;

  /** Where this person is in `tab`'s shared text, or `null` while it is not the file in front. */
  function ownSelection(tab) {
    // Reading the preview: no caret to show the others.
    if (!editor || tab.preview || tab !== active || !tab.model || editor.getModel() !== tab.model) return null;
    const selection = editor.getSelection();
    if (!selection) return null;
    const anchor = tab.model.getOffsetAt({ lineNumber: selection.selectionStartLineNumber, column: selection.selectionStartColumn });
    const head = tab.model.getOffsetAt({ lineNumber: selection.positionLineNumber, column: selection.positionColumn });
    return { anchor, head };
  }

  /** The others in `tab`, drawn when it is the file in front, placed in this tab's text. */
  function drawPeers(tab) {
    if (!layer || tab !== active || !tab.model || editor.getModel() !== tab.model) return;
    const list = [];
    if (tab.presence.present && tab.presence.peers.size) {
      const length = tab.model.getValueLength();
      for (const [id, peer] of tab.presence.peers) {
        const at = peer.revision;
        if (!at || at.session !== tab.live.session) continue;
        const anchor = tab.live.place(peer.selection.anchor, at.revision);
        const head = tab.live.place(peer.selection.head, at.revision);
        if (anchor == null || head == null) continue;
        list.push({ id, colourOf: peer.userId, name: peer.name, start: Math.min(anchor, head, length), end: Math.min(Math.max(anchor, head), length), head: Math.min(head, length) });
      }
    }
    layer.setPeers(list);
  }

  function withPresence(tab) {
    tab.presence = createPresence({
      put: ({ revision, ...body }, options) => api.put(`/api/sandboxes/${sid}/files/presence`, { root: tab.root, path: tab.path, sha256: tab.live.state.sha || '', session: revision.session, revision: revision.revision, ...body }, options),
      // Placed in the server's text: not while this tab's own typing is on its way (a leave goes).
      state: ({ leaving }) => {
        if (!tab.live.session) return null;
        const revision = { session: tab.live.session, revision: tab.live.revision };
        if (leaving) return { revision, selection: null };
        return tab.live.synced ? { revision, selection: ownSelection(tab) } : null;
      },
      draw: () => drawPeers(tab),
      myId,
    });
    return tab;
  }

  /** Shows the file in front to the others and takes every other file away (`going`: the page goes). */
  function syncPresence({ going = false } = {}) {
    const visible = shown && !suspended && document.visibilityState !== 'hidden';
    for (const tab of tabs) tab.presence.setShown(visible && tab === active && Boolean(tab.model), { going });
  }

  /** The text moved: redraw the others and tell them. */
  function presenceMoved(tab) {
    if (!tab || !tab.presence) return;
    drawPeers(tab);
    tab.presence.soon();
  }

  const offs = [
    ctx.store.on('file-presence', (event) => {
      if (event.sandbox_id !== sandbox.id) return;
      // Offsets are in the live document's text at its revision.
      const revision = event.session ? { session: event.session, revision: event.revision } : null;
      for (const tab of tabs) if (tab.root === event.root && tab.path === event.path) tab.presence.peer({ ...event, revision });
    }),
    ctx.store.on('resync', () => {
      for (const tab of tabs) tab.presence.lost();
      for (const tab of [...tabs, ...closing]) tab.live.lost();
    }),
  ];
  // Closed files whose typing is still being confirmed and saved (`close()`): they hear their
  // steps until then, also after this view is gone.
  const closing = new Set();
  const offLive = ctx.store.on('file-live', (event) => {
    if (event.sandbox_id !== sandbox.id) return;
    for (const tab of [...tabs, ...closing]) if (tab.root === event.root && tab.path === event.path) tab.live.event(event);
  });
  /** `tab` leaves the Editor: its text stays in memory until its typing is confirmed and saved. */
  function retire(tab) {
    tab.presence.destroy({ going: false });
    if (tab.model) { tab.text = tab.model.getValue(); tab.model.dispose(); tab.model = null; }
    closing.add(tab);
    tab.live.close().then(() => {
      tab.live.destroy();
      closing.delete(tab);
      if (destroyed && !closing.size) offLive();
    });
  }
  // Leaving the page while typing is still on its way would lose it: the browser asks first.
  const onBeforeUnload = (event) => {
    if (![...tabs, ...closing].some((tab) => tab.live.busy)) return;
    event.preventDefault();
    event.returnValue = '';
  };
  window.addEventListener('beforeunload', onBeforeUnload);
  // People who went quiet fade out; the file in front says it is still there now and then.
  const sweep = setInterval(() => { for (const tab of tabs) tab.presence.tick(); }, PRESENCE_SWEEP_MS);
  // A hidden page has left its file for the others (with a request that outlives a closing page),
  // and its text is saved.
  const onVisibility = () => {
    const hidden = document.visibilityState === 'hidden';
    syncPresence({ going: hidden });
    if (hidden) flushAll({ keepalive: true });
    else if (shown && !suspended && active && active.model) refreshFromDisk(active);
  };
  const onPageHide = () => {
    for (const tab of tabs) tab.presence.setShown(false, { going: true });
    flushAll({ keepalive: true });
  };
  document.addEventListener('visibilitychange', onVisibility);
  window.addEventListener('pagehide', onPageHide);

  // ---------------------------------------------------------------- files and tabs
  let editorReady = null;
  /**
   * The one editor of this view: files opened while Monaco loads wait for the same one. A
   * creation that failed (Monaco not loaded, or the editor threw) is tried again by the next file.
   */
  function ensureEditor() {
    if (!editorReady) {
      editorReady = createEditor().then(
        (made) => { if (!made) editorReady = null; return made; },
        (error) => { editorReady = null; throw error; },
      );
    }
    return editorReady;
  }

  async function createEditor() {
    try {
      monaco = await loadMonaco();
    } catch (error) {
      errorToast(error, 'The editor couldn’t be loaded');
      return false;
    }
    defineEditorTheme(monaco); // the host is in place now: take its theme
    editor = monaco.editor.create(host, {
      // No model until a file's is set: Monaco's own empty one took typing that the file's then
      // replaced, and its inline suggestions threw on the one it had disposed.
      model: null,
      theme: 'yulius',
      automaticLayout: true,
      fontFamily: token('--font-mono'),
      fontSize: px('--fs'),
      minimap: { enabled: false },
      scrollBeyondLastLine: false,
      renderWhitespace: 'selection',
      wordWrap: wordWrap ? 'on' : 'off',
      readOnly: !writable(),
      tabSize: 2,
      wordBasedSuggestions: 'allDocuments',
      quickSuggestions: { other: true, comments: false, strings: false },
      // One plain box per range and row, copied into rounded, gliding shapes (editorlayer.js).
      roundedSelection: false,
      cursorSmoothCaretAnimation: 'on',
    });
    try {
      layer = createEditorLayer(monaco, editor);
      editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => { if (active) save(active); });
      editor.onDidChangeCursorPosition(() => renderStatus());
      editor.onDidChangeCursorSelection(() => { if (active && active.presence) active.presence.soon(); });
      // Leaving the text saves it.
      editor.onDidBlurEditorText(() => { if (active && active.live) active.live.flush(); });
    } catch (error) {
      // Half set up: gone, so the next file's try makes the one editor of this host again.
      if (layer) layer.destroy();
      editor.dispose();
      layer = null;
      editor = null;
      throw error;
    }
    return true;
  }

  // Files being opened, by folder and path: a second open of one (a double-click on its row) waits
  // for the first, so a file never gets two tabs. A failed open is gone from here, so the next
  // one tries again.
  const opening = new Map();
  function openFile(path) {
    const existing = tabs.find((t) => t.path === path);
    if (existing) { activate(existing); return Promise.resolve(); }
    const key = `${root}\n${path}`;
    if (!opening.has(key)) opening.set(key, loadFile(path).finally(() => opening.delete(key)));
    return opening.get(key);
  }

  /** Why `file`, read from `path`, does not open in the editor. */
  const notEditable = (path, file) => (file.too_large ? `${path} is too large for the editor (${limitSize(file.size)}).` : `${path} is a binary file.`);

  /** Saved, or its typing not confirmed or written yet, or a conflict waiting for a choice. */
  const dirtyOf = (tab) => !tab.live.saved || tab.live.state.diskSha != null;

  /** `tab`'s shared text: steps of teammates and of the disk come in, typing goes out. */
  function withLive(tab) {
    tab.live = createLiveDoc({
      api,
      sid,
      root: tab.root,
      path: tab.path,
      client: CLIENT_ID,
      user: myId,
      canWrite: writable,
      getText: () => (tab.model ? tab.model.getValue() : tab.text),
      onRemote: (op) => applyRemote(tab, op),
      onReset: (text, eol) => {
        if (tab.model) { replaceText(tab, text); setEol(tab, eol); } else tab.text = text;
        presenceMoved(tab);
      },
      onState: () => { renderTabs(); if (tab === active) renderStatus(); },
      onSynced: () => { if (tab.presence) tab.presence.soon(); },
    });
    return tab;
  }

  async function loadFile(path) {
    // Another folder chosen meanwhile: this file is not one of its files, and is not shown.
    const from = root;
    if (!(await ensureEditor()) || root !== from) return;
    let file;
    if (!(await act(null, async () => { file = await api.get(`/api/sandboxes/${sid}/files/content?${query(path)}`); }, { fail: `Couldn’t open ${path}` }))) return;
    if (root !== from) return;
    if (file.binary || file.too_large || file.content == null) {
      toast(notEditable(path, file), { kind: 'info' });
      return;
    }
    const markdown = languageFor(monaco, path) === 'markdown';
    // A file with no text yet (a new one) opens in its source: its preview would be blank.
    const tab = withLive({ path, root, model: null, text: file.content, viewState: null, markdown, preview: markdown && file.content.trim() !== '' });
    if (!(await act(null, () => tab.live.join(), { fail: `Couldn’t open ${path}` }))) {
      tab.live.destroy();
      return;
    }
    if (root !== from || tabs.some((t) => t.path === path)) { tab.live.destroy(); return; }
    withPresence(tab);
    tabs.push(tab);
    // Opened while another sandbox came to the front: it shows when this one is back.
    if (suspended) { active = tab; renderTabs(); return; }
    attach(tab, tab.text);
    tab.text = null;
    activate(tab);
  }

  /** `tab`'s model uses the document's line ending, as every other Editor's does. */
  function setEol(tab, eol) {
    if (tab.model.getEOL() === eol) return;
    tab.ignoreChange = true;
    try {
      tab.model.setEOL(eol === '\r\n' ? monaco.editor.EndOfLineSequence.CRLF : monaco.editor.EndOfLineSequence.LF);
    } finally {
      tab.ignoreChange = false;
    }
  }

  /** Gives `tab` a Monaco model holding `text`; the person's edits go to the shared text. */
  function attach(tab, text) {
    tab.model = monaco.editor.createModel(text, languageFor(monaco, tab.path));
    setEol(tab, tab.live.state.eol);
    tab.model.onDidChangeContent((event) => {
      if (!tab.ignoreChange) {
        const op = fromChanges(event.changes, tab.model.getValueLength());
        // Monaco changed more than it said (a line ending): the shared text is taken again.
        if (targetLength(op) !== tab.model.getValueLength()) tab.live.resync();
        else tab.live.local(op);
      }
      // After the typing joined what is unconfirmed: the others are placed through it.
      presenceMoved(tab);
      if (tab === active && tab.preview) renderPreviewSoon();
    });
  }

  /** Shows the file in front: its preview (a Markdown file not switched to its source) or Monaco. */
  function showFront() {
    const previewing = Boolean(active && active.preview);
    host.hidden = !active || previewing;
    previewEl.hidden = !previewing;
    previewButton.hidden = !(active && active.markdown);
    previewButton.setAttribute('aria-pressed', String(previewing));
    previewButton.title = previewing ? 'Markdown preview: on (show the source to edit it)' : 'Markdown preview: off (show the file formatted)';
    if (previewing) renderPreview();
  }

  function renderPreview() {
    cancelAnimationFrame(previewFrame);
    previewFrame = 0;
    if (!active || !active.preview) return;
    const text = active.model ? active.model.getValue() : active.text || '';
    if (!preview) {
      preview = createMarkdownEditor({ markdown: text, readOnly: true });
      setChildren(previewEl, preview.el);
    } else {
      preview.setMarkdown(text);
    }
  }

  /** A burst of steps (typing, a teammate's) draws the preview once, at the next frame. */
  function renderPreviewSoon() {
    if (!previewFrame) previewFrame = requestAnimationFrame(renderPreview);
  }

  /** Switches `tab` between its preview and its source; the source takes the keyboard. */
  function setPreview(tab, on, { focus = true } = {}) {
    if (tab === active && tab.preview && !on) tab.previewScroll = previewEl.scrollTop;
    tab.preview = on;
    if (tab !== active || suspended) return;
    showFront();
    if (on) previewEl.scrollTop = tab.previewScroll || 0;
    else editor.layout(); // laid out while hidden: its size is the stage's again
    renderStatus();
    presenceMoved(tab);
    if (focus) (on ? previewEl : editor).focus();
  }
  previewEl.addEventListener('dblclick', () => { if (active && active.preview) setPreview(active, false); });

  /** `text` with its %-escapes decoded; a `%` that is no escape (`50%.md`) stays as written. */
  const decoded = (text) => { try { return decodeURIComponent(text); } catch { return text; } };

  /** `href` of a link in `path`'s preview as a path of the folder, or null when it leaves it. */
  function linkedPath(path, href) {
    const parts = href.startsWith('/') ? [] : path.split('/').slice(0, -1);
    for (const part of decoded(href.replace(/[?#].*$/, '')).split('/')) {
      if (part === '..') { if (!parts.length) return null; parts.pop(); } else if (part && part !== '.') parts.push(part);
    }
    return parts.length ? parts.join('/') : null;
  }

  /** A heading's anchor as GitHub makes it: lower case, spaces as dashes, no punctuation. */
  const anchorOf = (text) => text.trim().toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, '').replace(/\s/g, '-');

  // A web or mail link opens a new tab as rendered; one to a heading scrolls there, one to a file of
  // the folder opens it in the Editor.
  previewEl.addEventListener('click', (event) => {
    const link = event.target instanceof Element ? event.target.closest('a[href]') : null;
    const href = link ? link.getAttribute('href') : '';
    if (!link || !active || /^(https?:|mailto:|\/\/)/i.test(href)) return;
    event.preventDefault();
    if (href.startsWith('#')) {
      const wanted = decoded(href.slice(1)).toLowerCase();
      const heading = [...previewEl.querySelectorAll('[role="heading"]')].find((el) => anchorOf(el.textContent || '') === wanted);
      // The preview alone scrolls (scrollIntoView would move the page too).
      if (heading) previewEl.scrollTop += heading.getBoundingClientRect().top - previewEl.getBoundingClientRect().top;
      return;
    }
    const target = linkedPath(active.path, href);
    if (target) openFile(target);
    else toast(`${href} is outside this folder.`, { kind: 'info' });
  });

  /** A teammate's (or the disk's) step, transformed past this tab's typing, into `tab`'s text. */
  function applyRemote(tab, op) {
    if (!tab.model) { tab.text = applyOp(tab.text, op); return; }
    const model = tab.model;
    const edits = toEdits(op).map((edit) => {
      const from = model.getPositionAt(edit.start);
      const to = model.getPositionAt(edit.end);
      return { range: new monaco.Range(from.lineNumber, from.column, to.lineNumber, to.column), text: edit.text };
    });
    const expected = model.getValueLength() + targetLength(op) - baseLength(op);
    tab.ignoreChange = true;
    try {
      // Its own undo step, as a reload from disk is.
      model.pushStackElement();
      model.pushEditOperations(null, edits, () => null);
      model.pushStackElement();
    } finally {
      tab.ignoreChange = false;
    }
    // Monaco gave the text its own line ending: out of step, the shared text is taken again.
    if (model.getValueLength() !== expected) tab.live.resync();
    presenceMoved(tab);
  }

  /**
   * Opens `path` of folder `root` with the cursor at `line`/`col` (a terminal's file link). Another folder is opened first; a conflict waiting for a choice is asked about,
   * as when the folder is switched by hand.
   */
  async function openAt({ root: wanted = 'sandbox', path, line = null, col = null }) {
    if (!path) return;
    if (wanted !== root) {
      if (!(await leaveFolder())) return;
      root = wanted;
      folderOptions();
      closeAll();
      expanded.clear();
      applyAccess();
      renderTree();
      loadDir('');
    }
    await openFile(path);
    if (!line || !editor || !active || !active.model || active.path !== path) return;
    if (active.preview) setPreview(active, false, { focus: false });
    const lineNumber = Math.max(1, Math.min(line, active.model.getLineCount()));
    const column = Math.max(1, Math.min(col || 1, active.model.getLineMaxColumn(lineNumber)));
    editor.setPosition({ lineNumber, column });
    editor.revealLineInCenter(lineNumber);
    editor.focus();
  }

  /** `focus: false` keeps keyboard focus where it is (closing a tab from the strip). */
  function activate(tab, { focus = true } = {}) {
    // Suspended: it shows when the sandbox is back (resume), with the cursor it had.
    if (suspended) { active = tab; renderTabs(); return; }
    if (active && active !== tab && active.live) active.live.flush();
    if (active && active.model && editor) active.viewState = editor.saveViewState();
    if (active && active.preview && !previewEl.hidden) active.previewScroll = previewEl.scrollTop;
    active = tab;
    editor.setModel(tab.model);
    if (tab.viewState) editor.restoreViewState(tab.viewState);
    syncPresence();
    empty.hidden = true;
    showFront();
    if (tab.preview) previewEl.scrollTop = tab.previewScroll || 0;
    if (focus) (tab.preview ? previewEl : editor).focus();
    renderTabs();
    renderTree();
    renderStatus();
    refreshFromDisk(tab);
  }

  /**
   * Looks at `tab`'s file on disk and has the server take a newer version:
   * saved text becomes the disk's for everyone, unsaved text is kept as a
   * conflict. The newest look wins.
   */
  async function refreshFromDisk(tab) {
    const look = (tab.look || 0) + 1;
    tab.look = look;
    tab.looking = true;
    try {
      // What the server knows of the disk: the conflict's version, else the text's.
      const { sha, diskSha } = tab.live.state;
      const known = diskSha ?? sha;
      let moved = true;
      let seen = null;
      try {
        const file = await api.get(`/api/sandboxes/${sid}/files/content?${query(tab.path)}${known ? `&known=${known}` : ''}`);
        seen = file ? file.sha256 : null;
        // A version the server refused to take (no longer text) is not asked for again.
        moved = Boolean(file) && file.sha256 !== known && file.sha256 !== tab.refusedSha;
      } catch (error) {
        // Deleted: the server keeps the text and says so; unreachable: the next look.
        moved = error.status === 404 && diskSha !== '';
      }
      if (moved && tab.look === look && tabs.includes(tab)) {
        try {
          await tab.live.disk();
        } catch (error) {
          if (error.status !== 422) throw error;
          tab.refusedSha = seen;
          toast(`${tab.path} on disk is no longer text the editor opens; the text here is kept.`, { kind: 'info' });
        }
      }
    } catch {
      // Unreachable or refused: the next look tries again.
    } finally {
      if (tab.look === look) tab.looking = false;
    }
  }

  /**
   * `tab`'s model takes `text` as one edit of the part that differs, its own undo step. Monaco gives
   * inserted text the model's line ending and keeps a BOM out of the text: a file whose line ending
   * changed changes the model's too, and a BOM is not text to compare.
   */
  function replaceText(tab, text) {
    const model = tab.model;
    const next = text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
    // The line ending most of the lines have, as when Monaco opens a file; none: the model's.
    const lines = (next.match(/\n/g) || []).length;
    const crlf = (next.match(/\r\n/g) || []).length;
    const eol = lines ? (crlf > lines - crlf ? '\r\n' : '\n') : model.getEOL();
    tab.ignoreChange = true;
    try {
      model.pushStackElement();
      if (eol !== model.getEOL()) model.pushEOL(eol === '\r\n' ? monaco.editor.EndOfLineSequence.CRLF : monaco.editor.EndOfLineSequence.LF);
      const edit = textEdit(model.getValue(), next);
      if (edit.start !== edit.endA || edit.start !== edit.endB) {
        const from = model.getPositionAt(edit.start);
        const to = model.getPositionAt(edit.endA);
        model.pushEditOperations(null, [{ range: new monaco.Range(from.lineNumber, from.column, to.lineNumber, to.column), text: next.slice(edit.start, edit.endB) }], () => null);
      }
      model.pushStackElement();
    } finally {
      tab.ignoreChange = false;
    }
  }

  // The file in front follows the disk while the person can see it: the timer waits for its last
  // look and the newest look wins. Other tabs look when they come to the front (activate).
  const looker = setInterval(() => {
    if (!shown || suspended || document.visibilityState === 'hidden') return;
    if (active && active.model && !active.looking) refreshFromDisk(active);
  }, LOOK_MS);

  /** Saves every open file now; `keepalive` as the page goes, closed ones still saving too. */
  function flushAll({ keepalive = false } = {}) {
    for (const tab of keepalive ? [...tabs, ...closing] : tabs) tab.live.flush({ keepalive });
  }

  /** Open files that changed on disk under unsaved text, waiting for a choice. */
  const conflicts = () => tabs.filter((tab) => tab.live.state.diskSha != null && !tab.live.saved);

  /** Leaving the folder: everything is saved; a file waiting for a choice is asked about. */
  async function leaveFolder() {
    flushAll();
    if (!conflicts().length) return true;
    return confirmDialog({ title: 'Switch folder?', message: 'A file changed on disk while its text was being edited. Its text stays unsaved until someone keeps it or takes the disk’s version.', confirmLabel: 'Switch anyway', danger: true });
  }

  /**
   * `fromKeyboard`: closed with Delete/Backspace on the strip — focus stays on the tabs instead
   * of moving into the next file, where the next press would delete text.
   */
  async function closeTab(tab, force = false, { fromKeyboard = false } = {}) {
    if (!force) tab.live.flush();
    if (!force && conflicts().includes(tab) && !(await confirmDialog({ title: `Close ${tab.path.split('/').pop()}?`, message: 'It changed on disk while its text was being edited. Its text stays unsaved until someone keeps it or takes the disk’s version.', confirmLabel: 'Close', danger: true }))) return;
    const index = tabs.indexOf(tab);
    if (index < 0) return;
    tabs.splice(index, 1);
    const wasActive = active === tab;
    if (wasActive && editor) editor.setModel(null);
    retire(tab);
    if (wasActive) {
      active = null;
      const next = tabs[index] || tabs[index - 1];
      if (next && suspended) active = next; // shown by resume()
      else if (next) activate(next, { focus: !fromKeyboard });
      else { editor.setModel(null); showFront(); empty.hidden = false; }
    }
    renderTabs();
    if (fromKeyboard) (tabbar.querySelector('[role="tab"][tabindex="0"]') || tree.querySelector('[role="treeitem"]'))?.focus();
    renderStatus();
  }

  function closeAll() {
    if (editor) editor.setModel(null);
    for (const tab of tabs) retire(tab);
    tabs.length = 0;
    active = null;
    showFront();
    empty.hidden = false;
    renderTabs();
    renderStatus();
  }

  /** Ctrl+S / ⌘S: saves now; a file that changed on disk asks which version stays. */
  async function save(tab) {
    // Another person's worktree: nothing is sent for the server to refuse.
    if (!writable()) {
      if (dirtyOf(tab)) toast(`${readOnlyText()}: the text of ${tab.path} is not saved here.`, { kind: 'info' });
      return;
    }
    if (tab.live.state.diskSha != null) { await resolveConflict(tab); return; }
    await act(null, () => tab.live.flush(), { ok: () => tab.live.saved && `Saved ${tab.path}`, fail: `Couldn’t save ${tab.path}` });
  }

  /** The choice for a file that changed on disk under unsaved text. */
  async function resolveConflict(tab) {
    const deleted = tab.live.state.diskSha === '';
    const choice = await openModal({
      title: deleted ? `${tab.path} was deleted on disk` : `${tab.path} changed on disk`,
      body: h('p', { class: 'text-2' }, deleted
        ? 'Someone (or an agent) deleted this file while its text was being edited. Keep the text to write the file again.'
        : 'Someone (or an agent) changed this file while its text was being edited. Keep this text over the disk’s, or take the disk’s version for everyone.'),
      actions: [
        { label: 'Cancel', value: 'cancel' },
        ...(deleted ? [] : [{ label: 'Take disk version', value: 'disk' }]),
        { label: 'Keep mine', kind: 'primary', value: 'mine' },
      ],
    }).result;
    if (choice === 'mine') await keepMine(tab);
    else if (choice === 'disk') await takeDisk(tab);
  }

  async function keepMine(tab) {
    await act(null, () => tab.live.save({ force: true }), { fail: `Couldn’t save ${tab.path}` });
  }

  async function takeDisk(tab) {
    await act(null, () => tab.live.disk({ force: true }), { fail: `Couldn’t take the disk’s version of ${tab.path}` });
  }

  /** Puts the open files' tabs in `order` (paths); answers the strip's tabs as drawn again. */
  function reorderTabs(order) {
    tabs.sort((a, b) => order.indexOf(a.path) - order.indexOf(b.path));
    renderTabs();
    return [...tabbar.querySelectorAll('[role="tab"]')];
  }

  /** Moves `tab` one place left (-1) or right (1); the keyboard goes with it. */
  function moveTab(tab, step) {
    const order = movedBy(tabs.map((t) => t.path), tab.path, step);
    if (order) reorderTabs(order);
  }

  // Dragging a tab along the strip, as in Notes (tabdrag.js).
  let tabsStale = false; // drawn again once the drag ends
  const tabDrag = createTabDrag(tabbar, { keyOf: (el) => el.dataset.path, commit: reorderTabs, cancelled: () => { if (tabsStale) renderTabs(); } });

  function renderTabs() {
    // A save or a close while a tab is dragged: the strip keeps the dragged tabs until it ends.
    if (tabDrag.dragging) { tabsStale = true; return; }
    tabsStale = false;
    const focused = tabbar.contains(document.activeElement) ? document.activeElement.dataset.path : null;
    const items = tabs.map((tab, index) => {
      const name = tab.path.split('/').pop();
      const button = h('div', { class: ['ed-tab', tab === active && 'active'], role: 'tab', tabindex: tab === active ? '0' : '-1', dataset: { path: tab.path }, title: `${tab.path}\n${DRAG_TAB_HINT}`, 'aria-selected': String(tab === active), 'aria-keyshortcuts': 'Delete Backspace Alt+ArrowLeft Alt+ArrowRight' },
        // The grip says the tab drags, as on every strip that does.
        h('span', { class: 'tab-grip', 'aria-hidden': 'true' }, icon('grip', { size: 12 })),
        h('span', { class: 'ed-tab-name' }, name),
        dirtyOf(tab) ? h('span', { class: 'sr-only' }, ', modified') : null,
        // Not a button: see closableTabKeys. Delete or Backspace closes the focused tab.
        h('span', { class: 'ed-tab-close', 'aria-hidden': 'true', title: `Close ${name}`, onClick: (event) => { event.stopPropagation(); closeTab(tab); } }, dirtyOf(tab) ? '●' : '×'));
      // A tab closed while pressed (its strip redraws after the click) chooses nothing.
      button.addEventListener('click', () => { if (!tabDrag.clickConsumed() && tabs.includes(tab)) activate(tab); });
      button.addEventListener('auxclick', (event) => { if (event.button === 1) closeTab(tab); });
      button.addEventListener('keydown', (event) => {
        if (event.altKey && !event.ctrlKey && !event.metaKey && (event.key === 'ArrowLeft' || event.key === 'ArrowRight')) {
          event.preventDefault();
          moveTab(tab, event.key === 'ArrowLeft' ? -1 : 1);
          return;
        }
        closableTabKeys(event, { select: () => activate(tab), close: () => closeTab(tab, false, { fromKeyboard: true }) });
      });
      // Moving a tab without dragging (WCAG 2.5.7), as the notes and sandbox tabs do.
      button.addEventListener('contextmenu', (event) => {
        event.preventDefault();
        openMenu({ x: event.clientX, y: event.clientY }, [
          { label: 'Move left', icon: 'left', disabled: index === 0, onSelect: () => moveTab(tab, -1) },
          { label: 'Move right', icon: 'right', disabled: index === tabs.length - 1, onSelect: () => moveTab(tab, 1) },
          { separator: true },
          { label: 'Close', onSelect: () => closeTab(tab) },
        ]);
      });
      button.addEventListener('pointerdown', (event) => { if (!event.target.closest('.ed-tab-close')) tabDrag.press(event, button); });
      return button;
    });
    if (items.length && !tabs.includes(active)) items[0].tabIndex = 0;
    setChildren(tabbar, items);
    // Focus stays on the strip across re-renders; after a close it moves to the selected tab.
    if (focused) (items.find((item) => item.dataset.path === focused) || items.find((item) => item.tabIndex === 0))?.focus();
  }

  /** Why the folder is read-only, or null. */
  function readOnlyText() {
    const entry = rootEntry();
    return entry && !entry.writable ? `Read-only: Task #${entry.task_number} is another person’s` : null;
  }
  /** The folder open now with its branch. */
  function folderText() {
    const entry = rootEntry();
    const name = readOnlyText() || (root === 'sandbox' ? 'Sandbox repository' : entry ? `Task #${entry.task_number} worktree` : 'Task worktree');
    return entry && entry.branch ? `${name} · ${entry.branch}` : name;
  }

  function renderStatus() {
    if (!active || !editor || !active.model) { setChildren(status, h('span', { class: 'muted' }, folderText())); return; }
    const position = active.preview ? null : editor.getPosition();
    const live = active.live;
    // The server refused this person's edit of the file: read-only until it
    // is opened again.
    const refused = live.readOnly ? 'Read-only: you can no longer change this folder' : null;
    const readOnly = readOnlyText() || refused;
    editor.updateOptions({ readOnly: !writable() || Boolean(refused) });
    const diskSha = live.state.diskSha;
    const conflict = diskSha == null || live.saved ? null : diskSha === '' ? 'deleted' : 'changed';
    setChildren(status,
      h('span', null, active.path),
      h('span', { class: 'muted ed-saved' }, readOnly || (live.saving ? 'Saving…' : live.saved ? 'Saved' : 'Unsaved')),
      conflict ? h('span', { class: 'ed-disk-changed', title: 'Someone (or an agent) changed this file on disk while its text was being edited. Nothing is saved until someone chooses.' }, conflict === 'deleted' ? 'Deleted on disk' : 'Changed on disk') : null,
      conflict && writable() ? h('button', { type: 'button', class: 'link-btn ed-keep-mine', onClick: () => keepMine(active) }, 'Keep mine') : null,
      conflict === 'changed' && writable() ? h('button', { type: 'button', class: 'link-btn ed-take-disk', onClick: () => takeDisk(active) }, 'Take disk version') : null,
      h('span', { class: 'muted' }, active.preview ? 'Preview' : position ? `Ln ${position.lineNumber}, Col ${position.column}` : ''),
      h('span', { class: 'muted' }, active.model.getLanguageId()),
      LANGUAGE_SERVICES.has(active.model.getLanguageId()) ? h('span', { class: 'muted', title: 'Type-aware suggestions run in the browser' }, 'IntelliSense') : null);
  }

  renderStatus();

  return {
    el,
    headExtra: () => [folder, previewButton, wrapButton],
    /** `opts.file`: {root, path, line, col} to open (a terminal's file link). */
    show(opts = {}) {
      shown = true;
      syncPresence();
      // Back in front: what was written meanwhile shows at once, not at the next look.
      if (active && active.model && !suspended) refreshFromDisk(active);
      if (!started) { started = true; if (!(opts && opts.file && opts.file.root !== root)) loadDir(''); }
      // Worktrees come and go with tasks: read them each time the Editor comes to the front.
      loadRoots();
      if (editor) editor.layout();
      explorerSplitter.sync();
      if (opts && opts.file) openAt(opts.file);
    },
    hide() {
      shown = false;
      syncPresence();
      flushAll();
    },
    taskChanged() { folderOptions(); loadRoots(); },
    /** Open files with unsaved changes: the panel host never drops this view for its bound. */
    get unsaved() { return tabs.some(dirtyOf); },
    // Another sandbox in front: the Monaco models go, so this sandbox's files feed
    // no suggestions there; each open file keeps its text, unsaved mark and cursor for resume().
    suspend() {
      if (suspended) return;
      suspended = true;
      syncPresence();
      flushAll();
      if (active && active.model && editor) active.viewState = editor.saveViewState();
      if (active && active.preview && !previewEl.hidden) active.previewScroll = previewEl.scrollTop;
      if (editor) editor.setModel(null);
      for (const tab of tabs) {
        if (!tab.model) continue;
        tab.text = tab.model.getValue();
        tab.model.dispose();
        tab.model = null;
      }
    },
    resume() {
      if (!suspended) return;
      suspended = false;
      for (const tab of tabs) {
        if (tab.model) continue;
        attach(tab, tab.text);
        tab.text = null;
      }
      const front = active;
      active = null; // its saved cursor is restored, not replaced by the empty editor's
      if (front) activate(front, { focus: false });
    },
    // Called when the panel host drops this view (another sandbox): free Monaco's editor and
    // models, so other sandboxes' files neither leak nor feed suggestions.
    destroy() {
      destroyed = true;
      tabDrag.cancel();
      if (editor) editor.setModel(null);
      for (const tab of tabs) retire(tab);
      if (!closing.size) offLive();
      window.removeEventListener('beforeunload', onBeforeUnload);
      clearInterval(sweep);
      clearInterval(looker);
      offs.forEach((off) => off());
      document.removeEventListener('visibilitychange', onVisibility);
      window.removeEventListener('pagehide', onPageHide);
      if (sizeWatch) sizeWatch.disconnect();
      if (layer) layer.destroy();
      layer = null;
      for (const tab of tabs) if (tab.model) tab.model.dispose();
      tabs.length = 0;
      active = null;
      if (editor) editor.dispose();
      editor = null;
      editorReady = null;
      cancelAnimationFrame(previewFrame);
      if (preview) preview.destroy();
      preview = null;
    },
  };
}
