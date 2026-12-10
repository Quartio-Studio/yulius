// The UI-free tests of terminal.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('the clipboard keys follow desktop terminals', async () => {
  const table = await (async () => {
    const url = '/assets/termkeys.js';
    const { clipboardKeyAction } = await import(url);
    const key = (o: Record<string, unknown>) => ({ type: 'keydown', key: '', code: '', ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...o });
    const cases: Record<string, [Record<string, unknown>, Record<string, boolean>]> = {
      'mac ⌘C': [{ key: 'c', metaKey: true }, { mac: true }],
      'mac ⌘V': [{ key: 'v', metaKey: true }, { mac: true }],
      'mac Ctrl+C, selection': [{ key: 'c', ctrlKey: true }, { mac: true, selection: true }],
      'mac Ctrl+C': [{ key: 'c', ctrlKey: true }, { mac: true }],
      'mac Ctrl+V': [{ key: 'v', ctrlKey: true }, { mac: true }],
      'Ctrl+C, selection': [{ key: 'c', ctrlKey: true }, { selection: true }],
      'Ctrl+C': [{ key: 'c', ctrlKey: true }, {}],
      'Ctrl+V': [{ key: 'v', ctrlKey: true }, {}],
      'Ctrl+Shift+C': [{ key: 'C', ctrlKey: true, shiftKey: true }, { selection: true }],
      'Ctrl+Shift+V': [{ key: 'V', ctrlKey: true, shiftKey: true }, {}],
      'Ctrl+Insert, selection': [{ key: 'Insert', ctrlKey: true }, { selection: true }],
      'Shift+Insert': [{ key: 'Insert', shiftKey: true }, {}],
      'Ctrl+C on a Cyrillic layout, selection': [{ key: 'с', code: 'KeyC', ctrlKey: true }, { selection: true }],
      'AltGr+C': [{ key: 'c', ctrlKey: true, altKey: true }, { selection: true }],
      'c': [{ key: 'c' }, { selection: true }],
    };
    return Object.fromEntries(Object.entries(cases).map(([name, [event, options]]) => [name, clipboardKeyAction(key(event), options)]));
  })();
  expect(table).toEqual({
    'mac ⌘C': { copy: true, clear: false },
    'mac ⌘V': { paste: 'native' },
    'mac Ctrl+C, selection': { copy: true, clear: true },
    'mac Ctrl+C': null,
    'mac Ctrl+V': { paste: 'read' },
    'Ctrl+C, selection': { copy: true, clear: true },
    'Ctrl+C': null,
    'Ctrl+V': { paste: 'native' },
    'Ctrl+Shift+C': { copy: true, clear: false },
    'Ctrl+Shift+V': { paste: 'native' },
    'Ctrl+Insert, selection': { copy: true, clear: false },
    'Shift+Insert': { paste: 'native' },
    'Ctrl+C on a Cyrillic layout, selection': { copy: true, clear: true },
    'AltGr+C': null,
    'c': null,
  });
  // The program's copy (OSC 52, SPEC-158): a write's text, never a query or a broken payload.
  const osc = await (async () => {
    const url = '/assets/termkeys.js';
    const { osc52Text } = await import(url);
    const utf8 = (text: string) => btoa(String.fromCharCode(...new TextEncoder().encode(text)));
    return ['c;' + utf8('git push → ✓'), ';' + utf8('no letters'), 'pc;' + utf8('two'), 'c;?', 'c;', 'c;%%%', utf8('no separator'), 'c;' + utf8('')].map((data) => osc52Text(data));
  })();
  expect(osc).toEqual(['git push → ✓', 'no letters', 'two', null, null, null, null, null]);
});

