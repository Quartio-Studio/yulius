// The UI-free tests of menus.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('an item matches when its label, description or hint holds every typed word', async () => {
  const result = await (async () => {
    const url = '/assets/dom.js';
    const { menuMatches } = await import(url);
    const item = { label: '#12 Checkout API', description: 'Starts when done', hint: 'Working' };
    return [
      menuMatches(item, ''),
      menuMatches(item, '  '),
      menuMatches(item, 'checkout'),
      menuMatches(item, 'API  #12'),
      menuMatches(item, 'starts working'),
      menuMatches(item, 'checkout merged'),
      menuMatches({ label: 'Settings' }, 'set'),
      menuMatches({ label: 'Settings' }, 'x'),
      // The tooltip is not searched: "Starts by itself when #N is done" is on every task row.
      menuMatches({ label: '#12 Checkout API', title: 'Starts by itself when #12 is done' }, 'starts'),
      // A disabled item's reason is its shown second line, so it is searched.
      menuMatches({ label: 'MCP for every sandbox', disabled: true, title: 'Open a sandbox first' }, 'sandbox first'),
    ];
  })();
  expect(result).toEqual([true, true, true, true, true, false, true, false, false, true]);
});
