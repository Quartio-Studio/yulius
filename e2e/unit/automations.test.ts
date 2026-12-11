// The UI-free tests of automations.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('a stored rule text opens in the rule editor as conditions, or not at all', async () => {
  const read = await (async () => {
    const url = '/assets/ruleeditor.js';
    const { ruleFromText, ruleText } = await import(url);
    const texts = ['#12 done', '#12 done and #13 merged', '#12 done or #4 ended', '#1 done and #2 done or #3 done', '(#1 done or #2 done) and #3 done', '', 'not #1 done'];
    return texts.map((text) => {
      const rule = ruleFromText(text);
      return rule ? ruleText(rule) : null;
    });
  })();
  expect(read).toEqual(['#12 done', '#12 done and #13 merged', '#12 done or #4 ended', null, null, null, null]);
});