test('file references are found in every form and resolved inside the folder only', async () => {
  const result = await (async () => {
    const url = '/assets/termlinks.js';
    const { findPathCandidates, resolvePath, parseFileUrl, relativeCwd } = await import(url);
    const roots = ['/srv/w/12'];
    const line = '⏺ Spec: docs/specs/2026-10-10-x.md · `src/app.js:12:5`, (AGENTS.md), Read(src/a.ts) /srv/w/12/README.md#L3, '
      + 'missing.md, ../up.md, .git/config, /etc/hosts, ~/notes.md, https://example.com/a/b.md, e.g. done.';
    const found = findPathCandidates(line).map((c: { text: string; raw: string; line: number | null; col: number | null }) => [c.text, resolvePath(c.raw, { roots }), c.line, c.col]);
    return {
      found,
      inSubdir: resolvePath('app.js', { cwd: 'src', roots }),
      outsideCwd: resolvePath('app.js', { cwd: null, roots }),
      climbs: resolvePath('src/../../x.md', { roots }),
      url: parseFileUrl('file:///srv/w/12/src/a%20b.js#L4'),
      urlColon: parseFileUrl('file://host/srv/w/12/src/a.js:7:2'),
      web: parseFileUrl('https://example.com/a.js'),
      cwd: [relativeCwd('/srv/w/12/src', roots), relativeCwd('/srv/w/12', roots), relativeCwd('/tmp', roots)],
    };
  })();
  expect(result.found).toEqual([
    ['docs/specs/2026-10-10-x.md', 'docs/specs/2026-10-10-x.md', null, null],
    ['src/app.js:12:5', 'src/app.js', 12, 5],
    ['AGENTS.md', 'AGENTS.md', null, null],
    ['src/a.ts', 'src/a.ts', null, null],
    ['/srv/w/12/README.md#L3', 'README.md', 3, null],
    ['missing.md', 'missing.md', null, null], // a candidate: only existing files become links
    ['../up.md', null, null, null],
    ['.git/config', null, null, null],
    ['/etc/hosts', null, null, null],
    ['~/notes.md', null, null, null],
    ['e.g', 'e.g', null, null],
  ]);
  expect(result.inSubdir).toBe('src/app.js');
  expect(result.outsideCwd).toBeNull();
  expect(result.climbs).toBeNull();
  expect(result.url).toEqual({ path: '/srv/w/12/src/a b.js', line: 4, col: null });
  expect(result.urlColon).toEqual({ path: '/srv/w/12/src/a.js', line: 7, col: 2 });
  expect(result.web).toBeNull();
  expect(result.cwd).toEqual(['src', '', null]);
});

test('only keystrokes count as typing, as on the server (SPEC-068)', async () => {
  const table = await (async () => {
    const url = '/assets/typing.js';
    const { isTyping } = await import(url);
    const cases: Record<string, string> = {
      'focus in': '\x1b[I',
      'focus out': '\x1b[O',
      'SGR press': '\x1b[<0;12;5M',
      'SGR release': '\x1b[<0;12;5m',
      'X10 press': '\x1b[M #%',
      'X10 far right': '\x1b[M \u00e0\u0100',
      'device attributes': '\x1b[?1;2c',
      'cursor position': '\x1b[24;80R',
      'mode report': '\x1b[?2004;1$y',
      'OSC answer': '\x1b]11;rgb:0000/0000/0000\x1b\\',
      'DCS answer': '\x1bP>|xterm.js(5.5.0)\x1b\\',
      'text': 'a',
      'Enter': '\r',
      'Backspace': '\x7f',
      'arrow': '\x1b[A',
      'Escape': '\x1b',
      'paste': '\x1b[200~draft\x1b[201~',
      'focus, then a key': '\x1b[Ix',
    };
    return Object.fromEntries(Object.entries(cases).map(([name, data]) => [name, isTyping(data)]));
  })();
  expect(table).toEqual({
    'focus in': false,
    'focus out': false,
    'SGR press': false,
    'SGR release': false,
    'X10 press': false,
    'X10 far right': false,
    'device attributes': false,
    'cursor position': false,
    'mode report': false,
    'OSC answer': false,
    'DCS answer': false,
    'text': true,
    'Enter': true,
    'Backspace': true,
    'arrow': true,
    'Escape': true,
    'paste': true,
    'focus, then a key': true,
  });
});
