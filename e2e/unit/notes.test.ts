// The UI-free tests of notes.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('a teammate’s offsets never split a character outside the BMP', async () => {
  const edits = await (async () => {
    const { textEdit, mapPosition } = await import('/assets/textlayer.js' as string);
    // "a😀b" → "a😃b": the two emoji share their first UTF-16 unit.
    const edit = textEdit('a\u{1F600}b', 'a\u{1F603}b');
    return { edit, inside: mapPosition(2, edit), after: mapPosition(4, edit), typed: mapPosition(3, textEdit('abc', 'aXbc')) };
  })();
  expect(edits.edit).toEqual({ start: 1, endA: 3, endB: 3 });
  expect(edits.inside).toBe(1);
  expect(edits.after).toBe(4);
  expect(edits.typed).toBe(4);
});
